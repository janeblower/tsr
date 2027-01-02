//! Runs made up from a seed: peers come, lie, choke, fall silent and leave, readers jump and pause,
//! films and the room for them come and go, and disks fail. Whatever happens, readers get the right
//! bytes, nobody waits for long while one honest peer is there, and the limit holds.
//!
//! `CHAOS_SEED` names the first run, and `CHAOS_SECONDS` for how long others follow it.

use std::env;
use std::ops::Range;
use std::thread;

use super::*;
use crate::Time;
use crate::cache::pieces_of;
use crate::quota::Quota;

const SECOND: Duration = Duration::from_secs(1);
/// Nobody waits for longer than this. Readers that do not all fit take turns.
const LONG: Duration = Duration::from_secs(60);
/// Who was given wrong bytes and reads on is told within this.
const TOLD: Duration = Duration::from_secs(15);
/// A film nobody reads or stores is closed.
const IDLE: Duration = Duration::from_secs(30);

/// Where a film is stored.
struct Disk {
    units: Rc<[Range<u64>]>,
    saved: Vec<bool>,
    readable: Vec<bool>,
    writing: Option<(usize, Instant)>,
    /// It fails until then.
    fails: Option<Instant>,
}

struct Chaos {
    world: World,
    random: Random,
    disks: BTreeMap<TorrentId, Disk>,
    /// Of each film the peer that is honest and stays, and since when.
    honest: BTreeMap<TorrentId, (PeerId, Instant)>,
    /// When a film was last read or stored.
    used: BTreeMap<TorrentId, Instant>,
    last: TorrentId,
}

/// Tells how to have the same run again.
struct Run(u64);

impl Drop for Run {
    fn drop(&mut self) {
        if thread::panicking() {
            let seed = self.0;
            eprintln!("again: CHAOS_SEED={seed} cargo test -p tsr-engine --lib chaos");
        }
    }
}

impl Chaos {
    fn new(seed: u64) -> Chaos {
        let mut random = Random(seed);
        let room = *random.pick(&[64, 128, 256, 1024]);
        let (blocks, piece) = Chaos::size(&mut random);
        let mut world = World::new(blocks, piece, room, &[]);
        world.cache.ahead = *random.pick(&[75, 100]);
        if random.one_in(3) {
            let (ahead, behind) = (45, 15);
            world.cache.time = Some(Time { ahead, behind });
        }
        if random.one_in(4) {
            world.cache.allowance = Quota::new(Some(4 << 20));
        }
        Chaos {
            world,
            random,
            disks: BTreeMap::new(),
            honest: BTreeMap::new(),
            used: BTreeMap::new(),
            last: TORRENT,
        }
    }

    /// Of a film and its pieces, in blocks.
    fn size(random: &mut Random) -> (u64, u32) {
        (5 + random.below(600), *random.pick(&[1, 4, 16, 64]))
    }

    /// A seed is the same run each time, on every machine. Returns a print of it.
    fn run(mut self) -> u64 {
        let mut print = 0_u64;
        let mut next = self.world.now;
        let end = next + 60 * SECOND;
        while self.world.now < end {
            if next <= self.world.now {
                next += Duration::from_millis(self.random.below(400));
                self.event();
            }
            self.step();
            let given = self.world.players.iter().map(|player| player.at);
            let sent = self.world.films.values().map(|film| film.sent);
            for number in given.chain(sent) {
                print = (print ^ number).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            }
        }
        self.settle();
        print
    }

    /// Nothing happens any more: all readers come to the end, and all is stored.
    fn settle(&mut self) {
        self.resize(256);
        for film in self.films() {
            self.trust(film);
        }
        for disk in self.disks.values_mut().filter(|disk| disk.fails.is_some()) {
            disk.fails = Some(self.world.now);
        }
        for player in &mut self.world.players {
            (player.paused, player.rate) = (false, 0);
        }
        let end = self.world.now + 4 * LONG;
        loop {
            self.step();
            let (left, stored) = (self.world.players.len(), self.disks.len());
            if left + stored == 0 {
                break;
            }
            assert!(
                self.world.now < end,
                "{left} still read, {stored} are not stored"
            );
        }
        for film in self.films() {
            self.remove(film);
        }
        self.world.step();
        assert_eq!(self.world.cache.stats().slabs, 0);
    }

    fn films(&self) -> Vec<TorrentId> {
        self.world.films.keys().copied().collect()
    }

    fn event(&mut self) {
        if self.world.films.is_empty() {
            self.add();
        }
        let films = self.films();
        let film = *self.random.pick(&films);
        let honest = self.honest.get(&film).map(|&(id, _)| id);
        let peers = self.world.films[&film].peers.keys().copied();
        let peers: Vec<PeerId> = peers.filter(|&id| Some(id) != honest).collect();
        let now = self.world.now;
        match self.random.below(20) {
            0 | 1 if self.world.players.len() < 6 => self.play(film),
            2..=5 if !self.world.players.is_empty() => {
                let at = self.random.below(self.world.players.len() as u64) as usize;
                let player = &mut self.world.players[at];
                match self.random.below(4) {
                    0 => self.world.stop(at),
                    1 => {
                        player.paused ^= true;
                        player.fed = now;
                    }
                    _ => {
                        let film = player.film;
                        self.world.stop(at);
                        self.play(film);
                    }
                }
            }
            6..=8 if peers.len() < 20 => self.join(film),
            9..=13 if !peers.is_empty() => {
                let peer = *self.random.pick(&peers);
                self.trouble(film, peer);
            }
            14 => {
                let room = *self.random.pick(&[64, 100, 128, 256, 1024]);
                self.resize(room);
            }
            15 if films.len() < 4 => self.add(),
            16 => self.remove(film),
            // No tracker knows of an honest one for a while.
            17 if let Some((peer, _)) = self.honest.remove(&film) => self.leave(film, peer),
            17 => self.trust(film),
            18 => match self.disks.get_mut(&film) {
                Some(disk) => disk.fails = Some(now + 10 * SECOND),
                None => self.store(film),
            },
            _ => {}
        }
    }

    fn play(&mut self, film: TorrentId) {
        let length = self.world.films[&film].info.length;
        // Often near where others are, the start and the end.
        let at = match self.random.below(4) {
            0 => 0,
            1 => length - 1 - self.random.below(3 * B),
            2 => length / 2 + self.random.below(20 * B),
            _ => self.random.below(length),
        };
        let at = at.min(length - 1);
        let player = self.world.play_of(film, at);
        let player = &mut self.world.players[player];
        player.rate = *self.random.pick(&[0, 500, 2500, 5000]);
        player.buffer = self.random.below(100) * B;
    }

    fn join(&mut self, film: TorrentId) {
        let random = &mut self.random;
        let manner = Manner {
            rate: *random.pick(&[60, 300, 1250, 4000, 12_000]),
            round_trip: Duration::from_millis(1 + random.below(400)),
            split: Duration::from_millis(random.below(150)) * u32::from(random.one_in(4)),
            burst: *random.pick(&[1, 1, 1, 30, 90]),
            deaf: random.one_in(4),
            dies_after: match random.one_in(5) {
                true => random.below(100) as u32,
                false => u32::MAX,
            },
            lies: match random.one_in(6) {
                true => 1 + random.below(20) as u32,
                false => 0,
            },
        };
        let whole = !random.one_in(3);
        let id = self.enter(film, manner);
        let Film { info, peers, .. } = self.world.film(film);
        if !whole {
            let bits = info.pieces.chunks(8).map(|_| self.random.below(256) as u8);
            let mut bits: Vec<u8> = bits.collect();
            let spare = bits.len() * 8 - info.pieces.len();
            *bits.last_mut().unwrap() &= 0xff << spare;
            peers.get_mut(&id).unwrap().pieces = Pieces::new(&bits);
        }
        self.world.swarm_of(film).unchoke(id);
    }

    fn enter(&mut self, film: TorrentId, manner: Manner) -> PeerId {
        let id = self.world.join(film, manner);
        self.world.film(film).peers.get_mut(&id).unwrap().choked = true;
        id
    }

    /// From now on there is an honest peer.
    fn trust(&mut self, film: TorrentId) {
        if !self.honest.contains_key(&film) {
            let manner = Manner {
                rate: 1000 + self.random.below(4000),
                round_trip: Duration::from_millis(1 + self.random.below(200)),
                ..FAST
            };
            let id = self.enter(film, manner);
            self.world.swarm_of(film).unchoke(id);
            self.honest.insert(film, (id, self.world.now));
        }
    }

    fn leave(&mut self, film: TorrentId, peer: PeerId) {
        self.world.swarm_of(film).leave(peer);
        let now = self.world.now;
        let remote = &mut self.world.film(film).remotes[peer as usize];
        *remote = Remote::new(remote.manner, now);
    }

    /// Something befalls a peer.
    fn trouble(&mut self, film: TorrentId, peer: PeerId) {
        let now = self.world.now;
        let choked = self.world.films[&film].peers[&peer].choked;
        let all = self.world.films[&film].info.pieces.len() as u32;
        let remote = &mut self.world.film(film).remotes[peer as usize];
        let asked = remote.queue.len() as u64;
        match self.random.below(8) {
            0 => self.leave(film, peer),
            1..=3 if choked => self.world.swarm_of(film).unchoke(peer),
            1 | 2 => {
                // With the fast extension it says what it will not send.
                let fast = self.random.one_in(2);
                let queued = remote.queue.drain(..).map(|(block, _)| block);
                let coming = remote
                    .orders
                    .drain(..)
                    .filter_map(|(order, _)| match order {
                        Order::Request(_, block) => Some(block),
                        Order::Cancel(..) => None,
                    });
                let refused: Vec<Block> = queued.chain(coming).collect();
                self.world.swarm_of(film).choke(peer, fast);
                for block in refused.iter().filter(|_| fast) {
                    self.world.swarm_of(film).reject(peer, block);
                }
            }
            3 => {
                let piece = self.random.below(all.into()) as u32;
                self.world.swarm_of(film).have(peer, piece, all);
            }
            4 => remote.free = now + Duration::from_millis(self.random.below(20_000)),
            5 => {
                remote.manner.rate = *self.random.pick(&[60, 1250, 12_000]);
                remote.manner.round_trip = Duration::from_millis(1 + self.random.below(2000));
            }
            // It answers in another order, or not at all.
            6 if asked > 0 => remote.queue.swap(0, self.random.below(asked) as usize),
            7 => _ = remote.queue.pop_front(),
            _ => {}
        }
    }

    fn resize(&mut self, room: u32) {
        self.world.most = self.world.most.max(room);
        self.world.cache.resize((room * BLOCK) as usize);
        self.world.plan();
    }

    fn add(&mut self) {
        self.last += 1;
        let (blocks, piece) = Chaos::size(&mut self.random);
        self.world.insert(self.last, blocks, piece, &[]);
        self.trust(self.last);
        if self.random.one_in(3) {
            self.store(self.last);
        }
    }

    fn remove(&mut self, film: TorrentId) {
        self.disks.remove(&film);
        self.honest.remove(&film);
        self.used.remove(&film);
        self.world.cache.remove(film);
        self.world.films.remove(&film);
        while let Some(at) = self.world.players.iter().position(|p| p.film == film) {
            assert!(self.world.cache.closed(self.world.players[at].reader));
            self.world.stop(at);
        }
    }

    fn store(&mut self, film: TorrentId) {
        let info = &self.world.films[&film].info;
        // Parts for S3 begin and end anywhere, as files do.
        let piece = u64::from(info.piece_length);
        let size = match self.random.one_in(2) {
            true => piece,
            false => (self.random.below(piece * 3 / 2)).max(B),
        };
        let starts = (0..info.length).step_by(size as usize);
        let units: Vec<_> = starts.map(|at| at..(at + size).min(info.length)).collect();
        let disk = Disk {
            saved: vec![false; units.len()],
            units: units.into(),
            readable: vec![false; info.pieces.len()],
            writing: None,
            fails: None,
        };
        self.disks.insert(film, disk);
        self.pursue(film);
    }

    fn pursue(&mut self, film: TorrentId) {
        let disk = &self.disks[&film];
        let units = Rc::clone(&disk.units);
        let info = &self.world.films[&film].info;
        let goal = Goal::new(info, units, disk.saved.clone(), disk.readable.clone());
        self.world.cache.pursue(film, goal);
        self.world.plan();
    }

    /// What the task that stores a film does.
    fn write(&mut self, film: TorrentId) {
        let now = self.world.now;
        let Some(disk) = self.disks.get_mut(&film) else {
            return;
        };
        let World { cache, films, .. } = &mut self.world;
        if let Some(until) = disk.fails {
            if until <= now {
                disk.fails = None;
                self.pursue(film);
            } else if disk.writing.take().is_some() || cache.storing(film).is_some_and(|s| !s.3) {
                cache.pause(film, true);
                self.world.plan();
            }
            return;
        }
        let Some((unit, due)) = disk.writing else {
            match cache.next_write(film) {
                Ok(unit) => {
                    let time = Duration::from_millis(self.random.below(300));
                    disk.writing = unit.map(|unit| (unit, now + time));
                }
                Err(_) => disk.fails = Some(now + 5 * SECOND),
            }
            return;
        };
        if due > now {
            return;
        }
        disk.writing = None;
        let bytes = disk.units[unit].clone();
        let data = cache.copy(film, bytes.clone());
        cache.written(film, unit, data.is_some());
        if let Some(data) = data {
            let same = |(at, byte): (u64, &u8)| *byte == content(film, at);
            assert!((bytes.start..).zip(&data).step_by(97).all(same), "stored");
            disk.saved[unit] = true;
            let length = films[&film].info.piece_length.into();
            for piece in pieces_of(&bytes, length) {
                let (start, end) = (u64::from(piece) * length, u64::from(piece + 1) * length);
                let mut units = disk.units.iter().zip(&disk.saved);
                if units.all(|(unit, &saved)| saved || unit.end <= start || end <= unit.start) {
                    disk.readable[piece as usize] = true;
                    cache.set_readable(film, piece..piece + 1, true);
                }
            }
        }
        if !cache.pursues(film) {
            cache.release_stored(film);
            self.disks.remove(&film);
        }
        self.world.plan();
    }

    fn step(&mut self) {
        let world = &mut self.world;
        if (world.ticks + 1).is_multiple_of(100) {
            world.cache.allowance.refill();
            world.cache.rush = world
                .by_need()
                .first()
                .is_some_and(|&film| world.cache.hungry(film));
        }
        world.step();
        for film in self.films() {
            self.write(film);
            let now = self.world.now;
            let read = self.world.players.iter().any(|player| player.film == film);
            let used = self.used.entry(film).or_insert(now);
            if read || self.disks.contains_key(&film) {
                *used = now;
            } else if now - *used > IDLE {
                self.remove(film);
            }
        }
        self.look();
    }

    fn look(&mut self) {
        let now = self.world.now;
        for (film, &(id, _)) in &self.honest {
            let film = &self.world.films[film];
            let peer = film.peers.get(&id).expect("an honest peer was left");
            let remote = &film.remotes[id as usize];
            let sending = remote.sending.iter().map(|(block, ..)| *block);
            let queued = remote.queue.iter().map(|(block, _)| *block);
            let sent = remote.orders.iter().map(|(order, _)| order);
            let orders = sent.chain(&film.schedule.orders);
            let asked = orders.filter_map(|order| match order {
                Order::Request(peer, block) if *peer == id => Some(*block),
                _ => None,
            });
            let owed: BTreeSet<_> = sending.chain(queued).chain(asked).map(place).collect();
            let forgotten = peer
                .owes()
                .find(|&(piece, _, begin)| !owed.contains(&(piece, begin)));
            assert_eq!(forgotten, None, "an honest peer is waited for in vain");
        }
        for at in (0..self.world.players.len()).rev() {
            let player = &self.world.players[at];
            let (film, place) = (player.film, player.at);
            if place == self.world.films[&film].info.length {
                self.world.stop(at);
                continue;
            }
            if self.world.cache.closed(player.reader) {
                // It was told, and comes again.
                self.world.stop(at);
                self.world.play_of(film, place);
                continue;
            }
            let Some(&(_, since)) = self.honest.get(&film) else {
                continue;
            };
            let waits = now - player.fed.max(since);
            let untold = player
                .deceived
                .map_or(Duration::ZERO, |at| now - at.max(since));
            assert!(untold < TOLD, "nobody tells of wrong bytes in {untold:?}");
            assert!(
                waits < LONG,
                "nothing of film {film} for {waits:?} at {place}"
            );
        }
        if self.world.ticks.is_multiple_of(500) {
            for (&film, Film { info, .. }) in &self.world.films {
                for index in self.world.cache.whole(film) {
                    let start = u64::from(index) * u64::from(info.piece_length);
                    let block = Block {
                        index,
                        begin: 0,
                        length: 8.min(info.length - start) as u32,
                    };
                    let [data, _] = self.world.cache.checked(film, &block).unwrap();
                    let same = |(at, byte): (u64, &u8)| *byte == content(film, at);
                    assert!((start..).zip(data).all(same), "peers would get wrong bytes");
                }
            }
        }
    }
}

impl Random {
    fn one_in(&mut self, count: u64) -> bool {
        self.below(count) == 0
    }

    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len() as u64) as usize]
    }
}

fn place(block: Block) -> (u32, u32) {
    (block.index, block.begin)
}

fn run(seed: u64) -> u64 {
    let _run = Run(seed);
    Chaos::new(seed).run()
}

#[test]
fn chaos_harms_nobody() {
    let number = |name| env::var(name).ok().map(|value| value.parse().unwrap());
    let (seed, seconds) = (number("CHAOS_SEED"), number("CHAOS_SECONDS"));
    let start = Instant::now();
    let few = if seed.or(seconds).is_none() { 3 } else { 1 };
    for (count, seed) in (0..).zip(seed.unwrap_or(0)..) {
        if count >= few && start.elapsed().as_secs() >= seconds.unwrap_or(0) {
            break;
        }
        run(seed);
    }
}

#[test]
fn a_seed_is_the_same_run_each_time() {
    assert_eq!(run(0), run(0));
}
