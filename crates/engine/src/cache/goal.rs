//! The torrents that are to be stored whole outside the cache. Their pieces pass through it: they
//! are fetched from peers where readers leave room, checked, and held until written. What is
//! stored readers take from there, so it has no place here.

use tokio::sync::Notify;

use super::*;

/// This part of the cache is for what no reader has come to: while there are any, and else.
const BESIDE: u32 = 4;
const ALONE: u32 = 2;
/// A torrent nobody has sent anything of for so many seconds lets others go first.
const STALLED: u32 = 60;
/// What was begun of one nobody has sent anything of for so many seconds may go for others.
const QUIET: u32 = 5;

/// What of a torrent is stored and what is to be.
pub struct Goal {
    /// What is written at a time, as offsets in the torrent: all of it, in order.
    units: Rc<[Range<u64>]>,
    saved: Vec<bool>,
    left: usize,
    /// The pieces that can be read where they are stored.
    readable: Vec<bool>,
    /// The most slots a unit takes, in whole pieces.
    largest: u32,
    writing: Option<usize>,
    /// Writing fails: nothing is fetched or held for it.
    paused: bool,
    /// Blocks received, as many as were a second ago, and for how many seconds none has come though
    /// there was room.
    received: u64,
    before: u64,
    idle: u32,
    /// Those with less go first.
    turn: u64,
    /// There may be something to write.
    pub changed: Rc<Notify>,
}

impl Goal {
    pub fn new(
        info: &Info,
        units: Rc<[Range<u64>]>,
        saved: Vec<bool>,
        readable: Vec<bool>,
    ) -> Goal {
        let slots = info.piece_length.div_ceil(BLOCK);
        let pieces = units
            .iter()
            .map(|unit| pieces_of(unit, info.piece_length.into()));
        let most = pieces.map(|pieces| pieces.end - pieces.start).max();
        Goal {
            left: saved.iter().filter(|saved| !**saved).count(),
            units,
            saved,
            readable,
            largest: most.unwrap_or(0).saturating_mul(slots),
            writing: None,
            paused: false,
            received: 0,
            before: 0,
            idle: 0,
            turn: 0,
            changed: Rc::default(),
        }
    }

    fn is_active(&self) -> bool {
        self.left > 0 && !self.paused
    }

    /// The units that some of these bytes are in and that are not saved.
    fn unsaved(&self, bytes: Range<u64>) -> impl Iterator<Item = usize> {
        let first = self.units.partition_point(|unit| unit.end <= bytes.start);
        (first..self.units.len())
            .take_while(move |&unit| self.units[unit].start < bytes.end)
            .filter(|&unit| !self.saved[unit])
    }
}

pub fn pieces_of(bytes: &Range<u64>, length: u64) -> Range<u32> {
    (bytes.start / length) as u32..bytes.end.div_ceil(length) as u32
}

impl Cache {
    /// Whether what is written at a time can be held at all.
    pub fn fits_goal(&self, goal: &Goal) -> Result<(), String> {
        if goal.left == 0 || goal.largest <= self.limit {
            return Ok(());
        }
        let mib = |slots: u32| (u64::from(slots) * SLOT as u64).div_ceil(1 << 20);
        Err(format!(
            "a part of a file takes {} MiB of memory, and the limit for video is {} MiB",
            mib(goal.largest),
            mib(self.limit),
        ))
    }

    /// From now on a torrent is to be stored, as far as it is not yet.
    pub fn pursue(&mut self, torrent: TorrentId, mut goal: Goal) {
        self.last += 1;
        goal.turn = self.last;
        if let Some(contents) = self.torrents.get_mut(&torrent) {
            contents.goal = Some(goal);
        }
        // Whoever waits for these pieces need not wait for peers.
        for key in self.keys(torrent) {
            if self.reads(key) {
                self.evict(key);
            }
        }
        for reader in &mut self.readers {
            if reader.torrent == torrent {
                reader.wake();
            }
        }
    }

    fn goal(&self, torrent: TorrentId) -> Option<&Goal> {
        self.torrents.get(&torrent)?.goal.as_ref()
    }

    fn goal_mut(&mut self, torrent: TorrentId) -> Option<&mut Goal> {
        self.torrents.get_mut(&torrent)?.goal.as_mut()
    }

    /// Whether there is something to store of a torrent, even if that fails for now.
    pub fn pursues(&self, torrent: TorrentId) -> bool {
        self.goal(torrent).is_some_and(|goal| goal.left > 0)
    }

    /// Parts to store of a torrent, those stored, whether one is being written and whether
    /// writing has failed.
    pub fn storing(&self, torrent: TorrentId) -> Option<(usize, usize, bool, bool)> {
        let goal = self.goal(torrent)?;
        let all = goal.units.len();
        Some((all, all - goal.left, goal.writing.is_some(), goal.paused))
    }

    pub fn has_goal(&self, torrent: TorrentId) -> bool {
        self.goal(torrent).is_some()
    }

    fn goals(&self) -> impl Iterator<Item = (TorrentId, &Goal)> {
        let goals = self.torrents.iter();
        let goals = goals.filter_map(|(&id, contents)| Some((id, contents.goal.as_ref()?)));
        goals.filter(|(_, goal)| goal.is_active())
    }

    /// Whether anything is to be stored now.
    pub fn stores(&self) -> bool {
        self.goals().next().is_some()
    }

    /// Whether readers take a piece from where it is stored.
    pub(super) fn reads(&self, key: Key) -> bool {
        let goal = self.goal(key.torrent);
        goal.is_some_and(|goal| goal.readable[key.piece as usize])
    }

    /// What the reader can take from where it is stored, as offsets in the torrent.
    pub fn stored(&self, id: ReaderId) -> Option<(TorrentId, Range<u64>)> {
        let reader = self.reader(id).filter(|reader| reader.is_open())?;
        let mut key = self.current(reader);
        let mut end = reader.pos;
        while end < reader.end && self.reads(key) {
            end = self.span(key).end.min(reader.end);
            key.piece += 1;
        }
        (end > reader.pos).then_some((reader.torrent, reader.pos..end))
    }

    /// The bytes a reader comes to within so many that are not stored.
    pub(super) fn lacking(&self, reader: &Reader, within: u64) -> u64 {
        if self.goal(reader.torrent).is_none() {
            return reader.end - reader.pos;
        }
        self.gaps(reader, within)
            .map(|gap| gap.end - gap.start)
            .sum()
    }

    fn gaps(&self, reader: &Reader, within: u64) -> impl Iterator<Item = Range<u64>> {
        let torrent = reader.torrent;
        let ahead = reader.pos..reader.end.min(reader.pos.saturating_add(within));
        let pieces = pieces_of(&ahead, self.piece_length(torrent));
        let keys = pieces.map(move |piece| Key { torrent, piece });
        keys.filter(|&key| !self.reads(key)).map(move |key| {
            let span = self.span(key);
            span.start.max(ahead.start)..span.end.min(ahead.end)
        })
    }

    /// Where a reader comes with so many bytes that are not stored, but not farther than `within`.
    pub(super) fn reach(&self, reader: &Reader, mut bytes: u64, within: u64) -> u64 {
        if self.goal(reader.torrent).is_none() {
            return reader.pos + bytes;
        }
        for gap in self.gaps(reader, within) {
            let length = gap.end - gap.start;
            if length > bytes {
                return gap.start + bytes;
            }
            bytes -= length;
        }
        reader.end.min(reader.pos.saturating_add(within))
    }

    pub(super) fn slots_of(&self, key: Key) -> u32 {
        let span = self.span(key);
        (span.end - span.start).div_ceil(BLOCK.into()) as u32
    }

    /// The slots for what no reader has come to. The pieces readers stand on go before all of it.
    pub(super) fn beside(&self) -> u32 {
        let Some(unit) = self.goals().map(|(_, goal)| goal.largest).max() else {
            return 0;
        };
        let open = self.readers.iter().filter(|reader| reader.is_open());
        let open = open.filter(|reader| self.lacking(reader, self.limit()) > 0);
        let under: BTreeSet<Key> = open.map(|reader| self.current(reader)).collect();
        let part = if under.is_empty() { ALONE } else { BESIDE };
        let under = under.into_iter().filter(|&key| !self.reads(key));
        let taken: u32 = under.map(|key| self.slots_of(key)).sum();
        (self.limit / part)
            .max(unit)
            .min(self.limit.saturating_sub(taken))
    }

    /// Whether some of a piece is still to be written.
    pub(super) fn is_unsaved(&self, key: Key) -> bool {
        let goal = self.goal(key.torrent).filter(|goal| goal.is_active());
        goal.is_some_and(|goal| goal.unsaved(self.span(key)).next().is_some())
    }

    /// Whether all of a unit is here to be written.
    fn is_here(&self, torrent: TorrentId, unit: &Range<u64>) -> bool {
        pieces_of(unit, self.piece_length(torrent)).all(|piece| {
            let piece = self.pieces.get(&Key { torrent, piece });
            piece.is_some_and(Piece::is_whole)
        })
    }

    /// The units not saved that some of is here, each with whether not all of it is and how many
    /// slots it still has no place for: first those here, then those that lack the fewest. Else
    /// units that share a piece would push each other out and never come to an end. Not those the
    /// readers fetch anyway.
    fn begun(&self, torrent: TorrentId, goal: &Goal) -> BTreeSet<(bool, u32, usize)> {
        let mut begun = BTreeSet::new();
        for (&key, _) in self.range(torrent, 0..u32::MAX) {
            for unit in goal.unsaved(self.span(key)) {
                let bytes = &goal.units[unit];
                let absent = !self.is_here(torrent, bytes);
                let pieces = pieces_of(bytes, self.piece_length(torrent));
                let keys = pieces.map(|piece| Key { torrent, piece });
                if !absent || !keys.clone().all(|key| self.is_ahead(key)) {
                    let lacks = keys.map(|key| self.need(key, &(0..u64::MAX))).sum();
                    begun.insert((absent, lacks, unit));
                }
            }
        }
        begun
    }

    /// The units to store next: those begun, those after the readers, and the rest.
    fn next_units<'a>(
        &'a self,
        torrent: TorrentId,
        goal: &'a Goal,
        begun: BTreeSet<(bool, u32, usize)>,
    ) -> impl Iterator<Item = usize> + use<'a> {
        let is_ahead = move |unit: usize| {
            let mut pieces = pieces_of(&goal.units[unit], self.piece_length(torrent));
            pieces.all(|piece| self.is_ahead(Key { torrent, piece }))
        };
        let from = self.of(torrent).map(|reader| reader.window.end).max();
        let from = from.map_or(0, |from| {
            goal.units.partition_point(|unit| unit.end <= from)
        });
        let rest = (from..goal.units.len()).chain(0..from);
        let rest = rest.filter(move |&unit| !goal.saved[unit] && !is_ahead(unit));
        begun.into_iter().map(|(.., unit)| unit).chain(rest)
    }

    /// Chooses the pieces fetched and held to be stored, in so many slots. The torrent that has the
    /// least goes first, but what is on its way for others is given up only as far as it is more
    /// than their share.
    pub(super) fn keep(&mut self, room: u32) {
        let mut goals: Vec<_> = self.goals().collect();
        goals.sort_by_key(|(_, goal)| goal.turn);
        let largest: u64 = goals.iter().map(|(_, goal)| u64::from(goal.largest)).sum();
        // None if there is not even room for a part of each.
        let share = (largest <= room.into()).then(|| room / (goals.len() as u32).max(1));
        let pieces = |torrent, unit: &Range<u64>| {
            let pieces = pieces_of(unit, self.piece_length(torrent));
            pieces.map(move |piece| Key { torrent, piece })
        };
        let mut kept = BTreeSet::new();
        let mut writing = Vec::new();
        for &(torrent, goal) in &goals {
            let unit = goal.writing.map(|unit| pieces(torrent, &goal.units[unit]));
            let keys: Vec<Key> = unit.into_iter().flatten().collect();
            writing.push(keys.iter().map(|&key| self.slots_of(key)).sum::<u32>());
            kept.extend(keys);
        }
        let mut left = room.saturating_sub(writing.iter().sum());
        // An error if it takes more slots than there are, or than `most`.
        let mut take = |turn: usize, unit: usize, most: u32| {
            let (torrent, goal) = goals[turn];
            let more = pieces(torrent, &goal.units[unit]).filter(|key| !kept.contains(key));
            let more: Vec<Key> = more.collect();
            let slots: u32 = more.iter().map(|&key| self.slots_of(key)).sum();
            if slots > most.min(left) {
                return Err(slots);
            }
            left -= slots;
            kept.extend(more);
            Ok(slots)
        };
        let mut turns = Vec::new();
        let mut going = Vec::new();
        for (turn, &(torrent, goal)) in goals.iter().enumerate() {
            let begun = self.begun(torrent, goal);
            let placed = begun.iter().take_while(|&&(_, lacks, _)| lacks == 0);
            let placed = placed.filter(|(absent, ..)| !absent || goal.idle < QUIET);
            let placed = (0..).zip(placed);
            going.extend(placed.map(|(at, &(absent, _, unit))| (absent, at, turn, unit)));
            turns.push((writing[turn], turn, self.next_units(torrent, goal, begun)));
        }
        going.sort_unstable();
        for (absent, _, turn, unit) in going {
            let taken = &mut turns[turn].0;
            let share = share.filter(|_| absent).unwrap_or(u32::MAX);
            *taken += take(turn, unit, share.saturating_sub(*taken)).unwrap_or(0);
        }
        while let Some(at) = (0..turns.len()).min_by_key(|&at| (turns[at].0, turns[at].1)) {
            let (taken, turn, units) = &mut turns[at];
            match units.next().map(|unit| take(*turn, unit, u32::MAX)) {
                Some(Ok(slots)) => *taken += slots,
                // It waits for that room, or others with smaller parts would always be there first.
                Some(Err(slots))
                    if share.is_some_and(|share| *taken == 0 || *taken + slots <= share) =>
                {
                    break;
                }
                _ => _ = turns.swap_remove(at),
            }
        }
        drop(turns);
        self.kept = kept;
    }

    /// The slots that pieces chosen to be stored will take.
    pub(super) fn awaited(&self) -> u32 {
        let kept = self.kept.iter();
        let absent = kept.filter(|key| !self.pieces.contains_key(key));
        absent.map(|&key| self.slots_of(key)).sum()
    }

    /// Finds a place for the pieces chosen to be stored, once every reader has one.
    pub(super) fn admit_kept(&mut self, victims: &mut Option<Vec<Key>>) {
        if self.kept.is_empty() || self.crowded() {
            return;
        }
        let all = 0..u64::MAX;
        for key in self.kept.clone() {
            if self.need(key, &all) == 0 {
                continue;
            }
            self.make_room(key, &all, victims);
            // An index nobody reads goes as well: what is stored might wait for that room forever.
            while !self.room(key, &all)
                && let Some(unread) = self.unread()
            {
                self.evict(unread);
            }
            if !self.room(key, &all) {
                return;
            }
            self.admit(key);
        }
    }

    fn unread(&self) -> Option<Key> {
        let mut keys = self.pieces.keys().copied();
        keys.find(|key| !self.kept.contains(key) && self.of(key.torrent).next().is_none())
    }

    /// The next block for a peer no reader needs. While one waits the line is left to its blocks.
    pub(super) fn next_kept(
        &self,
        torrent: TorrentId,
        may: impl Fn(Key, &Piece) -> bool,
    ) -> Option<Found> {
        if self.rush {
            return None;
        }
        let key = |piece| Key { torrent, piece };
        let mut kept = self.kept.range(key(0)..=key(u32::MAX));
        kept.find_map(|&key| self.first_missing(key, &may))
    }

    /// A block has come from a peer, the last of its piece if that is `whole` now.
    pub(super) fn note(&mut self, torrent: TorrentId, whole: bool) {
        if let Some(goal) = self.goal_mut(torrent) {
            goal.received += 1;
            if whole {
                goal.changed.notify_one();
            }
        }
    }

    /// Has a torrent whose peers send nothing let others go first. To be called once in every
    /// second.
    pub(super) fn rotate(&mut self) {
        let kept: BTreeSet<_> = self.kept.iter().map(|key| key.torrent).collect();
        let contents = self.torrents.iter_mut();
        let goals = contents.filter_map(|(id, contents)| Some((id, contents.goal.as_mut()?)));
        let goals = goals.filter(|(_, goal)| goal.is_active());
        let mut goals: Vec<_> = goals
            .map(|(id, goal)| {
                let before = std::mem::replace(&mut goal.before, goal.received);
                // One that has no room is not to blame.
                goal.idle = match before == goal.received && kept.contains(id) {
                    true => goal.idle + 1,
                    false => 0,
                };
                goal
            })
            .collect();
        let others = goals.len() > 1;
        let first = goals.iter_mut().min_by_key(|goal| goal.turn);
        if let Some(first) = first.filter(|first| others && first.idle > STALLED) {
            self.last += 1;
            first.turn = self.last;
            for goal in goals {
                goal.idle = 0;
            }
        }
    }

    /// What to write next. It is held until [`Cache::written`]. An error if the cache has become
    /// too small for it.
    pub fn next_write(&mut self, torrent: TorrentId) -> Result<Option<usize>, String> {
        let Some(goal) = self.goal(torrent) else {
            return Ok(None);
        };
        self.fits_goal(goal)?;
        let whole = self.range(torrent, 0..u32::MAX);
        let mut whole = whole.filter(|(_, piece)| piece.is_whole());
        let unit = whole.find_map(|(&key, _)| {
            let mut units = goal.unsaved(self.span(key));
            units.find(|&unit| self.is_here(torrent, &goal.units[unit]))
        });
        drop(whole);
        if let Some(goal) = self.goal_mut(torrent) {
            goal.writing = unit;
        }
        Ok(unit)
    }

    /// The bytes of a torrent, if all of them are here and checked.
    pub fn copy(&self, torrent: TorrentId, bytes: Range<u64>) -> Option<Vec<u8>> {
        let length = self.piece_length(torrent);
        let mut out = Vec::with_capacity((bytes.end - bytes.start) as usize);
        let mut at = bytes.start;
        while at < bytes.end {
            let begin = (at % length) as u32;
            let left = (length - u64::from(begin)).min(bytes.end - at);
            let block = Block {
                index: (at / length) as u32,
                begin,
                length: u64::from(BLOCK - begin % BLOCK).min(left) as u32,
            };
            let [data, _] = self.checked(torrent, &block)?;
            out.extend_from_slice(data);
            at += data.len() as u64;
        }
        Some(out)
    }

    /// The unit being written is stored, or it is not and may be tried again.
    pub fn written(&mut self, torrent: TorrentId, unit: usize, stored: bool) {
        if let Some(goal) = self.goal_mut(torrent) {
            goal.writing = None;
            if stored && !std::mem::replace(&mut goal.saved[unit], true) {
                goal.left -= 1;
            }
        }
    }

    /// Some pieces can be read where they are stored from now on, or cannot.
    pub fn set_readable(&mut self, torrent: TorrentId, pieces: Range<u32>, readable: bool) {
        let Some(goal) = self.goal_mut(torrent) else {
            return;
        };
        goal.readable[pieces.start as usize..pieces.end as usize].fill(readable);
        // Peers are not asked for them any more, so nothing else would wake who waits.
        for at in 0..self.readers.len() {
            let reader = &self.readers[at];
            if readable && reader.torrent == torrent && pieces.contains(&self.current(reader).piece)
            {
                self.readers[at].wake();
            }
        }
        self.shift.added |= !readable;
    }

    /// Whether writing fails.
    pub fn pause(&mut self, torrent: TorrentId, paused: bool) {
        if let Some(goal) = self.goal_mut(torrent) {
            goal.writing = None;
            goal.paused = paused;
        }
    }

    /// Lets go of a torrent that is stored whole.
    pub fn release_stored(&mut self, torrent: TorrentId) {
        for key in self.keys(torrent) {
            self.evict(key);
        }
        self.pool.trim();
    }
}
