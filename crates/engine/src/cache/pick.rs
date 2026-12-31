//! Which block to ask for next.

use super::*;

/// This much ahead of a reader is asked for before the start of the piece it has jumped into,
/// which only the hash needs.
pub(super) const URGENT: u64 = 4 << 20;
/// What a reader comes to within this time is urgent.
const ZONE: Duration = Duration::from_secs(3);

impl Cache {
    /// The next block to request from `peer`, if it `may` be asked for that piece; that is told
    /// whether the peer is trusted with it. Readers take turns by `turn`; each wants what is nearest
    /// ahead of it, but for what it comes to sooner than `after`.
    pub fn find(
        &self,
        torrent: TorrentId,
        turn: usize,
        peer: PeerId,
        after: Duration,
        may: impl Fn(u32, bool) -> bool,
    ) -> Option<Found> {
        let may = |key: Key, piece: &Piece| {
            piece.open && piece.missing > 0 && may(key.piece, piece.trusts(peer))
        };
        let count = self.of(torrent).count();
        let found = (0..count).find_map(|at| {
            let reader = self.of(torrent).nth(turn.wrapping_add(at) % count)?;
            self.next(reader, after, may)
        });
        found
            .or_else(|| self.next_doubtful(torrent, may))
            .or_else(|| self.next_kept(torrent, may))
    }

    /// The block needed last, for a peer nothing nearer can be trusted to.
    pub fn find_last(
        &self,
        torrent: TorrentId,
        peer: PeerId,
        may: impl Fn(u32, bool) -> bool,
    ) -> Option<Found> {
        self.range(torrent, 0..u32::MAX)
            .rev()
            .filter(|&(&key, _)| !self.is_near(torrent, self.span(key)))
            .filter(|(key, piece)| {
                piece.open && piece.missing > 0 && may(key.piece, piece.trusts(peer))
            })
            .find_map(|(&key, piece)| {
                let missing = |slot: &Slot| slot.state == State::Missing;
                Some(Found {
                    key,
                    block: piece.blocks.iter().rposition(missing)? as u32,
                    needed_in: Duration::MAX,
                })
            })
    }

    /// Whether `peer` is one to ask for this piece.
    pub fn trusts(&self, torrent: TorrentId, piece: u32, peer: PeerId) -> bool {
        self.pieces
            .get(&Key { torrent, piece })
            .is_none_or(|piece| piece.trusts(peer))
    }

    /// Whether there are blocks nobody was asked for though a reader comes to them.
    pub fn lacks(&self, torrent: TorrentId) -> bool {
        self.of(torrent).next().is_some()
            && self
                .range(torrent, 0..u32::MAX)
                .any(|(_, piece)| piece.open && piece.missing > 0)
    }

    /// Whether a reader waits or soon may: something it comes to is still on its way.
    pub fn hungry(&self, torrent: TorrentId) -> bool {
        self.of(torrent).any(|reader| {
            let length = self.piece_length(torrent);
            let end = reader.pos + reader.rate.saturating_mul(ZONE.as_secs());
            let end = end.min(reader.window.end).max(reader.pos + 1);
            let pieces = (reader.pos / length) as u32..end.div_ceil(length) as u32;
            let mut open = self.range(torrent, pieces);
            open.any(|(&key, piece)| {
                let blocks = (0..).zip(&piece.blocks);
                piece.open
                    && blocks
                        .filter(|(_, slot)| !matches!(slot.state, State::Here | State::Verified))
                        .map(|(block, _)| self.span(key).start + block * u64::from(BLOCK))
                        .any(|at| at < end && reader.pos < at + u64::from(BLOCK))
            })
        })
    }

    /// The blocks waited for that readers come to within a time, if that is soon, the nearest
    /// first.
    pub fn urgent(&self, torrent: TorrentId, within: Duration) -> Vec<(Duration, Want)> {
        let mut urgent = Vec::new();
        // One that goes along needs no more than the other will.
        for reader in self.of(torrent).filter(|reader| !reader.along) {
            let length = self.piece_length(torrent);
            let end = reader.pos + reader.covers(within.min(ZONE));
            let end = end.min(reader.window.end).max(reader.pos + 1);
            let pieces = (reader.pos / length) as u32..end.div_ceil(length) as u32;
            for (&key, piece) in self.range(torrent, pieces).filter(|(_, piece)| piece.open) {
                let start = self.span(key).start;
                for (block, slot) in (0..).zip(&piece.blocks) {
                    let at = start + u64::from(block * BLOCK);
                    let near = at < end && reader.pos < at + u64::from(BLOCK);
                    if near && matches!(slot.state, State::Asked | State::Filling) {
                        let want = Want {
                            block: self.block(key, block),
                            generation: piece.generation,
                        };
                        urgent.push((reader.reaches(at), want));
                    }
                }
            }
        }
        urgent.sort_by_key(|&(needed_in, _)| needed_in);
        urgent
    }

    fn next(
        &self,
        reader: &Reader,
        after: Duration,
        may: impl Fn(Key, &Piece) -> bool,
    ) -> Option<Found> {
        let length = self.piece_length(reader.torrent);
        let block_at = |pos: u64| (pos % length / u64::from(BLOCK)) as u32;
        let missing = |key: Key, blocks: Range<u32>| {
            let piece = self.pieces.get(&key).filter(|piece| may(key, piece))?;
            let start = blocks.start.max(piece.first).min(blocks.end);
            let block = piece.blocks[start as usize..blocks.end.min(piece.len()) as usize]
                .iter()
                .position(|slot| slot.state == State::Missing)?;
            Some((key, start + block as u32))
        };
        let ahead = |from: u64, to: u64| {
            let pieces = from as u32..(to.div_ceil(length) as u32).max(from as u32);
            self.range(reader.torrent, pieces)
                .find_map(|(&key, piece)| missing(key, 0..piece.len()))
        };
        let from = reader.pos + reader.covers(after);
        let near = Key {
            torrent: reader.torrent,
            piece: (from / length) as u32,
        };
        let found = |(key, block): (Key, u32)| Found {
            key,
            block,
            needed_in: reader.reaches(self.span(key).start + u64::from(block * BLOCK)),
        };
        let here = (after.is_zero() || from < reader.window.end)
            .then(|| missing(near, block_at(from)..u32::MAX))
            .flatten();
        let next = from / length + 1;
        let urgent = (reader.pos + URGENT).min(reader.window.end);
        let first = here.or_else(|| ahead(next, urgent)).map(found);
        if first
            .as_ref()
            .is_some_and(|first| first.needed_in <= reader.reaches(urgent))
        {
            return first;
        }
        let doubtful = self.next_doubtful(reader.torrent, &may).or(first);
        doubtful
            .or_else(|| {
                let start = missing(self.current(reader), 0..block_at(reader.pos))?;
                Some(Found {
                    needed_in: Duration::MAX,
                    ..found(start)
                })
            })
            .or_else(|| ahead(next, reader.window.end).map(found))
    }

    fn next_doubtful(
        &self,
        torrent: TorrentId,
        may: impl Fn(Key, &Piece) -> bool,
    ) -> Option<Found> {
        let doubtful = self.doubtful.iter().filter(|key| key.torrent == torrent);
        doubtful
            .copied()
            .find_map(|key| self.first_missing(key, &may))
    }

    /// A block of a piece no reader comes to soon.
    pub(super) fn first_missing(
        &self,
        key: Key,
        may: impl Fn(Key, &Piece) -> bool,
    ) -> Option<Found> {
        let piece = self.pieces.get(&key).filter(|piece| may(key, piece))?;
        let missing = |slot: &Slot| slot.state == State::Missing;
        Some(Found {
            key,
            block: piece.blocks.iter().position(missing)? as u32,
            needed_in: Duration::MAX,
        })
    }

    /// Whether a requested block is still wanted.
    pub fn wants(&self, torrent: TorrentId, want: &Want) -> bool {
        let key = Key {
            torrent,
            piece: want.block.index,
        };
        self.pieces
            .get(&key)
            .is_some_and(|piece| piece.generation == want.generation)
    }

    /// Whether a reader comes to some of these bytes soon.
    fn is_near(&self, torrent: TorrentId, bytes: Range<u64>) -> bool {
        self.of(torrent)
            .any(|reader| reader.pos < bytes.end && bytes.start < reader.pos.saturating_add(URGENT))
    }

    /// Whether a block can wait for what readers come to soon.
    pub fn can_wait(&self, torrent: TorrentId, block: &Block) -> bool {
        let start = u64::from(block.index) * self.piece_length(torrent) + u64::from(block.begin);
        !self.is_near(torrent, start..start + u64::from(block.length))
    }
}
