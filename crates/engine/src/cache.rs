//! The pieces kept in memory, under one limit for the whole process, and the readers they are
//! kept for. No I/O and no clock: whoever calls says what time it is.
//!
//! What a reader stands on is always let in; room for it is made from what is farthest from every
//! reader, pieces ready ahead of one included. Anything else is let in only while it fits whole.

mod goal;
mod pick;
mod piece;
mod plan;
mod reader;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, RandomState};
use std::io::IoSlice;
use std::ops::Range;
use std::rc::Rc;
use std::task::Waker;
use std::time::{Duration, Instant};

use tsr_wire::peer::Block;
use tsr_wire::torrent::{BLOCK, Info};

use crate::Time;
use crate::hasher::{Hash, Hasher};
use crate::pool::{Pool, SLOT};
use crate::quota::Quota;

pub use goal::{Goal, pieces_of};
use piece::{EMPTY, Piece, Slot, State, Trial};
#[cfg(test)]
use reader::PAUSE;
use reader::Reader;

pub type TorrentId = u32;
pub type PeerId = u32;
pub type ReaderId = u64;

const _: () = assert!(SLOT == BLOCK as usize);

/// The end of a file, once read, is kept: containers have their index there and players return.
const INDEX: u64 = 4 << 20;
/// Versions of the blocks of a wrong piece that are remembered, as many times all its blocks.
const ATTEMPTS: usize = 4;
/// The most blocks handed to one write.
pub const SLICES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    torrent: TorrentId,
    piece: u32,
}

struct Contents {
    info: Rc<Info>,
    /// What has been read of the end of a file.
    index: Range<u64>,
    /// It is to be stored.
    goal: Option<Goal>,
    /// Pieces that made room for others since that was last logged.
    evicted: u32,
}

/// Where a block that is arriving goes.
#[derive(Clone, Copy, Debug)]
pub struct Ticket {
    key: Key,
    generation: u64,
    block: u32,
    peer: PeerId,
}

impl Ticket {
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// A block to request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    pub block: Block,
    pub generation: u64,
}

/// A block that a peer may be asked for.
pub struct Found {
    key: Key,
    block: u32,
    /// How soon a reader comes to it.
    pub needed_in: Duration,
}

impl Found {
    pub fn piece(&self) -> u32 {
        self.key.piece
    }
}

/// What came of a whole block.
#[derive(Debug, PartialEq, Eq)]
pub enum Filled {
    /// The piece it was for is gone.
    Stale,
    Stored,
    /// It was the last of a piece that is right. These peers sent something else for it before.
    Verified(u32, Vec<PeerId>),
    /// The piece is wrong and starts over; these peers sent it. Readers that were given some of
    /// it are closed.
    Corrupt(u32, Vec<PeerId>),
}

/// What a new look at the windows changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shift {
    /// There are more blocks to request.
    pub added: bool,
    /// Blocks that were requested are not wanted any more.
    pub dropped: bool,
    /// There is a new reader: what it needs goes before what was requested for later.
    pub jumped: bool,
}

/// A piece of [`Cache::pieces`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PieceView {
    pub index: u32,
    pub held: u32,
    pub done: bool,
}

/// What the cache does as a whole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Slabs of 1 MiB taken from the system.
    pub slabs: usize,
    pub readers: usize,
    /// Pieces whose hashes are still to come.
    pub unjudged: usize,
    /// Whether another thread hashes, and the batches it was handed and has done.
    pub hasher: bool,
    pub batches: (u64, u64),
}

/// A reader of a torrent.
#[derive(Clone, Debug)]
pub struct ReaderStats {
    /// Offsets in the torrent.
    pub position: u64,
    pub window: Range<u64>,
    /// Bytes per second it takes now, and of the film once that is known.
    pub rate: u64,
    pub pace: Option<u64>,
    /// For how long it has wanted data that is not here, or its client has taken none.
    pub waiting: Option<Duration>,
    pub blocked: Option<Duration>,
}

pub struct Cache {
    pool: Pool,
    pub hasher: Hasher,
    /// Pieces that are all here while their hashes are still to come.
    unjudged: Vec<Key>,
    /// In slots.
    limit: u32,
    /// What the pieces may come to take, never above the limit.
    reserved: u32,
    torrents: BTreeMap<TorrentId, Contents>,
    pieces: BTreeMap<Key, Piece>,
    readers: Vec<Reader>,
    /// Pieces no reader comes to any more, but some of which was given unchecked: they are fetched
    /// to the end to find out whether that was wrong, and by whom.
    doubtful: Vec<Key>,
    /// Pieces that are fetched or held to be stored.
    kept: BTreeSet<Key>,
    /// The slots readers have to leave to those of them not begun yet.
    awaited: u32,
    /// A reader waits for blocks that are coming: none are asked for to be stored.
    pub rush: bool,
    /// The last generation or reader id given out.
    last: u64,
    /// What has changed since the last plan was given.
    shift: Shift,
    /// Pieces that are not whole any more, for whoever told peers of them.
    pub lost: Vec<(TorrentId, u32)>,
    /// How much may be asked of peers.
    pub allowance: Quota,
    /// The percentage of its share a reader has for what it comes to. The rest keeps what it has
    /// passed.
    pub ahead: u8,
    /// Instead of that, for how long a film goes on with what a reader has.
    pub time: Option<Time>,
}

/// The length of a block of the piece with these bytes: the last may be shorter.
fn length_of(piece: &Range<u64>, block: u32) -> usize {
    let start = u64::from(block) * u64::from(BLOCK);
    (piece.end - piece.start - start).min(BLOCK.into()) as usize
}

fn slots(bytes: usize) -> u32 {
    u32::try_from(bytes / SLOT).unwrap_or(u32::MAX)
}

impl Cache {
    /// A cache of at most `limit` bytes.
    pub fn new(limit: usize) -> Cache {
        Cache {
            pool: Pool::default(),
            hasher: Hasher::default(),
            unjudged: Vec::new(),
            limit: slots(limit),
            reserved: 0,
            torrents: BTreeMap::new(),
            pieces: BTreeMap::new(),
            readers: Vec::new(),
            doubtful: Vec::new(),
            kept: BTreeSet::new(),
            awaited: 0,
            rush: false,
            last: 0,
            shift: Shift::default(),
            lost: Vec::new(),
            allowance: Quota::new(None),
            ahead: 100,
            time: None,
        }
    }

    /// Changes how many bytes are kept. What has no room any more goes, the farthest from the
    /// readers first. The windows are to be looked at next.
    pub fn resize(&mut self, limit: usize) {
        self.limit = slots(limit);
        if self.reserved <= self.limit {
            return;
        }
        let mut order: Vec<_> = self.pieces.keys().map(|&key| self.far(key)).collect();
        order.sort_unstable();
        while self.reserved > self.limit
            && let Some((.., key)) = order.pop()
        {
            self.evict(key);
        }
        self.pool.trim();
    }

    pub fn limit(&self) -> u64 {
        u64::from(self.limit) * SLOT as u64
    }

    /// Whether a piece of this torrent can be held at all.
    pub fn fits(&self, info: &Info) -> Result<(), String> {
        if info.piece_length.div_ceil(BLOCK) <= self.limit {
            return Ok(());
        }
        let mib = |bytes: u64| bytes.div_ceil(1 << 20);
        Err(format!(
            "a piece of this torrent takes {} MiB of memory, and the limit for video is {} MiB",
            mib(info.piece_length.into()),
            mib(self.limit()),
        ))
    }

    pub fn insert(&mut self, torrent: TorrentId, info: Rc<Info>) {
        let index = 0..0;
        let contents = Contents {
            info,
            index,
            goal: None,
            evicted: 0,
        };
        self.torrents.insert(torrent, contents);
    }

    /// Forgets a torrent and gives its memory back to the system.
    pub fn remove(&mut self, torrent: TorrentId) {
        for reader in &mut self.readers {
            if reader.torrent == torrent {
                reader.shut();
            }
        }
        for key in self.keys(torrent) {
            self.evict(key);
        }
        self.lost.retain(|&(other, _)| other != torrent);
        self.torrents.remove(&torrent);
        self.pool.trim();
    }

    fn keys(&self, torrent: TorrentId) -> Vec<Key> {
        self.range(torrent, 0..u32::MAX)
            .map(|(&key, _)| key)
            .collect()
    }

    fn range(
        &self,
        torrent: TorrentId,
        pieces: Range<u32>,
    ) -> impl DoubleEndedIterator<Item = (&Key, &Piece)> {
        let key = |piece| Key { torrent, piece };
        self.pieces.range(key(pieces.start)..key(pieces.end))
    }

    fn evict(&mut self, key: Key) {
        let Some(mut piece) = self.pieces.remove(&key) else {
            return;
        };
        if piece.is_whole() {
            self.lost.push((key.torrent, key.piece));
        }
        if let Some(contents) = self.torrents.get_mut(&key.torrent) {
            contents.evicted += 1;
        }
        self.shift.dropped |= piece.open;
        self.reserved -= piece.reserved();
        for block in 0..piece.blocks.len() {
            piece.free(block, &mut self.pool);
        }
        for reader in &mut self.readers {
            if reader.torrent == key.torrent {
                reader.unchecked.retain(|&(index, ..)| index != key.piece);
            }
        }
    }

    /// Adds a reader of `range`, which is not empty and lies in a file that ends at `file_end`.
    /// The windows are to be looked at next.
    pub fn open(&mut self, torrent: TorrentId, range: Range<u64>, file_end: u64) -> ReaderId {
        self.last += 1;
        let key = Key {
            torrent,
            piece: (range.start / self.piece_length(torrent)) as u32,
        };
        self.shift.jumped |= !self.reads(key);
        let reader = Reader::new(self.last, torrent, range, file_end);
        self.readers.push(reader);
        self.last
    }

    /// Adds one that goes along with another. It needs no place of its own but where it stands, and
    /// is no jump if it stands where the other comes to: that was asked for already.
    pub fn open_along(&mut self, torrent: TorrentId, range: Range<u64>, file_end: u64) -> ReaderId {
        let jumped = self.shift.jumped;
        let near = |other: &Reader| other.window.contains(&range.start);
        let asked = self.of(torrent).any(near);
        let id = self.open(torrent, range, file_end);
        self.shift.jumped &= jumped || !asked;
        if let Some(reader) = self.reader_mut(id) {
            reader.along = true;
        }
        id
    }

    /// Whether another reader is ahead of this one, but not so far that it reads something else.
    pub fn is_behind(&self, id: ReaderId) -> bool {
        self.reader(id).is_some_and(|reader| {
            let ahead = reader.pos + 1..reader.pos + self.limit();
            let mut others = self.of(reader.torrent).filter(|other| !other.along);
            others.any(|other| ahead.contains(&other.pos))
        })
    }

    pub fn close(&mut self, reader: ReaderId) {
        self.readers.retain(|other| other.id != reader);
    }

    /// Notes how fast the readers go. To be called once in every second.
    pub fn measure(&mut self) {
        // After a change of the limit slabs with a few blocks left in them empty one by one.
        if self.pool.slabs() > (self.limit as usize).div_ceil(64) {
            self.pool.trim();
        }
        self.pool.settle();
        self.rotate();
        for reader in &mut self.readers {
            reader.pace(reader.pos - reader.measured);
            reader.rate = (reader.rate + reader.pos - reader.measured) / 2;
            reader.measured = reader.pos;
        }
    }

    /// Peers send so many bytes per second: a reader that never had enough yet takes them all.
    pub fn expect(&mut self, torrent: TorrentId, rate: u64) {
        for reader in &mut self.readers {
            if reader.torrent == torrent && reader.pace.is_none() {
                reader.rate = reader.rate.max(rate);
            }
        }
    }

    fn reader(&self, id: ReaderId) -> Option<&Reader> {
        self.readers.iter().find(|reader| reader.id == id)
    }

    fn reader_mut(&mut self, id: ReaderId) -> Option<&mut Reader> {
        self.readers.iter_mut().find(|reader| reader.id == id)
    }

    /// Whether the reader is to be given up: its torrent is gone, it was given wrong bytes, or
    /// others needed its place while it took nothing.
    pub fn closed(&self, id: ReaderId) -> bool {
        self.reader(id).is_none_or(|reader| reader.closed)
    }

    /// Whether the piece the reader stands on has a place in the cache.
    pub fn admitted(&self, id: ReaderId) -> bool {
        self.reader(id)
            .is_some_and(|reader| !reader.closed && !self.homeless(reader))
    }

    /// What it stands on is not here, nor is there a place for it to come to.
    fn homeless(&self, reader: &Reader) -> bool {
        self.need(self.current(reader), &(reader.pos..reader.pos + 1)) > 0
    }

    /// Wakes this waker once when something changes for the reader.
    pub fn watch(&mut self, id: ReaderId, waker: &Waker) {
        if let Some(reader) = self.reader_mut(id) {
            match &mut reader.waker {
                Some(old) => old.clone_from(waker),
                empty => *empty = Some(waker.clone()),
            }
        }
    }

    /// Whether a reader waits for a piece that has no place yet.
    pub fn crowded(&self) -> bool {
        self.readers
            .iter()
            .any(|reader| reader.is_open() && reader.waiting.is_some() && self.homeless(reader))
    }

    pub fn readers(&self, torrent: TorrentId) -> impl Iterator<Item = (u64, Range<u64>)> {
        self.readers
            .iter()
            .filter(move |reader| reader.torrent == torrent && reader.is_open())
            .map(|reader| (reader.pos, reader.window.clone()))
    }

    /// Those of them that somebody watches.
    pub fn watching(&self, torrent: TorrentId) -> impl Iterator<Item = (u64, Range<u64>)> {
        self.of(torrent)
            .filter(|reader| !reader.along)
            .map(|reader| (reader.pos, reader.window.clone()))
    }

    /// For the log: each reader, the piece it stands on, that its window ends at, and since when it
    /// waits.
    pub fn stands(
        &self,
        torrent: TorrentId,
    ) -> impl Iterator<Item = (ReaderId, u32, u64, Option<Instant>)> {
        self.of(torrent).map(move |reader| {
            let end = reader.window.end / self.piece_length(torrent);
            (reader.id, self.current(reader).piece, end, reader.waiting)
        })
    }

    /// How many pieces have made room for others since the last call.
    pub fn evicted(&mut self, torrent: TorrentId) -> u32 {
        let contents = self.torrents.get_mut(&torrent);
        contents.map_or(0, |contents| std::mem::take(&mut contents.evicted))
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            slabs: self.pool.slabs(),
            readers: self
                .readers
                .iter()
                .filter(|reader| reader.is_open())
                .count(),
            unjudged: self.unjudged.len(),
            hasher: self.hasher.is_on(),
            batches: self.hasher.batches(),
        }
    }

    pub fn reader_stats(&self, torrent: TorrentId, now: Instant) -> Vec<ReaderStats> {
        let ago = |at: Instant| now.saturating_duration_since(at);
        self.of(torrent)
            .filter(|reader| reader.is_open() && !reader.along)
            .map(|reader| ReaderStats {
                position: reader.pos,
                window: reader.window.clone(),
                rate: reader.rate,
                pace: reader.pace.map(|(pace, ..)| pace).filter(|&pace| pace > 0),
                waiting: reader.waiting.map(ago),
                blocked: reader.blocked.map(ago),
            })
            .collect()
    }

    /// Pieces that made room for others and are not counted by [`Cache::evicted`] yet.
    pub fn evicted_lately(&self, torrent: TorrentId) -> u32 {
        let contents = self.torrents.get(&torrent);
        contents.map_or(0, |contents| contents.evicted)
    }

    pub fn pieces(&self, torrent: TorrentId) -> impl Iterator<Item = PieceView> {
        self.range(torrent, 0..u32::MAX)
            .map(|(key, piece)| PieceView {
                index: key.piece,
                held: piece.held,
                done: piece.is_verified(),
            })
    }

    /// The pieces that peers can be given.
    pub fn whole(&self, torrent: TorrentId) -> impl Iterator<Item = u32> {
        self.range(torrent, 0..u32::MAX)
            .filter(|(_, piece)| piece.is_whole())
            .map(|(key, _)| key.piece)
    }

    /// What a peer asks for, if its piece is whole. The block is one of the torrent and not longer
    /// than ours, but may start anywhere and so lie in two of them.
    pub fn checked(&self, torrent: TorrentId, block: &Block) -> Option<[&[u8]; 2]> {
        let piece = block.index;
        let piece = self.pieces.get(&Key { torrent, piece });
        let piece = piece.filter(|piece| piece.is_whole())?;
        let start = (block.begin % BLOCK) as usize;
        let length = block.length as usize;
        let mut slots = piece.blocks[(block.begin / BLOCK) as usize..].iter();
        let first = &self.pool.get(slots.next()?.place)[start..];
        Some(match length.checked_sub(first.len()) {
            None | Some(0) => [&first[..length], &[]],
            Some(rest) => [first, &self.pool.get(slots.next()?.place)[..rest]],
        })
    }

    fn piece_length(&self, torrent: TorrentId) -> u64 {
        u64::from(self.torrents[&torrent].info.piece_length)
    }

    fn current(&self, reader: &Reader) -> Key {
        Key {
            torrent: reader.torrent,
            // One that has read everything still stands on the last piece.
            piece: (reader.pos.min(reader.end - 1) / self.piece_length(reader.torrent)) as u32,
        }
    }

    /// The bytes of a piece in its torrent.
    fn span(&self, key: Key) -> Range<u64> {
        let info = &self.torrents[&key.torrent].info;
        let start = u64::from(key.piece) * u64::from(info.piece_length);
        start..(start + u64::from(info.piece_length)).min(info.length)
    }

    /// Another peer is asked for a block as well, unless two were already.
    pub fn repeat(&mut self, torrent: TorrentId, want: &Want) -> bool {
        let key = Key {
            torrent,
            piece: want.block.index,
        };
        let piece = self.pieces.get_mut(&key);
        let slot = piece.map(|piece| &mut piece.blocks[(want.block.begin / BLOCK) as usize]);
        slot.filter(|slot| slot.copies == 1).is_some_and(|slot| {
            slot.copies = 2;
            // Not held back by the allowance: a reader is about to wait for it.
            self.allowance.spend(want.block.length);
            true
        })
    }

    /// A peer is asked for this block.
    pub fn ask(&mut self, found: &Found) -> Option<Want> {
        let (key, block) = (found.key, found.block);
        let named = self.block(key, block);
        let piece = self.pieces.get_mut(&key)?;
        piece.blocks[block as usize] = Slot {
            state: State::Asked,
            copies: 1,
            ..EMPTY
        };
        piece.missing -= 1;
        if piece.first == block {
            piece.first += 1;
        }
        self.allowance.spend(named.length);
        Some(Want {
            block: named,
            generation: piece.generation,
        })
    }

    fn block(&self, key: Key, block: u32) -> Block {
        Block {
            index: key.piece,
            begin: block * BLOCK,
            length: length_of(&self.span(key), block) as u32,
        }
    }

    /// `peer` will not send a block it was asked for: another may be.
    pub fn release(&mut self, torrent: TorrentId, want: &Want, peer: PeerId) {
        let key = Key {
            torrent,
            piece: want.block.index,
        };
        let block = (want.block.begin / BLOCK) as usize;
        let piece = self.pieces.get_mut(&key);
        let Some(piece) = piece.filter(|piece| piece.generation == want.generation) else {
            return;
        };
        let slot = &mut piece.blocks[block];
        if !matches!(slot.state, State::Asked | State::Filling) {
            return;
        }
        slot.copies = slot.copies.saturating_sub(1);
        if slot.copies == 0 {
            piece.free(block, &mut self.pool);
        } else if slot.state == State::Filling && slot.sender == peer {
            slot.state = State::Asked;
            self.pool.give(std::mem::replace(&mut slot.place, u32::MAX));
            piece.held -= 1;
        }
    }

    /// `peer` starts to send this block; `live` is the generation it was asked for and whether as
    /// the second, if it is still waited for. `None` if the block has no use, or another peer is
    /// sending it that was not found to be late.
    pub fn begin(
        &mut self,
        torrent: TorrentId,
        block: &Block,
        peer: PeerId,
        live: Option<(u64, bool)>,
    ) -> Option<Ticket> {
        let key = Key {
            torrent,
            piece: block.index,
        };
        let at = block.begin / BLOCK;
        let piece = self.pieces.get(&key).filter(|piece| piece.open)?;
        if (at as usize) >= piece.blocks.len() || self.block(key, at) != *block {
            return None;
        }
        let piece = self.pieces.get_mut(&key)?;
        let live = live.filter(|&(generation, _)| generation == piece.generation);
        if live.is_none() && !piece.trusts(peer) {
            return None;
        }
        let slot = &mut piece.blocks[at as usize];
        match slot.state {
            State::Missing => piece.missing -= 1,
            State::Asked => {}
            State::Filling if live.is_some_and(|(_, second)| second) => {}
            _ => return None,
        }
        if slot.place == u32::MAX {
            slot.place = self.pool.take();
            piece.held += 1;
        }
        slot.copies += u8::from(live.is_none());
        slot.sender = peer;
        slot.state = State::Filling;
        Some(Ticket {
            key,
            generation: piece.generation,
            block: at,
            peer,
        })
    }

    /// Whether another peer was asked for this block too.
    pub fn repeated(&self, ticket: &Ticket) -> bool {
        self.pieces.get(&ticket.key).is_some_and(|piece| {
            piece.generation == ticket.generation && piece.blocks[ticket.block as usize].copies > 1
        })
    }

    /// Where the bytes of a block go, or nothing once the block is not wanted from this peer.
    pub fn buffer(&mut self, ticket: &Ticket) -> Option<&mut [u8]> {
        let piece = self.pieces.get(&ticket.key)?;
        let slot = piece.blocks[ticket.block as usize];
        let valid = piece.generation == ticket.generation
            && slot.state == State::Filling
            && slot.sender == ticket.peer;
        valid.then(|| self.pool.get_mut(slot.place))
    }

    /// All of a block is in its buffer.
    pub fn filled(&mut self, ticket: &Ticket) -> Filled {
        if self.buffer(ticket).is_none() {
            return Filled::Stale;
        }
        let torrent = ticket.key.torrent;
        let span = self.span(ticket.key);
        let Some(entry) = self.pieces.get_mut(&ticket.key) else {
            return Filled::Stale;
        };
        let slot = &mut entry.blocks[ticket.block as usize];
        (slot.state, slot.copies) = (State::Here, 0);
        if let Some(trial) = &mut entry.trial {
            let data = &self.pool.get(slot.place)[..length_of(&span, ticket.block)];
            // With nobody else to ask the suspects are asked again, but not forever.
            let few = trial.versions.len() < ATTEMPTS / 2 * entry.blocks.len();
            if trial.hear(ticket.block, ticket.peer, data) && few {
                let suspects = trial.suspects.clone();
                entry.purge(|peer| suspects.contains(&peer), &mut self.pool);
            }
        }
        // Hashed as it comes, while the data is still in the caches of the CPU.
        while let Some(slot) = entry.blocks.get(entry.hashed as usize) {
            if !matches!(slot.state, State::Here | State::Verified) {
                break;
            }
            let length = length_of(&span, entry.hashed);
            let data = &self.pool.get(slot.place)[..length];
            self.hasher.update(&mut entry.hash, data);
            entry.hashed += 1;
        }
        if entry.hashed == entry.len() {
            if self.hasher.is_done(&entry.hash) {
                return self.judge(ticket.key);
            }
            self.unjudged.push(ticket.key);
        }
        let block = span.start + u64::from(ticket.block) * u64::from(BLOCK);
        let came = block..block + u64::from(BLOCK);
        for reader in &mut self.readers {
            if reader.torrent == torrent && came.contains(&reader.pos) {
                reader.wake();
            }
        }
        self.note(torrent, false);
        Filled::Stored
    }

    /// What came of a piece that was whole before its hash was known.
    pub fn judged(&mut self) -> Option<(TorrentId, Filled)> {
        let (pieces, hasher) = (&self.pieces, &mut self.hasher);
        // It may be gone since, or not whole any more.
        self.unjudged
            .retain(|key| pieces.get(key).is_some_and(Piece::is_judged_next));
        let done = |key: &Key| hasher.is_done(&pieces[key].hash);
        let key = self.unjudged.iter().position(done)?;
        let key = self.unjudged.swap_remove(key);
        Some((key.torrent, self.judge(key)))
    }

    /// Compares the hash of a piece that is all here.
    fn judge(&mut self, key: Key) -> Filled {
        let Key { torrent, piece } = key;
        let span = self.span(key);
        let Some(entry) = self.pieces.get_mut(&key) else {
            return Filled::Stale;
        };
        if self.hasher.finish(&mut entry.hash)
            != self.torrents[&torrent].info.pieces[piece as usize]
        {
            return Filled::Corrupt(piece, self.restart(key));
        }
        entry.open = false;
        entry.given = None;
        for slot in &mut entry.blocks {
            slot.state = State::Verified;
        }
        let liars = entry.trial.take().map(|trial| trial.liars());
        for reader in &mut self.readers {
            if reader.torrent != torrent {
                continue;
            }
            if span.contains(&reader.pos) {
                reader.wake();
            }
            reader.unchecked.retain(|&(index, ..)| index != piece);
        }
        self.note(torrent, true);
        Filled::Verified(piece, liars.unwrap_or_default())
    }

    /// Starts a wrong piece over and closes the readers that were given some of it. Returns who
    /// sent it.
    fn restart(&mut self, key: Key) -> Vec<PeerId> {
        let span = self.span(key);
        self.last += 1;
        let Some(piece) = self.pieces.get_mut(&key) else {
            return Vec::new();
        };
        let mut sent = BTreeMap::new();
        for slot in piece.blocks.iter().filter(|slot| slot.state == State::Here) {
            *sent.entry(slot.sender).or_insert(0) += 1;
        }
        let mut trial = match piece.trial.take() {
            Some(mut trial) => {
                // It was not enough to leave out who seemed to lie: one after another then.
                let most = sent.iter().filter(|&(&peer, _)| trial.only != Some(peer));
                trial.only = most.max_by_key(|&(_, count)| *count).map(|(&peer, _)| peer);
                trial
            }
            None => {
                let mut trial = Box::new(Trial {
                    seal: RandomState::new(),
                    versions: Vec::new(),
                    suspects: Vec::new(),
                    only: None,
                });
                let unchecked = |(slot, _): &(&Slot, u32)| slot.state == State::Here;
                for (slot, block) in piece.blocks.iter().zip(0..).filter(unchecked) {
                    let length = length_of(&span, block);
                    trial.hear(block, slot.sender, &self.pool.get(slot.place)[..length]);
                }
                trial
            }
        };
        if trial.versions.len() >= ATTEMPTS * piece.blocks.len() {
            trial.versions.clear();
        }
        for block in 0..piece.blocks.len() {
            piece.free(block, &mut self.pool);
        }
        for reader in &mut self.readers {
            let given = |&(index, generation, _): &(u32, u64, u32)| {
                (index, generation) == (key.piece, piece.generation)
            };
            if reader.torrent == key.torrent && reader.unchecked.iter().any(given) {
                reader.shut();
            }
        }
        *piece = Piece {
            given: piece.given,
            trial: Some(trial),
            ..Piece::new(self.last, piece.len())
        };
        sent.into_keys().collect()
    }

    /// Whether the reader may be given something now.
    pub fn has_ready(&self, id: ReaderId) -> bool {
        self.reader(id).is_some_and(|reader| {
            let block = reader.pos % self.piece_length(reader.torrent) / u64::from(BLOCK);
            let piece = self.pieces.get(&self.current(reader));
            piece.is_some_and(|piece| piece.may_give(&piece.blocks[block as usize]))
        })
    }

    /// Drops what a peer sent that was not checked yet: it has been caught sending wrong bytes.
    /// Readers that were given some of that are closed.
    pub fn distrust(&mut self, torrent: TorrentId, peer: PeerId) {
        // Some lie before it is known what the torrent consists of.
        if !self.torrents.contains_key(&torrent) {
            return;
        }
        let length = self.piece_length(torrent);
        for key in self.keys(torrent) {
            let Some(piece) = self.pieces.get_mut(&key) else {
                continue;
            };
            if !piece.open {
                let from = |slot: &Slot| slot.state == State::Here && slot.sender == peer;
                if piece.blocks.iter().any(from) {
                    self.evict(key);
                }
                continue;
            }
            if let Some(trial) = &mut piece.trial {
                trial.versions.retain(|&(_, sender, _)| sender != peer);
                trial.only = trial.only.filter(|&only| only != peer);
                trial.suspect();
            }
            let purged = piece.purge(|sender| sender == peer, &mut self.pool);
            self.shift.added |= !purged.is_empty();
            for reader in &mut self.readers {
                let end = match reader.pos / length == key.piece.into() {
                    true => (reader.pos % length).div_ceil(BLOCK.into()) as u32,
                    false => u32::MAX,
                };
                let wrong = |&(index, generation, from): &(u32, u64, u32)| {
                    let given = from..end;
                    (index, generation) == (key.piece, piece.generation)
                        && purged.iter().any(|block| given.contains(block))
                };
                if reader.torrent == torrent && reader.unchecked.iter().any(wrong) {
                    reader.shut();
                }
            }
        }
    }

    /// Fills `out` with what the reader may be given now and says how many slices that is. What
    /// is not checked yet is given only when there is nothing checked to give.
    pub fn ready<'a>(&'a self, id: ReaderId, out: &mut [IoSlice<'a>; SLICES]) -> usize {
        let Some(reader) = self.reader(id).filter(|reader| reader.is_open()) else {
            return 0;
        };
        let length = self.piece_length(reader.torrent);
        let (mut pos, mut count, mut verified) = (reader.pos, 0, None);
        let mut key = self.current(reader);
        'pieces: while let Some(piece) = self.pieces.get(&key) {
            // The next piece may be shorter than where in it the reader would go on.
            if pos == reader.end {
                break;
            }
            let first = (pos % length / u64::from(BLOCK)) as usize;
            for slot in &piece.blocks[first..] {
                let state = slot.state;
                if count == SLICES
                    || pos == reader.end
                    || !piece.may_give(slot)
                    || *verified.get_or_insert(state) != state
                {
                    break 'pieces;
                }
                let start = (pos % length % u64::from(BLOCK)) as usize;
                let to_piece_end = length - pos % length;
                let size = (SLOT as u64 - start as u64)
                    .min(to_piece_end)
                    .min(reader.end - pos) as usize;
                out[count] = IoSlice::new(&self.pool.get(slot.place)[start..start + size]);
                count += 1;
                pos += size as u64;
            }
            if verified == Some(State::Here) {
                break;
            }
            key.piece += 1;
        }
        count
    }

    /// The reader has nothing to give and its client wants more.
    pub fn starve(&mut self, id: ReaderId, now: Instant) {
        if let Some(reader) = self.reader_mut(id) {
            reader.waiting.get_or_insert(now);
            reader.blocked = None;
        }
    }

    /// The client of the reader takes nothing now.
    pub fn block_reader(&mut self, id: ReaderId, now: Instant) {
        if let Some(reader) = self.reader_mut(id) {
            reader.blocked.get_or_insert(now);
            reader.waiting = None;
        }
    }

    /// The client took `count` bytes of what was ready. Says whether the windows are to be looked
    /// at again.
    pub fn advance(&mut self, id: ReaderId, count: u64) -> bool {
        let step = (self.limit() / 16).min(1 << 20);
        let index = (self.limit() / 16).min(INDEX);
        let Some(at) = self.readers.iter().position(|reader| reader.id == id) else {
            return false;
        };
        let key = self.current(&self.readers[at]);
        let length = self.piece_length(key.torrent);
        let reader = &mut self.readers[at];
        let block = (reader.pos % length / u64::from(BLOCK)) as usize;
        if let Some(piece) = self.pieces.get_mut(&key) {
            let life = (key.piece, piece.generation);
            let mut known = reader.unchecked.iter();
            if piece.blocks[block].state == State::Here
                && !known.any(|&(index, generation, _)| (index, generation) == life)
            {
                reader.unchecked.push((life.0, life.1, block as u32));
                self.last += 1;
                piece.given.get_or_insert(self.last);
            }
        }
        let from = reader.pos.max(reader.file_end.saturating_sub(index));
        reader.pos = (reader.pos + count).min(reader.end);
        reader.waiting = None;
        reader.blocked = None;
        // What another reads as well has its place already.
        let due = !reader.along && reader.pos - reader.planned >= step;
        if from < reader.pos {
            let read = from..reader.pos;
            if let Some(contents) = self.torrents.get_mut(&key.torrent) {
                let kept = &mut contents.index;
                let same = kept.end + index >= reader.file_end
                    && read.start <= kept.end
                    && kept.start <= read.end;
                let end = kept.end.max(read.end);
                *kept = match same {
                    true => kept.start.min(read.start).max(end.saturating_sub(index))..end,
                    false => read,
                };
            }
        }
        due
    }
}

#[cfg(test)]
impl Cache {
    /// Checks the books: the memory taken, and that every block waited for is one that as many
    /// peers owe by `requests`: how many do, by its torrent, piece, generation and offset.
    pub fn check(&self, requests: &BTreeMap<(TorrentId, u32, u64, u32), u8>) {
        let mut reserved = 0;
        for (key, piece) in &self.pieces {
            let count = |wanted: fn(&Slot) -> bool| {
                piece.blocks.iter().filter(|slot| wanted(slot)).count() as u32
            };
            assert_eq!(piece.held, count(|slot| slot.place != u32::MAX), "{key:?}");
            assert_eq!(
                piece.missing,
                count(|slot| slot.state == State::Missing),
                "{key:?}"
            );
            reserved += piece.reserved();
            for (slot, at) in piece.blocks.iter().zip(0..) {
                if matches!(slot.state, State::Asked | State::Filling) {
                    let owed = (key.torrent, key.piece, piece.generation, at * BLOCK);
                    assert_eq!(requests.get(&owed), Some(&slot.copies), "{owed:?}");
                }
            }
        }
        assert_eq!(self.reserved, reserved);
        assert!(reserved <= self.limit, "{reserved} slots of {}", self.limit);
        let held: u32 = self.pieces.values().map(|piece| piece.held).sum();
        assert_eq!(self.pool.taken(), held as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::Wake;

    use sha1::{Digest, Sha1};

    const TORRENT: TorrentId = 1;
    const PEER: PeerId = 5;

    /// Pieces of two blocks of zeros, and a cache for `limit` blocks.
    fn cache(pieces: u64, limit: usize) -> Cache {
        let length = pieces * 2 * u64::from(BLOCK);
        let info = Info {
            name: String::new(),
            length,
            piece_length: 2 * BLOCK,
            pieces: vec![Sha1::digest([0; 2 * SLOT]).into(); pieces as usize].into(),
            files: Vec::new(),
            private: false,
        };
        let mut cache = Cache::new(limit * SLOT);
        cache.insert(TORRENT, Rc::new(info));
        cache
    }

    fn open(cache: &mut Cache, block: u64) -> ReaderId {
        let end = cache.torrents[&TORRENT].info.length;
        let reader = cache.open(TORRENT, block * SLOT as u64..end, end);
        cache.starve(reader, Instant::now());
        cache.plan(Instant::now());
        reader
    }

    fn begin(cache: &mut Cache, index: u32, block: u32) -> Option<Ticket> {
        begin_from(cache, index, block, PEER)
    }

    fn begin_from(cache: &mut Cache, index: u32, block: u32, peer: PeerId) -> Option<Ticket> {
        let block = Block {
            index,
            begin: block * BLOCK,
            length: BLOCK,
        };
        cache.begin(TORRENT, &block, peer, None)
    }

    fn fill(cache: &mut Cache, index: u32, block: u32) -> Filled {
        let ticket = begin(cache, index, block).unwrap();
        cache.buffer(&ticket).unwrap().fill(0);
        cache.filled(&ticket)
    }

    fn ready(cache: &Cache, reader: ReaderId) -> usize {
        cache.ready(reader, &mut [IoSlice::new(&[]); SLICES])
    }

    /// Has the torrent of `cache` stored, all but the pieces `stored` still to be.
    fn pursue(cache: &mut Cache, stored: Range<usize>) {
        let info = Rc::clone(&cache.torrents[&TORRENT].info);
        let length = u64::from(info.piece_length);
        let units = (0..info.pieces.len() as u64).map(|at| at * length..(at + 1) * length);
        let mut saved = vec![false; info.pieces.len()];
        saved[stored].fill(true);
        let goal = Goal::new(&info, units.collect(), saved.clone(), saved);
        cache.pursue(TORRENT, goal);
        cache.plan(Instant::now());
    }

    fn held(cache: &Cache) -> Vec<u32> {
        cache.pieces(TORRENT).map(|piece| piece.index).collect()
    }

    #[test]
    fn pieces_to_be_stored_stay_until_they_are() {
        let mut cache = cache(100, 16);
        pursue(&mut cache, 0..0);
        assert_eq!(held(&cache), [0, 1, 2, 3], "half of the cache");
        for index in [0, 1] {
            fill(&mut cache, index, 0);
            fill(&mut cache, index, 1);
        }
        // The reader leaves a quarter to what is stored: the pieces that are here go first.
        let reader = open(&mut cache, 80);
        assert_eq!(held(&cache), [0, 1, 40, 41, 42, 43, 44, 45]);
        assert_eq!(cache.next_write(TORRENT), Ok(Some(0)));
        let bytes = cache.copy(TORRENT, 100..2 * SLOT as u64).unwrap();
        assert!(bytes.len() == 2 * SLOT - 100 && bytes.iter().all(|&byte| byte == 0));
        assert!(cache.copy(TORRENT, 0..5 * SLOT as u64).is_none());
        cache.written(TORRENT, 0, true);
        cache.set_readable(TORRENT, 0..1, true);
        cache.plan(Instant::now());
        assert!(!held(&cache).contains(&0) && held(&cache).contains(&1));
        assert_eq!(cache.next_write(TORRENT), Ok(Some(1)));
        // Nothing is held for a disk that takes nothing.
        cache.pause(TORRENT, true);
        cache.plan(Instant::now());
        assert_eq!(held(&cache), [40, 41, 42, 43, 44, 45, 46, 47]);
        assert!(cache.admitted(reader));
        cache.resize(SLOT);
        assert!(cache.next_write(TORRENT).is_err());
    }

    #[test]
    fn a_piece_without_room_is_awaited_all_the_same() {
        // Of three pieces that go to S3 as one part the last is still to come.
        let mut cache = cache(40, 13);
        let info = Rc::clone(&cache.torrents[&TORRENT].info);
        let at = |piece: u64| piece * u64::from(info.piece_length);
        let parts = [at(0)..at(6), at(6)..at(9), at(9)..at(40)];
        let mut readable = vec![false; 40];
        readable[..6].fill(true);
        let goal = Goal::new(&info, parts.into(), vec![true, false, true], readable);
        cache.pursue(TORRENT, goal);
        cache.pause(TORRENT, true);
        let read = |cache: &mut Cache, blocks: Range<u64>| {
            let bytes = blocks.start * SLOT as u64..blocks.end * SLOT as u64;
            cache.open(TORRENT, bytes, at(40))
        };
        read(&mut cache, 29..32);
        read(&mut cache, 57..60);
        let first = read(&mut cache, 12..16);
        cache.plan(Instant::now());
        for index in [6, 7] {
            fill(&mut cache, index, 0);
            fill(&mut cache, index, 1);
        }
        cache.close(first);
        // Two readers come to it, and there is no room.
        read(&mut cache, 15..80);
        read(&mut cache, 15..80);
        cache.pause(TORRENT, false);
        cache.plan(Instant::now());
        assert_eq!(held(&cache), [6, 7, 14, 15, 28, 29]);
    }

    #[test]
    fn an_index_nobody_reads_makes_room_for_what_is_stored() {
        let mut cache = cache(4, 4);
        let end = cache.torrents[&TORRENT].info.length;
        let index = open(&mut cache, 7);
        fill(&mut cache, 3, 1);
        cache.advance(index, SLOT as u64);
        cache.close(index);
        // Written as one part, they take the whole cache.
        let info = Rc::clone(&cache.torrents[&TORRENT].info);
        let parts = [0..end / 2, end / 2..end];
        let goal = Goal::new(&info, parts.into(), vec![false, true], vec![false; 4]);
        cache.pursue(TORRENT, goal);
        cache.plan(Instant::now());
        assert_eq!(held(&cache), [0, 1]);
    }

    #[test]
    fn parts_that_share_a_piece_do_not_push_each_other_out() {
        let mut cache = cache(100, 16);
        let info = Rc::clone(&cache.torrents[&TORRENT].info);
        let (length, end) = (u64::from(info.piece_length), info.length);
        // Each part begins in the middle of the last piece of the one before.
        let starts = (0..end).step_by(length as usize);
        let parts: Rc<[_]> = starts
            .map(|at| at.saturating_sub(length / 2)..at + length / 2)
            .collect();
        let saved = vec![false; parts.len()];
        let reader = open(&mut cache, 80);
        cache.pursue(TORRENT, Goal::new(&info, parts, saved, vec![false; 100]));
        cache.plan(Instant::now());
        cache.close(reader);
        cache.plan(Instant::now());
        let begun = held(&cache);
        for _ in 0..3 {
            cache.plan(Instant::now());
            assert_eq!(held(&cache), begun);
        }
    }

    #[test]
    fn what_is_on_its_way_is_not_given_up_for_another_torrent() {
        let mut cache = cache(100, 12);
        pursue(&mut cache, 0..0);
        assert_eq!(held(&cache), [0, 1, 2]);
        // The parts of this one are larger, and its turn comes first.
        let info = Rc::clone(&cache.torrents[&TORRENT].info);
        let other = TORRENT + 1;
        cache.insert(other, Rc::clone(&info));
        let part = 8 * SLOT as u64;
        let parts = (0..25).map(|at| at * part..(at + 1) * part).collect();
        let goal = Goal::new(&info, parts, vec![false; 25], vec![false; 100]);
        cache.pursue(other, goal);
        pursue(&mut cache, 0..0);
        assert_eq!(held(&cache), [0, 1, 2, 3]);
        // Nobody sends any of it, and the other gets its turn.
        for _ in 0..5 {
            cache.measure();
        }
        cache.plan(Instant::now());
        assert_eq!(cache.pieces(other).count(), 4);
    }

    #[test]
    fn a_download_that_comes_gets_its_share_at_once() {
        let mut cache = cache(100, 16);
        pursue(&mut cache, 0..0);
        assert_eq!(cache.kept.len(), 4);
        let info = Rc::clone(&cache.torrents[&TORRENT].info);
        let other = TORRENT + 1;
        cache.insert(other, Rc::clone(&info));
        let units = (0..100).map(|piece| {
            let start = piece * 2 * SLOT as u64;
            start..start + 2 * SLOT as u64
        });
        let goal = Goal::new(&info, units.collect(), vec![false; 100], vec![false; 100]);
        cache.pursue(other, goal);
        cache.plan(Instant::now());
        let kept = cache.kept.iter().map(|key| (key.torrent, key.piece));
        let both = [(TORRENT, 0), (TORRENT, 1), (other, 0), (other, 1)];
        assert!(kept.eq(both));
    }

    #[test]
    fn readers_of_what_is_stored_take_no_room() {
        let mut cache = cache(100, 16);
        pursue(&mut cache, 0..50);
        let before = held(&cache);
        let far = open(&mut cache, 0);
        assert_eq!(cache.stored(far), Some((TORRENT, 0..100 * SLOT as u64)));
        assert_eq!(held(&cache), before);
        // One that comes to the end of it soon finds more there.
        let near = open(&mut cache, 96);
        assert_eq!(
            cache.stored(near),
            Some((TORRENT, 96 * SLOT as u64..100 * SLOT as u64))
        );
        assert!(cache.admitted(far) && cache.admitted(near));
        assert_eq!(held(&cache), [50, 51, 52, 53, 54, 55, 56, 57]);
        // What turns out to be gone is waited for like anything else.
        cache.set_readable(TORRENT, 0..50, false);
        cache.plan(Instant::now());
        assert_eq!(cache.stored(far), None);
        assert!(held(&cache).contains(&0) && held(&cache).contains(&48));
    }

    #[test]
    fn who_waits_for_a_piece_is_told_that_it_is_stored() {
        struct Woken(AtomicBool);
        impl Wake for Woken {
            fn wake(self: Arc<Self>) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        // A part of a file in S3 is stored, but not to be read before the others are.
        let mut cache = cache(100, 16);
        pursue(&mut cache, 0..0);
        let reader = open(&mut cache, 80);
        let woken = Arc::new(Woken(AtomicBool::new(false)));
        cache.watch(reader, &Waker::from(Arc::clone(&woken)));
        cache.set_readable(TORRENT, 0..40, true);
        assert!(!woken.0.load(Ordering::Relaxed));
        cache.set_readable(TORRENT, 40..100, true);
        assert!(woken.0.load(Ordering::Relaxed));
    }

    #[test]
    fn a_ticket_ends_with_the_life_of_its_piece() {
        let mut cache = cache(8, 2);
        let reader = open(&mut cache, 0);
        let old = begin(&mut cache, 0, 1).unwrap();
        assert!(cache.buffer(&old).is_some());
        cache.close(reader);
        let away = open(&mut cache, 8);
        assert!(cache.buffer(&old).is_none(), "the piece is gone");
        cache.close(away);
        open(&mut cache, 0);
        assert!(cache.buffer(&old).is_none(), "the piece is another");
        // Even the same block from the same peer is not the one that was cut off.
        let new = begin(&mut cache, 0, 1).unwrap();
        assert!(cache.buffer(&old).is_none());
        assert_eq!(cache.filled(&old), Filled::Stale);
        assert!(cache.buffer(&new).is_some());
        assert_eq!(cache.filled(&new), Filled::Stored);
    }

    #[test]
    fn unchecked_bytes_are_given_only_when_there_are_no_others() {
        let mut cache = cache(8, 8);
        let reader = open(&mut cache, 0);
        assert_eq!(fill(&mut cache, 1, 0), Filled::Stored);
        assert_eq!(ready(&cache, reader), 0);
        assert_eq!(fill(&mut cache, 0, 0), Filled::Stored);
        assert_eq!(ready(&cache, reader), 1, "the player waits for this");
        assert_eq!(fill(&mut cache, 0, 1), Filled::Verified(0, vec![]));
        assert_eq!(ready(&cache, reader), 2, "the next piece is not checked");
        cache.advance(reader, 2 * SLOT as u64);
        assert_eq!(ready(&cache, reader), 1);
        // Wrong bytes in the rest of the piece: who was given its start is told.
        cache.advance(reader, SLOT as u64);
        let other = open(&mut cache, 2);
        let ticket = begin(&mut cache, 1, 1).unwrap();
        cache.buffer(&ticket).unwrap().fill(1);
        assert_eq!(cache.filled(&ticket), Filled::Corrupt(1, vec![PEER]));
        assert!(cache.closed(reader) && !cache.closed(other));
        assert_eq!(ready(&cache, other), 0);
        // Nothing of the liar is given to anyone else either, nor is it waited for in vain.
        fill(&mut cache, 1, 1);
        fill(&mut cache, 2, 0);
        assert!(!cache.has_ready(other), "it was wrong before");
        cache.distrust(TORRENT, PEER);
        assert!(cache.plan(Instant::now()).added);
        assert_eq!(fill(&mut cache, 1, 1), Filled::Stored);
        assert_eq!(fill(&mut cache, 1, 0), Filled::Verified(1, vec![]));
        assert_eq!(fill(&mut cache, 2, 1), Filled::Stored);
        cache.distrust(TORRENT, PEER);
        assert_eq!(ready(&cache, other), 2);
        assert_eq!(fill(&mut cache, 2, 0), Filled::Stored, "the rest is gone");
    }

    #[test]
    fn nothing_of_a_piece_is_given_while_its_hash_is_awaited() {
        let mut cache = cache(8, 16);
        let reader = open(&mut cache, 0);
        cache.hasher.turn(true);
        // Held up, the thread cannot be done before it is looked at.
        let fill_all = |cache: &mut Cache, piece, byte| {
            let key = Key {
                torrent: TORRENT,
                piece,
            };
            let state = cache.pieces[&key].hash.state();
            let held = state.lock().unwrap();
            for block in 0..2 {
                let ticket = begin(cache, piece, block).unwrap();
                cache.buffer(&ticket).unwrap().fill(byte);
                assert_eq!(cache.filled(&ticket), Filled::Stored);
            }
            assert!(!cache.has_ready(reader) && !cache.whole(TORRENT).any(|whole| whole == piece));
            assert_eq!(cache.judged(), None);
            drop(held);
        };
        let wait = |cache: &mut Cache| loop {
            if let Some((TORRENT, filled)) = cache.judged() {
                return filled;
            }
            std::thread::yield_now();
        };
        fill_all(&mut cache, 1, 1);
        assert_eq!(wait(&mut cache), Filled::Corrupt(1, vec![PEER]));
        // A block that was taken away is not made up for by a hash it was still part of.
        fill_all(&mut cache, 0, 0);
        cache.distrust(TORRENT, PEER);
        cache.hasher.turn(false);
        assert_eq!(cache.judged(), None);
        cache.hasher.turn(true);
        fill_all(&mut cache, 0, 0);
        // No reader comes to it any more, but it is as good as checked.
        cache.close(reader);
        let other = open(&mut cache, 8);
        assert!(held(&cache).contains(&0));
        assert_eq!(wait(&mut cache), Filled::Verified(0, vec![]));
        assert!(cache.whole(TORRENT).eq([0]) && !cache.closed(other));
        // Nor is one missed that is gone.
        fill_all(&mut cache, 4, 0);
        cache.remove(TORRENT);
        cache.hasher.turn(false);
        assert_eq!(cache.judged(), None);
    }

    #[test]
    fn a_reader_is_hungry_by_the_speed_it_has() {
        let mut cache = cache(8, 16);
        let reader = open(&mut cache, 0);
        for (piece, block) in (0..4).flat_map(|piece| [(piece, 0), (piece, 1)]) {
            fill(&mut cache, piece, block);
        }
        assert!(cache.hungry(TORRENT), "it is not known how fast it will be");
        for _ in 0..5 {
            for _ in 0..30 {
                cache.measure();
            }
            cache.advance(reader, SLOT as u64);
        }
        cache.measure();
        // At half a block a second three blocks are enough for six.
        assert!(!cache.hungry(TORRENT));
        cache.advance(reader, 2 * SLOT as u64);
        assert!(cache.hungry(TORRENT));
        let info = Rc::clone(&cache.torrents[&TORRENT].info);
        cache.insert(2, info);
        cache.close(reader);
        cache.open(2, 0..1, 1);
        cache.plan(Instant::now());
        assert!(cache.hungry(2) && !cache.hungry(TORRENT));
    }

    #[test]
    fn memory_goes_back_once_a_smaller_limit_lets_it() {
        let mut cache = cache(128, 256);
        open(&mut cache, 0);
        // Pieces next to each other are in different slabs.
        for piece in (0..32).flat_map(|first| (first..128).step_by(32)) {
            for block in 0..2 {
                fill(&mut cache, piece, block);
            }
        }
        cache.resize(64 * SLOT);
        assert_eq!((cache.pool.slabs(), cache.reserved), (4, 64));
        for piece in 8..32 {
            let torrent = TORRENT;
            cache.evict(Key { torrent, piece });
        }
        cache.measure();
        assert_eq!((cache.pool.slabs(), cache.reserved), (1, 16));
    }

    #[test]
    fn what_was_watched_is_kept_for_a_step_back() {
        // Pieces of two blocks: of sixteen blocks a quarter is for those passed.
        let mut cache = cache(32, 16);
        cache.ahead = 75;
        let reader = open(&mut cache, 0);
        let held =
            |cache: &Cache| -> Vec<u32> { cache.pieces.keys().map(|key| key.piece).collect() };
        assert_eq!(
            held(&cache),
            Vec::from_iter(0..8),
            "nothing is behind the start"
        );
        for piece in 0..12 {
            for block in 0..2 {
                fill(&mut cache, piece, block);
            }
            let block = cache.reader(reader).unwrap().pos + 2 * SLOT as u64;
            cache.reader_mut(reader).unwrap().pos = block;
            cache.plan(Instant::now());
        }
        assert_eq!(
            held(&cache),
            Vec::from_iter(10..18),
            "two behind, six ahead"
        );

        // Players step back by a new connection.
        cache.close(reader);
        let back = open(&mut cache, 20);
        assert_eq!(ready(&cache, back), 4, "the pieces passed are here");
        cache.close(back);
        // Nothing is behind a jump, so all of it is for what comes.
        let away = open(&mut cache, 40);
        assert_eq!(held(&cache), Vec::from_iter(20..28));
        cache.close(away);
    }

    #[test]
    fn one_that_goes_along_with_a_reader_takes_nothing_from_it() {
        let mut cache = cache(4000, 1000);
        open(&mut cache, 0);
        let window = |cache: &Cache| cache.readers(TORRENT).next().unwrap().1;
        let before = window(&cache);
        assert_eq!(before, 0..1000 * SLOT as u64);
        cache.shift = Shift::default();
        let end = cache.torrents[&TORRENT].info.length;
        for (at, jumped) in [(500, false), (3000, true)] {
            let along = cache.open_along(TORRENT, at * SLOT as u64..end, end);
            assert_eq!(cache.shift.jumped, jumped, "{at}");
            cache.plan(Instant::now());
            assert_eq!(window(&cache), before);
            cache.close(along);
            cache.plan(Instant::now());
            assert_eq!(window(&cache), before);
        }
    }

    #[test]
    fn a_window_by_time_follows_the_pace_of_the_player() {
        const MIB: u64 = 1 << 20;
        let mut cache = cache(8 << 10, 8 << 10);
        cache.time = Some(Time {
            ahead: 10,
            behind: 5,
        });
        let reader = open(&mut cache, 0);
        let fetch = |cache: &mut Cache| {
            let open = cache.pieces.iter().filter(|(_, piece)| piece.open);
            let open: Vec<u32> = open.map(|(key, _)| key.piece).collect();
            for piece in open {
                for block in 0..2 {
                    fill(cache, piece, block);
                }
            }
        };
        // In MiB around the reader.
        let around = |cache: &Cache| {
            let pos = (cache.reader(reader).unwrap().pos / MIB) as i64;
            let held = held(cache);
            let at = |piece: u32| i64::from(piece) / 32 - pos;
            (at(held[0]), at(held[held.len() - 1] + 1))
        };
        fetch(&mut cache);
        assert_eq!(around(&cache), (0, 64), "its pace is not known");
        for _ in 0..80 {
            cache.advance(reader, MIB);
            cache.block_reader(reader, Instant::now());
            cache.measure();
            cache.plan(Instant::now());
            fetch(&mut cache);
        }
        assert_eq!(around(&cache), (-5, 10));
        assert!(cache.pool.slabs() <= 17, "{}", cache.pool.slabs());

        // One beside it that only goes along changes nothing.
        let at = cache.reader(reader).unwrap().pos;
        let end = cache.torrents[&TORRENT].info.length;
        let along = cache.open_along(TORRENT, at..end, end);
        for _ in 0..10 {
            for reader in [reader, along] {
                cache.advance(reader, MIB);
            }
            cache.block_reader(reader, Instant::now());
            cache.measure();
            cache.plan(Instant::now());
            fetch(&mut cache);
        }
        assert_eq!(around(&cache), (-5, 10));
        cache.close(along);

        // A pause is no slower pace.
        for _ in 0..2 * PAUSE {
            cache.measure();
        }
        cache.plan(Instant::now());
        assert_eq!(around(&cache), (-5, 10));

        // One that had to wait gets twice as much, once.
        for _ in 0..3 {
            cache.starve(reader, Instant::now());
            cache.measure();
        }
        cache.plan(Instant::now());
        assert_eq!(
            around(&cache),
            (-5, 25),
            "what was let go is not fetched again"
        );

        // Nothing is left of where it was, once another one has jumped away and settled.
        cache.close(reader);
        let away = open(&mut cache, 200 * 64);
        cache.block_reader(away, Instant::now());
        cache.measure();
        cache.plan(Instant::now());
        assert!(held(&cache)[0] >= 200 * 32);
    }

    #[test]
    fn a_short_pause_or_a_slow_swarm_hardly_changes_the_pace() {
        const MIB: u64 = 1 << 20;
        for waits in [false, true] {
            let mut cache = cache(8 << 10, 8 << 10);
            let reader = open(&mut cache, 0);
            for second in 0..100 {
                match second {
                    50..95 if waits => cache.starve(reader, Instant::now()),
                    50..95 => {}
                    _ => {
                        cache.advance(reader, MIB);
                        cache.block_reader(reader, Instant::now());
                    }
                }
                cache.measure();
            }
            let (pace, ..) = cache.reader(reader).unwrap().pace.unwrap();
            assert!((MIB * 3 / 4..=MIB).contains(&pace), "{waits}: {pace}");
        }
    }

    #[test]
    fn a_torrent_nobody_reads_makes_room_for_another() {
        let mut cache = cache(8, 4);
        let reader = open(&mut cache, 0);
        for (piece, block) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            fill(&mut cache, piece, block);
        }
        cache.close(reader);
        let info = Rc::clone(&cache.torrents[&TORRENT].info);
        let end = info.length;
        cache.insert(2, info);
        assert_eq!(cache.pieces(TORRENT).count(), 2);
        let reader = cache.open(2, 0..end, end);
        cache.starve(reader, Instant::now());
        cache.plan(Instant::now());
        assert_eq!(
            cache.pieces(2).map(|piece| piece.index).collect::<Vec<_>>(),
            [0, 1]
        );
        assert_eq!(cache.pieces(TORRENT).count(), 0);
        cache.remove(2);
        assert!(cache.closed(reader));
        assert_eq!((cache.pool.slabs(), cache.reserved), (0, 0));
    }
}
