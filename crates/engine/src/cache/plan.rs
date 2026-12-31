//! Which pieces have a place: the windows of the readers, and what goes to make room for them.

use super::pick::URGENT;
use super::reader::KNOWN;
use super::*;

/// Kept behind a reader for a player that steps back a little.
const BEHIND: u64 = 2 << 20;
/// How long a player takes nothing before its connection may be closed for one that waits.
const IDLE: Duration = Duration::from_secs(1);
/// This part of the cache may hold pieces that are fetched only to be checked.
const CHECKED: u32 = 4;
/// A window by time is for this much until the pace is known, and never for less than that: peers
/// need something to be asked for.
const UNKNOWN: u64 = 64 << 20;
const FLOOR: u64 = 8 << 20;
/// The window of a reader that goes along with another.
const ALONG: u64 = 2 << 20;

impl Cache {
    /// Gives every reader its share of the cache as a window and decides which pieces are in it.
    pub fn plan(&mut self, now: Instant) -> Shift {
        let beside = self.beside();
        let unused = self.share(beside);
        self.doubt();
        self.keep((beside + unused).min(self.limit / 2).max(beside));
        self.drop_unfinished();
        let mut victims = None;
        self.admit_current(&mut victims, now);
        self.awaited = self.awaited();
        self.admit_ahead(&mut victims);
        self.awaited = 0;
        self.admit_kept(&mut victims);
        if self.time.is_some() {
            self.leave();
        }
        std::mem::take(&mut self.shift)
    }

    /// How much of its share a reader needs, and how much of that is for what it has passed.
    fn portion(&self, reader: &Reader, share: u64) -> (u64, u64) {
        let Some(time) = self.time else {
            return (share, share * u64::from(100 - self.ahead.min(100)) / 100);
        };
        let (behind, all) = (u64::from(time.behind), u64::from(time.ahead + time.behind));
        let least = FLOOR.max(2 * self.piece_length(reader.torrent));
        let wanted = match reader.pace {
            Some((pace, known, _)) if known >= KNOWN => pace
                .saturating_mul(all)
                .saturating_mul(1 << reader.doubled.min(16)),
            _ => UNKNOWN,
        };
        let wanted = wanted.max(least).min(share);
        (wanted, wanted / all.max(1) * behind)
    }

    /// Lets go of what lies outside the windows: behind them, and ahead where nothing leads to it.
    /// What was fetched ahead of a reader stays when its window shrinks.
    fn leave(&mut self) {
        let mut near: Vec<Range<Key>> = Vec::new();
        for reader in self.readers.iter().filter(|reader| reader.is_open()) {
            let torrent = reader.torrent;
            let key = |piece| Key { torrent, piece };
            // One without a pace may fetch for those to come.
            let mut pieces = 0..u32::MAX;
            if reader.along || reader.pace.is_some() {
                let window = reader.pos..reader.window.end.max(reader.pos + 1);
                pieces = pieces_of(&window, self.piece_length(torrent));
                while self.pieces.contains_key(&key(pieces.end)) {
                    pieces.end += 1;
                }
            }
            near.push(key(pieces.start)..key(pieces.end));
        }
        let read = |key: &Key| self.of(key.torrent).next().is_some();
        let closed = self.pieces.iter().filter(|(_, piece)| !piece.open);
        let left: Vec<Key> = closed
            .map(|(&key, _)| key)
            .filter(|key| read(key) && !near.iter().any(|near| near.contains(key)))
            .collect();
        for key in left {
            self.trim_piece(key);
        }
    }

    /// How much of what a reader has passed is kept, out of its share: no more than there is, so
    /// that the start of a film and a jump ahead leave all of it for what comes. The piece being
    /// read and the next one always have their place. What is stored needs none.
    fn passed(&self, reader: &Reader, share: u64) -> u64 {
        let length = self.piece_length(reader.torrent);
        let (share, most) = self.portion(reader, share);
        let most = most.min(share.saturating_sub(2 * length));
        if self.reads(self.current(reader)) {
            return 0;
        }
        let mut start = reader.pos / length * length;
        while reader.pos - start < most && start > 0 {
            let torrent = reader.torrent;
            let key = Key {
                torrent,
                piece: (start / length) as u32 - 1,
            };
            let piece = self.pieces.get(&key).filter(|_| !self.reads(key));
            let Some(piece) = piece.filter(|piece| piece.is_verified()) else {
                break;
            };
            // Of the oldest only the end may be left.
            let blocks = piece.blocks.iter().rev();
            let here = blocks.take_while(|slot| slot.state == State::Verified);
            let here = here.count() as u64 * u64::from(BLOCK);
            start -= here.min(length);
            if here < length {
                break;
            }
        }
        most.min(reader.pos - start)
    }

    /// Splits the cache evenly, but for the slots `beside`; what a reader near its end does not need
    /// goes to the others. Says how many slots are left then.
    fn share(&mut self, beside: u32) -> u32 {
        let all = u64::from(self.limit - beside) * SLOT as u64;
        let mut left = all;
        // It takes no share, or the windows of others would jump whenever it comes and goes.
        for reader in self.readers.iter_mut().filter(|reader| reader.along) {
            reader.window = reader.pos..reader.end.min(reader.pos + ALONG);
            reader.planned = reader.pos;
        }
        let open = self.readers.iter().enumerate();
        let open = open.filter(|(_, reader)| reader.is_open() && !reader.along);
        let share = all / (open.clone().count() as u64).max(1);
        let mut open: Vec<(u64, usize, u64)> = open
            .map(|(index, reader)| {
                let passed = self.passed(reader, share);
                let wanted = self.portion(reader, all).0 - passed;
                (self.lacking(reader, all).min(wanted), index, passed)
            })
            .collect();
        open.sort_unstable();
        let count = open.len() as u64;
        for (at, (lacking, index, passed)) in (0..).zip(open) {
            let share = left / (count - at);
            let ahead = (share - passed).min(lacking);
            left -= ahead + passed;
            let end = self.reach(&self.readers[index], ahead, all);
            let behind = passed.max(BEHIND.min(share / 8));
            let reader = &mut self.readers[index];
            reader.window = reader.pos.saturating_sub(behind)..end;
            reader.planned = reader.pos;
        }
        (left / SLOT as u64) as u32
    }

    /// Whether a reader comes to a piece.
    pub(super) fn is_ahead(&self, key: Key) -> bool {
        let span = self.span(key);
        self.of(key.torrent)
            .any(|reader| reader.pos < span.end && span.start < reader.window.end)
    }

    /// Chooses the doubtful pieces worth finishing, the oldest first: one that comes to its end
    /// tells more than several that do not.
    fn doubt(&mut self) {
        let mut doubtful: Vec<(u64, Key, u32)> = self
            .pieces
            .iter()
            .filter(|(_, piece)| piece.open)
            .filter_map(|(&key, piece)| Some((piece.given?, key, piece.reserved())))
            .filter(|&(_, key, _)| !self.is_ahead(key))
            .collect();
        doubtful.sort_unstable();
        let mut left = self.limit / CHECKED;
        doubtful.retain(|&(.., slots)| {
            let fits = slots <= left;
            left -= if fits { slots } else { 0 };
            fits
        });
        self.doubtful = doubtful.into_iter().map(|(_, key, _)| key).collect();
    }

    /// Lets go of unfinished pieces no reader will come to, unless they are to be checked or all
    /// of them is on its way: then what a reader was given of it can still be checked.
    fn drop_unfinished(&mut self) {
        let useless: Vec<Key> = self
            .pieces
            .iter()
            .filter(|&(&key, piece)| {
                let span = self.span(key);
                let mut readers = self.of(key.torrent).peekable();
                piece.open
                    && !piece.is_judged_next()
                    && !self.doubtful.contains(&key)
                    && !self.kept.contains(&key)
                    && readers.peek().is_some()
                    && !readers.any(|reader| {
                        let ahead = reader.pos < span.end;
                        let near = span.start < reader.window.end && reader.window.start < span.end;
                        near && (ahead || piece.missing == 0)
                    })
            })
            .map(|(&key, _)| key)
            .collect();
        for key in useless {
            match self.has_index(key) {
                true => self.shut(key),
                false => self.evict(key),
            }
        }
    }

    /// Keeps of an unfinished piece what is here of the index. Requests for the rest are void.
    fn shut(&mut self, key: Key) {
        self.last += 1;
        if let Some(piece) = self.pieces.get_mut(&key) {
            self.shift.dropped = true;
            self.reserved -= piece.reserved();
            piece.open = false;
            piece.given = None;
            piece.generation = self.last;
            for block in 0..piece.blocks.len() {
                if matches!(piece.blocks[block].state, State::Asked | State::Filling) {
                    piece.free(block, &mut self.pool);
                }
            }
            self.reserved += piece.reserved();
        }
        self.trim_piece(key);
    }

    pub(super) fn of(&self, torrent: TorrentId) -> impl Iterator<Item = &Reader> + Clone {
        self.readers
            .iter()
            .filter(move |reader| reader.torrent == torrent && reader.is_open())
    }

    /// Finds a place for the pieces under the readers, the one waiting longest first.
    fn admit_current(&mut self, victims: &mut Option<Vec<Key>>, now: Instant) {
        let mut order: Vec<(bool, Option<Instant>, ReaderId)> = self
            .readers
            .iter()
            .filter(|reader| reader.is_open())
            .map(|reader| (reader.waiting.is_none(), reader.waiting, reader.id))
            .collect();
        order.sort_unstable();
        for (_, waiting, id) in order {
            let Some(reader) = self.reader(id).filter(|reader| reader.is_open()) else {
                continue;
            };
            let key = self.current(reader);
            let ahead = reader.pos..reader.window.end;
            if self.need(key, &ahead) == 0 {
                continue;
            }
            self.make_room(key, &ahead, victims);
            let long = waiting.is_some_and(|since| now.saturating_duration_since(since) >= IDLE);
            while !self.room(key, &ahead) {
                // Nothing is given up for a piece that would not fit even so.
                if self.under_readers() + self.need(key, &ahead) > self.limit {
                    if waiting.is_none() || !self.close_idle(key, now) {
                        break;
                    }
                } else if let Some(victim) = self.farthest(key, long) {
                    self.evict(victim);
                } else {
                    break;
                }
            }
            if self.room(key, &ahead) {
                self.admit(key);
                if let Some(reader) = self.reader_mut(id) {
                    reader.wake();
                }
            }
        }
    }

    /// Fills the windows, the readers taking turns.
    fn admit_ahead(&mut self, victims: &mut Option<Vec<Key>>) {
        let mut open: Vec<(TorrentId, u64, Range<u64>)> = self
            .readers
            .iter()
            .filter(|reader| reader.is_open())
            .map(|reader| {
                let length = self.piece_length(reader.torrent);
                let ahead = reader.pos..reader.window.end;
                (reader.torrent, reader.pos / length, ahead)
            })
            .collect();
        while !open.is_empty() {
            open.retain_mut(|(torrent, at, ahead)| {
                *at += 1;
                if *at * self.piece_length(*torrent) >= ahead.end {
                    return false;
                }
                let key = Key {
                    torrent: *torrent,
                    piece: *at as u32,
                };
                if self.need(key, ahead) > 0 {
                    let absent = self.kept.contains(&key) && !self.pieces.contains_key(&key);
                    let awaited = if absent { self.slots_of(key) } else { 0 };
                    self.awaited -= awaited;
                    self.make_room(key, ahead, victims);
                    // What it comes to soon goes before what lies far ahead.
                    let near = self.span(key).start < ahead.start + URGENT;
                    while near
                        && !self.room(key, ahead)
                        && let Some(victim) = self.farthest(key, false)
                        && self.distance(victim, false) > URGENT
                    {
                        self.evict(victim);
                    }
                    if !self.room(key, ahead) {
                        self.awaited += awaited;
                        return false;
                    }
                    self.admit(key);
                }
                true
            });
        }
    }

    /// How many more slots it takes to have what a reader wants of a piece.
    pub(super) fn need(&self, key: Key, wanted: &Range<u64>) -> u32 {
        if self.reads(key) {
            return 0;
        }
        let Some(piece) = self.pieces.get(&key) else {
            return self.slots_of(key);
        };
        if piece.open {
            return 0;
        }
        if !piece.is_verified() {
            return piece.len() - piece.held;
        }
        if piece.missing == 0 {
            return 0;
        }
        let start = self.span(key).start;
        let gone = piece.blocks.iter().zip(0u64..).any(|(slot, at)| {
            let at = start + at * u64::from(BLOCK);
            slot.state == State::Missing && at < wanted.end && wanted.start < at + u64::from(BLOCK)
        });
        match gone {
            true => piece.len() - piece.held,
            false => 0,
        }
    }

    /// Whether there is room for what a reader wants of a piece.
    pub(super) fn room(&self, key: Key, wanted: &Range<u64>) -> bool {
        self.limit - self.reserved >= self.need(key, wanted) + self.awaited
    }

    /// Starts a piece, or starts it over around the blocks that are left of it.
    pub(super) fn admit(&mut self, key: Key) {
        self.last += 1;
        let generation = self.last;
        let blocks = self.need(key, &(0..0));
        let piece = self
            .pieces
            .entry(key)
            .or_insert_with(|| Piece::new(generation, blocks));
        if !piece.open {
            self.reserved -= piece.held;
            piece.open = true;
            piece.generation = generation;
            piece.hash = Hash::default();
            piece.hashed = 0;
        }
        self.reserved += piece.reserved();
        self.shift.added = true;
        debug_assert!(self.reserved <= self.limit);
    }

    /// Frees what lies outside every window, the farthest first, until there is room for a piece
    /// or nothing is left out there. Some of the piece itself may go.
    pub(super) fn make_room(
        &mut self,
        key: Key,
        wanted: &Range<u64>,
        victims: &mut Option<Vec<Key>>,
    ) {
        while !self.room(key, wanted) {
            let victims = victims.get_or_insert_with(|| {
                let mut outside: Vec<(Reverse<bool>, bool, u64, Key)> = self
                    .pieces
                    .iter()
                    .filter(|(key, _)| !self.doubtful.contains(key) && !self.kept.contains(key))
                    .filter(|&(&key, _)| self.distance(key, true) > 0)
                    .map(|(&key, _)| {
                        let far = self.distance(key, true);
                        let saved = !self.is_unsaved(key);
                        (Reverse(self.has_index(key)), saved, far, key)
                    })
                    .collect();
                outside.sort_unstable();
                outside.into_iter().map(|(.., key)| key).collect()
            });
            let Some(key) = victims.pop() else {
                self.trim();
                return;
            };
            // Windows only shrink from here on, by readers closed; the list stays right.
            match self.has_index(key) {
                true => self.trim_piece(key),
                false => self.evict(key),
            }
        }
    }

    fn has_index(&self, key: Key) -> bool {
        let (span, index) = (self.span(key), &self.torrents[&key.torrent].index);
        span.start < index.end && index.start < span.end && !self.reads(key)
    }

    /// How many bytes lie between a piece and the nearest window, or the nearest reader.
    fn distance(&self, key: Key, window: bool) -> u64 {
        // Readers take it from where it is stored.
        if self.reads(key) {
            return u64::MAX;
        }
        let span = self.span(key);
        self.of(key.torrent)
            .map(|reader| {
                let near = match window {
                    true => reader.window.clone(),
                    false => reader.pos..reader.pos + 1,
                };
                // One more than the gap, so that touching is not the same as overlapping.
                match (span.end <= near.start, near.end <= span.start) {
                    (true, _) => near.start - span.end + 1,
                    (_, true) => span.start - near.end + 1,
                    _ => 0,
                }
            })
            .min()
            .unwrap_or(u64::MAX)
    }

    /// The slots of the pieces readers stand on.
    fn under_readers(&self) -> u32 {
        let open = self.readers.iter().filter(|reader| reader.is_open());
        let mut keys: Vec<Key> = open.map(|reader| self.current(reader)).collect();
        keys.sort_unstable();
        keys.dedup();
        let pieces = keys.iter().filter_map(|key| self.pieces.get(key));
        pieces.map(Piece::reserved).sum()
    }

    /// The piece to give up for `wanted`: the farthest no reader stands on, an index last. What is
    /// held to be stored only after a `long` wait.
    fn farthest(&self, wanted: Key, long: bool) -> Option<Key> {
        self.pieces
            .keys()
            .copied()
            .filter(|&key| key != wanted && (long || !self.kept.contains(&key)))
            .map(|key| self.far(key))
            .filter(|&(.., distance, _)| distance > 0)
            .max()
            .map(|(.., key)| key)
    }

    /// The greatest is the first to be given up.
    pub(super) fn far(&self, key: Key) -> (bool, bool, u64, Key) {
        let (index, saved) = (self.has_index(key), !self.is_unsaved(key));
        (!index, saved, self.distance(key, false), key)
    }

    /// Closes the reader whose client has taken nothing for the longest.
    fn close_idle(&mut self, wanted: Key, now: Instant) -> bool {
        let idle = self
            .readers
            .iter()
            .filter(|reader| reader.is_open() && self.current(reader) != wanted)
            .filter(|reader| self.pieces.contains_key(&self.current(reader)))
            .filter_map(|reader| Some((reader.blocked?, reader.id)))
            .filter(|&(since, _)| now.saturating_duration_since(since) >= IDLE)
            .min();
        let Some(reader) = idle.and_then(|(_, id)| self.reader_mut(id)) else {
            return false;
        };
        reader.shut();
        true
    }

    /// Frees the blocks of closed pieces that no window or index covers.
    fn trim(&mut self) {
        let closed = self.pieces.iter().filter(|(_, piece)| !piece.open);
        let keys: Vec<Key> = closed.map(|(&key, _)| key).collect();
        for key in keys {
            self.trim_piece(key);
        }
    }

    fn trim_piece(&mut self, key: Key) {
        if self.kept.contains(&key) {
            return;
        }
        let span = self.span(key);
        let index = &self.torrents[&key.torrent].index;
        let windows = self.of(key.torrent).map(|reader| &reader.window);
        let kept = windows.chain([index]);
        if kept
            .clone()
            .any(|kept| kept.start <= span.start && span.end <= kept.end)
        {
            return;
        }
        let kept: Vec<_> = kept.cloned().collect();
        let Some(piece) = self.pieces.get_mut(&key).filter(|piece| !piece.open) else {
            return;
        };
        let (held, whole) = (piece.held, piece.is_whole());
        for block in 0..piece.blocks.len() {
            let start = span.start + block as u64 * u64::from(BLOCK);
            let covered =
                |kept: &Range<u64>| start < kept.end && kept.start < start + u64::from(BLOCK);
            if piece.blocks[block].state != State::Missing && !kept.iter().any(covered) {
                piece.free(block, &mut self.pool);
            }
        }
        if whole && piece.held < held {
            self.lost.push((key.torrent, key.piece));
        }
        self.reserved -= held - piece.held;
        if piece.held == 0 {
            self.pieces.remove(&key);
        }
    }
}
