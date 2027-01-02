//! Giving peers what is in the cache. Nothing is fetched or kept for their sake: whoever reads
//! goes first.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, IoSlice};

use tsr_wire::extension::{MAX_REQUESTS, donthave};
use tsr_wire::peer::{Block, Message, piece_header};
use tsr_wire::torrent::BLOCK;

use crate::InfoHash;
use crate::cache::{PeerId, TorrentId};
use crate::log::Short;
use crate::quota::Quota;
use crate::state::{Link, SECOND, State, Torrent, random};

/// How many peers of a torrent are given blocks at a time: those that give most, and one more
/// drawn by lot, that new ones can show what they give.
const SLOTS: usize = 4;
/// The slots are given anew after so many ticks.
pub const TERM: u32 = 10 * SECOND;
/// After so many blocks to one peer the readers and the other peers get their turn.
const TURN: usize = 4;

/// What we give to a peer.
pub struct Upload {
    pub interested: bool,
    pub choked: bool,
    /// It speaks the fast extension: every request gets a block or a refusal.
    pub fast: bool,
    /// The id under which it takes messages about pieces let go, if it does.
    pub donthave: u8,
    /// What it has asked for, checked to be in the torrent.
    queue: VecDeque<Block>,
    /// Bytes given lately: every term counts half of the one before.
    given: u64,
}

impl Upload {
    /// Blocks it has asked for and not got yet.
    pub fn owed(&self) -> usize {
        self.queue.len()
    }
}

impl Default for Upload {
    fn default() -> Upload {
        Upload {
            interested: false,
            choked: true,
            fast: false,
            donthave: 0,
            queue: VecDeque::new(),
            given: 0,
        }
    }
}

impl State {
    /// Changes how many bytes per second are given, to the peers connected too.
    pub fn limit_upload(&mut self, limit: Option<u64>) {
        let was_open = self.quota.is_open();
        self.quota = Quota::new(limit);
        for (&id, torrent) in &mut self.torrents {
            for piece in self.cache.whole(id) {
                match (was_open, self.quota.is_open()) {
                    (false, true) => torrent.has(piece),
                    (true, false) => torrent.lost(piece),
                    _ => {}
                }
            }
            for link in torrent.links.values_mut() {
                if !self.quota.is_open() {
                    link.choke(true, &torrent.hash);
                }
                // Without a limit no tick would let those go on that wait for it.
                link.wake.notify_one();
            }
        }
    }

    /// Sends a peer what it was not sent yet, and blocks if it is their time. Says whether that is
    /// all for now: then the task of the peer is woken when there is more to do.
    pub fn give(&mut self, id: TorrentId, peer: PeerId) -> bool {
        let Some(torrent) = self.torrents.get_mut(&id) else {
            return true;
        };
        let Some(link) = torrent.links.get_mut(&peer) else {
            return true;
        };
        if !link.flush() {
            return false;
        }
        for _ in 0..TURN {
            if self.quota.is_spent() || torrent.paused {
                return true;
            }
            let Some(block) = link.upload.queue.pop_front() else {
                return true;
            };
            match self.cache.checked(id, &block) {
                Some(data) => {
                    if link.put(&block, data).is_err() {
                        // The reading side gets the error too.
                        link.upload.queue.clear();
                        return true;
                    }
                    self.quota.spend(block.length);
                    let length = u64::from(block.length);
                    link.upload.given += length;
                    link.sent += length;
                    torrent.uploaded += length;
                }
                None => link.refuse(block),
            }
            if !link.flush() {
                return false;
            }
        }
        link.upload.queue.is_empty()
    }

    /// Lets the peers that wait for the limit or the readers go on, those that were given least
    /// first.
    pub fn refill(&mut self) {
        self.quota.refill();
        self.cache.allowance.refill();
        let mut waiting: Vec<&Link> = Vec::new();
        for (&id, torrent) in &mut self.torrents {
            let hungry = self.cache.hungry(id);
            let waited = std::mem::replace(&mut torrent.paused, hungry);
            if !hungry && (waited || self.quota.is_limited()) {
                let links = torrent.links.values();
                waiting.extend(links.filter(|link| !link.upload.queue.is_empty()));
            }
        }
        waiting.sort_by_key(|link| link.upload.given);
        for link in waiting {
            link.wake.notify_one();
        }
    }
}

impl Torrent {
    /// Tells the peers that lack a piece that it is here to have.
    pub fn has(&mut self, piece: u32) {
        for link in self.lacking(piece) {
            Message::Have(piece).encode(&mut link.out);
        }
    }

    /// Tells the peers that were told of a piece that it is gone.
    pub fn lost(&mut self, piece: u32) {
        for link in self.lacking(piece) {
            if link.upload.donthave != 0 {
                let (id, payload) = (link.upload.donthave, &donthave(piece));
                Message::Extended { id, payload }.encode(&mut link.out);
            }
        }
    }

    fn lacking(&mut self, piece: u32) -> impl Iterator<Item = &mut Link> {
        let peers = &self.peers;
        let has = move |peer| peers.get(peer).is_some_and(|peer| peer.pieces.has(piece));
        let links = self.links.iter_mut();
        links.filter_map(move |(peer, link)| (!has(peer)).then_some(link))
    }

    /// A peer wants pieces. It need not wait for the next term if a slot is free.
    pub fn interested(&mut self, peer: PeerId, open: bool) {
        let links = self.links.values();
        let taken = links.filter(|link| !link.upload.choked).count();
        if let Some(link) = self.links.get_mut(&peer) {
            link.upload.interested = true;
            if open && taken < SLOTS {
                link.choke(false, &self.hash);
            }
        }
    }

    /// Gives the slots to those of the peers that want them.
    pub fn review(&mut self) {
        let mut chosen = Vec::new();
        for (&id, link) in &self.links {
            if let Some(peer) = self.peers.get(&id).filter(|_| link.upload.interested) {
                chosen.push((peer.given, id));
            }
        }
        chosen.sort_unstable_by(|a, b| b.cmp(a));
        if chosen.len() > SLOTS {
            let others = chosen.len() - (SLOTS - 1);
            chosen.swap(SLOTS - 1, SLOTS - 1 + random() as usize % others);
            chosen.truncate(SLOTS);
        }
        for (&id, link) in &mut self.links {
            link.choke(!chosen.iter().any(|&(_, chosen)| chosen == id), &self.hash);
            link.upload.given /= 2;
        }
        for peer in self.peers.values_mut() {
            peer.given /= 2;
        }
    }
}

impl Link {
    fn choke(&mut self, choked: bool, hash: &InfoHash) {
        if std::mem::replace(&mut self.upload.choked, choked) == choked {
            return;
        }
        let what = if choked { "nothing" } else { "blocks" };
        crate::debug!(
            "peer {} {}: gets {what} from now on",
            Short(hash),
            self.address
        );
        if !choked {
            Message::Unchoke.encode(&mut self.out);
            return;
        }
        Message::Choke.encode(&mut self.out);
        for block in std::mem::take(&mut self.upload.queue) {
            self.refuse(block);
        }
    }

    /// The peer asks for a block, which is in the torrent.
    pub fn asked(&mut self, block: Block) {
        let full = self.upload.queue.len() >= MAX_REQUESTS as usize;
        if self.upload.choked || full || block.length > BLOCK {
            self.refuse(block);
        } else {
            self.upload.queue.push_back(block);
            self.wake.notify_one();
        }
    }

    pub fn cancelled(&mut self, block: Block) {
        let mut queue = self.upload.queue.iter();
        if let Some(at) = queue.position(|queued| *queued == block) {
            self.upload.queue.remove(at);
            self.refuse(block);
        }
    }

    pub fn refuse(&mut self, block: Block) {
        if self.upload.fast {
            Message::Reject(block).encode(&mut self.out);
        }
    }

    /// Sends a block, with nothing left unsent before it. What the socket does not take is copied:
    /// the piece may leave the cache before the peer reads on.
    fn put(&mut self, block: &Block, data: [&[u8]; 2]) -> io::Result<()> {
        let header = piece_header(block);
        let parts = [&header[..], data[0], data[1]];
        // The cache cannot be encrypted in place.
        let mut sent = match self.transport.cipher {
            Some(_) => 0,
            None => match self.transport.try_write_vectored(&parts.map(IoSlice::new)) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => 0,
                sent => sent?,
            },
        };
        for part in parts {
            let here = sent.min(part.len());
            self.out.extend_from_slice(&part[here..]);
            sent -= here;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::rc::Rc;
    use std::time::Instant;

    use sha1::{Digest, Sha1};
    use tokio::net::{TcpListener, TcpStream};
    use tsr_wire::torrent::Info;

    use super::*;
    use crate::connect::Way;
    use crate::queue::Source;
    use crate::state::Shared;
    use crate::transport::{Stream, Transport};
    use crate::{Config, Limits};

    /// A torrent of three pieces of zeros, a block each.
    fn torrent() -> (Rc<Shared>, TorrentId) {
        let shared = Shared::new(Config {
            limits: Limits {
                cache: 1 << 20,
                ..Limits::default()
            },
            allow_loopback: true,
            trackers: Vec::new(),
        });
        let info = Info {
            name: String::new(),
            length: 3 * u64::from(BLOCK),
            piece_length: BLOCK,
            pieces: vec![Sha1::digest([0; BLOCK as usize]).into(); 3].into(),
            files: Vec::new(),
            private: false,
        };
        let mut state = shared.state.borrow_mut();
        let id = state.add(&shared, [0; 20], String::new(), Some((info, &[])), vec![]);
        let torrent = state.torrents.get_mut(&id).unwrap();
        (torrent.open, torrent.joined) = (true, true);
        let info = torrent.info.clone().unwrap();
        state.cache.insert(id, info);
        drop(state);
        (shared, id)
    }

    #[test]
    fn trackers_are_told_what_is_not_here() {
        let (shared, id) = torrent();
        let mut state = shared.state.borrow_mut();
        let length = 3 * u64::from(BLOCK);
        let reader = state.cache.open(id, 0..length, length);
        state.plan(Instant::now());
        let block = Block {
            index: 1,
            begin: 0,
            length: BLOCK,
        };
        let ticket = state.cache.begin(id, &block, 1, None).unwrap();
        let left = |state: &State| {
            let torrent = &state.torrents[&id];
            torrent.announce(&shared, &state.cache).left
        };
        assert_eq!(left(&state), length);
        state.cache.filled(&ticket);
        assert_eq!(left(&state), length - u64::from(BLOCK));
        state.cache.close(reader);
        state.cache.remove(id);
        assert_eq!(left(&state), length);
    }

    /// Connects so many peers.
    async fn join(shared: &Rc<Shared>, id: TorrentId, count: u16) -> Vec<PeerId> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let addresses = (1..=count).map(|port| SocketAddr::from(([127, 0, 0, 1], port)));
        // Closed, so that nobody connects to them.
        shared
            .state
            .borrow_mut()
            .torrents
            .get_mut(&id)
            .unwrap()
            .joined = false;
        let peers: Vec<_> = addresses.clone().collect();
        shared.found(id, &peers, Source::Tracker, false);
        let mut streams = Vec::new();
        for _ in 0..count {
            streams.push(TcpStream::connect(address).await.unwrap());
        }
        let mut state = shared.state.borrow_mut();
        let torrent = state.torrents.get_mut(&id).unwrap();
        (torrent.open, torrent.joined) = (true, true);
        let way = Way {
            utp: false,
            encrypted: false,
        };
        let mut ids = Vec::new();
        for (peer, stream) in addresses.zip(streams) {
            let transport = Rc::new(Transport::new(Stream::Tcp(stream)));
            let joined = state.join(id, peer, [0; 20], way, transport, false);
            ids.push(joined.unwrap());
        }
        ids
    }

    #[tokio::test]
    async fn slots_go_to_the_generous_and_one_by_lot() {
        let (shared, id) = torrent();
        let ids = join(&shared, id, 8).await;
        let mut state = shared.state.borrow_mut();
        let torrent = state.torrents.get_mut(&id).unwrap();
        let let_in = |torrent: &Torrent| -> Vec<PeerId> {
            let links = torrent.links.iter();
            let open = links.filter(|(_, link)| !link.upload.choked);
            open.map(|(&id, _)| id).collect()
        };
        for &peer in &ids[1..] {
            torrent.interested(peer, true);
        }
        assert_eq!(
            let_in(torrent),
            ids[1..5],
            "the first to come wait for nothing"
        );
        torrent.links.get_mut(&ids[1]).unwrap().asked(Block {
            index: 0,
            begin: 0,
            length: BLOCK,
        });
        // The first gives most of all, but wants nothing.
        let mut lucky = Vec::new();
        for _ in 0..200 {
            for (&peer, given) in ids.iter().zip([900, 0, 0, 0, 0, 500, 600, 700]) {
                torrent.peers.get_mut(&peer).unwrap().given = given;
            }
            torrent.review();
            let open = let_in(torrent);
            assert_eq!((open.len(), &open[1..]), (4, &ids[5..]));
            lucky.push(open[0]);
        }
        lucky.sort_unstable();
        lucky.dedup();
        assert_eq!(lucky, ids[1..5]);
        assert_eq!(torrent.peers[&ids[7]].given, 350);
        assert!(torrent.links[&ids[1]].upload.queue.is_empty());
        torrent.links.get_mut(&ids[7]).unwrap().upload.interested = false;
        torrent.review();
        assert!(!let_in(torrent).contains(&ids[7]));
    }

    #[tokio::test]
    async fn what_is_cancelled_is_not_sent() {
        let (shared, id) = torrent();
        let peer = join(&shared, id, 1).await[0];
        let mut state = shared.state.borrow_mut();
        let torrent = state.torrents.get_mut(&id).unwrap();
        torrent.interested(peer, true);
        let link = torrent.links.get_mut(&peer).unwrap();
        link.upload.fast = true;
        let blocks = [0, 1].map(|index| Block {
            index,
            begin: 0,
            length: BLOCK,
        });
        blocks.iter().for_each(|&block| link.asked(block));
        link.out.clear();
        link.cancelled(blocks[0]);
        assert_eq!(link.upload.queue, [blocks[1]]);
        let mut refusal = Vec::new();
        Message::Reject(blocks[0]).encode(&mut refusal);
        assert_eq!(link.out, refusal);
    }

    #[tokio::test]
    async fn peers_that_are_given_blocks_stay() {
        let (shared, id) = torrent();
        let ids = join(&shared, id, 2).await;
        let new: Vec<_> = (0..60).map(|at| ([127, 0, 1, at], 9).into()).collect();
        shared
            .state
            .borrow_mut()
            .torrents
            .get_mut(&id)
            .unwrap()
            .joined = false;
        shared.found(id, &new, Source::Dht, false);
        let mut state = shared.state.borrow_mut();
        let State {
            torrents, cache, ..
        } = &mut *state;
        let torrent = torrents.get_mut(&id).unwrap();
        let now = Instant::now();
        torrent.swarm(cache, now).tick();
        torrent.interested(ids[1], true);
        let later = now + std::time::Duration::from_secs(100);
        assert_eq!(torrent.useless(50, later), [ids[0]]);
    }
}
