//! Which peer is asked for which block. Functions of the cache, the peers and the time, with no
//! I/O: what they decide comes out as [`Order`]s.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, VecDeque};
use std::ops::Range;
use std::time::{Duration, Instant};

use tsr_wire::peer::Block;
use tsr_wire::torrent::BLOCK;

use crate::cache::{Cache, Filled, PeerId, Shift, Ticket, TorrentId, Want};

/// The fewest blocks asked of a peer at a time, and the most besides those that are on their way.
const DEPTH: (u32, u32) = (2, 128);
const FIRST_DEPTH: u32 = 8;
/// A peer is asked for more once it lacks this many blocks, or half of what it should have.
const REFILL: u32 = 32;
/// The pace is the mean of about so many blocks, or of a round trip of them: they come in bursts.
const PACED: u32 = 16;
/// The round trip and the time for a block of a peer that has not sent any.
/// It is not to get what is needed first while others are known to be quick.
const UNKNOWN: (Duration, Duration) = (Duration::from_millis(300), Duration::from_millis(20));
/// If nobody else was there to ask for that, it is late this soon.
const GRACE: Duration = Duration::from_millis(50);
/// A block should wait about this long in the queue of a peer: longer, and an urgent one asked of
/// it comes late; shorter, and the peer runs dry.
const QUEUE: Duration = Duration::from_millis(250);
/// A peer that sends nothing for this long, or four round trips, loses what it was asked for.
const SILENCE: Duration = Duration::from_secs(2);
/// After this long its place goes to another peer.
const GONE: Duration = Duration::from_secs(30);
/// A request this old was lost, whatever else the peer sends. Once its block has begun to come it
/// is given until [`GONE`].
const LOST: Duration = Duration::from_secs(10);
/// A block that comes sooner than this is not asked of another peer too: about the time between
/// two ticks.
const SOON: Duration = Duration::from_millis(100);
/// One block may be repeated for so many received.
const REPEAT: u32 = 20;
/// The repeats put by at most: enough for the queues of a few peers that hang at once.
const MAX_SPARE: u32 = 64 * REPEAT;
/// How many cancelled requests are remembered, as their blocks may still come: a few full queues,
/// for seeks that follow each other at once.
const REMEMBERED: usize = 1024;

/// How fast a peer answers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pace {
    /// Blocks asked of it and not come, and the most it queues.
    pub waiting: u32,
    pub limit: u32,
    pub round_trip: Option<Duration>,
    /// The time between two blocks.
    pub per_block: Option<Duration>,
    /// It went silent or dropped requests.
    pub snubbed: bool,
}

/// The pieces a peer has.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pieces {
    bits: Vec<u8>,
    count: u32,
}

impl Pieces {
    /// Of a bitfield, checked to fit the torrent.
    pub fn new(bits: &[u8]) -> Pieces {
        Pieces {
            bits: bits.to_vec(),
            count: bits.iter().map(|byte| byte.count_ones()).sum(),
        }
    }

    pub fn all(pieces: u32) -> Pieces {
        let mut bits = vec![0xff; pieces.div_ceil(8) as usize];
        if let Some(last) = bits.last_mut() {
            *last <<= (8 - pieces % 8) % 8;
        }
        Pieces {
            bits,
            count: pieces,
        }
    }

    pub fn has(&self, piece: u32) -> bool {
        let byte = self.bits.get(piece as usize / 8);
        byte.is_some_and(|byte| byte << (piece % 8) & 0x80 != 0)
    }

    /// Adds a piece of a torrent of `pieces`, which it is checked to be one of. Says whether it
    /// is new.
    pub fn add(&mut self, piece: u32, pieces: u32) -> bool {
        self.bits.resize(pieces.div_ceil(8) as usize, 0);
        let new = !self.has(piece);
        self.count += u32::from(new);
        self.bits[piece as usize / 8] |= 0x80 >> (piece % 8);
        new
    }

    pub fn count(&self) -> u32 {
        self.count
    }
}

#[derive(Clone, Copy, Debug)]
struct Request {
    want: Want,
    at: Instant,
    /// Not waited for any more, though the block may still come.
    cancelled: bool,
    /// When the block began to come.
    begun: Option<Instant>,
    /// Another peer was asked for it first and is late.
    repeat: bool,
}

/// What the scheduler knows of a connected peer.
#[derive(Debug)]
pub struct Peer {
    pub pieces: Pieces,
    pub choked: bool,
    requests: VecDeque<Request>,
    /// Requests not cancelled.
    waiting: u32,
    /// How many of them there should be, and the most the peer takes.
    depth: u32,
    limit: u32,
    /// There was nothing to ask it for.
    starved: bool,
    /// It went silent or dropped requests, and until it sends a block is given only what no other
    /// has or what is needed last.
    snubbed: bool,
    /// Pieces it says it has and does not give.
    refused: BTreeSet<u32>,
    /// It has choked us since then, as seen by the ticks.
    choked_since: Option<Instant>,
    /// It has let us in since the last tick, and was asked at once then.
    let_in: bool,
    /// The shortest wait for a block.
    round_trip: Option<Duration>,
    /// The time between two blocks while it had more to send, of how many that is known, and when
    /// the last one came.
    pace: Option<Duration>,
    paced: u32,
    last: Option<Instant>,
    /// When the block it is sending was asked for, if nobody wants that any more.
    stale: Option<Instant>,
    /// It has owed us something and sent nothing since.
    silent: Option<Instant>,
    /// The same, but what nobody wants any more does not count.
    owes: Option<Instant>,
    /// Bytes of blocks since the last [`Peer::measure`], and per second before.
    received: u32,
    pub rate: u32,
    /// Bytes of blocks lately: every term of the slots counts half of the one before.
    pub given: u64,
    /// The same since it was connected.
    pub got: u64,
}

impl Default for Peer {
    fn default() -> Peer {
        Peer {
            pieces: Pieces::default(),
            choked: true,
            requests: VecDeque::new(),
            waiting: 0,
            depth: FIRST_DEPTH,
            limit: DEPTH.1,
            starved: false,
            snubbed: false,
            refused: BTreeSet::new(),
            choked_since: None,
            let_in: false,
            round_trip: None,
            pace: None,
            paced: 0,
            last: None,
            stale: None,
            silent: None,
            owes: None,
            received: 0,
            rate: 0,
            given: 0,
            got: 0,
        }
    }
}

pub type Peers = BTreeMap<PeerId, Peer>;

/// A message to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Request(PeerId, Block),
    Cancel(PeerId, Block),
}

/// What the scheduler keeps of a torrent, besides its peers.
pub struct Schedule {
    pub orders: Vec<Order>,
    /// Only grows: readers take turns by it.
    turn: usize,
    /// What may still be spent on repeats: a block received adds 1 to it, a repeat takes
    /// [`REPEAT`].
    spare: u32,
    /// Blocks asked of a second peer since that was last logged.
    pub repeats: u32,
}

impl Default for Schedule {
    fn default() -> Schedule {
        Schedule {
            orders: Vec::new(),
            turn: 0,
            spare: MAX_SPARE,
            repeats: 0,
        }
    }
}

/// A torrent as the scheduler sees it.
pub struct Swarm<'a> {
    pub torrent: TorrentId,
    pub peers: &'a mut Peers,
    pub schedule: &'a mut Schedule,
    pub cache: &'a mut Cache,
    pub now: Instant,
}

impl Peer {
    pub fn pacing(&self) -> Pace {
        Pace {
            waiting: self.waiting,
            limit: self.limit,
            round_trip: self.round_trip,
            per_block: self.pace,
            snubbed: self.snubbed,
        }
    }

    /// The peer says how many requests it queues.
    pub fn limit(&mut self, requests: u32) {
        self.limit = requests.max(1);
    }

    /// Bytes per second. To be called once in every second.
    pub fn measure(&mut self) -> u32 {
        self.rate = (self.rate + std::mem::take(&mut self.received)) / 2;
        self.rate
    }

    /// Forgets the first request for this block that `which` holds for.
    fn take(&mut self, block: &Block, which: impl Fn(&Request) -> bool) -> Option<Request> {
        let same = |request: &Request| request.want.block == *block && which(request);
        let request = self.requests.remove(self.requests.iter().position(same)?)?;
        self.waiting -= u32::from(!request.cancelled);
        Some(request)
    }

    /// How many blocks it should be asked for, if there are too few now.
    fn lacks(&self) -> Option<u32> {
        let depth = self.depth.min(self.limit);
        (!self.choked && self.waiting <= (depth / 2).max(depth.saturating_sub(REFILL)))
            .then_some(depth)
    }

    /// How long one more block would take to come. A peer behind its own pace is expected to
    /// lose as much time again: it may have stopped.
    fn due(&self, now: Instant) -> Duration {
        self.after(self.waiting + 1) + self.late(now)
    }

    /// The same if all that may be put off were.
    fn soonest(&self, now: Instant, later: impl Fn(&Request) -> bool) -> Duration {
        let live = self.requests.iter().filter(|request| !request.cancelled);
        let ahead = live.filter(|request| request.begun.is_some() || !later(request));
        self.after(ahead.count() as u32 + 1) + self.late(now)
    }

    fn late(&self, now: Instant) -> Duration {
        let taken = now.saturating_duration_since(self.owes.unwrap_or(now));
        if taken > self.after(1) {
            taken
        } else {
            Duration::ZERO
        }
    }

    /// How long the peer has had for the next block, one asked for `at` this time.
    fn taken(&self, at: Instant, now: Instant) -> Duration {
        let start = self.owes.map_or(at, |since| since.max(at));
        now.saturating_duration_since(start)
    }

    fn after(&self, blocks: u32) -> Duration {
        self.round_trip.unwrap_or(UNKNOWN.0) + self.pace.unwrap_or(UNKNOWN.1) * blocks
    }

    /// What it was asked for, how long each block may still take, and whether it is late. One that
    /// is is expected to take as long again, and one that is very late not to come.
    fn left(&self, now: Instant) -> impl Iterator<Item = (Want, Duration, bool)> {
        let live = self.requests.iter().filter(|request| !request.cancelled);
        live.zip(1..).map(move |(request, blocks)| {
            let taken = self.taken(request.at, now);
            let whole = match self.round_trip {
                Some(_) => self.after(blocks),
                None => GRACE + UNKNOWN.1 * blocks,
            };
            let left = match taken {
                _ if taken < whole => whole - taken,
                // It may have come and not be read yet: the thread has others to read from.
                _ if taken < SOON.max(whole * 2) => taken,
                _ => Duration::MAX,
            };
            (request.want, left, taken >= whole)
        })
    }

    /// As many as it has sent by the time it hears of a cancel, which come anyway.
    fn coming(&self) -> Range<u128> {
        let pace = self.pace.unwrap_or(UNKNOWN.1).as_micros().max(1);
        0..self.round_trip.unwrap_or_default().as_micros() / pace
    }

    /// Whether a block asked of this peer may be counted on.
    fn sends(&self) -> bool {
        !self.choked && !self.snubbed
    }

    /// Whether it was asked for some of this piece and has not sent that.
    pub fn owes_of(&self, piece: u32) -> bool {
        let mut live = self.requests.iter().filter(|request| !request.cancelled);
        live.any(|request| request.want.block.index == piece)
    }

    /// How many blocks it was asked for and has not sent.
    pub fn waiting(&self) -> u32 {
        self.waiting
    }

    /// How long it has choked us.
    pub fn choked_for(&self, now: Instant) -> Duration {
        self.choked_since
            .map_or(Duration::ZERO, |since| now.saturating_duration_since(since))
    }

    /// Whether the peer was asked for this block, cancelled since or not.
    pub fn asked(&self, block: &Block) -> bool {
        self.requests.iter().any(|r| r.want.block == *block)
    }

    /// Some of a block it was asked for has come.
    pub fn heard(&mut self, now: Instant) {
        if self.silent.is_some() {
            self.silent = Some(now);
        }
    }

    /// The peer starts to send a block it was asked for, into a piece of this generation. From
    /// here on it is waited for even if it was cancelled: no other peer is likely to be sooner.
    /// Says whether the block was asked for twice and is no longer waited for a second time.
    fn begin(&mut self, block: &Block, generation: u64, now: Instant) -> bool {
        let same = |request: &Request| request.want.block == *block;
        // What comes sooner than the round trip answers a request that was cancelled before.
        let old = |request: &Request| {
            let taken = now.saturating_duration_since(request.at);
            self.round_trip.is_some_and(|least| taken >= least)
        };
        let last = self.requests.iter().rposition(|r| same(r) && old(r));
        let at = last.or_else(|| self.requests.iter().position(same));
        let Some(mut request) = at.and_then(|at| self.requests.remove(at)) else {
            return false;
        };
        self.waiting -= u32::from(!request.cancelled);
        let mut others = self.requests.iter_mut();
        let again = others.find(|other| !other.cancelled && same(other));
        let twice = again.map(|again| again.cancelled = true).is_some();
        self.waiting -= u32::from(twice);
        request.want.generation = generation;
        request.cancelled = false;
        request.begun = Some(now);
        self.requests.push_front(request);
        self.waiting += 1;
        self.silent.get_or_insert(now);
        self.owes.get_or_insert(now);
        twice
    }

    /// All of a block has come; `generation` is what it was begun with, if it was of use. Returns
    /// the request, if it was still waited for. The queue grows while blocks come soon after they
    /// are asked for.
    fn arrived(&mut self, block: &Block, generation: Option<u64>, now: Instant) -> Option<Request> {
        self.received = self.received.saturating_add(block.length);
        self.given += u64::from(block.length);
        self.got += u64::from(block.length);
        self.snubbed = false;
        let last = self.last.replace(now);
        let request = generation.and_then(|generation| {
            self.take(block, |request| request.want.generation == generation)
        });
        self.silent = (self.waiting > 0).then_some(now);
        let stale = self.stale.take().map(|at| (at, None));
        let (at, begun) = match &request {
            Some(request) => (request.at, request.begun),
            None => stale?,
        };
        let wait = now.saturating_duration_since(at);
        let round_trip = self.round_trip.map_or(wait, |known| known.min(wait));
        self.round_trip = Some(round_trip);
        // The first block tells the pace by how long it was on its way. The time a request took to
        // get there does not count: the peer had nothing to send.
        let since = match last.filter(|&last| last > at) {
            None if self.pace.is_none() => begun,
            last => last.map(|last| last.max(at + round_trip)),
        };
        if let Some(since) = since {
            let step = now.saturating_duration_since(since);
            let most = PACED.max(self.coming().end as u32);
            self.paced = (self.paced + 1).min(most);
            let known = self.pace.unwrap_or_default() * (self.paced - 1);
            self.pace = Some((known + step) / self.paced);
        }
        let request = request.filter(|request| !request.cancelled)?;
        self.owes = (self.waiting > 0).then_some(now);
        let most = DEPTH.1.saturating_add(self.coming().end as u32);
        let queued = wait - round_trip;
        if queued > QUEUE {
            self.depth -= 1;
        } else if queued < QUEUE / 2
            && !self.starved
            && self.depth < self.limit.min(most)
            && self.pace.unwrap_or_default() * self.depth <= round_trip + QUEUE
        {
            self.depth += 1;
        }
        self.depth = self.depth.max(DEPTH.0);
        Some(request)
    }

    /// One that owes nothing is not silent, unless that is because all was taken from it.
    fn settle(&mut self) {
        if self.waiting == 0 {
            self.owes = None;
        }
        if self.waiting == 0 && (self.choked || !self.snubbed) {
            self.silent = None;
        }
    }

    /// Gives what this peer was asked for to the others, as far as `which` holds.
    fn release(
        &mut self,
        id: PeerId,
        torrent: TorrentId,
        cache: &mut Cache,
        mut which: impl FnMut(&Cache, &Request) -> bool,
    ) -> Vec<Block> {
        let mut released = Vec::new();
        for request in &mut self.requests {
            if !request.cancelled && which(cache, request) {
                cache.release(torrent, &request.want, id);
                request.cancelled = true;
                self.waiting -= 1;
                released.push(request.want.block);
            }
        }
        self.settle();
        released
    }
}

impl Swarm<'_> {
    /// Tells the cache how fast the peers are together: a reader that fills itself comes to
    /// everything as soon as they can send it.
    fn tell_speed(&mut self) {
        let sending = self.peers.values().filter(|peer| peer.sends());
        let paces = sending.filter_map(|peer| peer.pace);
        let rates =
            paces.map(|pace| u64::from(BLOCK) * 1_000_000 / (pace.as_micros() as u64).max(1));
        self.cache.expect(self.torrent, rates.sum());
    }

    /// Brings the requests in line with the windows after they were looked at again.
    pub fn shift(&mut self, shift: Shift) {
        if shift.jumped {
            self.tell_speed();
        }
        if shift.dropped || shift.jumped {
            self.cancel(shift.jumped);
        }
        if shift != Shift::default() {
            self.fill_all();
        }
    }

    /// Asks a peer that has sent something for more, once enough of what it should have is done.
    pub fn fill(&mut self, id: PeerId) {
        if let Some(depth) = self.peers.get(&id).and_then(Peer::lacks) {
            while self.peers[&id].waiting < depth && self.ask(id) {}
        }
    }

    /// Asks everyone for more. The next block always goes to the peer that would have it here
    /// first, so what a reader needs now does not wait at the end of a long queue.
    pub fn fill_all(&mut self) {
        let lacking = |(&id, peer): (&PeerId, &Peer)| {
            let depth = peer.lacks()?;
            Some((peer.snubbed, peer.due(self.now), id, depth))
        };
        let lacking = self.peers.iter().filter_map(lacking).map(Reverse);
        let mut order: BinaryHeap<_> = lacking.collect();
        while let Some(Reverse((snubbed, _, id, depth))) = order.pop() {
            if self.ask(id) && self.peers[&id].waiting < depth {
                let due = self.peers[&id].due(self.now);
                order.push(Reverse((snubbed, due, id, depth)));
            }
        }
    }

    /// Asks a peer for one more block. Says whether there was one for it.
    fn ask(&mut self, id: PeerId) -> bool {
        let Some(peer) = self.peers.get_mut(&id) else {
            return false;
        };
        if self.cache.allowance.is_spent() {
            peer.starved = true;
            return false;
        }
        let peer = &self.peers[&id];
        let (torrent, cache, due) = (self.torrent, &*self.cache, peer.due(self.now));
        // Whether another peer will do, one that is `faster` or any.
        let elsewhere = |piece, faster: bool| {
            self.peers.iter().any(|(&other, peer)| {
                other != id
                    && peer.sends()
                    && (!faster || peer.due(self.now) * 2 < due)
                    && peer.pieces.has(piece)
                    && !peer.refused.contains(&piece)
                    && cache.trusts(torrent, piece, other)
            })
        };
        let may = |piece, trusted| {
            let welcome = trusted && !peer.refused.contains(&piece);
            peer.pieces.has(piece) && (welcome || !elsewhere(piece, false))
        };
        let mut found = cache.find(torrent, self.schedule.turn, id, Duration::ZERO, may);
        if let Some(near) = &found {
            let piece = near.piece();
            if peer.snubbed && elsewhere(piece, false) {
                found = cache.find_last(torrent, id, may);
            } else if near.needed_in < due && elsewhere(piece, true) {
                let later = cache.find(torrent, self.schedule.turn, id, due, may);
                // One not known yet is tried all the same if there is nothing else for it.
                let near = found.filter(|_| peer.round_trip.is_none());
                found = later.or(near);
            }
        }
        let want = found.and_then(|found| self.cache.ask(&found));
        if let Some(peer) = self.peers.get_mut(&id) {
            peer.starved = want.is_none();
        }
        let Some(want) = want else {
            return false;
        };
        self.schedule.turn = self.schedule.turn.wrapping_add(1);
        self.request(id, want, false);
        true
    }

    fn request(&mut self, id: PeerId, want: Want, repeat: bool) {
        if let Some(peer) = self.peers.get_mut(&id) {
            peer.requests.push_back(Request {
                want,
                at: self.now,
                cancelled: false,
                begun: None,
                repeat,
            });
            peer.waiting += 1;
            peer.silent.get_or_insert(self.now);
            peer.owes.get_or_insert(self.now);
            self.schedule.orders.push(Order::Request(id, want.block));
        }
    }

    /// Takes back what a peer was asked for and has not sent yet, as far as it can wait for what
    /// is to be asked next.
    fn clear_way(&mut self, id: PeerId) {
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        let mut coming = peer.coming();
        let released = peer.release(id, self.torrent, self.cache, |cache, request| {
            coming.next().is_none()
                && request.begun.is_none()
                && cache.can_wait(self.torrent, &request.want.block)
        });
        let cancels = released.into_iter().map(|block| Order::Cancel(id, block));
        self.schedule.orders.extend(cancels);
    }

    /// Asks a second peer for what a reader needs before the first is likely to have sent it, if
    /// the second would take less than half the time. Not before that is needed: the first may
    /// still send it. If the first is behind already, what the second was asked for and can wait
    /// goes behind too.
    fn repeat(&mut self) {
        let now = self.now;
        let (torrent, cache) = (self.torrent, &*self.cache);
        let later = |request: &Request| cache.can_wait(torrent, &request.want.block);
        let known = |peer: &&Peer| peer.sends() && peer.round_trip.is_some();
        let known = self.peers.iter().filter(|(_, peer)| known(peer));
        let mut soonest: BTreeMap<PeerId, [Duration; 2]> = known
            .map(|(&id, peer)| (id, [peer.due(now), peer.soonest(now, later)]))
            .collect();
        let Some(&quickest) = soonest.values().map(|[_, soonest]| soonest).min() else {
            return;
        };
        let urgent = self.cache.urgent(self.torrent, quickest * 2 + SOON);
        if urgent.is_empty() {
            return;
        }
        let place = |want: &Want| (want.block.index, want.block.begin, want.generation);
        let mut asked = Vec::new();
        for (&id, peer) in self.peers.iter() {
            let left = peer.left(now);
            asked.extend(left.map(|(want, left, late)| (place(&want), left, id, late)));
        }
        asked.sort_unstable();
        for (needed_in, want) in urgent {
            let place = place(&want);
            let first = asked.partition_point(|&(at, ..)| at < place);
            let Some(&(_, left, owner, late)) = asked.get(first).filter(|&&(at, ..)| at == place)
            else {
                continue;
            };
            let two = asked.get(first + 1).is_some_and(|&(at, ..)| at == place);
            // Two are enough, unless neither is likely to send it.
            let enough = two && left < Duration::MAX;
            if enough || left <= needed_in.max(SOON) {
                continue;
            }
            if self.schedule.spare < REPEAT {
                return;
            }
            // Half of them are for what cannot wait.
            if self.schedule.spare < MAX_SPARE / 2 && self.cache.can_wait(torrent, &want.block) {
                continue;
            }
            let piece = want.block.index;
            let best = soonest
                .iter()
                .map(|(id, dues)| (id, dues[usize::from(late)]))
                .filter(|&(id, due)| {
                    due * 2 < left
                        && self.peers.get(id).is_some_and(|peer| {
                            peer.pieces.has(piece)
                                && !peer.refused.contains(&piece)
                                && !peer.asked(&want.block)
                                && self.cache.trusts(self.torrent, piece, *id)
                        })
                })
                .map(|(&id, due)| (due, id))
                .min();
            let Some((_, id)) = best.filter(|&(due, _)| needed_in <= due * 2 + SOON) else {
                continue;
            };
            if late {
                self.clear_way(id);
            }
            if self.peers[&id].waiting >= self.peers[&id].limit {
                continue;
            }
            self.schedule.spare -= REPEAT;
            if two && let Some(peer) = self.peers.get_mut(&owner) {
                peer.release(owner, self.torrent, self.cache, |_, request| {
                    request.want == want
                });
                self.schedule.orders.push(Order::Cancel(owner, want.block));
            }
            if self.cache.repeat(self.torrent, &want) {
                self.schedule.repeats += 1;
                self.request(id, want, true);
                let pace = self.peers[&id].pace.unwrap_or_default();
                let dues = soonest.entry(id).or_default();
                dues.iter_mut().for_each(|due| *due += pace);
            }
        }
    }

    /// A peer starts to send a block it was asked for. Says where it goes, if it is of use.
    pub fn begin(&mut self, id: PeerId, block: &Block) -> Option<Ticket> {
        let peer = self.peers.get_mut(&id)?;
        let live = |request: &&Request| !request.cancelled && request.want.block == *block;
        let live = peer.requests.iter().find(live);
        let live = live.map(|request| (request.want.generation, request.repeat));
        let ticket = self.cache.begin(self.torrent, block, id, live);
        if let Some(ticket) = &ticket {
            if peer.begin(block, ticket.generation(), self.now) {
                self.schedule.orders.push(Order::Cancel(id, *block));
            }
        } else if let Some(request) = peer.take(block, |request| !request.cancelled) {
            // It may answer one cancelled before. But a peer that has sent all it was asked for is
            // not to be waited for, and a block that comes once more does no harm.
            self.cache.release(self.torrent, &request.want, id);
            peer.settle();
        } else if let Some(request) = peer.take(block, |_| true) {
            peer.stale = Some(request.at);
        }
        ticket
    }

    /// All of a block has come, begun with this ticket.
    pub fn finish(&mut self, id: PeerId, block: &Block, ticket: Option<&Ticket>) -> Filled {
        let repeated = ticket.is_some_and(|ticket| self.cache.repeated(ticket));
        let filled = ticket.map_or(Filled::Stale, |ticket| self.cache.filled(ticket));
        let generation = ticket.map(Ticket::generation);
        let peer = self.peers.get_mut(&id);
        let request = peer.and_then(|peer| peer.arrived(block, generation, self.now));
        if filled == Filled::Stale {
            if let Some(request) = request {
                self.cache.release(self.torrent, &request.want, id);
            }
        } else if repeated {
            self.cancel_copies(block, generation);
        }
        self.schedule.spare = (self.schedule.spare + 1).min(MAX_SPARE);
        filled
    }

    /// Cancels what others were asked for as well.
    fn cancel_copies(&mut self, block: &Block, generation: Option<u64>) {
        for (&id, peer) in self.peers.iter_mut() {
            for request in &mut peer.requests {
                let same =
                    request.want.block == *block && Some(request.want.generation) == generation;
                if same && !request.cancelled {
                    request.cancelled = true;
                    peer.waiting -= 1;
                    self.schedule.orders.push(Order::Cancel(id, *block));
                }
            }
            peer.settle();
        }
    }

    /// Cancels what is not wanted any more: a reader has moved. If it has `jumped`, also what can
    /// wait: that is asked for anew after what the reader needs.
    pub fn cancel(&mut self, jumped: bool) {
        for (&id, peer) in self.peers.iter_mut() {
            // What is near but far down a queue is better shared out anew too.
            let mut coming = peer.coming();
            let released = peer.release(id, self.torrent, self.cache, |cache, request| {
                let coming = coming.next().is_some();
                let later = jumped && request.begun.is_none();
                !cache.wants(self.torrent, &request.want)
                    || later && (!coming || cache.can_wait(self.torrent, &request.want.block))
            });
            let cancels = released.into_iter().map(|block| Order::Cancel(id, block));
            self.schedule.orders.extend(cancels);
            while peer.requests.len() - peer.waiting as usize > REMEMBERED {
                let Some(at) = peer.requests.iter().position(|r| r.cancelled) else {
                    break;
                };
                peer.requests.remove(at);
            }
        }
    }

    /// The peer chokes us. Without the fast extension that drops every request.
    pub fn choke(&mut self, id: PeerId, fast: bool) {
        if let Some(peer) = self.peers.get_mut(&id) {
            peer.choked = true;
            if !fast {
                let released = peer.release(id, self.torrent, self.cache, |_, _| true);
                // Or one that chokes again and again would get the nearest blocks every time.
                peer.snubbed |= !released.is_empty();
                peer.requests.clear();
            }
            peer.settle();
        }
    }

    pub fn unchoke(&mut self, id: PeerId) {
        let Some(peer) = self.peers.get_mut(&id).filter(|peer| peer.choked) else {
            return;
        };
        peer.choked = false;
        peer.choked_since = None;
        // One that chokes and lets us in again and again would have us look for blocks every
        // time: it is asked at once the first time, and then at the next tick.
        if std::mem::replace(&mut peer.let_in, true) {
            return;
        }
        // Peers come one after another, and the first is not to take all that is needed first.
        // The next tick shares out the rest.
        for _ in peer.waiting..DEPTH.0.min(peer.limit) {
            self.ask(id);
        }
    }

    /// The peer will not send a block. It is not asked again before the next tick, or the two
    /// would go on forever.
    pub fn reject(&mut self, id: PeerId, block: &Block) {
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        if peer.take(block, |request| request.cancelled).is_some() {
            return;
        }
        if let Some(request) = peer.take(block, |_| true) {
            self.cache.release(self.torrent, &request.want, id);
            match peer.choked {
                true => peer.snubbed = true,
                false => {
                    peer.refused.insert(block.index);
                }
            }
            peer.settle();
        }
    }

    /// Another piece a peer has. One it is known to have is no reason to look for a block: peers
    /// can say so as often as they like.
    pub fn have(&mut self, id: PeerId, piece: u32, pieces: u32) {
        if let Some(peer) = self.peers.get_mut(&id) {
            let new = peer.pieces.add(piece, pieces);
            peer.refused.remove(&piece);
            if new && peer.starved {
                self.fill(id);
            }
        }
    }

    /// The connection to a peer is over.
    pub fn leave(&mut self, id: PeerId) {
        if let Some(mut peer) = self.peers.remove(&id) {
            peer.release(id, self.torrent, self.cache, |_, _| true);
        }
    }

    /// Takes back what silent peers were asked for, ten times a second. Returns the peers to be
    /// replaced.
    pub fn tick(&mut self) -> Vec<PeerId> {
        let mut gone = Vec::new();
        let now = self.now;
        let age = |at: Instant| now.saturating_duration_since(at);
        for (&id, peer) in self.peers.iter_mut() {
            peer.requests
                .retain(|request| !request.cancelled || age(request.at) < GONE);
            let patience = SILENCE.max(4 * peer.round_trip.unwrap_or_default());
            let silence = peer.silent.map_or(Duration::ZERO, age);
            if silence > GONE {
                gone.push(id);
            }
            if peer.choked {
                peer.choked_since.get_or_insert(now);
            }
            peer.let_in = false;
            let (mut old, mut begun) = (LOST, GONE);
            if silence > patience && peer.waiting > 0 {
                // One that fell silent long ago still has the time for a new request.
                old = if peer.snubbed {
                    patience
                } else {
                    Duration::ZERO
                };
                begun = old;
                peer.snubbed = true;
            }
            let released = peer.release(id, self.torrent, self.cache, |_, request| {
                age(request.at) >= if request.begun.is_some() { begun } else { old }
            });
            if !released.is_empty() {
                peer.depth = DEPTH.0;
                // Or one that sends only something else would be asked for the same again.
                peer.snubbed = true;
            }
            let cancels = released.into_iter().map(|block| Order::Cancel(id, block));
            self.schedule.orders.extend(cancels);
        }
        self.tell_speed();
        self.fill_all();
        self.repeat();
        gone
    }
}

#[cfg(test)]
impl Peer {
    /// The piece, generation and offset of every block waited for.
    pub fn owes(&self) -> impl Iterator<Item = (u32, u64, u32)> {
        let waited = self.requests.iter().filter(|request| !request.cancelled);
        waited.map(|request| {
            let Want { block, generation } = request.want;
            (block.index, generation, block.begin)
        })
    }

    /// Whether it counts as silent or late though nothing was asked of it, or taken from it.
    pub fn wronged(&self) -> bool {
        self.waiting == 0 && (self.owes.is_some() || self.silent.is_some() && !self.snubbed)
    }
}
