//! Everything about torrents that is not a wire format: peers, trackers, DHT, the scheduler and
//! the piece cache. It hands out byte ranges of files and knows nothing of the HTTP server.
//!
//! A [`Reader`] opens a window in the `cache`; `schedule` says which peer to ask for its blocks, and
//! `peer` receives them. `keeper` takes whole pieces from the cache to `storage`. `state` has all
//! that these share.
//!
//! All of it but `keystream`, `hasher` and the writing of `log` runs on one thread, in the tasks of
//! a [`tokio::runtime::LocalRuntime`].

mod address;
mod announce;
mod cache;
mod clock;
mod connect;
mod dht;
pub mod fetch;
pub mod file;
mod hasher;
mod http1;
mod incoming;
mod keeper;
mod keystream;
pub mod log;
mod metadata;
#[cfg(target_os = "linux")]
mod netd;
mod peer;
mod pool;
mod queue;
mod quota;
mod schedule;
#[cfg(test)]
mod simulation;
mod state;
mod storage;
mod task;
mod transport;
mod upload;

use std::fmt;
use std::future::poll_fn;
use std::io::{self, ErrorKind, IoSlice};
use std::net::SocketAddr;
use std::ops::Range;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::time::timeout;
use tsr_wire::magnet::Magnet;
use tsr_wire::torrent::{Info, Torrent, info_hash};

pub use address::Rules;
pub use cache::{CacheStats, PieceView, ReaderStats};
use cache::{ReaderId, SLICES, TorrentId};
pub use dht::DhtStats;
use log::{Short, Size, Took};
pub use schedule::Pace;
pub use state::{
    AddressStats, Dials, NetworkStats, PeerStats, Tally, TorrentStats, TrackerStats, Trouble,
    random,
};
use state::{Shared, State};
use storage::Reading;
pub use storage::{Account, Bucket, Delete, Keys, Place, Storage};

pub type InfoHash = [u8; 20];

/// A reader waits this long for others to make room.
const CROWDED: Duration = Duration::from_secs(5);
/// How often a wait for the files of a torrent is said to go on: sooner than the shortest
/// `disconnect_timeout`, 5 s, would close it.
const WAITING: Duration = Duration::from_secs(4);
/// A wait of a reader is logged by itself if it was as long: a player may notice it.
const LONG: Duration = Duration::from_millis(100);

#[derive(Clone, Debug)]
pub struct Config {
    pub limits: Limits,
    /// Peers and trackers may be on this machine, and the DHT is not asked: for test stands.
    pub allow_loopback: bool,
    /// Trackers to ask about every torrent that is not private, besides its own.
    pub trackers: Vec<String>,
}

/// What can be changed while the engine runs, by [`Engine::configure`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The most bytes of pieces kept in memory, all torrents together.
    pub cache: usize,
    /// The percentage of it for what readers come to; the rest keeps what they have passed.
    pub ahead: u8,
    /// Instead of that, keep no more than a film needs for this long.
    pub time: Option<Time>,
    /// The most peers of one torrent.
    pub connections: usize,
    /// A torrent nobody reads or asks about is closed after this long.
    pub idle: Duration,
    /// The most bytes per second asked of peers, all torrents together.
    pub download: Option<u64>,
    /// The most bytes per second given to peers, all torrents together. With 0 they get nothing.
    pub upload: Option<u64>,
    pub dht: bool,
    /// Take the addresses that peers name. Turned on, it is offered to peers met from then on.
    pub pex: bool,
    pub utp: bool,
    /// As in qBittorrent, where `Auto` is to allow it: a peer is offered it first, and may do
    /// without.
    pub encryption: Mode,
    /// Encrypt in a thread of its own.
    pub encryption_thread: bool,
    /// For peers, the DHT and trackers. By itself: if there is a way to the Internet over it.
    pub ipv6: Mode,
    /// Where peers can connect to us, over TCP too. With 0 it is any port, and only over uTP.
    pub port: u16,
    /// Ask the trackers a torrent names. Turned off, only those set here are asked about it,
    /// unless it is private.
    pub own_trackers: bool,
}

/// Seconds of a film, at the pace its player takes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Time {
    pub ahead: u16,
    pub behind: u16,
}

/// Whether to do something.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    Never,
    /// As far as it is possible.
    #[default]
    Auto,
    Always,
}

impl Mode {
    /// Whether what is done, or is not, goes against this.
    fn forbids(self, done: bool) -> bool {
        self == if done { Mode::Never } else { Mode::Always }
    }
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            cache: 64 << 20,
            ahead: 75,
            time: None,
            connections: 50,
            idle: Duration::from_secs(30),
            download: None,
            upload: None,
            dht: true,
            pex: true,
            utp: true,
            encryption: Mode::Auto,
            encryption_thread: false,
            ipv6: Mode::Auto,
            port: 0,
            own_trackers: true,
        }
    }
}

/// What a torrent is added by.
#[derive(Clone, Copy, Debug)]
pub enum Source<'a> {
    /// A torrent file.
    File(&'a [u8]),
    /// A `magnet:` link.
    Magnet(&'a str),
}

#[derive(Clone)]
pub struct Engine {
    shared: Rc<Shared>,
}

/// Why a file cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenError {
    /// No such torrent, or no such file or bytes in it.
    NotFound,
    /// Others read so much at once that no room is left.
    Busy,
    /// A piece of it is larger than the cache.
    TooLarge,
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            OpenError::NotFound => "no such file",
            OpenError::Busy => "too many readers for the cache",
            OpenError::TooLarge => "a piece of this torrent is larger than the cache",
        })
    }
}

impl std::error::Error for OpenError {}

/// A torrent and how it is doing.
#[derive(Clone, Debug)]
pub struct Status {
    pub hash: InfoHash,
    /// The name of the torrent; that in the link, or the hash, while `info` is not known.
    pub name: String,
    /// The files and the length. `None` until peers have given them for a magnet link.
    pub info: Option<Rc<Info>>,
    /// It has peers and holds memory. It gets closed when nobody reads it or asks about it.
    pub open: bool,
    /// Bytes from peers since it was added, and per second now.
    pub downloaded: u64,
    pub download_rate: u64,
    /// The same of bytes to peers.
    pub uploaded: u64,
    pub upload_rate: u64,
    pub peers: PeerCounts,
    pub trouble: Option<Trouble>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PeerCounts {
    /// Addresses known.
    pub known: usize,
    pub connecting: usize,
    pub connected: usize,
    /// Those of the connected that have every piece.
    pub seeds: usize,
}

/// What of a torrent is in memory.
#[derive(Clone, Debug)]
pub struct CacheStatus {
    pub capacity: u64,
    /// Bytes held, in whole blocks.
    pub filled: u64,
    pub pieces: Vec<PieceView>,
    /// Where each reader is and the window kept for it, as offsets in the torrent.
    pub readers: Vec<(u64, Range<u64>)>,
}

/// What all torrents take together, and what has come and gone since the start.
#[derive(Clone, Copy, Debug)]
pub struct Usage {
    /// Bytes of pieces in memory, and the most there may be.
    pub held: u64,
    pub limit: u64,
    pub downloaded: u64,
    pub uploaded: u64,
}

impl Engine {
    /// Starts an engine in the tasks of the current runtime.
    pub fn new(config: Config) -> Engine {
        let shared = Shared::new(config);
        tokio::task::spawn_local(Rc::clone(&shared).run());
        tokio::task::spawn_local(Rc::clone(&shared).judge());
        Engine { shared }
    }

    /// Applies other limits at once. Torrents whose pieces the cache cannot hold any more are
    /// closed.
    pub fn configure(&self, limits: Limits) {
        self.shared.configure(limits);
    }

    /// Whether [`Limits::port`] can be this one, or why not.
    pub fn try_port(&self, port: u16) -> io::Result<()> {
        self.shared.udp.is_free(port)
    }

    /// Changes the trackers asked about every torrent that is not private, besides its own.
    pub fn set_trackers(&self, trackers: Vec<String>) {
        self.shared.set_trackers(trackers);
    }

    /// Adds a torrent and connects to its peers. One known already is kept as it is, and opened.
    pub fn add(&self, source: Source<'_>) -> Result<InfoHash, String> {
        match source {
            Source::File(file) => {
                let torrent = Torrent::parse(file)?;
                self.insert(torrent.info, torrent.info_bytes, torrent.trackers)
            }
            Source::Magnet(link) => {
                let link = Magnet::parse(link)?;
                let hash = link.info_hash;
                let name = link.name.unwrap_or_else(|| tsr_wire::link::hex(&hash));
                // Each of its trackers is as good as the others.
                let tiers = link.trackers.into_iter().map(|url| vec![url]).collect();
                self.open_or_add(hash, |state| {
                    Ok(state.add(&self.shared, hash, name, None, tiers))
                })?;
                self.add_peers(&hash, link.peers);
                Ok(hash)
            }
        }
    }

    /// Adds a torrent by what [`Engine::info_bytes`] and [`Engine::trackers`] gave for it once.
    pub fn add_saved(
        &self,
        info_bytes: &[u8],
        trackers: Vec<Vec<String>>,
    ) -> Result<InfoHash, String> {
        self.insert(Info::parse(info_bytes)?, info_bytes, trackers)
    }

    fn insert(
        &self,
        info: Info,
        info_bytes: &[u8],
        mut trackers: Vec<Vec<String>>,
    ) -> Result<InfoHash, String> {
        let hash = info_hash(info_bytes);
        let mut state = self.shared.state.borrow_mut();
        // Those who wait for the files of a magnet link look for it by its hash, and find this one.
        if let Some(id) = state.find(&hash)
            && state.torrents[&id].info.is_none()
        {
            state.cache.fits(&info)?;
            for tier in &state.torrents[&id].tiers {
                if !trackers.contains(tier) {
                    trackers.push(tier.clone());
                }
            }
            self.shared.remove(&mut state, id);
        }
        drop(state);
        self.open_or_add(hash, |state| {
            state.cache.fits(&info)?;
            let (name, info) = (info.name.clone(), Some((info, info_bytes)));
            Ok(state.add(&self.shared, hash, name, info, trackers))
        })?;
        Ok(hash)
    }

    fn open_or_add(
        &self,
        hash: InfoHash,
        add: impl FnOnce(&mut State) -> Result<TorrentId, String>,
    ) -> Result<(), String> {
        let mut state = self.shared.state.borrow_mut();
        let id = match state.find(&hash) {
            Some(id) => {
                if let Some(info) = &state.torrents[&id].info {
                    state.cache.fits(info)?;
                }
                id
            }
            None => add(&mut state)?,
        };
        self.shared.open(&mut state, id, Instant::now());
        Ok(())
    }

    /// The info dictionary of a torrent, exactly as its hash was taken of.
    pub fn info_bytes(&self, hash: &InfoHash) -> Option<Rc<[u8]>> {
        let state = self.shared.state.borrow();
        let torrent = &state.torrents[&state.find(hash)?];
        torrent
            .info
            .is_some()
            .then(|| Rc::clone(&torrent.info_bytes))
    }

    /// The trackers of a torrent in their tiers, as they were given.
    pub fn trackers(&self, hash: &InfoHash) -> Vec<Vec<String>> {
        let state = self.shared.state.borrow();
        let tiers = state.find(hash).map(|id| state.torrents[&id].tiers.clone());
        tiers.unwrap_or_default()
    }

    /// Waits until the files of a torrent are known, and keeps it open for that. `None` if there
    /// is no such torrent, or it was removed: also by the engine, when what the peers gave is not a
    /// list of files.
    pub async fn metadata(&self, hash: &InfoHash) -> Option<Rc<Info>> {
        loop {
            let settled = {
                let mut state = self.shared.state.borrow_mut();
                let id = state.find(hash)?;
                let torrent = &state.torrents[&id];
                if let Some(info) = &torrent.info {
                    return Some(Rc::clone(info));
                }
                let settled = Rc::clone(&torrent.settled);
                self.shared.open(&mut state, id, Instant::now());
                settled
            };
            let _ = timeout(WAITING, settled.notified()).await;
        }
    }

    /// The torrents, in the order they were added.
    pub fn list(&self) -> Vec<Status> {
        let state = self.shared.state.borrow();
        let ids = state.torrents.keys();
        ids.filter_map(|&id| status(&state, id)).collect()
    }

    /// Unlike [`Engine::cache`] keeps no torrent open.
    pub fn usage(&self) -> Usage {
        let state = self.shared.state.borrow();
        let ids = state.torrents.keys();
        let held = ids.flat_map(|&id| state.cache.pieces(id));
        let torrents = state.torrents.values();
        let moved = torrents.map(|torrent| (torrent.downloaded, torrent.uploaded));
        let (downloaded, uploaded) =
            moved.fold(state.past, |sum, one| (sum.0 + one.0, sum.1 + one.1));
        Usage {
            held: held.map(|piece| u64::from(piece.held)).sum::<u64>() * pool::SLOT as u64,
            limit: state.cache.limit(),
            downloaded,
            uploaded,
        }
    }

    /// All that is known of one torrent. Keeps no torrent open.
    pub fn details(&self, hash: &InfoHash) -> Option<TorrentStats> {
        self.shared.state.borrow().torrent_stats(hash)
    }

    /// The connected peers of all torrents. Keeps no torrent open.
    pub fn peers(&self) -> Vec<PeerStats> {
        self.shared.state.borrow().peer_stats()
    }

    /// The network, the cache and what has happened to pieces. Keeps no torrent open.
    pub fn network(&self) -> NetworkStats {
        self.shared.network_stats()
    }

    /// How one torrent is doing. Asking keeps an open torrent open: players that close their
    /// connection for a pause go on asking.
    pub fn status(&self, hash: &InfoHash) -> Option<Status> {
        let id = self.touch(hash)?;
        status(&self.shared.state.borrow(), id)
    }

    /// What of a torrent is in memory. Keeps an open torrent open.
    pub fn cache(&self, hash: &InfoHash) -> Option<CacheStatus> {
        let id = self.touch(hash)?;
        let state = self.shared.state.borrow();
        let pieces: Vec<PieceView> = state.cache.pieces(id).collect();
        Some(CacheStatus {
            capacity: state.cache.limit(),
            filled: pieces
                .iter()
                .map(|piece| u64::from(piece.held))
                .sum::<u64>()
                * pool::SLOT as u64,
            pieces,
            readers: state.cache.watching(id).collect(),
        })
    }

    /// Has a torrent stored, unless it is already. It stays open until it is stored whole.
    pub fn store(&self, hash: &InfoHash, storage: Rc<Storage>) {
        let mut state = self.shared.state.borrow_mut();
        if let Some(id) = state.find(hash) {
            self.shared.store(&mut state, id, storage);
        }
    }

    fn touch(&self, hash: &InfoHash) -> Option<TorrentId> {
        let mut state = self.shared.state.borrow_mut();
        let id = state.find(hash)?;
        if state.torrents[&id].open {
            self.shared.open(&mut state, id, Instant::now());
        }
        Some(id)
    }

    /// Adds addresses of peers.
    pub fn add_peers(&self, hash: &InfoHash, peers: impl IntoIterator<Item = SocketAddr>) {
        let id = self.shared.state.borrow().find(hash);
        if let Some(id) = id {
            let peers: Vec<_> = peers.into_iter().collect();
            self.shared.found(id, &peers, queue::Source::Tracker, false);
        }
    }

    /// Closes a torrent: its readers fail, its peers are left, its memory is freed. It stays in
    /// the list and opens again when it is read.
    pub fn close(&self, hash: &InfoHash) {
        let mut state = self.shared.state.borrow_mut();
        if let Some(id) = state.find(hash) {
            self.shared.close(&mut state, id);
        }
    }

    /// Closes a torrent and forgets it. Says whether there was one.
    pub fn remove(&self, hash: &InfoHash) -> bool {
        let mut state = self.shared.state.borrow_mut();
        let id = state.find(hash);
        id.is_some_and(|id| self.shared.remove(&mut state, id))
    }

    /// Opens a reader of `range` of a file, counted as in [`Info::files`]. The range may be empty.
    pub async fn open(
        &self,
        hash: &InfoHash,
        file: usize,
        range: Range<u64>,
    ) -> Result<Reader, OpenError> {
        self.read(hash, file, range, None).await
    }

    /// Opens a reader that goes along with another and skips most of the same: that one keeps
    /// its share of the cache, and what is stored is read by `step` bytes at a time.
    pub async fn open_along(
        &self,
        hash: &InfoHash,
        file: usize,
        range: Range<u64>,
        step: u64,
    ) -> Result<Reader, OpenError> {
        self.read(hash, file, range, Some(step)).await
    }

    async fn read(
        &self,
        hash: &InfoHash,
        file: usize,
        range: Range<u64>,
        along: Option<u64>,
    ) -> Result<Reader, OpenError> {
        let (reader, id) = {
            let mut state = self.shared.state.borrow_mut();
            let id = state.find(hash).ok_or(OpenError::NotFound)?;
            let info = state.torrents[&id].info.clone();
            let info = info.ok_or(OpenError::NotFound)?;
            let file = info.files.get(file).ok_or(OpenError::NotFound)?;
            if range.start > range.end || range.end > file.length {
                return Err(OpenError::NotFound);
            }
            state.cache.fits(&info).map_err(|_| OpenError::TooLarge)?;
            self.shared.open(&mut state, id, Instant::now());
            let left = range.end - range.start;
            if left == 0 {
                return Ok(Reader::new(&self.shared, 0, left));
            }
            let start = file.offset + range.start;
            let end = file.offset + file.length;
            let bytes = start..start + left;
            let id = match along {
                Some(_) => state.cache.open_along(id, bytes, end),
                None => state.cache.open(id, bytes, end),
            };
            let mut reader = Reader::new(&self.shared, id, left);
            reader.step = along.unwrap_or(u64::MAX);
            let piece = u64::from(info.piece_length);
            (reader.hash, reader.end, reader.piece) = (*hash, start + left, piece);
            crate::debug!(
                "reader {} {id}: comes to piece {} for {} of {:?}",
                Short(hash),
                start / piece,
                Size(left),
                file.path
            );
            (reader, id)
        };
        let admitted = poll_fn(|cx| {
            let mut state = self.shared.state.borrow_mut();
            let now = Instant::now();
            state.cache.starve(id, now);
            state.plan(now);
            if state.cache.admitted(id) {
                return Poll::Ready(Ok(()));
            }
            if state.cache.closed(id) {
                return Poll::Ready(Err(OpenError::NotFound));
            }
            state.cache.watch(id, cx.waker());
            Poll::Pending
        });
        timeout(CROWDED, admitted)
            .await
            .map_err(|_| OpenError::Busy)
            .flatten()
            .inspect_err(|error| crate::debug!("reader {} {id}: {error}", Short(hash)))?;
        Ok(reader)
    }
}

fn status(state: &State, id: TorrentId) -> Option<Status> {
    let torrent = state.torrents.get(&id)?;
    let pieces = torrent.info.as_ref().map(|info| info.pieces.len() as u32);
    let connected = torrent.peers.len();
    Some(Status {
        hash: torrent.hash,
        name: torrent.name.clone(),
        info: torrent.info.clone(),
        open: torrent.open,
        downloaded: torrent.downloaded,
        download_rate: torrent.rate,
        uploaded: torrent.uploaded,
        upload_rate: torrent.upload_rate,
        peers: PeerCounts {
            known: torrent.addresses.len(),
            connecting: torrent.busy().saturating_sub(connected),
            connected,
            seeds: torrent
                .peers
                .values()
                .filter(|peer| Some(peer.pieces.count()) == pieces)
                .count(),
        },
        trouble: torrent.trouble(),
    })
}

/// A range of a file being read. The torrent works for it until it is dropped.
pub struct Reader {
    shared: Rc<Shared>,
    id: ReaderId,
    left: u64,
    /// What it takes from where the torrent is stored, past the cache: what comes, what has come
    /// and how much of that was given.
    reading: Option<Reading>,
    read: Vec<u8>,
    given: usize,
    /// How much of that it takes at a time.
    step: u64,
    /// For the log: of what torrent it is, the place in it where it ends and the length of a piece,
    /// how much it was to give, since when it is there, since when it waits and for how long it has.
    hash: InfoHash,
    end: u64,
    piece: u64,
    all: u64,
    begun: Instant,
    since: Option<Instant>,
    waited: Duration,
}

impl Reader {
    fn new(shared: &Rc<Shared>, id: ReaderId, left: u64) -> Reader {
        Reader {
            shared: Rc::clone(shared),
            id,
            left,
            reading: None,
            read: Vec::new(),
            given: 0,
            step: u64::MAX,
            hash: [0; 20],
            end: left,
            piece: 1,
            all: left,
            begun: Instant::now(),
            since: None,
            waited: Duration::ZERO,
        }
    }

    /// Waits for what is stored, if the reader stands on such. `None` if it does not.
    fn poll_stored(&mut self, cx: &mut Context<'_>) -> Option<Poll<io::Result<()>>> {
        if self.given < self.read.len() {
            return Some(Poll::Ready(Ok(())));
        }
        let mut state = self.shared.state.borrow_mut();
        let state = &mut *state;
        loop {
            // What it stood on may have been stored only while it read what comes before.
            let Some(reading) = &mut self.reading else {
                if state.cache.has_ready(self.id) {
                    return None;
                }
                let (torrent, bytes) = state.cache.stored(self.id)?;
                let storage = state.torrents.get(&torrent)?.storage.as_ref()?;
                let layout = storage.layout()?;
                let end = bytes.end.min(bytes.start.saturating_add(self.step));
                self.reading = Some(storage.read(layout, bytes.start..end));
                continue;
            };
            // Else a second call after `Pending` would put an empty buffer over the spare one.
            if self.given > 0 {
                reading.spare.set(std::mem::take(&mut self.read));
                self.given = 0;
            }
            match reading.from.poll_recv(cx) {
                Poll::Pending => {
                    state.cache.watch(self.id, cx.waker());
                    return Some(Poll::Pending);
                }
                Poll::Ready(Some(Ok(read))) => {
                    (self.read, self.given) = (read, 0);
                    // Reading was all that could fail.
                    if let Some((torrent, _)) = state.cache.stored(self.id)
                        && let Some(torrent) = state.torrents.get(&torrent)
                        && let Some(storage) = &torrent.storage
                        && storage.is_whole()
                    {
                        storage.goes_on(&torrent.name);
                    }
                    return Some(Poll::Ready(Ok(())));
                }
                Poll::Ready(None) => self.reading = None,
                Poll::Ready(Some(Err(error))) => {
                    self.reading = None;
                    let (torrent, bytes) = state.cache.stored(self.id)?;
                    let storage = state.torrents.get(&torrent)?.storage.as_ref()?;
                    if !storage.is_lost(&error) {
                        let name = &state.torrents[&torrent].name;
                        storage.fail(format_args!("{name:?} cannot be read"), error.to_string());
                        return Some(Poll::Ready(Err(error)));
                    }
                    self.shared.doubt(state, torrent, bytes.start);
                    state.plan(Instant::now());
                }
            }
        }
    }

    /// Whether the one it goes along with is ahead of it.
    pub fn is_behind(&self) -> bool {
        self.shared.state.borrow().cache.is_behind(self.id)
    }

    /// The piece it stands on.
    fn stands(&self) -> u64 {
        (self.end - self.left) / self.piece
    }

    /// How long it had nothing to give, all in all.
    pub fn waited(&self) -> Duration {
        let now = self.since.map(|since| since.elapsed());
        self.waited + now.unwrap_or_default()
    }

    /// How many bytes are still to be given.
    pub fn left(&self) -> u64 {
        self.left
    }

    /// Waits until there is something to give. An error is final: the torrent was closed, wrong
    /// bytes were given already, or others needed the room while this reader took nothing.
    pub async fn ready(&mut self) -> io::Result<()> {
        if self.left == 0 {
            return Ok(());
        }
        let ready = poll_fn(|cx| {
            if self.shared.state.borrow().cache.closed(self.id) {
                return Poll::Ready(Err(ErrorKind::ConnectionAborted.into()));
            }
            if let Some(stored) = self.poll_stored(cx) {
                if stored.is_pending() {
                    self.since.get_or_insert_with(Instant::now);
                }
                return stored;
            }
            let mut state = self.shared.state.borrow_mut();
            let state = &mut *state;
            if state.cache.has_ready(self.id) {
                return Poll::Ready(Ok(()));
            }
            let now = Instant::now();
            self.since.get_or_insert(now);
            state.cache.watch(self.id, cx.waker());
            state.cache.starve(self.id, now);
            if !state.cache.admitted(self.id) {
                state.plan(now);
            }
            Poll::Pending
        })
        .await;
        let (hash, id) = (Short(&self.hash), self.id);
        if let Some(since) = self.since.take() {
            let waited = since.elapsed();
            self.waited += waited;
            if waited >= LONG {
                let (waited, piece) = (Took(waited), self.stands());
                crate::debug!("reader {hash} {id}: has waited {waited} for piece {piece}");
            }
        }
        if let Err(error) = &ready {
            crate::debug!("reader {hash} {id}: is given up: {error}");
        }
        ready
    }

    /// Waits until [`Reader::ready`] would fail.
    pub async fn closed(&mut self) {
        poll_fn(|cx| {
            let mut state = self.shared.state.borrow_mut();
            if self.left > 0 && state.cache.closed(self.id) {
                return Poll::Ready(());
            }
            state.cache.watch(self.id, cx.waker());
            Poll::Pending
        })
        .await
    }

    /// Passes over so many bytes, whether they are here or not. What is stored is not read for it.
    pub fn skip(&mut self, bytes: u64) {
        let bytes = bytes.min(self.left);
        if bytes == 0 {
            return;
        }
        let read = (self.read.len() - self.given) as u64;
        if bytes <= read {
            self.given += bytes as usize;
        } else {
            self.reading = None;
            self.read.clear();
            self.given = 0;
        }
        self.left -= bytes;
        let mut state = self.shared.state.borrow_mut();
        if state.cache.advance(self.id, bytes) {
            state.plan(Instant::now());
        }
    }

    /// Hands what is ready to `write`, which says how much of it is done with. The memory may
    /// serve other data right after, so `write` cannot keep it.
    pub fn give(
        &mut self,
        write: impl FnOnce(&[IoSlice<'_>]) -> io::Result<usize>,
    ) -> io::Result<usize> {
        let mut state = self.shared.state.borrow_mut();
        let state = &mut *state;
        let mut slices = [IoSlice::new(&[]); SLICES];
        let stored = self.given < self.read.len();
        let count = match stored {
            true => {
                slices[0] = IoSlice::new(&self.read[self.given..]);
                1
            }
            false => state.cache.ready(self.id, &mut slices),
        };
        if count == 0 {
            return Ok(0);
        }
        match write(&slices[..count]) {
            Ok(written) => {
                if stored {
                    self.given += written;
                }
                if self.left == self.all {
                    let took = Took(self.begun.elapsed());
                    let (hash, id) = (Short(&self.hash), self.id);
                    crate::debug!("reader {hash} {id}: gives its first bytes after {took}");
                }
                self.left -= written as u64;
                if state.cache.advance(self.id, written as u64) {
                    state.plan(Instant::now());
                }
                Ok(written)
            }
            Err(error) => {
                if error.kind() == ErrorKind::WouldBlock {
                    state.cache.block_reader(self.id, Instant::now());
                }
                Err(error)
            }
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if self.all > 0 {
            crate::debug!(
                "reader {} {}: leaves at piece {}, has given {} in {} and waited {}",
                Short(&self.hash),
                self.id,
                self.stands(),
                Size(self.all - self.left),
                Took(self.begun.elapsed()),
                Took(self.waited())
            );
        }
        if let Ok(mut state) = self.shared.state.try_borrow_mut() {
            state.cache.close(self.id);
            state.plan(Instant::now());
        }
    }
}

/// On macOS what is written to the loopback arrives a moment later. A paused clock takes that
/// moment for one with nothing to do, and jumps to the next timer. Called in a test with such a
/// clock, this keeps it from jumping: it goes 50 ms for each real millisecond instead.
#[cfg(test)]
fn steady_clock() {
    if cfg!(target_os = "macos") {
        tokio::task::spawn_local(async {
            let moment = || std::thread::sleep(std::time::Duration::from_millis(1));
            // While this runs, the clock does not go by itself.
            while tokio::task::spawn_blocking(moment).await.is_ok() {
                tokio::time::advance(std::time::Duration::from_millis(50)).await;
            }
        });
    }
}
