//! What all tasks of the engine share: the torrents with their peers, and the cache. One thread
//! runs them all, and none holds the state while it waits.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;
use std::thread::available_parallelism;
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::sync::{Notify, Semaphore};
use tokio::task::spawn_local;
use tsr_utp::Endpoint;
use tsr_wire::metadata::Message as MetadataMessage;
use tsr_wire::peer::Message;
use tsr_wire::torrent::Info;
use tsr_wire::tracker::Announce;

use crate::address::{Host, Rules, plain};
use crate::cache::{Cache, Filled, PeerId, Shift, TorrentId};
use crate::connect::{Met, Way};
use crate::dht::{Dht, Udp};
use crate::incoming::Door;
use crate::keystream::Maker;
use crate::log::{Level, Short, Size, Took, is_on};
use crate::metadata::Metadata;
use crate::peer::Member;
use crate::queue::{Ports, Source};
use crate::quota::Quota;
use crate::schedule::{Order, Peer, Peers, Schedule, Swarm};
use crate::storage::Storage;
use crate::task::Task;
use crate::transport::Transport;
use crate::upload::{TERM, Upload};
use crate::{Config, InfoHash, Limits, Mode, announce, incoming, keeper, peer};

mod stats;
pub use stats::{
    AddressStats, Dials, NetworkStats, PeerStats, Report, Tally, TorrentStats, TrackerStats,
};

/// With fewer peers than this there may be twice as many connections being made: most addresses are
/// dead, and a player that has just come waits for the first that is not.
const FEW: usize = 10;
/// With so many that send, and all readers served, nobody else is looked for or called: most calls
/// are datagrams to strangers for nothing, and some networks answer to many by cutting us off for
/// minutes.
pub const ENOUGH: usize = 20;
/// Addresses remembered for one torrent.
const MAX_ADDRESSES: usize = 500;
/// Those of one host: a liar could name any number of its ports, or of somebody else's.
const MAX_PORTS: usize = 4;
/// An address that does not answer is left alone for this many seconds, and twice as long after
/// each of the next five attempts. Few answer later, and routers at home remember every attempt
/// for minutes: as long as we call again before they forget, the peer can get in itself.
const BACKOFF: u64 = 8;
const DOUBLINGS: u32 = 5;
/// While a reader needs data and nobody sends any, for up to 2 to the power of this.
const HURRY: u32 = 3;
/// How long to stay away from a peer that let us in and sent nothing.
const REST: Duration = Duration::from_secs(60);
/// A peer that chokes us for this long gives its place to an address not tried yet.
const CHOKED: Duration = Duration::from_secs(60);
/// With more torrents open than this those nobody reads are closed sooner. A process may often have
/// no more than 1024 files, and each torrent takes up to 2 * [`Limits::connections`] of these.
const MAX_OPEN: usize = 8;
const MAX_FILES: usize = 800;
/// Torrents removed lately whose best peers are remembered, in case one is added again.
const MAX_LEFT: usize = 8;
/// Trackers asked at a time, for all torrents together.
const MAX_ANNOUNCES: usize = 64;
/// The same of one torrent, so that those that hang keep nobody else waiting. Its own and the common
/// ones have as many each: some magnet links name dozens of dead ones.
const MAX_OWN_ANNOUNCES: usize = 16;
/// How the peer ids of this program begin, whatever its version.
const CLIENT: &[u8] = b"-TS";
/// How the peer ids of this version begin.
const VERSION: [u8; 8] = [
    b'-',
    b'T',
    b'S',
    digit(env!("CARGO_PKG_VERSION_MAJOR")),
    digit(env!("CARGO_PKG_VERSION_MINOR")),
    digit(env!("CARGO_PKG_VERSION_PATCH")),
    b'0',
    b'-',
];
/// What a buffer of messages keeps when it is empty: most of them have held no block.
const SPARE: usize = 4 << 10;
const TICK: Duration = Duration::from_millis(100);
/// Seconds without wanted data before it is reported: most trackers answer in ten.
const PATIENCE: u32 = 15;
/// How many peers are logged as those that send most.
const BEST: usize = 5;
/// Ticks in a second.
pub const SECOND: u32 = 10;

/// A number of the version in the one character a peer id has for it: letters follow the nine.
const fn digit(number: &str) -> u8 {
    match u8::from_str_radix(number, 10) {
        Ok(number @ 0..=9) => b'0' + number,
        Ok(number @ 10..=35) => b'A' + number - 10,
        _ => panic!("a peer id has no character for this number of the version"),
    }
}

pub struct Shared {
    pub state: RefCell<State>,
    /// What peers send is read here first, if it is not the rest of a block.
    pub scratch: RefCell<Box<[u8]>>,
    pub peer_id: [u8; 20],
    pub loopback: bool,
    /// Trackers to ask about torrents that are not private.
    trackers: RefCell<Vec<String>>,
    pub announces: Semaphore,
    pub dht: Dht,
    pub udp: Rc<Udp>,
    pub maker: Rc<Maker>,
    /// Its sockets for IPv4 and IPv6, while a torrent is open.
    utp: RefCell<[Option<Rc<Endpoint>>; 2]>,
    /// The same over TCP, if a port was set by hand, each with the task that takes connections.
    tcp: RefCell<[Option<Door>; 2]>,
    pub dials: Cell<Dials>,
    /// A torrent was opened: the clock has to run.
    opened: Notify,
}

pub struct State {
    pub limits: Limits,
    pub cache: Cache,
    pub torrents: BTreeMap<TorrentId, Torrent>,
    pub quota: Quota,
    /// Bytes that torrents forgotten since the start had received and given.
    pub past: (u64, u64),
    pub past_tally: Tally,
    /// Torrents removed lately, and the peers that gave something.
    left: VecDeque<(InfoHash, Vec<(SocketAddr, Way)>)>,
    last_torrent: TorrentId,
    ticks: u32,
}

pub struct Torrent {
    pub id: TorrentId,
    pub hash: InfoHash,
    /// What to call it while `info` is not known.
    pub name: String,
    /// `None` until peers have given it for a magnet link.
    pub info: Option<Rc<Info>>,
    /// What `info` was read from; empty without it.
    pub info_bytes: Rc<[u8]>,
    pub metadata: Metadata,
    /// `info` has become known, or never will.
    pub settled: Rc<Notify>,
    /// How the scheduler sees the peers connected, and their connections.
    pub peers: Peers,
    pub links: BTreeMap<PeerId, Link>,
    pub addresses: BTreeMap<SocketAddr, Address>,
    last_peer: PeerId,
    last_attempt: u64,
    /// Those that sent wrong bytes: nothing is taken from them again.
    banned: BTreeSet<Host>,
    /// Its own trackers as they were given.
    pub tiers: Vec<Vec<String>>,
    /// All that are asked.
    pub trackers: Vec<Tracker>,
    pub announces: Rc<[Semaphore; 2]>,
    /// The task that looks for peers in the DHT, while the torrent is open.
    search: Option<Task>,
    /// Bytes of blocks received since the start of the program.
    pub downloaded: u64,
    /// Bytes per second.
    pub rate: u64,
    /// Bytes of blocks given to peers since the start of the program, and when the rate was last
    /// measured.
    pub uploaded: u64,
    measured: u64,
    pub upload_rate: u64,
    pub tally: Tally,
    /// Peers are given nothing for now, as a reader waits for data: on a narrow line our requests
    /// would stand in one queue with what we give.
    pub paused: bool,
    pub open: bool,
    /// It looks for peers and has some. One that is stored whole needs none.
    pub joined: bool,
    /// Where it is stored or to be, and the task that does so while it is open.
    pub storage: Option<Rc<Storage>>,
    keeper: Option<Task>,
    used: Instant,
    schedule: Schedule,
    /// Seconds without wanted data, and whether that was logged since the torrent was opened.
    silent: u32,
    reported: bool,
    /// For the log: how many addresses each [`Source`] has named and the pieces that have come,
    /// since that was last logged.
    news: [u32; 4],
    whole: Vec<u32>,
    opened: Instant,
}

/// Why nothing comes though it is wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// No tracker has answered, and nobody else has named a peer.
    Trackers,
    /// Those asked know of no peers.
    Nobody,
    /// There are addresses, and none lets us in.
    Unreachable,
    /// Peers are connected, and none sends.
    Stalled,
}

pub struct Tracker {
    pub url: String,
    pub source: Source,
    /// It knows that we are here.
    pub told: bool,
    /// It has answered since the torrent was opened, if only to refuse.
    pub answered: bool,
    pub report: Report,
    /// While the torrent is open.
    task: Option<Task>,
}

pub struct Link {
    pub address: SocketAddr,
    /// By which the peer is known whatever port it comes from.
    peer_id: [u8; 20],
    pub transport: Rc<Transport>,
    /// Messages not sent yet.
    pub out: Vec<u8>,
    /// How much of `out` is ready for the socket.
    sealed: usize,
    /// The id under which the peer takes messages about the info dictionary.
    pub metadata: u8,
    pub upload: Upload,
    /// The task of the peer has something to do: `out` holds what the socket did not take, blocks
    /// may be given, or the info dictionary has become known.
    pub wake: Rc<Notify>,
    /// For those who watch: since when it is connected, how it calls itself, whether it has
    /// called us, the bytes of blocks given to it and per second.
    pub since: Instant,
    pub client: Option<String>,
    pub incoming: bool,
    pub sent: u64,
    measured: u64,
    pub upload_rate: u64,
    /// When the peer last named others to us.
    pub told: Option<Instant>,
    /// When it last had us call one of them.
    pub pointed: Option<Instant>,
}

pub struct Address {
    /// The same for every connection, so that a peer found out later cannot have escaped by a new
    /// one.
    id: PeerId,
    source: Source,
    /// How it was reached the last time.
    pub way: Option<Way>,
    task: Option<Task>,
    /// Which attempt the task is.
    attempt: u64,
    /// Our call has got through, so the peer has heard of us by it.
    reached: bool,
    /// Attempts since the peer last let us in.
    failures: u32,
    /// It has sent something of use over the last connection.
    worked: bool,
    /// When the last attempt ended, and when the next is due.
    ended: Instant,
    next: Instant,
    /// It is ours: trackers tell everybody of everybody.
    own: bool,
    /// The peer has called us over TCP, from a port where nobody can call it.
    caller: bool,
}

impl Address {
    fn new(id: PeerId, source: Source, now: Instant) -> Address {
        Address {
            id,
            source,
            way: None,
            task: None,
            attempt: 0,
            reached: false,
            failures: 0,
            worked: false,
            ended: now,
            next: now,
            own: false,
            caller: false,
        }
    }

    fn is_due(&self, hurry: bool, now: Instant) -> bool {
        let soon = Duration::from_secs(1 << self.failures.clamp(1, HURRY));
        let due = self.next <= now || hurry && self.ended + soon <= now;
        due && self.task.is_none() && !self.own
    }

    /// The lower, the earlier it is to be tried.
    fn rank(&self, peer: &SocketAddr, ports: &Ports) -> (u32, bool, (bool, Source)) {
        (self.failures, !self.worked, ports.rank(peer, self.source))
    }
}

impl Shared {
    pub fn new(config: Config) -> Rc<Shared> {
        let mut peer_id = [0; 20];
        let (version, rest) = peer_id.split_at_mut(VERSION.len());
        version.copy_from_slice(&VERSION);
        for byte in rest {
            *byte = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ-."
                [random() as usize % 64];
        }
        let udp = Rc::<Udp>::default();
        let limits = config.limits;
        udp.ipv6.set(limits.ipv6);
        udp.choose(limits.port);
        let maker = Rc::<Maker>::default();
        maker.turn(limits.encryption_thread);
        let mut cache = Cache::new(limits.cache);
        (cache.ahead, cache.time) = (limits.ahead, limits.time);
        cache.allowance = Quota::new(limits.download);
        Rc::new(Shared {
            state: RefCell::new(State {
                limits,
                cache,
                torrents: BTreeMap::new(),
                quota: Quota::new(limits.upload),
                past: (0, 0),
                past_tally: Tally::default(),
                left: VecDeque::new(),
                last_torrent: 0,
                ticks: 0,
            }),
            scratch: RefCell::new(vec![0; peer::SCRATCH].into_boxed_slice()),
            peer_id,
            loopback: config.allow_loopback,
            trackers: RefCell::new(config.trackers),
            announces: Semaphore::new(MAX_ANNOUNCES),
            dht: Dht::over(Rc::clone(&udp)),
            udp,
            maker,
            utp: RefCell::default(),
            tcp: RefCell::default(),
            dials: Cell::default(),
            opened: Notify::new(),
        })
    }

    /// The uTP socket for a family of addresses.
    pub fn utp(&self, v6: bool) -> io::Result<Rc<Endpoint>> {
        let mut sockets = self.utp.borrow_mut();
        let socket = &mut sockets[usize::from(v6)];
        if let Some(socket) = socket {
            return Ok(Rc::clone(socket));
        }
        let endpoint = self.udp.open(v6)?;
        if let Ok(at) = endpoint.socket().local_addr() {
            crate::debug!("udp {at}: opened for peers");
        }
        *socket = Some(Rc::clone(&endpoint));
        Ok(endpoint)
    }

    /// Takes connections of peers.
    fn listen(self: &Rc<Shared>, utp: bool) {
        let by_hand = self.udp.chosen() != 0;
        for (v6, door) in [false, true].into_iter().zip(&mut *self.tcp.borrow_mut()) {
            if door.is_none()
                && let Some(listener) = self.udp.listen(v6)
            {
                *door = Some(Door::open(self, listener));
            }
        }
        if utp {
            self.listen_utp();
        }
        let port = self.udp.chosen();
        if by_hand && port == 0 {
            // Another program has a part of it, and peers would not know which.
            self.tcp.take();
        }
        if port != 0 {
            self.udp.tcp.set(Some(port));
        }
    }

    fn listen_utp(self: &Rc<Shared>) {
        for v6 in [false, true] {
            match self.utp(v6) {
                Ok(socket) if !socket.is_listening() => {
                    spawn_local(incoming::run(Rc::clone(self), socket.listen()));
                }
                Err(error) if error.kind() != ErrorKind::Unsupported => {
                    crate::warning!("udp: peers are not reached over uTP: {error}");
                }
                _ => {}
            }
        }
    }

    /// The port at which peers can connect to us, if any.
    pub fn port(&self) -> Option<u16> {
        if self.udp.tcp.get().is_none() {
            self.utp.borrow()[0].as_ref()?;
        }
        self.udp.port(false)
    }

    pub fn configure(self: &Rc<Shared>, limits: Limits) {
        let now = Instant::now();
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        let old = std::mem::replace(&mut state.limits, limits);
        (state.cache.ahead, state.cache.time) = (limits.ahead, limits.time);
        if limits.cache != old.cache {
            state.cache.resize(limits.cache);
            let mut large = Vec::new();
            for (&id, torrent) in state.torrents.iter().filter(|(_, torrent)| torrent.open) {
                if let Some(info) = &torrent.info
                    && let Err(error) = state.cache.fits(info)
                {
                    let hash = Short(&torrent.hash);
                    crate::warning!("torrent {hash}: {:?} is closed: {error}", torrent.name);
                    large.push(id);
                }
            }
            for id in large {
                self.close(state, id);
            }
        }
        if limits.upload != old.upload {
            state.limit_upload(limits.upload);
        }
        if limits.download != old.download {
            state.cache.allowance = Quota::new(limits.download);
        }
        self.maker.turn(limits.encryption_thread);
        self.udp.ipv6.set(limits.ipv6);
        let v6 = self.udp.v6();
        let moved = limits.port != old.port;
        if moved {
            self.udp.choose(limits.port);
            self.close_tcp();
        } else if !v6 {
            self.tcp.borrow_mut()[1] = None;
        }
        for (at, socket) in self.utp.borrow_mut().iter_mut().enumerate() {
            if (moved || !limits.utp || at == 1 && !v6)
                && let Some(socket) = socket.take()
            {
                // The DHT may go on using it.
                socket.stop_listening();
            }
        }
        if state.torrents.values().any(|torrent| torrent.joined) {
            self.listen(limits.utp);
        }
        if moved || limits.utp && !old.utp {
            // Trackers know no port of ours, or that of a socket closed since.
            self.udp.changed.notify_waiters();
        }
        for torrent in state.torrents.values_mut() {
            if limits.own_trackers != old.own_trackers {
                torrent.retrack(self, &state.cache, limits.own_trackers);
            }
            if !v6 {
                let why = "IPv6 is off";
                torrent.forget(&mut state.cache, now, SocketAddr::is_ipv6, why);
            }
            if !torrent.joined {
                continue;
            }
            if limits.download.unwrap_or(u64::MAX) < old.download.unwrap_or(u64::MAX) {
                // What was asked for before would still come at full speed.
                torrent.swarm(&mut state.cache, now).cancel(true);
            }
            if !limits.utp {
                torrent.leave_utp(&mut state.cache, now);
            } else if moved {
                torrent.move_utp(&mut state.cache, now);
            }
            if moved || limits.utp && !old.utp {
                // The DHT was not told of us either: the new search does that at once.
                torrent.search = None;
            }
            torrent.leave_unlike(limits.encryption, &mut state.cache, now);
            torrent.shed(limits.connections, &mut state.cache, now);
            if limits.dht {
                self.search(torrent);
            } else {
                torrent.search = None;
            }
            torrent.send();
        }
        state.plan(now);
    }

    /// Looks for the peers of an open torrent in the DHT.
    fn search(self: &Rc<Shared>, torrent: &mut Torrent) {
        // Test stands have no part in the DHT.
        if !self.loopback && !torrent.is_private() && torrent.search.is_none() {
            let task = announce::search(Rc::clone(self), torrent.id, torrent.hash);
            torrent.search = Some(Task::spawn(task));
        }
    }

    pub fn set_trackers(self: &Rc<Shared>, trackers: Vec<String>) {
        self.trackers.replace(trackers.clone());
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        for torrent in state.torrents.values_mut() {
            if torrent.is_private() {
                continue;
            }
            let announce = torrent.announce(self, &state.cache);
            let gone = |tracker: &mut Tracker| {
                tracker.source == Source::Retracker && !trackers.contains(&tracker.url)
            };
            for mut tracker in torrent.trackers.extract_if(.., gone) {
                tracker.stop(self, announce);
            }
            for url in &trackers {
                if torrent.trackers.iter().any(|tracker| tracker.url == *url) {
                    continue;
                }
                torrent.trackers.push(Tracker::new(url, Source::Retracker));
            }
            torrent.retrack(self, &state.cache, state.limits.own_trackers);
        }
    }

    /// Runs the clock while a torrent is open.
    pub async fn run(self: Rc<Shared>) {
        let metrics = Handle::current().metrics();
        let look = || (Instant::now(), metrics.worker_total_busy_duration(0));
        let alone = available_parallelism().is_ok_and(|threads| threads.get() == 1);
        loop {
            let mut last = look();
            while self
                .state
                .borrow()
                .torrents
                .values()
                .any(|torrent| torrent.open)
            {
                tokio::time::sleep(TICK).await;
                self.tick(Instant::now());
                let now = look();
                let (passed, busy) = (now.0 - last.0, now.1 - last.1);
                last = now;
                let hasher = &mut self.state.borrow_mut().cache.hasher;
                // Without the hashes it has less to do: that does not turn the thread off.
                let much = if hasher.is_on() {
                    passed / 4
                } else {
                    passed * 3 / 4
                };
                hasher.turn(busy > much && !alone);
            }
            self.state.borrow_mut().cache.hasher.turn(false);
            self.opened.notified().await;
        }
    }

    /// Acts on the hashes made by another thread.
    pub async fn judge(self: Rc<Shared>) {
        let news = Arc::clone(&self.state.borrow().cache.hasher.news);
        loop {
            news.notified().await;
            let mut state = self.state.borrow_mut();
            while let Some((id, filled)) = state.cache.judged() {
                state.judged(id, filled, Instant::now());
                if let Some(torrent) = state.torrents.get_mut(&id) {
                    torrent.send();
                }
            }
        }
    }

    pub fn tick(self: &Rc<Shared>, now: Instant) {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        state.ticks = state.ticks.wrapping_add(1);
        if state.cache.crowded() {
            state.plan(now);
        }
        state.refill();
        let mut unused = Vec::new();
        let ids = state.by_need();
        // Where nothing comes at all others lose nothing by asking.
        state.cache.rush = ids.first().is_some_and(|id| {
            state.torrents.get(id).is_some_and(|first| first.rate > 0) && state.cache.hungry(*id)
        });
        for id in ids {
            let Some(torrent) = state.torrents.get_mut(&id) else {
                continue;
            };
            if torrent.is_downloading() || state.cache.readers(id).next().is_some() {
                torrent.used = now;
            } else if now.saturating_duration_since(torrent.used) > state.limits.idle {
                let (hash, idle) = (Short(&torrent.hash), Took(state.limits.idle));
                crate::debug!("torrent {hash}: nobody has read it for {idle}");
                unused.push(id);
                continue;
            }
            let silent = torrent.swarm(&mut state.cache, now).tick();
            let useless = torrent.useless(state.limits.connections, now);
            for peer in silent {
                torrent.disconnect(peer, &mut state.cache, now, "it was silent for long");
            }
            for peer in useless {
                torrent.disconnect(peer, &mut state.cache, now, "it choked us for long");
            }
            if state.ticks.is_multiple_of(SECOND) {
                let rates = torrent
                    .peers
                    .values_mut()
                    .map(|peer| u64::from(peer.measure()));
                torrent.rate = rates.sum();
                let given =
                    torrent.uploaded - std::mem::replace(&mut torrent.measured, torrent.uploaded);
                torrent.upload_rate = (torrent.upload_rate + given) / 2;
                for link in torrent.links.values_mut() {
                    let given = link.sent - std::mem::replace(&mut link.measured, link.sent);
                    link.upload_rate = (link.upload_rate + given) / 2;
                }
                let pieces = torrent.info.as_ref().map(|info| info.pieces.len());
                let lonely =
                    torrent.peers.is_empty() && Some(state.cache.whole(id).count()) != pieces;
                let wanted = torrent.info.is_none() || lonely || state.cache.hungry(id);
                torrent.watch(wanted);
                let term = state.ticks.is_multiple_of(TERM);
                let moves = torrent.rate + torrent.upload_rate > 0;
                let waits = torrent.info.is_none() || state.cache.hungry(id);
                if is_on(Level::Debug) && (moves || waits || wanted && term) {
                    torrent.tell(&mut state.cache, now, term);
                }
            }
            if state.ticks.is_multiple_of(TERM) && state.quota.is_open() {
                torrent.review();
            }
            torrent.metadata.tick(now);
            torrent.send();
            // Nobody was asked for what is needed, and nobody can be.
            let hurry = match torrent.info {
                Some(_) => torrent.peers.values().all(|peer| peer.choked) && state.cache.lacks(id),
                None => !torrent.metadata.is_coming(),
            };
            if torrent.joined {
                let most = state.limits.connections;
                self.connect(torrent, most, hurry, now);
            }
        }
        if state.ticks.is_multiple_of(SECOND) {
            state.cache.measure();
        }
        for id in unused {
            self.close(state, id);
        }
        // A torrent may have got its turn to be stored, or the room that another has left.
        if state.ticks.is_multiple_of(SECOND) && state.cache.stores() {
            state.plan(now);
        }
    }

    /// Opens a torrent, or keeps it open.
    pub fn open(self: &Rc<Shared>, state: &mut State, id: TorrentId, now: Instant) {
        let Some(torrent) = state.torrents.get_mut(&id) else {
            return;
        };
        torrent.used = now;
        if std::mem::replace(&mut torrent.open, true) {
            return;
        }
        torrent.opened = now;
        crate::info!(
            "torrent {}: opened {:?}",
            Short(&torrent.hash),
            torrent.name
        );
        if let Some(info) = &torrent.info {
            state.cache.insert(id, Rc::clone(info));
        }
        self.keep(torrent);
        if !torrent.storage.as_ref().is_some_and(|it| it.is_whole()) {
            self.join_swarm(state, id);
        }
        self.opened.notify_one();
        self.close_idle(state, id);
    }

    /// Goes on storing a torrent that is open and has a place for it, or looks again at what is
    /// stored.
    fn keep(self: &Rc<Shared>, torrent: &mut Torrent) {
        torrent.keeper = None;
        if let (Some(info), Some(storage)) = (&torrent.info, &torrent.storage) {
            let (info, storage) = (Rc::clone(info), Rc::clone(storage));
            let task = keeper::run(Rc::clone(self), torrent.id, torrent.hash, info, storage);
            torrent.keeper = Some(Task::spawn(task));
        }
    }

    /// Has a torrent stored from now on. One that is stays as it is.
    pub fn store(self: &Rc<Shared>, state: &mut State, id: TorrentId, storage: Rc<Storage>) {
        let Some(torrent) = state.torrents.get_mut(&id) else {
            return;
        };
        if torrent.storage.is_none() {
            let is_whole = storage.is_whole();
            torrent.storage = Some(storage);
            if torrent.open {
                self.keep(torrent);
            }
            if is_whole {
                self.leave_swarm(state, id);
            }
        }
    }

    /// What is stored at this place in the torrent is not what it was: until that was looked at
    /// peers are asked.
    pub fn doubt(self: &Rc<Shared>, state: &mut State, id: TorrentId, at: u64) {
        let Some(torrent) = state.torrents.get_mut(&id) else {
            return;
        };
        if let Some(storage) = &torrent.storage {
            state.cache.set_readable(id, storage.doubt(at), false);
            self.keep(torrent);
        }
    }

    /// Looks for the peers of an open torrent.
    pub fn join_swarm(self: &Rc<Shared>, state: &mut State, id: TorrentId) {
        let now = Instant::now();
        let Some(torrent) = state.torrents.get_mut(&id) else {
            return;
        };
        if !torrent.open || std::mem::replace(&mut torrent.joined, true) {
            return;
        }
        self.listen(state.limits.utp);
        torrent.retrack(self, &state.cache, state.limits.own_trackers);
        if state.limits.dht {
            self.search(torrent);
        }
        let most = state.limits.connections;
        self.connect(torrent, most, false, now);
    }

    /// Closes the torrents that were of no use to anyone for longest if too many are open, but not
    /// `latest`.
    fn close_idle(self: &Rc<Shared>, state: &mut State, latest: TorrentId) {
        let most = MAX_FILES / (2 * state.limits.connections).max(1);
        loop {
            let open = state.torrents.iter().filter(|(_, torrent)| torrent.open);
            if open.clone().count() <= most.clamp(1, MAX_OPEN) {
                return;
            }
            let idle =
                open.filter(|&(&id, _)| id != latest && state.cache.readers(id).next().is_none());
            let use_of = |torrent: &Torrent| (torrent.is_downloading(), torrent.used);
            let Some((&oldest, _)) = idle.min_by_key(|(_, torrent)| use_of(torrent)) else {
                return;
            };
            let hash = Short(&state.torrents[&oldest].hash);
            crate::debug!("torrent {hash}: makes way for another, too many are open");
            self.close(state, oldest);
        }
    }

    /// Leaves the peers and frees the memory of a torrent. It can be opened again.
    pub fn close(self: &Rc<Shared>, state: &mut State, id: TorrentId) {
        let Some(torrent) = state.torrents.get_mut(&id) else {
            return;
        };
        if !std::mem::replace(&mut torrent.open, false) {
            return;
        }
        crate::info!(
            "torrent {}: closed {:?}, {} from peers and {} to them",
            Short(&torrent.hash),
            torrent.name,
            Size(torrent.downloaded),
            Size(torrent.uploaded)
        );
        if is_on(Level::Debug) {
            torrent.tell(&mut state.cache, Instant::now(), false);
        }
        torrent.keeper = None;
        if let Some(storage) = &torrent.storage {
            storage.rest();
        }
        torrent.tally.repeats += u64::from(std::mem::take(&mut torrent.schedule.repeats));
        torrent.tally.evicted += u64::from(state.cache.evicted(id));
        state.cache.remove(id);
        self.leave_swarm(state, id);
    }

    /// Leaves the peers of a torrent.
    pub fn leave_swarm(self: &Rc<Shared>, state: &mut State, id: TorrentId) {
        let Some(torrent) = state.torrents.get_mut(&id) else {
            return;
        };
        if !std::mem::replace(&mut torrent.joined, false) {
            return;
        }
        for &peer in torrent.links.keys() {
            torrent.tell_end(peer, &"the torrent needs no peers");
        }
        torrent.links.clear();
        torrent.peers.clear();
        (torrent.rate, torrent.upload_rate) = (0, 0);
        (torrent.silent, torrent.reported) = (0, false);
        torrent.metadata = Metadata::new(torrent.hash);
        torrent.search = None;
        for address in torrent.addresses.values_mut() {
            address.task = None;
            // The task ends later, and is not to say then when the next call is due.
            address.attempt = 0;
            address.failures = 0;
            address.next = Instant::now();
        }
        torrent.addresses.retain(|_, address| !address.caller);
        let announce = torrent.announce(self, &state.cache);
        for tracker in &mut torrent.trackers {
            tracker.stop(self, announce);
        }
        if !state.torrents.values().any(|torrent| torrent.joined) {
            crate::debug!("udp: closed for peers");
            self.utp.take();
            self.close_tcp();
        }
    }

    fn close_tcp(&self) {
        self.tcp.take();
        self.udp.tcp.take();
    }

    /// Forgets a torrent. Says whether there was one.
    pub fn remove(self: &Rc<Shared>, state: &mut State, id: TorrentId) -> bool {
        self.close(state, id);
        let Some(torrent) = state.torrents.remove(&id) else {
            return false;
        };
        state.past.0 += torrent.downloaded;
        state.past.1 += torrent.uploaded;
        state.past_tally.add(torrent.tally);
        torrent.settled.notify_waiters();
        // Of a magnet link without its files it is not known yet whether it is private.
        if torrent.info.as_ref().is_some_and(|info| !info.private) {
            let good = torrent.addresses.iter().filter(|(_, it)| it.worked);
            let good = good.filter_map(|(&peer, it)| Some((peer, it.way?)));
            let good: Vec<_> = good.take(state.limits.connections).collect();
            state.left.truncate(MAX_LEFT - 1);
            state.left.push_front((torrent.hash, good));
        }
        true
    }

    /// Peers have given the info dictionary of a magnet link, checked against its hash. The
    /// connections stay as they are and go on to the blocks.
    pub fn learn(self: &Rc<Shared>, state: &mut State, id: TorrentId, bytes: Vec<u8>) {
        let info = Info::parse(&bytes);
        let Some(torrent) = state.torrents.get_mut(&id) else {
            return;
        };
        let info = match info {
            Ok(info) => Rc::new(info),
            Err(error) => {
                let hash = Short(&torrent.hash);
                crate::warning!("torrent {hash}: {:?} cannot be used: {error}", torrent.name);
                self.remove(state, id);
                return;
            }
        };
        let fits = state.cache.fits(&info);
        state.cache.insert(id, Rc::clone(&info));
        torrent.name.clone_from(&info.name);
        torrent.info = Some(info);
        torrent.info_bytes = bytes.into();
        torrent.metadata = Metadata::new(torrent.hash);
        torrent.settled.notify_waiters();
        if let Some(info) = &torrent.info {
            crate::debug!(
                "torrent {}: its files are known after {}: {:?}, {}, files: {}, pieces of {}",
                Short(&torrent.hash),
                Took(torrent.opened.elapsed()),
                info.name,
                Size(info.length),
                info.files.len(),
                Size(info.piece_length.into())
            );
        }
        // Its files are known all the same, and with a larger cache it can be opened.
        if let Err(error) = fits {
            let hash = Short(&torrent.hash);
            crate::warning!("torrent {hash}: {:?} is closed: {error}", torrent.name);
            self.close(state, id);
            return;
        }
        self.keep(torrent);
        if torrent.is_private() {
            torrent.search = None;
            let announce = torrent.announce(self, &state.cache);
            let strangers = |tracker: &mut Tracker| tracker.source == Source::Retracker;
            for mut tracker in torrent.trackers.extract_if(.., strangers) {
                tracker.stop(self, announce);
            }
        }
        // Now it is known whether it is private.
        torrent.retrack(self, &state.cache, state.limits.own_trackers);
        for link in torrent.links.values() {
            link.wake.notify_one();
        }
    }

    /// Adds addresses of peers and connects to them as far as there is room.
    pub fn found(
        self: &Rc<Shared>,
        id: TorrentId,
        peers: &[SocketAddr],
        source: Source,
        private: bool,
    ) {
        let now = Instant::now();
        let peers: Vec<_> = peers.iter().copied().map(plain).collect();
        let rules = Rules {
            private,
            loopback: self.loopback,
            v4_only: peers.iter().any(SocketAddr::is_ipv6) && !self.udp.v6(),
        };
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        let Some(torrent) = state.torrents.get_mut(&id) else {
            return;
        };
        let ports = Ports::of(torrent.addresses.keys().chain(&peers));
        for peer in peers {
            if peer.port() == 0 || !rules.allow(peer.ip()) {
                continue;
            }
            if let Some(known) = torrent.addresses.get_mut(&peer) {
                known.source = known.source.min(source);
            } else if torrent.has_room_for(&peer, source, &ports) {
                torrent.remember(peer, source, now);
                torrent.news[source as usize] += 1;
            }
        }
        if torrent.joined {
            let most = state.limits.connections;
            self.connect(torrent, most, false, now);
        }
    }

    /// Connects to more peers, those that failed least first. In a `hurry` those that failed are
    /// not left alone for long.
    fn connect(self: &Rc<Shared>, torrent: &mut Torrent, most: usize, hurry: bool, now: Instant) {
        if torrent.has_enough() {
            return;
        }
        let limit = match torrent.peers.len() < FEW.min(most / 2) {
            true => 2 * most,
            false => most,
        };
        let room = limit.saturating_sub(torrent.busy());
        if room == 0 {
            return;
        }
        let mut addresses = torrent.addresses.values();
        if !addresses.any(|address| address.is_due(hurry, now)) {
            return;
        }
        let ports = Ports::of(torrent.addresses.keys());
        // Those that are here by a call of their own would only hang up.
        let callers = torrent.addresses.iter().filter(|(_, it)| it.caller);
        let callers: BTreeSet<_> = callers.map(|(peer, _)| Host::of(peer)).collect();
        let idle = torrent.addresses.iter();
        let idle = idle.filter(|(peer, address)| {
            address.is_due(hurry, now) && !callers.contains(&Host::of(peer))
        });
        let mut idle: Vec<_> = idle
            .map(|(&peer, address)| (address.rank(&peer, &ports), peer, address.way))
            .collect();
        idle.sort_by_key(|&(rank, ..)| rank);
        for (_, peer, way) in idle.into_iter().take(room) {
            self.start(torrent, peer, |member| peer::run(member, way));
        }
    }

    /// Calls a peer that is about to call us: only so do both get through their routers.
    pub fn call(self: &Rc<Shared>, id: TorrentId, peer: SocketAddr) {
        let peer = plain(peer);
        self.found(id, &[peer], Source::Pex, false);
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        let Some(torrent) = state.torrents.get_mut(&id).filter(|torrent| torrent.joined) else {
            return;
        };
        let full = torrent.links.len() >= state.limits.connections;
        let Some(address) = torrent.addresses.get_mut(&peer) else {
            return;
        };
        if full || address.task.is_some() || address.own {
            return;
        }
        let way = Some(Way {
            utp: true,
            encrypted: true,
        });
        self.start(torrent, peer, |member| peer::run(member, way));
    }

    /// Whether addresses may have to wait for others that are being called.
    pub fn is_crowded(&self, hash: &InfoHash) -> bool {
        let state = self.state.borrow();
        let mut torrents = state.torrents.values();
        let torrent = torrents.find(|torrent| torrent.hash == *hash);
        torrent.is_some_and(|torrent| torrent.addresses.len() > state.limits.connections)
    }

    /// A call of ours to a peer has got through.
    pub fn reached(&self, hash: &InfoHash, peer: SocketAddr) {
        let mut state = self.state.borrow_mut();
        let mut torrents = state.torrents.values_mut();
        let torrent = torrents.find(|torrent| torrent.hash == *hash);
        if let Some(address) = torrent.and_then(|torrent| torrent.addresses.get_mut(&peer)) {
            address.reached = true;
        }
    }

    /// We have called ourselves at this address.
    pub fn met_ourselves(&self, hash: &InfoHash, peer: SocketAddr) {
        let mut state = self.state.borrow_mut();
        let mut torrents = state.torrents.values_mut();
        let torrent = torrents.find(|torrent| torrent.hash == *hash);
        if let Some(address) = torrent.and_then(|torrent| torrent.addresses.get_mut(&peer)) {
            address.own = true;
        }
    }

    /// Whether to refuse an incoming connection: the peer is connected already, or our own call
    /// to it wins. When calls cross, both sides have to keep the same one.
    pub fn keeps_own(&self, id: TorrentId, peer: SocketAddr, theirs: &[u8; 20], utp: bool) -> bool {
        let state = self.state.borrow();
        let Some(torrent) = state.torrents.get(&id) else {
            return false;
        };
        let wins = |port: u16| {
            if theirs.starts_with(CLIENT) {
                return self.peer_id > *theirs;
            }
            // The rule of libtorrent, but routers may change the ports that one side sees.
            let ours = self.udp.port(peer.is_ipv6());
            ours.is_some_and(|ours| ours < port)
        };
        if !utp {
            // Its port tells nothing: any call of ours to its host may be the one that crosses.
            let host = Host::of(&peer);
            let calls = torrent.addresses.iter().filter(|(at, address)| {
                let is_call = address.task.is_some() && address.reached && !address.caller;
                is_call && !torrent.links.contains_key(&address.id) && Host::of(at) == host
            });
            return torrent.links.values().any(|link| link.peer_id == *theirs)
                || calls.map(|(at, _)| at.port()).any(wins);
        }
        let Some(address) = torrent.addresses.get(&peer) else {
            return false;
        };
        // If we answered, the peer might drop the connection we have in favour of the new one.
        if torrent.links.contains_key(&address.id) {
            return true;
        }
        if address.task.is_none() || !address.reached {
            return false;
        }
        wins(peer.port())
    }

    /// Takes in a peer that has connected to us.
    pub fn admit(self: &Rc<Shared>, id: TorrentId, peer: SocketAddr, met: Met, now: Instant) {
        let rules = Rules {
            private: false,
            loopback: self.loopback,
            v4_only: peer.is_ipv6() && !self.udp.v6(),
        };
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        let Some(torrent) = state.torrents.get_mut(&id).filter(|torrent| torrent.joined) else {
            return;
        };
        // It has shown that it is alive, so it does not wait for those that are being called.
        if !rules.allow(peer.ip()) || torrent.links.len() >= state.limits.connections {
            return;
        }
        if !torrent.addresses.contains_key(&peer) {
            let ports = Ports::of(torrent.addresses.keys());
            if !torrent.has_room_for(&peer, Source::Pex, &ports) {
                return;
            }
            torrent.remember(peer, Source::Pex, now);
            if let Some(address) = torrent.addresses.get_mut(&peer) {
                address.caller = !met.way.utp;
            }
        }
        let Some(address) = torrent.addresses.get_mut(&peer) else {
            return;
        };
        if torrent.links.contains_key(&address.id) {
            return;
        }
        self.start(torrent, peer, |member| peer::welcome(member, met));
    }

    /// Has a task deal with an address from now on.
    fn start<T: Future<Output = ()> + 'static>(
        self: &Rc<Shared>,
        torrent: &mut Torrent,
        peer: SocketAddr,
        task: impl FnOnce(Member) -> T,
    ) {
        if let Some(address) = torrent.addresses.get_mut(&peer) {
            torrent.last_attempt += 1;
            (address.attempt, address.reached) = (torrent.last_attempt, false);
            let member = Member {
                shared: Rc::clone(self),
                torrent: torrent.id,
                address: peer,
                attempt: address.attempt,
                peer: None,
                ended: None,
            };
            address.task = Some(Task::spawn(task(member)));
        }
    }
}

impl State {
    /// Adds a torrent by its info dictionary, if that is known.
    pub fn add(
        &mut self,
        shared: &Shared,
        hash: InfoHash,
        name: String,
        info: Option<(Info, &[u8])>,
        tiers: Vec<Vec<String>>,
    ) -> TorrentId {
        self.last_torrent += 1;
        let private = info.as_ref().is_some_and(|(info, _)| info.private);
        let mut own: Vec<_> = tiers.iter().flatten().cloned().collect();
        own.sort_unstable();
        own.dedup();
        let others = shared.trackers.borrow();
        let others = others.iter();
        let others = others.filter(|url| !private && !own.contains(url));
        let others = others.map(|url| Tracker::new(url, Source::Retracker));
        let trackers = own.iter().map(|url| Tracker::new(url, Source::Tracker));
        let trackers = trackers.chain(others).collect();
        let (info, info_bytes) = info.unzip();
        let mut torrent = Torrent {
            id: self.last_torrent,
            hash,
            name,
            info: info.map(Rc::new),
            info_bytes: info_bytes.unwrap_or_default().into(),
            metadata: Metadata::new(hash),
            settled: Rc::default(),
            peers: Peers::new(),
            links: BTreeMap::new(),
            addresses: BTreeMap::new(),
            last_peer: 0,
            last_attempt: 0,
            banned: BTreeSet::new(),
            trackers,
            tiers,
            announces: Rc::new([(); 2].map(|()| Semaphore::new(MAX_OWN_ANNOUNCES))),
            search: None,
            downloaded: 0,
            rate: 0,
            uploaded: 0,
            measured: 0,
            upload_rate: 0,
            tally: Tally::default(),
            paused: false,
            open: false,
            joined: false,
            storage: None,
            keeper: None,
            used: Instant::now(),
            schedule: Schedule::default(),
            silent: 0,
            reported: false,
            news: [0; 4],
            whole: Vec::new(),
            opened: Instant::now(),
        };
        if let Some(at) = self.left.iter().position(|(left, _)| *left == hash) {
            let (_, peers) = self.left.remove(at).unwrap_or_default();
            for (peer, way) in peers {
                if peer.is_ipv6() && !shared.udp.v6() {
                    continue;
                }
                torrent.remember(peer, Source::Pex, Instant::now());
                if let Some(address) = torrent.addresses.get_mut(&peer) {
                    address.worked = true;
                    address.way = Some(way).filter(|way| !way.utp || self.limits.utp);
                }
            }
        }
        self.torrents.insert(self.last_torrent, torrent);
        self.last_torrent
    }

    pub fn find(&self, hash: &InfoHash) -> Option<TorrentId> {
        let mut torrents = self.torrents.iter();
        torrents
            .find(|(_, torrent)| torrent.hash == *hash)
            .map(|(&id, _)| id)
    }

    /// Looks at the windows again: a reader has come, gone or moved.
    pub fn plan(&mut self, now: Instant) {
        let shift = self.cache.plan(now);
        for (id, piece) in std::mem::take(&mut self.cache.lost) {
            let torrent = self.torrents.get_mut(&id);
            if let Some(torrent) = torrent.filter(|_| self.quota.is_open()) {
                torrent.lost(piece);
            }
        }
        self.shifted(shift, now);
    }

    /// Acts on what came of a block, or of a piece that was to be checked.
    pub fn judged(&mut self, id: TorrentId, filled: Filled, now: Instant) {
        let Some(torrent) = self.torrents.get_mut(&id) else {
            return;
        };
        let hash = Short(&torrent.hash);
        let liars = match filled {
            Filled::Stale | Filled::Stored => return,
            Filled::Verified(piece, liars) => {
                torrent.tally.verified += 1;
                if is_on(Level::Debug) {
                    torrent.whole.push(piece);
                }
                if self.quota.is_open() {
                    torrent.has(piece);
                }
                liars
            }
            Filled::Corrupt(piece, senders) => {
                torrent.tally.corrupt += 1;
                let links = senders.iter().filter_map(|peer| torrent.links.get(peer));
                crate::debug!(
                    "piece {hash} {piece}: is wrong and fetched again, sent by {:?}",
                    links.map(|link| link.address).collect::<Vec<_>>()
                );
                torrent.swarm(&mut self.cache, now).fill_all();
                if senders.len() == 1 {
                    senders
                } else {
                    Vec::new()
                }
            }
        };
        for &liar in &liars {
            torrent.ban(liar, &mut self.cache, now);
        }
        // What is checked can be stored, and makes room for more.
        if !liars.is_empty() || self.cache.has_goal(id) {
            self.plan(now);
        }
    }

    pub fn shifted(&mut self, shift: Shift, now: Instant) {
        if shift == Shift::default() {
            return;
        }
        for id in self.by_need() {
            let Some(torrent) = self.torrents.get_mut(&id) else {
                continue;
            };
            torrent.swarm(&mut self.cache, now).shift(shift);
            torrent.send();
        }
    }

    /// The open torrents, first those whose readers wait: what may be asked for is theirs before
    /// others fetch ahead.
    fn by_need(&self) -> Vec<TorrentId> {
        let open = self.torrents.iter().filter(|(_, torrent)| torrent.open);
        let mut ids: Vec<_> = open.map(|(&id, _)| id).collect();
        ids.sort_by_cached_key(|&id| !self.cache.hungry(id));
        ids
    }

    /// Adds a connected peer.
    pub fn join(
        &mut self,
        id: TorrentId,
        address: SocketAddr,
        peer_id: [u8; 20],
        way: Way,
        link: Rc<Transport>,
        incoming: bool,
    ) -> Option<PeerId> {
        let torrent = self.torrents.get_mut(&id)?;
        // The same peer under the port it calls from, and under the one it is called at.
        let callers = torrent.addresses.values().filter(|it| it.caller);
        let mut callers = callers.filter_map(|it| torrent.links.get(&it.id));
        if callers.any(|link| link.peer_id == peer_id) {
            return None;
        }
        // The limits may have changed while it was called.
        if !torrent.joined
            || torrent.peers.len() >= self.limits.connections
            || way.utp && !self.limits.utp
            || self.limits.encryption.forbids(link.cipher.is_some())
        {
            return None;
        }
        let entry = torrent.addresses.get_mut(&address)?;
        (entry.failures, entry.worked, entry.way) = (0, false, Some(way));
        let peer = entry.id;
        torrent.peers.insert(peer, Default::default());
        let link = Link {
            address,
            peer_id,
            transport: link,
            out: Vec::new(),
            sealed: 0,
            metadata: 0,
            upload: Upload::default(),
            since: Instant::now(),
            client: None,
            incoming,
            sent: 0,
            measured: 0,
            upload_rate: 0,
            told: None,
            pointed: None,
            wake: Rc::default(),
        };
        torrent.links.insert(peer, link);
        Some(peer)
    }

    /// The connection to an address is over, or was never made.
    pub fn leave(
        &mut self,
        id: TorrentId,
        address: SocketAddr,
        attempt: u64,
        peer: Option<PeerId>,
        now: Instant,
    ) {
        let Some(torrent) = self.torrents.get_mut(&id) else {
            return;
        };
        let entry = torrent.addresses.get_mut(&address);
        // A task that was told to stop may leave when the address has another already.
        let Some(entry) = entry.filter(|entry| entry.attempt == attempt) else {
            return;
        };
        entry.task = None;
        entry.ended = now;
        entry.next = now
            + match peer {
                Some(_) if entry.worked => Duration::from_secs(1),
                Some(_) => REST,
                None => Duration::from_secs(BACKOFF << entry.failures.min(DOUBLINGS)),
            };
        if peer.is_none() {
            entry.failures += 1;
            (entry.way, entry.worked) = (None, false);
        }
        let caller = entry.caller;
        if let Some(peer) = peer.filter(|peer| torrent.links.remove(peer).is_some()) {
            torrent.metadata.leave(peer, now);
            torrent.swarm(&mut self.cache, now).leave(peer);
        }
        if caller {
            torrent.addresses.remove(&address);
        }
    }
}

impl Tracker {
    fn new(url: &str, source: Source) -> Tracker {
        Tracker {
            url: url.to_owned(),
            source,
            told: false,
            answered: false,
            report: Report::default(),
            task: None,
        }
    }

    fn start(&mut self, shared: &Rc<Shared>, id: TorrentId) {
        let task = announce::run(Rc::clone(shared), id, self.url.clone(), self.source);
        self.task = Some(Task::spawn(task));
    }

    /// Says goodbye if it was greeted.
    fn stop(&mut self, shared: &Rc<Shared>, announce: Announce) {
        self.task = None;
        self.answered = false;
        self.report.next = None;
        if std::mem::take(&mut self.told) {
            spawn_local(announce::stop(
                Rc::clone(shared),
                announce,
                self.url.clone(),
            ));
        }
    }
}

impl Torrent {
    /// Starts and stops asking trackers, as it is now to be. Until the files of a magnet link are
    /// known it may be private, and then its own trackers are the only way to it.
    fn retrack(&mut self, shared: &Rc<Shared>, cache: &Cache, own: bool) {
        if !self.joined {
            return;
        }
        let public = self.info.as_ref().is_some_and(|info| !info.private);
        let listed = shared.trackers.borrow();
        let announce = self.announce(shared, cache);
        let id = self.id;
        for tracker in &mut self.trackers {
            let asked = own
                || !public
                || tracker.source != Source::Tracker
                || listed.contains(&tracker.url);
            match (asked, tracker.task.is_some()) {
                (true, false) => tracker.start(shared, id),
                (false, true) => tracker.stop(shared, announce),
                _ => {}
            }
        }
    }

    /// Counts the seconds without wanted data and logs once why there is none.
    fn watch(&mut self, wanted: bool) {
        self.silent = match self.joined && wanted && self.rate == 0 {
            true => self.silent.saturating_add(1),
            false => 0,
        };
        let Some(trouble) = self.trouble().filter(|_| !self.reported) else {
            return;
        };
        self.reported = true;
        let (all, answered) = self.answered();
        let (known, connected) = (self.addresses.len(), self.peers.len());
        let why = match trouble {
            Trouble::Trackers => "no tracker answers",
            Trouble::Nobody => "no peers are found",
            Trouble::Unreachable => "no peer lets us in",
            Trouble::Stalled => "the peers send nothing",
        };
        crate::warning!(
            "torrent {}: {:?} gets nothing: {why} ({answered} of {all} trackers answered, \
             {connected} of {known} peers connected)",
            Short(&self.hash),
            self.name
        );
    }

    /// Logs how it goes, and now and then `who` sends most.
    fn tell(&mut self, cache: &mut Cache, now: Instant, who: bool) {
        let hash = Short(&self.hash);
        let mut text = String::new();
        for (reader, piece, end, waiting) in cache.stands(self.id) {
            text += &format!("; reader {reader} is at piece {piece}, its window ends at {end}");
            if let Some(since) = waiting {
                let links = self.links.iter();
                let owe = links.filter(|(peer, _)| {
                    let peer = self.peers.get(peer);
                    peer.is_some_and(|peer| peer.owes_of(piece))
                });
                let owe: Vec<_> = owe.map(|(_, link)| link.address).collect();
                let long = Took(now.saturating_duration_since(since));
                text += &format!(", has waited {long} for {owe:?}");
            }
        }
        let [pex, dht, own, common] = std::mem::take(&mut self.news);
        let evicted = cache.evicted(self.id);
        let repeats = std::mem::take(&mut self.schedule.repeats);
        self.tally.evicted += u64::from(evicted);
        self.tally.repeats += u64::from(repeats);
        for (count, what) in [
            (evicted, "pieces that made room for others"),
            (repeats, "blocks asked of a second peer"),
            (pex, "new addresses from peers"),
            (dht, "new addresses from the DHT"),
            (own, "new addresses from its trackers"),
            (common, "new addresses from other trackers"),
        ] {
            if count > 0 {
                text += &format!("; {what}: {count}");
            }
        }
        crate::debug!(
            "torrent {hash}: {}/s from {} of {} peers, {}/s to them, {} blocks on the way, \
             {} of {} addresses called{text}",
            Size(self.rate),
            self.sending(),
            self.peers.len(),
            Size(self.upload_rate),
            self.peers.values().map(Peer::waiting).sum::<u32>(),
            self.busy().saturating_sub(self.links.len()),
            self.addresses.len(),
        );
        if !self.whole.is_empty() {
            self.whole.sort_unstable();
            let runs = self.whole.chunk_by(|a, b| a + 1 == *b);
            let runs = runs.map(|run| match run {
                [one] => one.to_string(),
                run => format!("{}-{}", run[0], run[run.len() - 1]),
            });
            let runs = runs.collect::<Vec<_>>().join(", ");
            crate::debug!("piece {hash} {runs}: here and right");
            self.whole.clear();
        }
        if who && self.rate > 0 {
            let rates = self.links.iter().filter_map(|(peer, link)| {
                let rate = self.peers.get(peer)?.rate;
                (rate > 0).then_some((rate, link.address))
            });
            let mut rates: Vec<_> = rates.collect();
            rates.sort_unstable_by(|a, b| b.cmp(a));
            let rates = rates.iter().take(BEST);
            let rates = rates.map(|(rate, peer)| format!("{peer} {}/s", Size((*rate).into())));
            let rates = rates.collect::<Vec<_>>().join(", ");
            crate::debug!("torrent {hash}: most comes from {rates}");
        }
    }

    /// Logs that a peer that is still known goes.
    pub fn tell_end(&self, peer: PeerId, why: &dyn fmt::Display) {
        if let Some((link, peer)) = self.links.get(&peer).zip(self.peers.get(&peer)) {
            let (hash, address, got) = (Short(&self.hash), link.address, Size(peer.got));
            crate::debug!("peer {hash} {address}: is gone after {got}: {why}");
        }
    }

    /// How many trackers are asked, and how many of them answered.
    fn answered(&self) -> (usize, usize) {
        let asked = self.trackers.iter().filter(|it| it.task.is_some());
        let answered = asked.clone().filter(|tracker| tracker.answered);
        (asked.count(), answered.count())
    }

    /// Why nothing comes, once that has lasted.
    pub fn trouble(&self) -> Option<Trouble> {
        (self.silent >= PATIENCE).then(|| match self.answered() {
            _ if !self.peers.is_empty() => Trouble::Stalled,
            _ if !self.addresses.is_empty() => Trouble::Unreachable,
            (1.., 0) => Trouble::Trackers,
            _ => Trouble::Nobody,
        })
    }

    /// Whether there is more of it to store.
    pub fn is_downloading(&self) -> bool {
        self.storage.as_ref().is_some_and(|it| !it.is_whole())
    }

    pub fn is_private(&self) -> bool {
        self.info.as_ref().is_some_and(|info| info.private)
    }

    pub fn swarm<'a>(&'a mut self, cache: &'a mut Cache, now: Instant) -> Swarm<'a> {
        Swarm {
            torrent: self.id,
            peers: &mut self.peers,
            cache,
            schedule: &mut self.schedule,
            now,
        }
    }

    fn remember(&mut self, peer: SocketAddr, source: Source, now: Instant) {
        self.last_peer = self.last_peer.wrapping_add(1);
        let address = Address::new(self.last_peer, source, now);
        self.addresses.insert(peer, address);
    }

    pub fn tracker(&mut self, url: &str) -> Option<&mut Tracker> {
        self.trackers.iter_mut().find(|tracker| tracker.url == url)
    }

    /// How many peers are connected or being connected to.
    pub fn busy(&self) -> usize {
        let addresses = self.addresses.values();
        addresses.filter(|address| address.task.is_some()).count()
    }

    /// How many peers let us have what they have.
    pub fn sending(&self) -> usize {
        self.peers.values().filter(|peer| !peer.choked).count()
    }

    /// Enough peers serve all readers.
    fn has_enough(&self) -> bool {
        !self.paused && self.sending() >= ENOUGH
    }

    /// The peer sent something of use: its address is worth coming back to.
    pub fn worked(&mut self, peer: PeerId) {
        let link = self.links.get(&peer).map(|link| link.address);
        if let Some(address) = link.and_then(|address| self.addresses.get_mut(&address)) {
            address.worked = true;
        }
    }

    /// Makes room for another address if there is one not more promising.
    fn has_room_for(&mut self, peer: &SocketAddr, source: Source, ports: &Ports) -> bool {
        let host = Host::of(peer);
        if self.banned.contains(&host) {
            return false;
        }
        let known = self.addresses.keys();
        let own = known.filter(|other| Host::of(other) == host).count();
        if own < MAX_PORTS && self.addresses.len() < MAX_ADDRESSES {
            return true;
        }
        let idle = self.addresses.iter().filter(|(other, address)| {
            address.task.is_none() && (own < MAX_PORTS || Host::of(other) == host)
        });
        let rank = |(peer, address): &(&SocketAddr, &Address)| address.rank(peer, ports);
        let worst = idle.max_by_key(rank).map(|worst| (rank(&worst), *worst.0));
        let new = (0, true, ports.rank(peer, source));
        let worst = worst.filter(|(rank, _)| *rank >= new);
        worst.is_some_and(|(_, worst)| self.addresses.remove(&worst).is_some())
    }

    /// The peers to leave because they have choked us for long and addresses not tried yet wait
    /// for their places, of which there are `most`. Not those that we give to.
    pub fn useless(&self, most: usize, now: Instant) -> Vec<PeerId> {
        if self.has_enough() {
            return Vec::new();
        }
        let choked = |(&id, peer): (&PeerId, &Peer)| (peer.choked_for(now), id);
        let mut useless: Vec<_> = self.peers.iter().map(choked).collect();
        // Nobody else would tell of peers that have come since.
        let mut tellers = self.links.iter().filter(|(_, link)| link.told.is_some());
        let last = tellers.next().filter(|_| tellers.next().is_none());
        let last = last.map(|(&id, _)| id);
        let given = |id| {
            let link = self.links.get(&id);
            link.is_some_and(|link| !link.upload.choked)
        };
        useless.retain(|&(time, id)| time >= CHOKED && Some(id) != last && !given(id));
        if useless.is_empty() {
            return Vec::new();
        }
        let addresses = self.addresses.values();
        let new = addresses.filter(|address| address.failures == 0 && address.is_due(false, now));
        let wanted = (self.busy() + new.count()).saturating_sub(most);
        useless.sort_unstable_by(|a, b| b.cmp(a));
        useless.into_iter().take(wanted).map(|(_, id)| id).collect()
    }

    /// Leaves a peer that sent wrong bytes, for good, and whoever else is at its host.
    pub fn ban(&mut self, peer: PeerId, cache: &mut Cache, now: Instant) {
        let mut addresses = self.addresses.iter();
        let liar = addresses.find(|(_, address)| address.id == peer);
        if let Some(host) = liar.map(|(address, _)| Host::of(address)) {
            self.banned.insert(host);
            let these = |address: &SocketAddr| Host::of(address) == host;
            self.forget(
                cache,
                now,
                these,
                "it sent wrong bytes, and nothing is taken from it again",
            );
        }
        cache.distrust(self.id, peer);
    }

    /// Leaves the peers at these addresses and calls them no more.
    fn forget(
        &mut self,
        cache: &mut Cache,
        now: Instant,
        these: impl Fn(&SocketAddr) -> bool,
        why: &str,
    ) {
        let these = |address: &SocketAddr, _: &mut Address| these(address);
        let gone: Vec<_> = self.addresses.extract_if(.., these).collect();
        for (_, address) in gone {
            self.disconnect(address.id, cache, now, why);
        }
    }

    /// Leaves the peers of least use until there are no more than `most`.
    fn shed(&mut self, most: usize, cache: &mut Cache, now: Instant) {
        let peers = self.peers.iter();
        let mut peers: Vec<_> = peers
            .map(|(&id, peer)| (!peer.choked, peer.rate, id))
            .collect();
        peers.sort_unstable();
        let excess = peers.len().saturating_sub(most);
        for (.., peer) in peers.into_iter().take(excess) {
            self.disconnect(peer, cache, now, "there are too many");
        }
    }

    /// Leaves the peers connected over uTP. They may be reached over TCP later.
    fn leave_utp(&mut self, cache: &mut Cache, now: Instant) {
        let mut peers = Vec::new();
        for address in self.addresses.values_mut() {
            if address.way.take_if(|way| way.utp).is_some() {
                peers.push(address.id);
            }
        }
        for peer in peers {
            self.disconnect(peer, cache, now, "uTP is off");
        }
    }

    /// Leaves the peers connected over uTP, for its sockets are to close, and calls them again at once.
    fn move_utp(&mut self, cache: &mut Cache, now: Instant) {
        let links = &self.links;
        let moves = |(&peer, address): (&SocketAddr, &Address)| {
            let is_called = !links.contains_key(&address.id);
            let utp = is_called || address.way.is_some_and(|way| way.utp);
            let utp = utp && address.task.is_some() && !address.caller;
            utp.then_some((peer, address.id))
        };
        let moved: Vec<_> = self.addresses.iter().filter_map(moves).collect();
        for (peer, id) in moved {
            let worked = self.addresses.get(&peer).is_some_and(|it| it.worked);
            self.disconnect(id, cache, now, "our port is another one");
            if let Some(address) = self.addresses.get_mut(&peer) {
                address.task = None;
                // The task ends later, and is not to say then when the next call is due.
                address.attempt = 0;
                (address.failures, address.worked) = (0, worked);
                address.next = now;
            }
        }
    }

    /// Leaves the peers that talk against the mode of encryption. Most can do otherwise.
    fn leave_unlike(&mut self, mode: Mode, cache: &mut Cache, now: Instant) {
        let mut unlike = Vec::new();
        for (&peer, link) in &self.links {
            if mode.forbids(link.transport.cipher.is_some()) {
                unlike.push(peer);
            }
        }
        for peer in unlike {
            self.disconnect(peer, cache, now, "of the encryption");
        }
    }

    /// Leaves a peer: it was no good, and others go before it from now on. Its task ends only when
    /// it waits next, and until then has no peer to act for.
    fn disconnect(&mut self, peer: PeerId, cache: &mut Cache, now: Instant, why: &str) {
        self.tell_end(peer, &why);
        if let Some(link) = self.links.remove(&peer) {
            if let Some(address) = self.addresses.get_mut(&link.address) {
                (address.failures, address.worked) = (1, false);
                if let Some(task) = &address.task {
                    task.0.abort();
                }
            }
            self.metadata.leave(peer, now);
            self.swarm(cache, now).leave(peer);
        }
    }

    /// Sends what the scheduler ordered. Without waiting: what does not fit is left to the task
    /// of the peer.
    pub fn send(&mut self) {
        for order in self.schedule.orders.drain(..) {
            let (peer, message) = match order {
                Order::Request(peer, block) => (peer, Message::Request(block)),
                Order::Cancel(peer, block) => (peer, Message::Cancel(block)),
            };
            if let Some(link) = self.links.get_mut(&peer) {
                message.encode(&mut link.out);
            }
        }
        for (peer, piece) in self.metadata.orders.drain(..) {
            if let Some(link) = self.links.get_mut(&peer) {
                link.send_metadata(MetadataMessage::Request(piece));
            }
        }
        for link in self.links.values_mut().filter(|link| !link.out.is_empty()) {
            if !link.flush() {
                link.wake.notify_one();
            }
        }
    }
}

impl Link {
    pub fn send_metadata(&mut self, message: MetadataMessage<'_>) {
        let mut payload = Vec::new();
        message.encode(&mut payload);
        let (id, payload) = (self.metadata, &payload);
        Message::Extended { id, payload }.encode(&mut self.out);
    }

    /// Whether everything was sent. An error is left to the reading side, which gets it too.
    pub fn flush(&mut self) -> bool {
        self.transport.seal(&mut self.out[self.sealed..]);
        self.sealed = self.out.len();
        while !self.out.is_empty() {
            match self.transport.try_write(&self.out) {
                Ok(count) => {
                    self.out.drain(..count);
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(_) => self.out.clear(),
            }
        }
        self.sealed = self.out.len();
        if self.out.is_empty() && self.out.capacity() > SPARE {
            self.out = Vec::new();
        }
        self.out.is_empty()
    }
}

/// A number nobody can guess: the keys of a new hash map are such.
pub fn random() -> u64 {
    use std::hash::{BuildHasher, RandomState};
    RandomState::new().hash_one(0)
}

#[cfg(test)]
pub mod tests {
    use tsr_wire::peer::Handshake;
    use tsr_wire::torrent::BLOCK;

    use super::*;
    use crate::cache::Goal;
    use crate::schedule::Pieces;
    use crate::transport::Stream;

    const PEERS: usize = 50;
    const IDLE: Duration = Duration::from_secs(30);

    const PIECE: u64 = 2 * BLOCK as u64;

    fn info() -> Info {
        Info {
            name: String::new(),
            length: 3 * PIECE,
            piece_length: PIECE as u32,
            pieces: vec![[0; 20]; 3].into(),
            files: Vec::new(),
            private: false,
        }
    }

    /// A torrent of three pieces, two blocks each.
    fn torrent() -> (Rc<Shared>, TorrentId) {
        let shared = Shared::new(Config {
            limits: Limits {
                cache: 1 << 20,
                ..Limits::default()
            },
            allow_loopback: true,
            trackers: Vec::new(),
        });
        let mut state = shared.state.borrow_mut();
        let id = state.add(
            &shared,
            [0; 20],
            String::new(),
            Some((info(), &[])),
            Vec::new(),
        );
        drop(state);
        (shared, id)
    }

    /// Connects a peer that has everything and gives it.
    pub fn seed(state: &mut State, id: TorrentId, peer: PeerId) {
        let torrent = state.torrents.get_mut(&id).unwrap();
        let mut seed = Peer::default();
        (seed.pieces, seed.choked) = (Pieces::all(3), false);
        torrent.peers.insert(peer, seed);
    }

    /// How many blocks it was asked for.
    fn asked(state: &State, id: TorrentId, peer: PeerId) -> usize {
        state.torrents[&id].peers[&peer].owes().count()
    }

    /// Has a torrent stored, of which these pieces already are.
    fn store(state: &mut State, id: TorrentId, saved: [bool; 3]) {
        let units = (0..3).map(|at| at * PIECE..(at + 1) * PIECE).collect();
        let goal = Goal::new(&info(), units, saved.to_vec(), saved.to_vec());
        state.cache.pursue(id, goal);
    }

    /// A torrent that is only stored and one that is read, with a peer of the same number each.
    pub fn rivals() -> (Rc<Shared>, [TorrentId; 2]) {
        let (shared, stored) = torrent();
        let mut state = shared.state.borrow_mut();
        let name = String::new();
        let read = state.add(&shared, [1; 20], name, Some((info(), &[])), Vec::new());
        for id in [stored, read] {
            shared.open(&mut state, id, Instant::now());
        }
        store(&mut state, stored, [false; 3]);
        state.cache.open(read, 0..3 * PIECE, 3 * PIECE);
        state.plan(Instant::now());
        for id in [stored, read] {
            seed(&mut state, id, id);
        }
        drop(state);
        (shared, [stored, read])
    }

    fn address(at: usize) -> SocketAddr {
        ([8, 8, (at >> 8) as u8, at as u8], 2).into()
    }

    #[test]
    fn numbers_of_the_version_take_one_character() {
        assert_eq!(["0", "9", "10", "35"].map(digit), *b"09AZ");
    }

    #[test]
    fn better_addresses_take_the_places_of_worse() {
        let (shared, id) = torrent();
        let found = |addresses: std::ops::Range<usize>, source| {
            let addresses: Vec<_> = addresses.map(address).collect();
            shared.found(id, &addresses, source, false);
        };
        found(0..20, Source::Dht);
        found(20..MAX_ADDRESSES, Source::Retracker);
        let now = Instant::now();
        for at in 0..10 {
            let mut state = shared.state.borrow_mut();
            state.leave(id, address(at), 0, None, now);
        }
        let known = |at| {
            let state = shared.state.borrow();
            state.torrents[&id].addresses.contains_key(&address(at))
        };
        // First go those that failed, whoever told of them, then those of the retrackers.
        found(1000..1010, Source::Pex);
        assert!((1000..1010).all(known) && !(0..10).any(known));
        assert!((10..MAX_ADDRESSES).all(known));
        found(2000..2600, Source::Dht);
        assert!((10..20).all(known) && !(20..MAX_ADDRESSES).any(known));
        let state = shared.state.borrow();
        assert_eq!(state.torrents[&id].addresses.len(), MAX_ADDRESSES);
    }

    #[tokio::test(flavor = "local")]
    async fn a_host_has_few_places_and_none_once_it_lied() {
        let (shared, id) = torrent();
        let port = |port| SocketAddr::from(([8, 8, 9, 9], port));
        let ports: Vec<_> = (1000..1600).map(port).collect();
        let honest: Vec<_> = (0..MAX_ADDRESSES).map(address).collect();
        shared.found(id, &ports, Source::Pex, false);
        shared.found(id, &honest, Source::Retracker, false);
        let mut state = shared.state.borrow_mut();
        let State {
            torrents, cache, ..
        } = &mut *state;
        let torrent = torrents.get_mut(&id).unwrap();
        let at_host = |torrent: &Torrent| {
            let known = torrent.addresses.iter();
            let same = known.filter(|(peer, _)| peer.ip() == port(1).ip());
            same.map(|(_, address)| address.id).collect::<Vec<_>>()
        };
        let liars = at_host(torrent);
        assert_eq!(liars.len(), MAX_PORTS);
        (torrent.open, torrent.joined) = (true, true);
        shared.connect(torrent, PEERS, false, Instant::now());
        let busy = torrent.busy();
        torrent.ban(liars[0], cache, Instant::now());
        assert_eq!(at_host(torrent), []);
        assert_eq!(torrent.busy(), busy - MAX_PORTS);
        torrent.open = false;
        drop(state);
        shared.found(id, &ports, Source::Pex, false);
        let state = shared.state.borrow();
        let torrent = &state.torrents[&id];
        assert_eq!(at_host(torrent), []);
        assert_eq!(torrent.addresses.len(), MAX_ADDRESSES - MAX_PORTS);
    }

    #[tokio::test(flavor = "local")]
    async fn torrents_nobody_reads_make_room() {
        let (shared, first) = torrent();
        let mut state = shared.state.borrow_mut();
        let mut ids = vec![first];
        for at in 1..MAX_OPEN as u8 + 3 {
            ids.push(state.add(&shared, [at; 20], String::new(), None, vec![]));
        }
        let mut now = Instant::now();
        for (at, &id) in ids.iter().enumerate() {
            now += Duration::from_secs(1);
            shared.open(&mut state, id, now);
            match at {
                0 => _ = state.cache.open(id, 0..1, 1),
                // Somebody asks about the second again and again.
                _ => shared.open(&mut state, ids[1], now),
            }
        }
        let open = |id: &&TorrentId| state.torrents[id].open;
        let left: Vec<_> = ids.iter().filter(open).copied().collect();
        assert_eq!(left, [&ids[..2], &ids[5..]].concat());
    }

    #[tokio::test(flavor = "local")]
    async fn a_torrent_nobody_wants_is_closed() {
        let (shared, id) = torrent();
        let now = Instant::now();
        let mut state = shared.state.borrow_mut();
        shared.open(&mut state, id, now);
        let reader = state.cache.open(id, 0..1, 1);
        drop(state);
        let is_open = || shared.state.borrow().torrents[&id].open;
        shared.tick(now + IDLE * 2);
        assert!(is_open(), "somebody reads it");
        shared.state.borrow_mut().cache.close(reader);
        shared.tick(now + IDLE * 3);
        assert!(is_open());
        shared.tick(now + IDLE * 3 + TICK);
        assert!(!is_open());
    }

    #[tokio::test(flavor = "local")]
    async fn a_torrent_opened_again_calls_its_peers_at_once() {
        let (shared, id) = torrent();
        shared.found(id, &[address(1)], Source::Dht, false);
        let mut state = shared.state.borrow_mut();
        shared.open(&mut state, id, Instant::now());
        let attempt = state.torrents[&id].addresses[&address(1)].attempt;
        shared.close(&mut state, id);
        state.leave(id, address(1), attempt, None, Instant::now());
        let address = &state.torrents[&id].addresses[&address(1)];
        assert!(address.is_due(false, Instant::now()));
    }

    #[tokio::test(flavor = "local")]
    async fn peers_that_gave_something_are_called_first_when_a_torrent_is_back() {
        for (private, removed) in [(false, false), (false, true), (true, true)] {
            let (shared, mut id) = torrent();
            let good = address(200);
            let way = Some(Way {
                utp: false,
                encrypted: true,
            });
            let others: Vec<_> = (0..200).map(address).collect();
            shared.found(id, &[good], Source::Retracker, false);
            shared.found(id, &others, Source::Pex, false);
            let mut state = shared.state.borrow_mut();
            let torrent = state.torrents.get_mut(&id).unwrap();
            torrent.info = Some(Rc::new(Info { private, ..info() }));
            let known = torrent.addresses.get_mut(&good).unwrap();
            (known.worked, known.way) = (true, way);
            shared.open(&mut state, id, Instant::now());
            shared.close(&mut state, id);
            if removed {
                assert!(shared.remove(&mut state, id));
                id = state.add(&shared, [0; 20], String::new(), None, Vec::new());
                let left = &state.torrents[&id].addresses;
                assert_eq!(left.len(), usize::from(!private));
            }
            shared.open(&mut state, id, Instant::now());
            let known = state.torrents[&id].addresses.get(&good);
            let called = known.filter(|known| known.task.is_some());
            assert_eq!(called.map(|known| known.way), (!private).then_some(way));
        }
    }

    #[tokio::test(flavor = "local")]
    async fn a_call_stands_against_another_once_it_got_through() {
        let (shared, id) = torrent();
        shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
        let ours = shared.udp.port(false).unwrap();
        let [low, high] = [ours - 1, ours + 1].map(|port| ([8, 8, 8, 8], port).into());
        shared.found(id, &[low, high], Source::Dht, false);
        let keeps = |peer: SocketAddr, begin: &[u8], rest: u8| {
            let mut theirs = [rest; 20];
            theirs[..begin.len()].copy_from_slice(begin);
            shared.keeps_own(id, peer, &theirs, true)
        };
        assert!(!keeps(high, b"-qB", 0) && !keeps(high, b"-TS0", 0));
        shared.reached(&[0; 20], low);
        shared.reached(&[0; 20], high);
        // Of two like this one the greater id counts, with others the lower port.
        for peer in [low, high] {
            assert!(keeps(peer, b"-TS0", 0) && !keeps(peer, b"-TS0", u8::MAX));
        }
        assert!(keeps(high, b"-qB", 0) && !keeps(low, b"-qB", 0));
    }

    #[tokio::test(flavor = "local")]
    async fn without_utp_and_the_dht_there_is_no_socket() {
        let (shared, id) = torrent();
        let on = Limits::default();
        let off = Limits {
            utp: false,
            dht: false,
            ..on
        };
        let searches = || shared.state.borrow().torrents[&id].search.is_some();
        shared.configure(off);
        shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
        assert_eq!((shared.udp.port(false), searches()), (None, false));
        shared.configure(on);
        assert!(shared.port().is_some());
        let incoming = shared.udp.open(false).unwrap();
        assert!(incoming.is_listening());
        shared.configure(off);
        assert_eq!(shared.port(), None);
        // As the DHT would hold it.
        assert!(!incoming.is_listening());
        drop(incoming);
        assert_eq!(shared.udp.port(false), None);
    }

    #[tokio::test(flavor = "local")]
    async fn tallies_outlive_their_torrents() {
        let (shared, id) = torrent();
        let repeats = || shared.network_stats().tally.repeats;
        shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
        let mut state = shared.state.borrow_mut();
        state.torrents.get_mut(&id).unwrap().schedule.repeats = 2;
        drop(state);
        assert_eq!(repeats(), 2);
        shared.close(&mut shared.state.borrow_mut(), id);
        assert_eq!(repeats(), 2);
        assert!(shared.remove(&mut shared.state.borrow_mut(), id));
        assert_eq!(repeats(), 2);
    }

    #[tokio::test(flavor = "local")]
    async fn a_port_set_by_hand_is_open_while_peers_are_looked_for() {
        let (shared, id) = torrent();
        // The system gives none of these to those who ask for any.
        let mut ports = 10_000 + (std::process::id() % 10_000) as u16..20_000;
        let port = ports.find(|port| shared.udp.is_free(*port).is_ok());
        let port = port.unwrap();
        let limits = |port, utp| Limits {
            port,
            utp,
            dht: false,
            ..Limits::default()
        };
        let is_free = || shared.udp.is_free(port).is_ok();
        shared.configure(limits(port, false));
        assert!(is_free() && shared.port().is_none());
        // One torrent goes and another comes before any task gets to run.
        for _ in 0..3 {
            shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
            assert_eq!((shared.port(), is_free()), (Some(port), false));
            shared.configure(limits(port, true));
            let socket = shared.udp.open(false).unwrap();
            assert_eq!(socket.socket().local_addr().unwrap().port(), port);
            drop(socket);
            shared.close(&mut shared.state.borrow_mut(), id);
            assert_eq!(shared.port(), None);
        }
        // Whatever nodes of the DHT see, routers are set up for this one.
        shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
        (0..100).for_each(|_| shared.udp.seen(false, 7));
        assert_eq!(shared.port(), Some(port));
        shared.configure(limits(0, true));
        assert!(shared.port().is_some_and(|other| other != port));
        assert!(shared.tcp.borrow().iter().all(Option::is_none));
    }

    #[tokio::test(flavor = "local")]
    async fn trackers_are_told_the_port_and_not_all_the_time() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (shared, id) = torrent();
        let on = Limits::default();
        let off = Limits { utp: false, ..on };
        let site = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/a", site.local_addr().unwrap());
        let ports = Rc::new(RefCell::new(Vec::<u16>::new()));
        let told = Rc::clone(&ports);
        spawn_local(async move {
            loop {
                let (mut stream, _) = site.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    stream.read_buf(&mut request).await.unwrap();
                }
                let request = String::from_utf8(request).unwrap();
                let port = request.split("&port=").nth(1).unwrap();
                told.borrow_mut()
                    .push(port.split('&').next().unwrap().parse().unwrap());
                let answer =
                    "HTTP/1.1 200 OK\r\nContent-Length: 27\r\n\r\nd8:intervali1800e5:peers0:e";
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        // As the DHT would hold it.
        let dht = shared.udp.open(false).unwrap();
        let own = shared.udp.port(false).unwrap();
        shared.configure(off);
        shared.set_trackers(vec![url]);
        shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let without = ports.take();
        // As if the DHT was searched, so nobody there was told of us.
        let task = Task::spawn(std::future::pending());
        let search = task.0.clone();
        {
            let mut state = shared.state.borrow_mut();
            state.torrents.get_mut(&id).unwrap().search = Some(task);
        }
        shared.configure(on);
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let with = ports.take();
        assert_eq!((without, with), (vec![1], vec![own]));
        // For those who watch: when it is asked again, and when nobody's torrent is closed.
        let stats = shared.state.borrow().torrent_stats(&[0; 20]).unwrap();
        let next = stats.trackers[0].next.unwrap();
        assert!(next > std::time::Duration::from_secs(1700), "{next:?}");
        assert_eq!(stats.trackers[0].interval, Some(1800));
        assert!(stats.closes_in.unwrap() <= shared.state.borrow().limits.idle);
        assert_eq!((stats.metadata, stats.paused), (None, false));
        shared.close(&mut shared.state.borrow_mut(), id);
        let stats = shared.state.borrow().torrent_stats(&[0; 20]).unwrap();
        assert_eq!(stats.trackers[0].next, None);
        assert!(search.is_finished());
        drop(dht);
    }

    #[tokio::test(flavor = "local", start_paused = true)]
    async fn trackers_that_fail_are_asked_soon_while_somebody_waits() {
        crate::steady_clock();
        let (shared, id) = torrent();
        shared.configure(Limits {
            dht: false,
            ..Limits::default()
        });
        let site = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        shared.set_trackers(vec![format!("http://{}/a", site.local_addr().unwrap())]);
        shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
        site.accept().await.unwrap();
        let pauses = async |count| {
            let mut pauses = Vec::new();
            for _ in 0..count {
                let start = tokio::time::Instant::now();
                site.accept().await.unwrap();
                pauses.push(start.elapsed().as_secs());
            }
            pauses
        };
        assert_eq!(pauses(4).await, [5, 10, 10, 10]);
        let nowhere = std::path::PathBuf::from("nowhere");
        let place = crate::storage::Place::Folder(nowhere.clone());
        let storage = Storage::open(place, nowhere, Rc::default()).unwrap();
        let reader = {
            let mut state = shared.state.borrow_mut();
            state.torrents.get_mut(&id).unwrap().storage = Some(Rc::new(storage));
            state.cache.open(id, 0..PIECE, PIECE)
        };
        assert_eq!(pauses(2).await, [10, 10]);
        shared.state.borrow_mut().cache.close(reader);
        assert_eq!(pauses(3).await, [20, 40, 80]);
    }

    #[tokio::test(flavor = "local", start_paused = true)]
    async fn silent_trackers_hold_up_only_their_own_kind() {
        crate::steady_clock();
        for (silent, other) in [
            (Source::Tracker, Source::Retracker),
            (Source::Retracker, Source::Tracker),
        ] {
            let (shared, id) = torrent();
            shared.configure(Limits {
                dht: false,
                ..Limits::default()
            });
            let hole = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let live = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = |site: &tokio::net::TcpListener, at| {
                format!("http://{}/{at}", site.local_addr().unwrap())
            };
            let trackers =
                (0..2 * MAX_OWN_ANNOUNCES).map(|at| Tracker::new(&url(&hole, at), silent));
            let trackers = trackers.chain([Tracker::new(&url(&live, 0), other)]);
            {
                let mut state = shared.state.borrow_mut();
                state.torrents.get_mut(&id).unwrap().trackers = trackers.collect();
                shared.open(&mut state, id, Instant::now());
            }
            let soon = Duration::from_secs(1);
            let asked = tokio::time::timeout(soon, live.accept()).await;
            assert!(asked.is_ok(), "{silent:?} trackers hold up {other:?} ones");
            let mut held = Vec::new();
            while let Ok(stream) = tokio::time::timeout(soon, hole.accept()).await {
                held.push(stream.unwrap());
            }
            assert_eq!(held.len(), MAX_OWN_ANNOUNCES);
        }
    }

    #[tokio::test(flavor = "local")]
    async fn without_ipv6_its_peers_are_forgotten() {
        let (shared, id) = torrent();
        let peers = ["8.8.8.8:1", "[2001:4860:4860::8888]:1"].map(|peer| peer.parse().unwrap());
        let known = || shared.state.borrow().torrents[&id].addresses.len();
        for (ipv6, left, found) in [(Mode::Always, 0, 2), (Mode::Never, 1, 1)] {
            shared.configure(Limits {
                ipv6,
                ..Limits::default()
            });
            assert_eq!(known(), left);
            shared.found(id, &peers, Source::Tracker, false);
            assert_eq!(known(), found);
        }
        assert!(shared.utp(true).is_err() && shared.utp(false).is_ok());

        // One that was about to be let in when it was turned off.
        shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stream = tokio::net::TcpStream::connect(listener.local_addr().unwrap());
        let met = Met {
            transport: Transport::new(Stream::Tcp(stream.await.unwrap())),
            theirs: Handshake::new([0; 20], [7; 20]),
            rest: Vec::new(),
            way: Way {
                utp: true,
                encrypted: false,
            },
            incoming: true,
        };
        shared.admit(id, peers[1], met, Instant::now());
        assert_eq!(known(), 1);
    }

    #[tokio::test(flavor = "local")]
    async fn ipv4_inside_ipv6_is_the_same_address() {
        let (shared, id) = torrent();
        let mut shared = Rc::into_inner(shared).unwrap();
        shared.loopback = false;
        let shared = Rc::new(shared);
        shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
        let [peer, mapped, router, ourselves] = [
            "8.8.8.8:1",
            "[::ffff:8.8.8.8]:1",
            "[::ffff:192.168.1.1]:1",
            "[::ffff:127.0.0.1]:1",
        ]
        .map(|peer| peer.parse().unwrap());
        let attempt = || {
            let state = shared.state.borrow();
            let addresses = &state.torrents[&id].addresses;
            assert!(addresses.keys().eq([&peer]), "{:?}", addresses.keys());
            addresses[&peer].attempt
        };
        for peers in [[mapped, router, ourselves], [peer; 3]] {
            shared.found(id, &peers, Source::Tracker, false);
            assert_eq!(attempt(), 1);
        }
        let mut state = shared.state.borrow_mut();
        state.leave(id, peer, 1, None, Instant::now());
        drop(state);
        shared.call(id, mapped);
        assert_eq!(attempt(), 2);
    }

    #[tokio::test(flavor = "local")]
    async fn the_dht_and_trackers_come_and_go() {
        let (shared, id) = torrent();
        let mut shared = Rc::into_inner(shared).unwrap();
        shared.loopback = false;
        let shared = Rc::new(shared);
        let limits = |dht| Limits {
            dht,
            ..Limits::default()
        };
        shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
        // No task gets to run here, so nobody is really asked.
        for dht in [false, true, false] {
            shared.configure(limits(dht));
            assert_eq!(shared.state.borrow().torrents[&id].search.is_some(), dht);
        }
        for urls in [&["udp://a:1", "udp://b:1"][..], &["udp://b:1"], &[]] {
            shared.set_trackers(urls.iter().map(ToString::to_string).collect());
            let state = shared.state.borrow();
            let trackers = state.torrents[&id].trackers.iter();
            assert!(trackers.clone().all(|tracker| tracker.task.is_some()));
            assert!(
                trackers
                    .map(|tracker| &tracker.url[..])
                    .eq(urls.iter().copied())
            );
        }
        shared.close(&mut shared.state.borrow_mut(), id);
    }

    #[tokio::test(flavor = "local")]
    async fn own_trackers_of_a_torrent_can_be_left_out() {
        let (shared, id) = torrent();
        shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
        let own = "udp://own:1";
        shared
            .state
            .borrow_mut()
            .torrents
            .get_mut(&id)
            .unwrap()
            .trackers = vec![Tracker::new(own, Source::Tracker)];
        shared.join_swarm(&mut shared.state.borrow_mut(), id);
        let asked = || {
            let state = shared.state.borrow();
            let trackers = state.torrents[&id].trackers.iter();
            let asked = trackers.filter(|tracker| tracker.task.is_some());
            asked.map(|tracker| tracker.url.clone()).collect::<Vec<_>>()
        };
        shared.configure(Limits {
            own_trackers: false,
            ..Limits::default()
        });
        assert!(asked().is_empty(), "{:?}", asked());
        // Nobody is told that it does not answer.
        assert_eq!(shared.state.borrow().torrents[&id].answered(), (0, 0));
        // One that is listed here too is asked all the same.
        shared.set_trackers(vec![own.to_string()]);
        assert_eq!(asked(), [own]);
        shared.set_trackers(Vec::new());
        assert!(asked().is_empty());
        shared.configure(Limits::default());
        assert_eq!(asked(), [own]);
        shared.close(&mut shared.state.borrow_mut(), id);
    }

    #[tokio::test(flavor = "local")]
    async fn own_trackers_are_asked_unless_it_is_known_to_be_public() {
        let (shared, _) = torrent();
        shared.configure(Limits {
            own_trackers: false,
            ..Limits::default()
        });
        for private in [false, true] {
            let mut state = shared.state.borrow_mut();
            let own = vec![vec!["udp://own:1".to_string()]];
            let id = state.add(&shared, [1; 20], String::new(), None, own);
            shared.open(&mut state, id, Instant::now());
            shared.join_swarm(&mut state, id);
            assert_eq!(state.torrents[&id].answered(), (1, 0));
            let info = format!(
                "d6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:{}7:privatei{}ee",
                "a".repeat(20),
                u8::from(private)
            );
            shared.learn(&mut state, id, info.into());
            assert_eq!(state.torrents[&id].answered(), (private.into(), 0));
            shared.remove(&mut state, id);
        }
    }

    #[tokio::test(flavor = "local")]
    async fn a_tracker_that_cannot_be_asked_says_why() {
        let (shared, id) = torrent();
        let url = "wss://a";
        if let Some(torrent) = shared.state.borrow_mut().torrents.get_mut(&id) {
            torrent.trackers = vec![Tracker::new(url, Source::Tracker)];
        }
        announce::run(Rc::clone(&shared), id, url.to_string(), Source::Tracker).await;
        let report = &shared.state.borrow().torrents[&id].trackers[0].report;
        let error = report.error.as_deref();
        assert_eq!(error, Some("unsupported protocol scheme \"wss\""));
    }

    #[tokio::test(flavor = "local")]
    async fn we_call_ourselves_only_once() {
        let (shared, id) = torrent();
        shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
        let us = ([127, 0, 0, 1], shared.udp.port(false).unwrap()).into();
        shared.found(id, &[us], Source::Tracker, false);
        let left = async {
            while shared.state.borrow().torrents[&id].busy() > 0 {
                tokio::time::sleep(TICK).await;
            }
        };
        tokio::time::timeout(REST, left).await.unwrap();
        let state = shared.state.borrow();
        let later = Instant::now() + IDLE * 100;
        assert!(!state.torrents[&id].addresses[&us].is_due(true, later));
        assert!(state.torrents[&id].links.is_empty());
    }

    #[tokio::test(flavor = "local")]
    async fn nobody_is_called_while_enough_peers_serve_all_readers() {
        let (shared, id) = torrent();
        shared.found(id, &[address(1), address(2)], Source::Dht, false);
        let mut state = shared.state.borrow_mut();
        let torrent = state.torrents.get_mut(&id).unwrap();
        for peer in 0..ENOUGH as PeerId {
            torrent.peers.insert(100 + peer, Peer::default());
        }
        // No task gets to run here, so nobody is really called.
        let mut called = |sending, paused| {
            for peer in torrent.peers.values_mut().take(sending) {
                peer.choked = false;
            }
            torrent.paused = paused;
            shared.connect(torrent, PEERS, false, Instant::now());
            let called = torrent.busy();
            torrent.addresses.values_mut().for_each(|a| a.task = None);
            called
        };
        assert_eq!(called(ENOUGH - 1, false), 2);
        assert_eq!(called(ENOUGH, false), 0);
        assert_eq!(called(ENOUGH, true), 2);
    }

    #[tokio::test(flavor = "local", start_paused = true)]
    async fn a_silent_address_is_given_up_sooner_when_others_wait() {
        crate::steady_clock();
        let (shared, id) = torrent();
        shared.open(&mut shared.state.borrow_mut(), id, Instant::now());
        let silent = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer = silent.local_addr().unwrap();
        let ours = Handshake::new([0; 20], shared.peer_id);
        let call = async || {
            let begun = tokio::time::Instant::now();
            let met = crate::connect::meet(&shared, peer, &ours, None).await;
            assert!(met.is_err());
            begun.elapsed().as_secs_f32()
        };
        let others = |count| {
            let mut state = shared.state.borrow_mut();
            let torrent = state.torrents.get_mut(&id).unwrap();
            torrent.addresses.clear();
            for at in 0..count {
                torrent.remember(address(at), Source::Dht, Instant::now());
            }
        };
        // The first datagram goes out again after a second.
        others(PEERS);
        assert!((2.0..2.3).contains(&call().await));
        others(PEERS + 1);
        assert!((1.0..1.3).contains(&call().await));
        others(1);
        let (spent, ()) = tokio::join!(call(), async {
            tokio::time::sleep(Duration::from_millis(1450)).await;
            others(PEERS + 1);
        });
        assert!((1.4..1.8).contains(&spent));
    }

    #[test]
    fn peers_that_choke_for_long_make_room() {
        let (shared, id) = torrent();
        let addresses: Vec<_> = (0..PEERS + 1).map(address).collect();
        shared.found(id, &addresses, Source::Dht, false);
        let mut state = shared.state.borrow_mut();
        let State {
            torrents, cache, ..
        } = &mut *state;
        let torrent = torrents.get_mut(&id).unwrap();
        let now = Instant::now();
        torrent.peers.insert(7, Peer::default());
        torrent.swarm(cache, now).tick();
        torrent.peers.insert(3, Peer::default());
        torrent.swarm(cache, now + CHOKED / 2).tick();
        assert_eq!(torrent.useless(PEERS, now + CHOKED / 2), []);
        // There is one address more than places.
        assert_eq!(torrent.useless(PEERS, now + CHOKED * 2), [7]);
        torrent.swarm(cache, now + CHOKED).unchoke(7);
        assert_eq!(torrent.useless(PEERS, now + CHOKED * 2), [3]);
        // Nobody would be called to the place of one that left.
        for peer in 100..100 + ENOUGH as PeerId {
            torrent.peers.insert(peer, Peer::default());
            torrent.swarm(cache, now).unchoke(peer);
        }
        assert_eq!(torrent.useless(PEERS, now + CHOKED * 2), []);
        torrent.peers.retain(|&peer, _| peer < 100);
        torrent.addresses.pop_first();
        assert_eq!(torrent.useless(PEERS, now + CHOKED * 2), []);
    }

    #[tokio::test(flavor = "local")]
    async fn a_reader_that_comes_has_peers_asked_at_once() {
        let (shared, id) = torrent();
        let now = Instant::now();
        let mut state = shared.state.borrow_mut();
        shared.open(&mut state, id, now);
        seed(&mut state, id, 7);
        state.plan(now);
        assert_eq!(asked(&state, id, 7), 0);
        state.cache.open(id, 0..1, 1);
        state.plan(now);
        assert_eq!(asked(&state, id, 7), 2);
    }

    #[tokio::test(flavor = "local")]
    async fn a_reader_gets_the_place_that_has_become_free() {
        let (shared, id) = torrent();
        let now = Instant::now();
        let mut state = shared.state.borrow_mut();
        shared.open(&mut state, id, now);
        state.cache.resize(PIECE as usize);
        let first = state.cache.open(id, 0..PIECE, PIECE);
        state.plan(now);
        let second = state.cache.open(id, PIECE..2 * PIECE, 2 * PIECE);
        state.cache.starve(second, now);
        state.plan(now);
        assert!(!state.cache.admitted(second));
        state.cache.close(first);
        drop(state);
        shared.tick(now);
        assert!(shared.state.borrow().cache.admitted(second));
    }

    #[tokio::test(flavor = "local")]
    async fn what_is_read_is_asked_for_before_what_is_stored() {
        let (shared, [stored, read]) = rivals();
        // A block in every tick.
        let limit = u64::from(SECOND * BLOCK);
        shared.state.borrow_mut().cache.allowance = Quota::new(Some(limit));
        shared.tick(Instant::now());
        let state = shared.state.borrow();
        let asked = [stored, read].map(|id| asked(&state, id, id));
        assert_eq!(asked, [0, 1]);
    }

    #[tokio::test(flavor = "local")]
    async fn nothing_is_asked_for_to_be_stored_while_a_reader_is_served() {
        for (rate, all) in [(0, 6), (1, 0)] {
            let (shared, [stored, read]) = rivals();
            let mut state = shared.state.borrow_mut();
            state.torrents.get_mut(&read).unwrap().rate = rate;
            drop(state);
            shared.tick(Instant::now());
            let state = shared.state.borrow();
            assert_eq!(asked(&state, stored, stored), all);
        }
    }

    #[tokio::test(flavor = "local")]
    async fn a_torrent_nobody_sends_lets_another_be_stored() {
        let (shared, first) = torrent();
        let now = Instant::now();
        let mut state = shared.state.borrow_mut();
        let name = String::new();
        let second = state.add(&shared, [1; 20], name, Some((info(), &[])), Vec::new());
        state.cache.resize(PIECE as usize);
        for id in [first, second] {
            shared.open(&mut state, id, now);
            store(&mut state, id, [false; 3]);
        }
        state.plan(now);
        seed(&mut state, second, 7);
        drop(state);
        shared.tick(now);
        assert_eq!(asked(&shared.state.borrow(), second, 7), 0);
        for _ in 0..70 * SECOND {
            shared.tick(now);
        }
        assert_eq!(asked(&shared.state.borrow(), second, 7), 2);
    }

    #[tokio::test(flavor = "local")]
    async fn a_reader_that_takes_nothing_does_not_go_first_for_long() {
        let (shared, id) = torrent();
        let now = Instant::now();
        let mut state = shared.state.borrow_mut();
        shared.open(&mut state, id, now);
        store(&mut state, id, [true, false, false]);
        state.cache.open(id, 0..3 * PIECE, 3 * PIECE);
        state.plan(now);
        assert!(state.cache.hungry(id));
        drop(state);
        for _ in 0..30 * SECOND {
            shared.tick(now);
        }
        assert!(!shared.state.borrow().cache.hungry(id));
    }

    #[test]
    fn a_liar_is_left_before_the_files_are_known() {
        let (shared, id) = torrent();
        shared.found(id, &[address(1)], Source::Dht, false);
        let mut state = shared.state.borrow_mut();
        let State {
            torrents, cache, ..
        } = &mut *state;
        // The cache has no such torrent until the info dictionary has come.
        let torrent = torrents.get_mut(&id).unwrap();
        let liar = torrent.addresses[&address(1)].id;
        torrent.ban(liar, cache, Instant::now());
        assert!(torrent.addresses.is_empty());
    }
}
