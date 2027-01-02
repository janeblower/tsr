//! The cache and the scheduler against peers and players that exist only here, in time that
//! passes as fast as it is computed. Sizes are a sixteenth or less of the real ones, so that
//! "64" and "16" MiB are 64 and 16 blocks: what matters is how many pieces fit.

mod chaos;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::IoSlice;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::time::{Duration, Instant};

use sha1::{Digest, Sha1};
use tsr_wire::peer::Block;
use tsr_wire::torrent::{BLOCK, File, Info};

use crate::cache::{Cache, Filled, Goal, PeerId, ReaderId, SLICES, Ticket, TorrentId};
use crate::schedule::{Order, Peer, Peers, Pieces, Schedule, Swarm};

const B: u64 = BLOCK as u64;
const MS: Duration = Duration::from_millis(1);

/// The bytes of every torrent here, eight at a time: no two blocks alike.
fn word(torrent: TorrentId, at: u64) -> [u8; 8] {
    let at = u64::from(torrent) << 40 | at;
    let mixed = (at / 8 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (mixed ^ mixed >> 29).to_le_bytes()
}

fn content(torrent: TorrentId, at: u64) -> u8 {
    word(torrent, at)[(at % 8) as usize]
}

fn info(torrent: TorrentId, length: u64, piece: u32) -> Info {
    let words = (0..length).step_by(8);
    let mut data: Vec<u8> = words.flat_map(|at| word(torrent, at)).collect();
    data.truncate(length as usize);
    Info {
        name: "film".to_string(),
        length,
        piece_length: piece,
        pieces: data
            .chunks(piece as usize)
            .map(|piece| Sha1::digest(piece).into())
            .collect(),
        files: vec![File {
            path: "film".to_string(),
            offset: 0,
            length,
        }],
        private: false,
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mixed = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        (mixed ^ mixed >> 27) % limit
    }
}

/// How a peer behaves.
#[derive(Clone, Copy)]
struct Manner {
    /// Bytes per millisecond.
    rate: u64,
    round_trip: Duration,
    /// The time between the halves of a block.
    split: Duration,
    /// So many blocks come at once, as TCP sends a window in every round trip.
    burst: u32,
    /// Cancelled blocks are sent all the same.
    deaf: bool,
    /// It stops in the middle of a block, after so many blocks.
    dies_after: u32,
    /// One in so many of its blocks is wrong, none if zero.
    lies: u32,
}

const FAST: Manner = Manner {
    rate: 4000,
    round_trip: Duration::from_millis(1),
    split: Duration::ZERO,
    burst: 1,
    deaf: false,
    dies_after: u32::MAX,
    lies: 0,
};

fn seed(info: &Info) -> Peer {
    let mut peer = Peer::default();
    peer.pieces = Pieces::all(info.pieces.len() as u32);
    peer.choked = false;
    peer
}

struct Remote {
    manner: Manner,
    /// What is on its way to it.
    orders: VecDeque<(Order, Instant)>,
    queue: VecDeque<(Block, Instant)>,
    /// The block being sent, and when its second half comes.
    sending: Option<(Block, Option<Ticket>, Instant)>,
    sent: u32,
    /// Blocks it sent that it was not known to be asked for.
    unasked: u32,
    /// When it is done with what it has sent.
    free: Instant,
}

impl Remote {
    fn new(manner: Manner, now: Instant) -> Remote {
        Remote {
            manner,
            orders: VecDeque::new(),
            queue: VecDeque::new(),
            sending: None,
            sent: 0,
            unasked: 0,
            free: now,
        }
    }
}

struct Player {
    film: TorrentId,
    reader: ReaderId,
    at: u64,
    got: u64,
    /// Bytes it wants at once, and then per millisecond. All there is if the rate is zero.
    buffer: u64,
    rate: u64,
    since: Instant,
    /// When it last got something or did not want to.
    fed: Instant,
    /// When it was given bytes that are not those of the film.
    deceived: Option<Instant>,
    paused: bool,
}

/// A torrent and those who send it.
struct Film {
    info: Rc<Info>,
    peers: Peers,
    remotes: Vec<Remote>,
    schedule: Schedule,
    /// Bytes that peers sent, and of which blocks.
    sent: u64,
    seen: BTreeSet<(u32, u32)>,
}

struct World {
    now: Instant,
    cache: Cache,
    films: BTreeMap<TorrentId, Film>,
    players: Vec<Player>,
    ticks: u32,
    /// The blocks there ever was room for: after a change slabs empty one by one.
    most: u32,
}

const TORRENT: TorrentId = 1;

/// Most tests have only one film.
impl Deref for World {
    type Target = Film;

    fn deref(&self) -> &Film {
        &self.films[&TORRENT]
    }
}

impl DerefMut for World {
    fn deref_mut(&mut self) -> &mut Film {
        self.film(TORRENT)
    }
}

impl World {
    /// `piece` and `cache` in blocks.
    fn new(blocks: u64, piece: u32, cache: u32, manners: &[Manner]) -> World {
        let mut world = World {
            now: Instant::now(),
            cache: Cache::new((cache * BLOCK) as usize),
            films: BTreeMap::new(),
            players: Vec::new(),
            ticks: 0,
            most: cache,
        };
        world.insert(TORRENT, blocks, piece, manners);
        world
    }

    fn insert(&mut self, id: TorrentId, blocks: u64, piece: u32, manners: &[Manner]) {
        let info = Rc::new(info(id, blocks * B - 5000, piece * BLOCK));
        self.cache.insert(id, Rc::clone(&info));
        let film = Film {
            info,
            peers: Peers::new(),
            remotes: Vec::new(),
            schedule: Schedule::default(),
            sent: 0,
            seen: BTreeSet::new(),
        };
        self.films.insert(id, film);
        for &manner in manners {
            self.join(id, manner);
        }
    }

    fn join(&mut self, film: TorrentId, manner: Manner) -> PeerId {
        let now = self.now;
        let film = self.film(film);
        let id = film.remotes.len() as PeerId;
        film.peers.insert(id, seed(&film.info));
        film.remotes.push(Remote::new(manner, now));
        id
    }

    fn film(&mut self, id: TorrentId) -> &mut Film {
        self.films.get_mut(&id).unwrap()
    }

    fn swarm(&mut self) -> Swarm<'_> {
        self.swarm_of(TORRENT)
    }

    fn swarm_of(&mut self, torrent: TorrentId) -> Swarm<'_> {
        let film = self.films.get_mut(&torrent).unwrap();
        Swarm {
            torrent,
            peers: &mut film.peers,
            cache: &mut self.cache,
            schedule: &mut film.schedule,
            now: self.now,
        }
    }

    /// First those whose readers wait.
    fn by_need(&self) -> Vec<TorrentId> {
        let mut ids: Vec<_> = self.films.keys().copied().collect();
        ids.sort_by_key(|&id| !self.cache.hungry(id));
        ids
    }

    fn plan(&mut self) {
        let shift = self.cache.plan(self.now);
        for id in self.by_need() {
            self.swarm_of(id).shift(shift);
        }
    }

    /// Hands the orders to the peers.
    fn post(&mut self) {
        for film in self.films.values_mut() {
            for order in film.schedule.orders.drain(..) {
                let (Order::Request(peer, _) | Order::Cancel(peer, _)) = order;
                let remote = &mut film.remotes[peer as usize];
                let due = self.now + remote.manner.round_trip;
                remote.orders.push_back((order, due));
            }
        }
    }

    fn play(&mut self, at: u64) -> usize {
        self.play_of(TORRENT, at)
    }

    fn play_of(&mut self, film: TorrentId, at: u64) -> usize {
        let end = self.films[&film].info.length;
        let reader = self.cache.open(film, at..end, end);
        self.cache.starve(reader, self.now);
        self.plan();
        self.players.push(Player {
            film,
            reader,
            at,
            got: 0,
            buffer: 0,
            rate: 0,
            since: self.now,
            fed: self.now,
            deceived: None,
            paused: false,
        });
        self.players.len() - 1
    }

    fn stop(&mut self, player: usize) {
        let player = self.players.remove(player);
        self.cache.close(player.reader);
        self.plan();
    }

    /// One millisecond.
    fn step(&mut self) {
        self.now += MS;
        while let Some((film, filled)) = self.cache.judged() {
            self.judged(film, filled);
        }
        self.post();
        for film in Vec::from_iter(self.films.keys().copied()) {
            for id in 0..self.films[&film].remotes.len() {
                self.serve(film, id);
            }
        }
        self.ticks += 1;
        if self.ticks.is_multiple_of(100) {
            // Its time is real, and here a second may pass in less than one hash takes.
            self.cache.hasher.rest();
            if self.cache.crowded() {
                self.plan();
            }
            for film in self.by_need() {
                for gone in self.swarm_of(film).tick() {
                    self.swarm_of(film).leave(gone);
                }
            }
            if self.ticks.is_multiple_of(1000) {
                let peers = self.films.values_mut().flat_map(|film| &mut film.peers);
                peers.for_each(|(_, peer)| _ = peer.measure());
                self.cache.measure();
                if self.cache.stores() {
                    self.plan();
                }
            }
        }
        for at in 0..self.players.len() {
            self.feed(at);
        }
        if !self.ticks.is_multiple_of(7) {
            return;
        }
        let mut owed = BTreeMap::new();
        for (&id, film) in &self.films {
            let wronged = film.peers.iter().find(|(_, peer)| peer.wronged());
            assert!(wronged.is_none(), "owes nothing: {wronged:?}");
            for (piece, life, begin) in film.peers.values().flat_map(Peer::owes) {
                *owed.entry((id, piece, life, begin)).or_insert(0) += 1;
            }
        }
        self.cache.check(&owed);
        assert!(self.cache.stats().slabs <= (self.most as usize).div_ceil(64));
    }

    /// Lets a peer send what it can by now, as a connection does with what it reads.
    fn serve(&mut self, film: TorrentId, id: usize) {
        let peer = id as PeerId;
        let now = self.now;
        loop {
            let remote = &mut self.film(film).remotes[id];
            while let Some((order, due)) = remote.orders.pop_front_if(|(_, due)| *due <= now) {
                match order {
                    Order::Request(_, block) => remote.queue.push_back((block, due)),
                    Order::Cancel(_, block) if !remote.manner.deaf => {
                        remote.queue.retain(|(queued, _)| *queued != block);
                    }
                    Order::Cancel(..) => {}
                }
            }
            if remote.sent >= remote.manner.dies_after && remote.sending.is_some() {
                return;
            }
            match remote.sending {
                None => {
                    let Some((block, due)) = remote.queue.pop_front() else {
                        return;
                    };
                    let Film { peers, remotes, .. } = self.film(film);
                    let mut ticket = None;
                    if peers.get(&peer).is_some_and(|peer| peer.asked(&block)) {
                        ticket = self.swarm_of(film).begin(peer, &block);
                    } else {
                        remotes[id].unasked += 1;
                    }
                    self.write(film, id, &block, ticket.as_ref(), 0..block.length / 2);
                    let remote = &mut self.film(film).remotes[id];
                    let Manner { rate, burst, .. } = remote.manner;
                    let mut time = Duration::from_micros(u64::from(block.length) * 1000 / rate);
                    time *= match remote.sent % burst {
                        0 => burst,
                        _ => 0,
                    };
                    remote.free = remote.free.max(due) + time + remote.manner.split;
                    remote.sending = Some((block, ticket, remote.free));
                }
                Some((block, ticket, due)) => {
                    if due > now {
                        return;
                    }
                    let rest = block.length / 2..block.length;
                    self.write(film, id, &block, ticket.as_ref(), rest);
                    let whose = self.film(film);
                    whose.remotes[id].sending = None;
                    whose.remotes[id].sent += 1;
                    whose.sent += u64::from(block.length);
                    whose.seen.insert((block.index, block.begin));
                    let filled = self.swarm_of(film).finish(peer, &block, ticket.as_ref());
                    self.judged(film, filled);
                    self.swarm_of(film).fill(peer);
                }
            }
            self.post();
        }
    }

    fn judged(&mut self, film: TorrentId, filled: Filled) {
        let liars = match filled {
            Filled::Verified(_, liars) => liars,
            Filled::Corrupt(_, senders) => {
                self.swarm_of(film).fill_all();
                Some(senders).filter(|s| s.len() == 1).unwrap_or_default()
            }
            _ => return,
        };
        for &liar in &liars {
            assert!(
                self.films[&film].remotes[liar as usize].manner.lies > 0,
                "{liar} is honest"
            );
            self.swarm_of(film).leave(liar);
            self.cache.distrust(film, liar);
        }
        if !liars.is_empty() || self.cache.has_goal(film) {
            self.plan();
        }
    }

    fn write(
        &mut self,
        film: TorrentId,
        id: usize,
        block: &Block,
        ticket: Option<&Ticket>,
        part: std::ops::Range<u32>,
    ) {
        let Film { info, remotes, .. } = &self.films[&film];
        let start = u64::from(block.index) * u64::from(info.piece_length) + u64::from(block.begin);
        let remote = &remotes[id];
        let lies = remote.manner.lies;
        let lie = u8::from(lies > 0 && (remote.sent + 1).is_multiple_of(lies));
        if let Some(slot) = ticket.and_then(|ticket| self.cache.buffer(ticket)) {
            for at in part {
                slot[at as usize] = content(film, start + u64::from(at)) ^ lie;
            }
        }
    }

    /// Gives a player what is there and checks every byte.
    fn feed(&mut self, at: usize) {
        let player = &mut self.players[at];
        let film = &self.films[&player.film];
        let honest = !film.remotes.iter().any(|remote| remote.manner.lies > 0);
        let mut wanted = u64::MAX;
        if player.rate > 0 {
            let time = (self.now - player.since).as_millis() as u64;
            wanted = (player.buffer + player.rate * time).saturating_sub(player.got);
        }
        if player.paused || wanted == 0 {
            player.fed = self.now;
            self.cache.block_reader(player.reader, self.now);
            return;
        }
        let mut slices = [IoSlice::new(&[]); SLICES];
        let count = self.cache.ready(player.reader, &mut slices);
        let mut given = 0;
        for slice in &slices[..count] {
            let slice = &slice[..slice.len().min((wanted - given) as usize)];
            // Every byte would take most of the time of the test: a word at both ends of a slice
            // tells blocks and places apart as well.
            for i in (0..slice.len().min(8)).chain(slice.len().saturating_sub(8)..slice.len()) {
                let place = player.at + given + i as u64;
                if slice[i] != content(player.film, place) {
                    assert!(!honest, "wrong byte at {place}");
                    player.deceived.get_or_insert(self.now);
                }
            }
            given += slice.len() as u64;
        }
        if given == 0
            && let Some((_, stored)) = self.cache.stored(player.reader)
        {
            given = (stored.end - stored.start).min(wanted);
        }
        if given > 0 {
            player.at += given;
            player.got += given;
            player.fed = self.now;
            if self.cache.advance(player.reader, given) {
                self.plan();
            }
        } else if player.at < film.info.length {
            self.cache.starve(player.reader, self.now);
            if !self.cache.admitted(player.reader) {
                self.plan();
            }
        }
    }

    /// Runs until a player has got so many blocks. It must not wait for longer than `patience`.
    fn watch(&mut self, player: usize, blocks: u64, patience: Duration) {
        let end = self.players[player].got + blocks * B;
        while self.players[player].got < end && self.players[player].at < self.info.length {
            self.step();
            let waits = self.now - self.players[player].fed;
            assert!(
                !self.cache.closed(self.players[player].reader),
                "the player is thrown out"
            );
            assert!(
                waits < patience,
                "nothing for {waits:?} at {}",
                self.players[player].at
            );
        }
    }

    fn run(&mut self, time: Duration) {
        let end = self.now + time;
        while self.now < end {
            self.step();
        }
    }
}

/// Sizes of a piece and of the cache, as MiB of the real ones.
const SIZES: [(u32, u32); 6] = [(4, 16), (4, 32), (4, 64), (16, 16), (16, 32), (16, 64)];
const PATIENCE: Duration = Duration::from_secs(3);

/// A player goes back a little when the cache is full of what lies ahead of it.
#[test]
fn a_step_back_does_not_hang() {
    for (piece, cache) in SIZES {
        for step in [5, 7, 10, 14, 21] {
            let mut world = World::new(400, piece, cache, &[FAST; 8]);
            let player = world.play(103 * B);
            world.watch(player, 10, PATIENCE);
            world.players[player].paused = true;
            world.run(500 * MS);
            let back = world.players[player].at - step * B;
            world.stop(player);
            let player = world.play(back);
            world.watch(player, 40, PATIENCE);
        }
    }
}

/// Players on pause do not take the cache from the one that plays, even when they are more than
/// the pieces that fit.
#[test]
fn paused_players_do_not_starve_the_one_that_plays() {
    for (piece, cache) in SIZES {
        for paused in [1, 2, 3, 5] {
            let mut world = World::new(400, piece, cache, &[FAST; 8]);
            for i in 0..paused {
                let player = world.play((i + 1) * 60 * B + 3 * B);
                world.watch(player, 1, PATIENCE);
                world.players[player].paused = true;
            }
            let player = world.play(0);
            world.watch(player, 200, PATIENCE);
        }
    }
}

/// Many players at once, all of them hungry, take turns.
#[test]
fn hungry_players_all_get_on() {
    for (piece, cache) in SIZES {
        let mut world = World::new(200, piece, cache, &[FAST; 4]);
        for i in 0..5 {
            world.play(i * 37 * B);
        }
        for _ in 0..20_000 {
            world.step();
            if world
                .players
                .iter()
                .all(|player| player.at == world.info.length)
            {
                break;
            }
        }
        for player in &world.players {
            assert_eq!(player.at, world.info.length, "piece {piece}, cache {cache}");
        }
    }
}

/// Seeks faster than data comes, mostly between three places.
#[test]
fn quick_seeks_lose_nothing() {
    let slow = Manner {
        rate: 1250,
        round_trip: 50 * MS,
        ..FAST
    };
    for seed in 0..4 {
        for (piece, cache) in SIZES {
            for manner in [FAST, slow, Manner { deaf: true, ..slow }] {
                println!(
                    "seed {seed}, piece {piece}, cache {cache}, deaf {}",
                    manner.deaf
                );
                let mut random = Random(seed);
                let mut world = World::new(400, piece, cache, &[manner; 8]);
                let spots = [0, 1, 2].map(|i| i * 100 * B + random.below(4 * B));
                for i in 0..40 {
                    let at = match i % 7 {
                        0 => random.below(390 * B),
                        _ => spots[i % 3],
                    };
                    let player = world.play(at);
                    match random.below(4) {
                        0 => {}
                        1 => world.run(Duration::from_millis(random.below(70))),
                        2 => world.watch(player, 1, PATIENCE),
                        _ => world.watch(player, 6, PATIENCE),
                    }
                    world.stop(player);
                }
            }
        }
    }
}

/// Blocks come in halves; between them the player leaves the piece and returns to it.
#[test]
fn halves_of_blocks_do_not_mix_lives_of_a_piece() {
    for (piece, cache) in SIZES {
        for deaf in [false, true] {
            let halves = Manner {
                split: 150 * MS,
                deaf,
                ..FAST
            };
            let mut world = World::new(600, piece, cache, &[halves; 4]);
            for i in 0..12 {
                let (here, there) = ((40 + i * 20) * B, (590 - i * 10) * B);
                let player = world.play(here);
                world.run(75 * MS);
                world.stop(player);
                let player = world.play(there);
                world.run(15 * MS);
                world.stop(player);
                let player = world.play(here);
                // Those who heed no cancel send first what they were asked for before.
                world.watch(player, 12, PATIENCE * if deaf { 3 } else { 1 });
                world.stop(player);
                world.run(300 * MS);
            }
        }
    }
}

/// Peers that die in the middle of a block hold nothing up for longer than it takes to notice.
#[test]
fn silent_peers_are_worked_around() {
    let dying = |blocks| Manner {
        dies_after: blocks,
        ..FAST
    };
    let mut world = World::new(400, 16, 64, &[FAST, dying(0), dying(3), dying(20), FAST]);
    let player = world.play(0);
    // A block may go from one that dies to another.
    world.watch(player, 390, Duration::from_secs(7));
    world.stop(player);
    world.play(0);
    world.players[0].paused = true;
    world.run(Duration::from_secs(40));
    assert_eq!(world.peers.keys().copied().collect::<Vec<_>>(), [0, 4]);
}

/// What nobody had the time to read is not late, however quick the peers are.
#[test]
fn a_busy_thread_makes_no_peer_late() {
    let mut world = World::new(4000, 16, 512, &[FAST; 2]);
    world.play(0);
    world.run(Duration::from_millis(250));
    world.now += 60 * MS;
    world.swarm().tick();
    assert_eq!(world.schedule.repeats, 0);
}

/// A peer that chokes us and lets us in again all the time, dropping what it was asked for, does
/// not get the nearest blocks each time.
#[test]
fn a_peer_that_flaps_holds_up_nobody() {
    let far = Manner {
        rate: 1000,
        round_trip: 30 * MS,
        ..FAST
    };
    let mute = Manner {
        dies_after: 0,
        ..far
    };
    for fast in [false, true] {
        let mut world = World::new(400, 16, 64, &[mute, far, far]);
        let player = world.play(0);
        while world.players[player].at < world.info.length {
            world.step();
            world.swarm().choke(0, fast);
            let owed: Vec<_> = world.peers[&0].owes().collect();
            for (index, _, begin) in owed.into_iter().filter(|_| fast) {
                let block = Block {
                    index,
                    begin,
                    length: BLOCK,
                };
                world.swarm().reject(0, &block);
            }
            world.swarm().unchoke(0);
            let waits = world.now - world.players[player].fed;
            assert!(waits < 500 * MS, "nothing for {waits:?}, fast {fast}");
        }
    }
}

/// How many blocks the first peer is waited for.
fn owed(world: &World) -> usize {
    world.peers[&0].owes().count()
}

/// A peer that lets us in is asked at once. If it chokes and lets us in again right away, that
/// waits for the next tick: it can do so as often as it likes.
#[test]
fn a_peer_that_lets_us_in_again_is_asked_at_the_next_tick() {
    let mut world = World::new(400, 16, 64, &[FAST]);
    world.play(0);
    world.swarm().choke(0, false);
    world.swarm().unchoke(0);
    assert_eq!(owed(&world), 2);
    world.swarm().choke(0, false);
    world.swarm().unchoke(0);
    assert_eq!(owed(&world), 0);
    world.swarm().tick();
    assert!(owed(&world) > 0);
}

const ONLY: Block = Block {
    index: 0,
    begin: 0,
    length: BLOCK - 5000,
};

/// It was asked for a block twice, and answers once another peer sends that as well.
#[test]
fn a_peer_that_has_answered_is_not_waited_for() {
    let mut world = World::new(1, 1, 16, &[FAST; 2]);
    let player = world.play(0);
    world.stop(player);
    world.play(0);
    assert_eq!(world.schedule.orders.len(), 3, "asked, cancelled, asked");
    assert!(world.swarm().begin(1, &ONLY).is_some());
    assert!(world.swarm().begin(0, &ONLY).is_none());
    world.swarm().finish(0, &ONLY, None);
    assert_eq!(owed(&world), 0);
}

/// However much else it sends.
#[test]
fn what_a_peer_does_not_send_is_asked_of_another() {
    let mut world = World::new(1, 1, 16, &[FAST; 2]);
    let units = std::iter::once(0..world.info.length).collect();
    let goal = Goal::new(&world.info, units, vec![false], vec![false]);
    world.cache.pursue(TORRENT, goal);
    world.plan();
    assert_eq!(owed(&world), 1);
    let other = Block {
        begin: BLOCK,
        ..ONLY
    };
    for _ in 0..101 {
        world.now += 100 * MS;
        world.swarm().finish(0, &other, None);
        world.swarm().tick();
    }
    assert_eq!(world.peers[&1].owes().count(), 1);
}

/// The first has all the room as the others come, and the peers of each are slow.
#[test]
fn downloads_do_not_wait_for_each_other() {
    let slow = Manner { rate: 300, ..FAST };
    for sizes in [
        &[1, 4][..],
        &[4, 1],
        &[4, 16],
        &[8, 20],
        &[4, 4, 4],
        &[1, 4, 16],
    ] {
        let mut world = World::new(1, 1, 64, &[]);
        for (film, &piece) in (2..).zip(sizes) {
            world.insert(film, 800, piece, &[slow; 4]);
            let info = Rc::clone(&world.films[&film].info);
            let length = u64::from(info.piece_length);
            let starts = (0..info.length).step_by(length as usize);
            let units = starts.map(|at| at..(at + length).min(info.length));
            let none = vec![false; info.pieces.len()];
            let goal = Goal::new(&info, units.collect(), none.clone(), none);
            world.cache.pursue(film, goal);
            world.plan();
            world.step();
        }
        // Alone each would take 11 seconds.
        while world.cache.stores() {
            world.step();
            assert!(world.ticks < 12_000, "pieces of {sizes:?}");
            for film in world.by_need() {
                if let Ok(Some(unit)) = world.cache.next_write(film) {
                    let piece = unit as u32;
                    world.cache.written(film, unit, true);
                    world.cache.set_readable(film, piece..piece + 1, true);
                    world.plan();
                }
            }
        }
    }
}

/// A piece that is new to a peer is asked for at once. One it is known to have is not, even if it
/// has refused that before: the two could go on forever, and so it waits for the next tick.
#[test]
fn a_piece_a_peer_names_again_is_no_news() {
    let mut world = World::new(400, 4, 64, &[FAST]);
    let pieces = world.info.pieces.len() as u32;
    world.peers.get_mut(&0).unwrap().pieces = Pieces::default();
    world.play(0);
    assert_eq!(owed(&world), 0);
    world.swarm().have(0, 0, pieces);
    assert_eq!(owed(&world), 4);
    let asked: Vec<_> = world.peers[&0].owes().collect();
    for (index, _, begin) in asked {
        let block = Block {
            index,
            begin,
            length: BLOCK,
        };
        world.swarm().reject(0, &block);
    }
    world.swarm().have(0, 0, pieces);
    assert_eq!(owed(&world), 0);
    world.swarm().tick();
    assert_eq!(owed(&world), 4);
}

/// A piece that is wrong is fetched again, and who was given some of it is told.
#[test]
fn wrong_pieces_are_fetched_again() {
    for threaded in [false, true] {
        wrong_pieces(threaded);
    }
}

fn wrong_pieces(threaded: bool) {
    let liar = Manner { lies: 1, ..FAST };
    let mut world = World::new(100, 4, 32, &[liar]);
    world.cache.hasher.turn(threaded);
    let player = world.play(0);
    while !world.cache.closed(world.players[player].reader) {
        world.step();
        assert!(
            world.players[player].at <= 4 * B,
            "a wrong piece was given whole"
        );
        assert!(world.ticks < 10_000, "nobody is told");
    }
    assert!(world.peers.is_empty(), "the only sender is not to blame");
    world.stop(player);
    world.join(TORRENT, FAST);
    world.remotes[0].manner.lies = 0;
    let player = world.play(0);
    world.watch(player, 100, PATIENCE);
}

/// One liar among ten is found out by the first piece it spoils, and the others stay. A player is
/// cut off if and only if it may have been given something wrong.
#[test]
fn a_liar_in_a_swarm_is_found() {
    let honest = Manner {
        rate: 1000,
        round_trip: 50 * MS,
        ..FAST
    };
    let cases = [(1, 64), (1, 256), (10, 64), (100, 64)];
    for (at, (lies, piece)) in cases.into_iter().cycle().take(2 * cases.len()).enumerate() {
        let threaded = at >= cases.len();
        println!("one block in {lies} is wrong, pieces of {piece} blocks, {threaded}");
        let mut manners = [honest; 10];
        manners[3].lies = lies;
        let mut world = World::new(4000, piece, 1024, &manners);
        world.cache.hasher.turn(threaded);
        let mut player = world.play(0);
        world.players[player].rate = 2500;
        let (mut cut, mut stalled) = (0, Duration::ZERO);
        while world.players[player].at < 3000 * B {
            world.step();
            stalled = stalled.max(world.now - world.players[player].fed);
            if world.cache.closed(world.players[player].reader) {
                cut += 1;
                let at = world.players[player].at;
                world.stop(player);
                player = world.play(at);
                world.players[player].rate = 2500;
            }
        }
        let deceived = world.players[player].deceived;
        assert!(deceived.is_none(), "nobody told the player");
        assert!(!world.peers.contains_key(&3), "the liar is still there");
        assert_eq!(world.peers.len(), 9, "honest peers were left");
        assert!(cut <= 1, "cut off {cut} times");
        assert!(stalled < 2 * PATIENCE, "stalled for {stalled:?}");
    }
}

/// Liars who are half of the peers or more and agree on what to say can only be told from the rest
/// one by one.
#[test]
fn many_liars_are_found_too() {
    for (liars, peers) in [(1, 2), (2, 6), (3, 5), (4, 7)] {
        println!("{liars} of {peers} lie");
        let honest = Manner { rate: 1000, ..FAST };
        let mut manners = vec![honest; peers];
        for manner in &mut manners[..liars] {
            manner.lies = 1;
        }
        let mut world = World::new(400, 64, 256, &manners);
        let mut player = world.play(0);
        let mut cut = 0;
        while world.players[player].at < world.info.length {
            world.step();
            if world.cache.closed(world.players[player].reader) {
                cut += 1;
                let at = world.players[player].at;
                world.stop(player);
                player = world.play(at);
            }
            assert!(world.ticks < 20_000, "at {}", world.players[player].at);
        }
        assert!(cut <= 1, "cut off {cut} times");
        let left: Vec<usize> = world.peers.keys().map(|&id| id as usize).collect();
        assert_eq!(left, Vec::from_iter(liars..peers));
    }
}

/// The end of a piece is given before the piece can be checked; that it is wrong is found out all
/// the same, though the player has gone on.
#[test]
fn a_piece_given_in_part_is_checked() {
    let manner = Manner { rate: 1000, ..FAST };
    let liar = Manner { lies: 1, ..manner };
    let mut world = World::new(2000, 256, 1024, &[liar, manner, manner]);
    let player = world.play(250 * B);
    world.players[player].rate = 1000;
    while !world.cache.closed(world.players[player].reader) {
        world.step();
        assert!(world.ticks < 5000, "nobody is told");
    }
    assert!(world.players[player].at > 256 * B, "it had not gone on");
    // Even with no reader left the liar is found.
    world.stop(player);
    world.run(Duration::from_secs(5));
    assert_eq!(world.peers.keys().copied().collect::<Vec<_>>(), [1, 2]);
}

/// Nobody watches for long enough to have a piece checked, and yet the liar is found.
#[test]
fn a_liar_is_found_by_short_views() {
    let manner = Manner {
        rate: 3000,
        round_trip: 50 * MS,
        ..FAST
    };
    let liar = Manner { lies: 1, ..manner };
    let mut world = World::new(8192, 1024, 4096, &[manner, liar, manner, manner]);
    for i in 0..8 {
        let player = world.play((i * 3 % 7 * 1024 + 960) * B);
        world.players[player].rate = 2500;
        world.run(Duration::from_millis(1200));
        world.stop(player);
    }
    assert_eq!(world.peers.keys().copied().collect::<Vec<_>>(), [0, 2, 3]);
}

/// Of 25 peers 5 hang one after another and 5 are ten times slower. A player that has buffered one
/// second of the film before it starts never waits, and little is sent twice.
#[test]
fn bad_peers_do_not_stop_a_player() {
    let good = Manner {
        rate: 1000,
        round_trip: 50 * MS,
        ..FAST
    };
    for (piece, seed) in [(256, 0), (256, 1), (1024, 2), (64, 3)] {
        println!("pieces of {piece} blocks, seed {seed}");
        let mut random = Random(seed);
        let mut manners = [good; 25];
        for (at, manner) in manners.iter_mut().enumerate() {
            match at % 5 {
                0 => manner.dies_after = random.below(200) as u32,
                1 => manner.rate = good.rate / 10,
                _ => {}
            }
        }
        let mut world = World::new(6400, piece, 4096, &manners);
        let player = world.play(0);
        let (rate, length) = (5000, world.info.length);
        world.players[player].buffer = rate * 1000;
        world.players[player].rate = rate;
        let mut started = None;
        while world.players[player].got < length {
            world.step();
            let got = world.players[player].got;
            if got >= rate * 1000 {
                let started = *started.get_or_insert(world.now);
                let played = rate * (world.now - started).as_millis() as u64;
                assert!(got >= played.min(length), "the film stops at {got}");
            }
        }
        let start = started.map_or(Duration::MAX, |at| at - world.players[player].since);
        assert!(start < Duration::from_secs(2), "it starts after {start:?}");
        assert!(
            world.sent <= length / 100 * 105,
            "{} bytes sent",
            world.sent
        );
    }
}

/// The index at the end of a file stays while the start plays.
#[test]
fn the_end_of_a_file_once_read_is_kept() {
    let mut world = World::new(400, 16, 64, &[FAST; 4]);
    let end = world.info.length;
    let player = world.play(end - 3 * B);
    world.watch(player, 3, PATIENCE);
    world.stop(player);
    let player = world.play(0);
    world.watch(player, 200, PATIENCE);
    let sent = world.sent;
    let index = world.play(end - 3 * B);
    let mut slices = [IoSlice::new(&[]); SLICES];
    let count = world.cache.ready(world.players[index].reader, &mut slices);
    let given: usize = slices[..count].iter().map(|slice| slice.len()).sum();
    assert_eq!(given as u64, 3 * B);
    assert_eq!(world.sent, sent);
}

/// After a seek the first block is there about as soon as a peer can send one, however long the
/// queues had grown.
#[test]
fn a_seek_does_not_wait_behind_old_requests() {
    let manner = Manner {
        rate: 1250,
        round_trip: 50 * MS,
        ..FAST
    };
    let mut world = World::new(3000, 64, 1024, &[manner; 25]);
    let player = world.play(0);
    world.run(400 * MS);
    world.stop(player);
    let player = world.play(2000 * B + 10 * 1000);
    let start = world.now;
    world.watch(player, 1, PATIENCE);
    let first = world.now - start;
    assert!(first <= 90 * MS, "the first block took {first:?}");
    world.watch(player, 64, PATIENCE);
    let more = world.now - start;
    assert!(more <= 250 * MS, "the first MiB took {more:?}");
}

/// Nor does it wait for what was asked for on the way and is still wanted, but later.
#[test]
fn many_seeks_are_all_quick() {
    let manner = Manner {
        rate: 1250,
        round_trip: 50 * MS,
        ..FAST
    };
    let mut world = World::new(8192, 256, 4096, &[manner; 25]);
    let mut random = Random(5);
    for _ in 0..20 {
        let player = world.play(random.below(7900) * B + 777);
        let start = world.now;
        world.watch(player, 64, PATIENCE);
        let time = world.now - start;
        assert!(time <= 120 * MS, "the first MiB took {time:?}");
        world.watch(player, 192, PATIENCE);
        world.stop(player);
    }
}

/// Nor for peers so slow that every seek comes before their first block, and that send what was
/// cancelled all the same.
#[test]
fn seeks_do_not_wait_for_peers_too_slow_to_be_known() {
    let good = Manner {
        rate: 1250,
        round_trip: 50 * MS,
        ..FAST
    };
    let slow = Manner {
        rate: 60,
        round_trip: 300 * MS,
        deaf: true,
        ..FAST
    };
    let mut manners = [good; 20];
    manners[..5].fill(slow);
    let mut world = World::new(16384, 16, 4096, &manners);
    let mut random = Random(7);
    let player = world.play(0);
    world.watch(player, 1024, PATIENCE);
    world.stop(player);
    for _ in 0..20 {
        world.run(300 * MS);
        let player = world.play(random.below(15000) * B);
        let start = world.now;
        world.watch(player, 256, PATIENCE);
        let time = world.now - start;
        assert!(time <= 450 * MS, "4 MiB took {time:?}");
        world.stop(player);
    }
}

/// At the start nobody is known, and the first to be asked may be the slowest.
#[test]
fn the_first_block_does_not_wait_for_a_slow_peer() {
    let far = |round_trip| Manner {
        rate: 1250,
        round_trip,
        ..FAST
    };
    let mut world = World::new(
        1000,
        16,
        256,
        &[far(2000 * MS), far(190 * MS), far(190 * MS)],
    );
    let player = world.play(0);
    let start = world.now;
    world.watch(player, 1, PATIENCE);
    let first = world.now - start;
    assert!(first <= 700 * MS, "the first block took {first:?}");
}

/// The queue of a peer grows to what its speed and distance need, and not much further.
#[test]
fn queues_follow_the_speed_of_a_peer() {
    for (rate, round_trip) in [(150, 50), (1250, 50), (6000, 100), (30_000, 100), (4000, 2)] {
        let manner = Manner {
            rate,
            round_trip: Duration::from_millis(round_trip),
            ..FAST
        };
        let mut world = World::new(2000.max(rate * 6000 / B), 64, 1024, &[manner]);
        world.peers.get_mut(&0).unwrap().limit(250);
        world.play(0);
        world.run(Duration::from_secs(3));
        let before = world.sent;
        world.run(Duration::from_secs(2));
        let speed = (world.sent - before) / 2000;
        assert!(speed * 10 >= rate * 9, "{speed} of {rate}");
        let queued = world.peers[&0].owes().count() as u64 * B / rate;
        assert!(queued <= 800 + round_trip, "{rate}: {queued} ms are queued");
    }
}

/// Of peers that are far and fast much is on its way at every seek. What comes in spite of a
/// cancel is still what they were asked for, and they do not send it again.
#[test]
fn seeks_do_not_make_fast_peers_repeat_themselves() {
    let manner = Manner {
        rate: 12_000,
        round_trip: 100 * MS,
        ..FAST
    };
    let mut world = World::new(16384, 256, 4096, &[manner; 2]);
    world.peers.values_mut().for_each(|peer| peer.limit(250));
    let mut player = world.play(0);
    world.run(Duration::from_secs(3));
    for _ in 0..20 {
        let at = world.players[player].at + 600 * B;
        world.stop(player);
        player = world.play(at);
        world.watch(player, 64, PATIENCE);
    }
    let unasked: Vec<u32> = world.remotes.iter().map(|remote| remote.unasked).collect();
    assert_eq!(unasked, [0, 0]);
    assert_eq!(world.sent.div_ceil(B), world.seen.len() as u64);
}

/// Two peers that send in bursts share what is needed first evenly: neither seems slow or fast by
/// where in a burst it is.
#[test]
fn bursts_do_not_hide_the_speed_of_a_peer() {
    let manner = Manner {
        rate: 12_000,
        round_trip: 100 * MS,
        burst: 90,
        ..FAST
    };
    let mut world = World::new(16384, 256, 4096, &[manner; 2]);
    world.peers.values_mut().for_each(|peer| peer.limit(250));
    let mut player = world.play(0);
    world.run(Duration::from_secs(3));
    for _ in 0..20 {
        let at = world.players[player].at + 600 * B;
        world.stop(player);
        player = world.play(at);
        let start = world.now;
        world.watch(player, 128, PATIENCE);
        // Another burst would be 120 ms more.
        let time = world.now - start;
        assert!(time <= 200 * MS, "2 MiB took {time:?}");
    }
}
