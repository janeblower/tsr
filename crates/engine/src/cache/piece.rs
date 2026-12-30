//! A piece in the cache: its blocks, its hash, and who is to blame if that is wrong.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Missing,
    /// Requested from a peer.
    Asked,
    /// On its way from the peer `sender`: some of it may be here.
    Filling,
    /// Here, its piece not checked yet.
    Here,
    Verified,
}

#[derive(Clone, Copy)]
pub(super) struct Slot {
    /// In the pool, from [`State::Filling`] on.
    pub(super) place: u32,
    pub(super) sender: PeerId,
    pub(super) state: State,
    /// How many peers it is waited for from.
    pub(super) copies: u8,
}

pub(super) const EMPTY: Slot = Slot {
    place: u32::MAX,
    sender: 0,
    state: State::Missing,
    copies: 0,
};

/// What is known of a piece whose hash was wrong. Who lied shows for certain only when it comes
/// right; until then those who seem to are not asked for it.
pub(super) struct Trial {
    /// The key of the prints, so that nobody can make two blocks with the same one.
    pub(super) seal: RandomState,
    /// Every version of a block that came: its number, who sent it and its print.
    pub(super) versions: Vec<(u32, PeerId, u64)>,
    pub(super) suspects: Vec<PeerId>,
    /// The only peer asked, after comparing versions was not enough: if the piece is wrong again,
    /// it is known who lied.
    pub(super) only: Option<PeerId>,
}

impl Trial {
    /// Takes note of a block. Says whether what the suspects sent is to be asked of others.
    pub(super) fn hear(&mut self, block: u32, peer: PeerId, data: &[u8]) -> bool {
        let print = self.seal.hash_one(data);
        let differs = |&(at, _, other): &(u32, PeerId, u64)| at == block && other != print;
        let differs = self.versions.iter().any(differs);
        self.versions.push((block, peer, print));
        differs && self.suspect() || self.suspects.contains(&peer)
    }

    /// Suspects the fewest peers that explain all differences: first who takes part in most.
    pub(super) fn suspect(&mut self) -> bool {
        let mut sorted = self.versions.clone();
        sorted.sort_unstable();
        let mut pairs = Vec::new();
        for same in sorted.chunk_by(|a, b| a.0 == b.0) {
            for (at, a) in same.iter().enumerate() {
                let others = same[at + 1..].iter().filter(|b| a.2 != b.2);
                pairs.extend(others.map(|b| (a.1, b.1)));
            }
        }
        let mut suspects = Vec::new();
        while !pairs.is_empty() {
            let mut counts = BTreeMap::new();
            for peer in pairs.iter().flat_map(|&(a, b)| [a, b]) {
                *counts.entry(peer).or_insert(0) += 1;
            }
            let most = counts.values().max().copied();
            let worst = counts.iter().filter(|&(_, count)| Some(*count) == most);
            suspects.extend(worst.map(|(&peer, _)| peer));
            pairs.retain(|(a, b)| !suspects.contains(a) && !suspects.contains(b));
        }
        let changed = suspects != self.suspects;
        self.suspects = suspects;
        changed
    }

    /// Who sent something else than what turned out to be right, which came last.
    pub(super) fn liars(mut self) -> Vec<PeerId> {
        // Stable, so the versions of a block stay in the order they came in.
        self.versions.sort_by_key(|&(block, ..)| block);
        let mut liars = Vec::new();
        for same in self.versions.chunk_by(|a, b| a.0 == b.0) {
            let right = same[same.len() - 1].2;
            liars.extend(same.iter().filter(|one| one.2 != right).map(|one| one.1));
        }
        liars.sort_unstable();
        liars.dedup();
        liars
    }
}

pub(super) struct Piece {
    /// Differs for every life of a piece: what was asked for an earlier one is told by it.
    pub(super) generation: u64,
    pub(super) blocks: Box<[Slot]>,
    /// How many blocks are [`State::Missing`], and the first that may be.
    pub(super) missing: u32,
    pub(super) first: u32,
    /// How many blocks have a slot.
    pub(super) held: u32,
    /// Of the first blocks, and how many those are.
    pub(super) hash: Hash,
    pub(super) hashed: u32,
    /// Every block is here or to come. A piece is closed when its hash has matched, or when only
    /// what was read of it is worth keeping; from then on blocks may be let go.
    pub(super) open: bool,
    /// When some of it was first given to a reader unchecked, as a number of [`Cache::last`].
    pub(super) given: Option<u64>,
    pub(super) trial: Option<Box<Trial>>,
}

impl Piece {
    pub(super) fn new(generation: u64, blocks: u32) -> Piece {
        Piece {
            generation,
            blocks: vec![EMPTY; blocks as usize].into_boxed_slice(),
            missing: blocks,
            first: 0,
            held: 0,
            hash: Hash::default(),
            hashed: 0,
            open: true,
            given: None,
            trial: None,
        }
    }

    /// Whether this peer is one to ask for it.
    pub(super) fn trusts(&self, peer: PeerId) -> bool {
        self.trial.as_ref().is_none_or(|trial| match trial.only {
            Some(only) => only == peer,
            None => !trial.suspects.contains(&peer),
        })
    }

    /// Whether all of it is here and only its hash is to come.
    pub(super) fn is_judged_next(&self) -> bool {
        self.open && self.hashed == self.len()
    }

    /// Whether a block may be given to a reader. What was wrong once is given only when checked,
    /// and what is about to be is not given before.
    pub(super) fn may_give(&self, slot: &Slot) -> bool {
        match slot.state {
            State::Verified => true,
            State::Here => self.trial.is_none() && !self.is_judged_next(),
            _ => false,
        }
    }

    pub(super) fn len(&self) -> u32 {
        self.blocks.len() as u32
    }

    /// The slots the piece may come to take.
    pub(super) fn reserved(&self) -> u32 {
        match self.open {
            true => self.len(),
            false => self.held,
        }
    }

    pub(super) fn is_verified(&self) -> bool {
        let left = |slot: &&Slot| slot.state != State::Missing;
        let first = self.blocks.iter().find(left);
        !self.open && first.is_some_and(|slot| slot.state == State::Verified)
    }

    /// Whether all of it is here and right.
    pub(super) fn is_whole(&self) -> bool {
        self.missing == 0 && self.is_verified()
    }

    pub(super) fn free(&mut self, block: usize, pool: &mut Pool) {
        let slot = std::mem::replace(&mut self.blocks[block], EMPTY);
        if slot.place != u32::MAX {
            pool.give(slot.place);
            self.held -= 1;
        }
        if slot.state != State::Missing {
            self.missing += 1;
        }
        self.first = self.first.min(block as u32);
    }

    /// Frees the unchecked blocks that `which` peers sent, and says which blocks that were.
    pub(super) fn purge(&mut self, which: impl Fn(PeerId) -> bool, pool: &mut Pool) -> Vec<u32> {
        let mut purged = Vec::new();
        for block in 0..self.blocks.len() {
            let slot = self.blocks[block];
            if slot.state == State::Here && which(slot.sender) {
                self.free(block, pool);
                purged.push(block as u32);
            }
        }
        if purged.first().is_some_and(|&first| first < self.hashed) {
            self.hash = Hash::default();
            self.hashed = 0;
        }
        purged
    }
}
