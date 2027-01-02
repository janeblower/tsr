//! A connection to a peer, from the first attempt to the last byte.

use std::io::{self, ErrorKind, IoSliceMut};
use std::net::SocketAddr;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tsr_wire::extension::{self, MAX_REQUESTS, UT_HOLEPUNCH, UT_METADATA, UT_PEX};
use tsr_wire::holepunch;
use tsr_wire::metadata::Message as MetadataMessage;
use tsr_wire::peer::{Block, Frame, Handshake, Message, PIECE_HEADER, bitfield_fits, parse};
use tsr_wire::pex;
use tsr_wire::torrent::MAX_SIZE;

use crate::cache::{Filled, PeerId, Ticket, TorrentId};
use crate::connect::{Met, Way, invalid, meet};
use crate::log::{Short, Size};
use crate::metadata::Arrived;
use crate::pool::SLOT;
use crate::queue::Source;
use crate::schedule::Pieces;
use crate::state::{Shared, State};
use crate::transport::Transport;

/// Peers say something every two minutes.
const QUIET: Duration = Duration::from_secs(150);
const KEEP_ALIVE: Duration = Duration::from_secs(100);
/// The buffer all connections read into in turns: room for the longest message, kept in part, and
/// a read on top.
pub const SCRATCH: usize = 128 << 10;
/// How much is read at once: when a block is expected, all of it, and what may follow one. With the
/// header of the next its data goes straight to its slot, and a short read tells of an empty socket.
const FRESH: usize = SLOT + 2 * PIECE_HEADER;
const TAIL: usize = PIECE_HEADER;
/// After so many reads others get their turn. After every one it would cost a tenth of the speed.
const TURN: u32 = 16;
/// The longest message taken, if the bitfield is not longer.
const MAX_MESSAGE: usize = 32 << 10;
/// The bitfield of a torrent of the most pieces an info dictionary has room for.
const MAX_BITFIELD: usize = MAX_SIZE / 20 / 8;
/// Unsent bytes a peer may leave us with: a bitfield, a block and many small messages.
const MAX_UNSENT: usize = 128 << 10;
/// Peers name others once a minute; more often only to keep us busy.
const TELLS: Duration = Duration::from_secs(30);
/// Nor does one have us call others more often than this.
const CALLS: Duration = Duration::from_secs(1);
/// Blocks a peer may send that it was never asked for.
const MAX_UNASKED: u32 = 256;

/// Leaves the swarm however the task ends: by an error, a panic, or being stopped.
pub struct Member {
    pub shared: Rc<Shared>,
    pub torrent: TorrentId,
    pub address: SocketAddr,
    pub attempt: u64,
    pub peer: Option<PeerId>,
    /// Why the connection has ended.
    pub ended: Option<io::Error>,
}

impl Drop for Member {
    fn drop(&mut self) {
        if let Ok(mut state) = self.shared.state.try_borrow_mut() {
            let now = Instant::now();
            let torrent = state.torrents.get(&self.torrent);
            if let Some((torrent, peer)) = torrent.zip(self.peer) {
                match &self.ended {
                    Some(error) => torrent.tell_end(peer, error),
                    None => torrent.tell_end(peer, &"it was told to stop"),
                }
            }
            state.leave(self.torrent, self.address, self.attempt, self.peer, now);
        }
    }
}

pub async fn run(member: Member, way: Option<Way>) {
    let shared = &member.shared;
    let hash = match shared.state.borrow().torrents.get(&member.torrent) {
        Some(torrent) => torrent.hash,
        None => return,
    };
    let ours = Handshake::new(hash, shared.peer_id);
    if let Ok(met) = meet(shared, member.address, &ours, way).await {
        welcome(member, met).await;
    }
}

/// Goes on with a peer that is connected.
pub async fn welcome(mut member: Member, met: Met) {
    member.ended = talk(&mut member, met).await.err();
}

async fn talk(member: &mut Member, met: Met) -> io::Result<()> {
    let shared = &Rc::clone(&member.shared);
    let Met {
        theirs,
        rest,
        incoming,
        ..
    } = met;
    let transport = Rc::new(met.transport);
    let mut connection = {
        let mut state = shared.state.borrow_mut();
        let link = Rc::clone(&transport);
        let Some(peer) = state.join(
            member.torrent,
            member.address,
            theirs.peer_id,
            met.way,
            link,
        ) else {
            crate::debug!("peer {}: there is no place for it", member.address);
            return Ok(());
        };
        member.peer = Some(peer);
        let torrent = state.torrents.get_mut(&member.torrent);
        if let Some(link) = torrent.and_then(|torrent| torrent.links.get_mut(&peer)) {
            link.incoming = incoming;
        }
        let mut connection = Connection::new(member.torrent, peer, member.address);
        (connection.fast, connection.rest) = (theirs.fast(), rest);
        connection.greet(&mut state, &theirs, shared.port());
        connection
    };
    connection.converse(shared, &transport).await
}

/// The block that is arriving.
struct Incoming {
    block: Block,
    /// Nothing if the block has no use.
    ticket: Option<Ticket>,
    got: usize,
}

struct Connection {
    torrent: TorrentId,
    peer: PeerId,
    address: SocketAddr,
    fast: bool,
    /// The start of a message that is not whole yet.
    rest: Vec<u8>,
    /// The messages about pieces that came before the info dictionary was known: they cannot be
    /// checked without it.
    early: Vec<u8>,
    /// Addresses the peer has told of.
    exchanged: Vec<SocketAddr>,
    /// The peer that is about to call us, and that we are to call now.
    called: Option<SocketAddr>,
    block: Option<Incoming>,
    /// A block has come since the peer was last asked for more.
    fed: bool,
    /// The peer has said which pieces it has.
    introduced: bool,
    unasked: u32,
}

impl Connection {
    fn new(torrent: TorrentId, peer: PeerId, address: SocketAddr) -> Connection {
        Connection {
            torrent,
            peer,
            address,
            fast: false,
            rest: Vec::new(),
            early: Vec::new(),
            exchanged: Vec::new(),
            called: None,
            block: None,
            fed: false,
            introduced: false,
            unasked: 0,
        }
    }

    /// The first messages.
    fn greet(&self, state: &mut State, theirs: &Handshake, port: Option<u16>) {
        let Some(torrent) = state.torrents.get_mut(&self.torrent) else {
            return;
        };
        let limits = state.limits;
        let pex = limits.pex && !torrent.is_private();
        let pieces = torrent.info.as_ref().map_or(0, |info| info.pieces.len());
        let mut bits = vec![0; pieces.div_ceil(8)];
        if state.quota.is_open() {
            for piece in state.cache.whole(self.torrent) {
                bits[piece as usize / 8] |= 0x80 >> (piece % 8);
            }
        }
        let Some(link) = torrent.links.get_mut(&self.peer) else {
            return;
        };
        link.upload.fast = theirs.fast();
        if bits.iter().any(|&byte| byte != 0) {
            Message::Bitfield(&bits).encode(&mut link.out);
        } else if theirs.fast() {
            Message::HaveNone.encode(&mut link.out);
        }
        if theirs.extended() {
            // Info dictionaries are only taken, and private torrents have no peer exchange.
            let ours = extension::Handshake {
                ut_metadata: torrent.info.is_none().then_some(UT_METADATA),
                ut_pex: pex.then_some(UT_PEX),
                ut_holepunch: (pex && limits.utp).then_some(UT_HOLEPUNCH),
                port,
                reqq: Some(MAX_REQUESTS),
                client: Some(concat!("TSR ", env!("CARGO_PKG_VERSION")).as_bytes()),
                ..Default::default()
            };
            let mut payload = Vec::new();
            ours.encode(&mut payload);
            let id = 0;
            Message::Extended {
                id,
                payload: &payload,
            }
            .encode(&mut link.out);
        }
        Message::Interested.encode(&mut link.out);
        torrent.send();
    }

    async fn converse(&mut self, shared: &Rc<Shared>, transport: &Transport) -> io::Result<()> {
        let wake = {
            let state = shared.state.borrow();
            let torrent = state.torrents.get(&self.torrent);
            let link = torrent.and_then(|torrent| torrent.links.get(&self.peer));
            match link {
                Some(link) => Rc::clone(&link.wake),
                None => return Ok(()),
            }
        };
        let first = std::mem::take(&mut self.rest);
        self.digest(shared, &first, Instant::now())?;
        let mut heard = Instant::now();
        let mut spoke = heard;
        let mut sending = false;
        let mut reads = 0;
        let mut clock = tokio::time::interval(Duration::from_secs(10));
        loop {
            tokio::select! {
                biased;
                ready = transport.readable() => {
                    ready?;
                    if self.receive(shared, transport)? {
                        heard = Instant::now();
                        // A peer that says more than is read in the time is always there to be
                        // read: the others have their turn all the same.
                        reads = (reads + 1) % TURN;
                        if reads == 0 {
                            tokio::task::yield_now().await;
                        }
                    }
                }
                () = wake.notified() => {
                    sending = true;
                    self.catch_up(shared, &mut shared.state.borrow_mut(), Instant::now())?;
                }
                ready = transport.writable(), if sending => {
                    ready?;
                    sending = !shared.state.borrow_mut().give(self.torrent, self.peer);
                }
                _ = clock.tick() => {
                    if heard.elapsed() > QUIET {
                        return Err(ErrorKind::TimedOut.into());
                    }
                    if spoke.elapsed() > KEEP_ALIVE {
                        spoke = Instant::now();
                        let mut state = shared.state.borrow_mut();
                        if let Some(torrent) = state.torrents.get_mut(&self.torrent) {
                            if let Some(link) = torrent.links.get_mut(&self.peer) {
                                Message::KeepAlive.encode(&mut link.out);
                            }
                            torrent.send();
                        }
                    }
                }
            }
        }
    }

    /// Reads once and acts on what came. Says whether anything did.
    fn receive(&mut self, shared: &Rc<Shared>, transport: &Transport) -> io::Result<bool> {
        let now = Instant::now();
        let mut guard = shared.state.borrow_mut();
        let state = &mut *guard;
        let mut scratch = shared.scratch.borrow_mut();
        let kept = self.rest.len();
        let read = match &self.block {
            Some(incoming) => {
                let length = incoming.block.length as usize;
                let (trash, tail) = scratch.split_at_mut(SLOT);
                let ticket = incoming.ticket.as_ref();
                let slot = match ticket.and_then(|ticket| state.cache.buffer(ticket)) {
                    Some(slot) => slot,
                    None => trash,
                };
                // The start of the next message comes with the end of the block, by one call.
                transport.try_read_vectored(&mut [
                    IoSliceMut::new(&mut slot[incoming.got..length]),
                    IoSliceMut::new(&mut tail[..TAIL]),
                ])
            }
            None => {
                scratch[..kept].copy_from_slice(&self.rest);
                transport.try_read_vectored(&mut [IoSliceMut::new(&mut scratch[kept..][..FRESH])])
            }
        };
        let count = match read {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(count) => count,
            Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(false),
            Err(error) => return Err(error),
        };
        let mut input = &scratch[..kept + count];
        if let Some(incoming) = &mut self.block {
            let missing = incoming.block.length as usize - incoming.got;
            if count < missing {
                incoming.got += count;
                let torrent = state.torrents.get_mut(&self.torrent);
                let peer = torrent.and_then(|torrent| torrent.peers.get_mut(&self.peer));
                if let Some(peer) = peer.filter(|_| incoming.ticket.is_some()) {
                    peer.heard(now);
                }
                return Ok(true);
            }
            input = &scratch[SLOT..][..count - missing];
            self.finish(state, now);
        }
        drop(guard);
        self.digest(shared, input, now)?;
        Ok(true)
    }

    /// Acts on what came, but for what a block took of it.
    fn digest(&mut self, shared: &Rc<Shared>, input: &[u8], now: Instant) -> io::Result<()> {
        let mut guard = shared.state.borrow_mut();
        let state = &mut *guard;
        self.catch_up(shared, state, now)?;
        let used = self.messages(shared, state, input, now)?;
        self.rest.clear();
        self.rest.extend_from_slice(&input[used..]);
        if let Some(torrent) = state.torrents.get_mut(&self.torrent) {
            if std::mem::take(&mut self.fed) {
                let mut swarm = torrent.swarm(&mut state.cache, now);
                swarm.fill(self.peer);
            }
            torrent.send();
            // What it says makes us answer, whether it reads that or not.
            let link = torrent.links.get(&self.peer);
            if link.is_some_and(|link| link.out.len() > MAX_UNSENT) {
                return Err(invalid("a peer that does not read"));
            }
        }
        drop(guard);
        if !self.exchanged.is_empty() {
            shared.found(self.torrent, &self.exchanged, Source::Pex, false);
            self.exchanged.clear();
        }
        if let Some(peer) = self.called.take() {
            shared.call(self.torrent, peer);
        }
        Ok(())
    }

    /// Acts on what the peer said of its pieces, if the info dictionary has become known.
    fn catch_up(&mut self, shared: &Rc<Shared>, state: &mut State, now: Instant) -> io::Result<()> {
        let torrent = state.torrents.get(&self.torrent);
        if torrent.is_some_and(|torrent| torrent.info.is_some()) && !self.early.is_empty() {
            let early = std::mem::take(&mut self.early);
            self.messages(shared, state, &early, now)?;
        }
        Ok(())
    }

    /// Acts on the messages in `input`, up to a block or a message that is not whole. Says how
    /// much that took.
    fn messages(
        &mut self,
        shared: &Rc<Shared>,
        state: &mut State,
        input: &[u8],
        now: Instant,
    ) -> io::Result<usize> {
        let mut at = 0;
        while self.block.is_none() {
            match parse(&input[at..]).map_err(invalid)? {
                Frame::More(length) => {
                    let torrent = state.torrents.get(&self.torrent);
                    let info = torrent.and_then(|torrent| torrent.info.as_ref());
                    let bitfield = info.map_or(MAX_BITFIELD, |info| info.pieces.len().div_ceil(8));
                    if length > MAX_MESSAGE.max(bitfield + 5) {
                        return Err(invalid("peer message too long"));
                    }
                    break;
                }
                Frame::Message(message, length) => {
                    self.message(shared, state, message, now)?;
                    at += length;
                }
                Frame::Piece(block) => {
                    at += PIECE_HEADER;
                    let here = (input.len() - at).min(block.length as usize);
                    self.begin(state, block, &input[at..at + here], now)?;
                    at += here;
                    if here == block.length as usize {
                        self.finish(state, now);
                    }
                }
            }
        }
        Ok(at)
    }

    /// The header of a block has come, with the start of its data.
    fn begin(
        &mut self,
        state: &mut State,
        block: Block,
        data: &[u8],
        now: Instant,
    ) -> io::Result<()> {
        let Some(torrent) = state.torrents.get_mut(&self.torrent) else {
            return Err(invalid("the torrent is gone"));
        };
        let info = torrent.info.as_ref();
        if !info.is_some_and(|info| block.is_in(info)) {
            return Err(invalid("a block that is not in the torrent"));
        }
        let mut ticket = None;
        let peer = torrent.peers.get(&self.peer);
        if peer.is_some_and(|peer| peer.asked(&block)) {
            let mut swarm = torrent.swarm(&mut state.cache, now);
            ticket = swarm.begin(self.peer, &block);
        } else {
            self.unasked += 1;
        }
        if self.unasked > MAX_UNASKED {
            return Err(invalid("blocks nobody asked for"));
        }
        if let Some(slot) = ticket
            .as_ref()
            .and_then(|ticket| state.cache.buffer(ticket))
        {
            slot[..data.len()].copy_from_slice(data);
        }
        self.block = Some(Incoming {
            block,
            ticket,
            got: data.len(),
        });
        Ok(())
    }

    /// All of a block has come.
    fn finish(&mut self, state: &mut State, now: Instant) {
        let Some(incoming) = self.block.take() else {
            return;
        };
        let Some(torrent) = state.torrents.get_mut(&self.torrent) else {
            return;
        };
        torrent.downloaded += u64::from(incoming.block.length);
        torrent.worked(self.peer);
        self.fed = true;
        let mut swarm = torrent.swarm(&mut state.cache, now);
        let filled = swarm.finish(self.peer, &incoming.block, incoming.ticket.as_ref());
        if filled == Filled::Stale {
            torrent.tally.wasted += u64::from(incoming.block.length);
        }
        state.judged(self.torrent, filled, now);
    }

    fn message(
        &mut self,
        shared: &Rc<Shared>,
        state: &mut State,
        message: Message<'_>,
        now: Instant,
    ) -> io::Result<()> {
        let Some(torrent) = state.torrents.get_mut(&self.torrent) else {
            return Ok(());
        };
        let about_pieces = matches!(
            message,
            Message::Bitfield(_) | Message::HaveAll | Message::HaveNone | Message::Have(_)
        );
        let pieces = match &torrent.info {
            Some(info) => info.pieces.len() as u32,
            None if about_pieces => {
                message.encode(&mut self.early);
                return match self.early.len() > 2 * MAX_BITFIELD {
                    true => Err(invalid("too much said of pieces nobody knows")),
                    false => Ok(()),
                };
            }
            None => 0,
        };
        let introduced = self.introduced;
        self.introduced |= matches!(
            message,
            Message::Bitfield(_) | Message::HaveAll | Message::HaveNone
        );
        match message {
            Message::Bitfield(_) | Message::HaveAll | Message::HaveNone if introduced => {
                return Err(invalid("a second bitfield"));
            }
            Message::Bitfield(bits) if !bitfield_fits(bits, pieces as usize) => {
                return Err(invalid("a bitfield of another torrent"));
            }
            Message::Have(piece) if piece >= pieces => {
                return Err(invalid("a piece that is not in the torrent"));
            }
            Message::Port(port) if !torrent.is_private() => {
                let node = SocketAddr::new(self.address.ip(), port);
                shared.dht.add_node(node);
                return Ok(());
            }
            Message::Extended { id, payload } => {
                return self.extended(shared, state, id, payload, now);
            }
            Message::Interested => {
                torrent.interested(self.peer, state.quota.is_open());
                return Ok(());
            }
            Message::NotInterested | Message::Request(_) | Message::Cancel(_) => {
                let info = torrent.info.as_ref();
                let Some(link) = torrent.links.get_mut(&self.peer) else {
                    return Ok(());
                };
                match (message, info) {
                    (Message::NotInterested, _) => link.upload.interested = false,
                    (Message::Cancel(block), _) => link.cancelled(block),
                    (Message::Request(block), None) => link.refuse(block),
                    (Message::Request(block), Some(info)) if block.is_in(info) => {
                        link.asked(block);
                    }
                    _ => return Err(invalid("a request for what is not in the torrent")),
                }
                return Ok(());
            }
            _ => {}
        }
        let has = match message {
            Message::Bitfield(bits) => Some(Pieces::new(bits)),
            Message::HaveAll => Some(Pieces::all(pieces)),
            _ => None,
        };
        let (hash, address) = (torrent.hash, self.address);
        if let Some(has) = &has {
            let count = has.count();
            crate::debug!(
                "peer {} {address}: has {count} of {pieces} pieces",
                Short(&hash)
            );
        }
        let mut swarm = torrent.swarm(&mut state.cache, now);
        match message {
            Message::Choke => {
                crate::debug!("peer {} {address}: chokes us", Short(&hash));
                swarm.choke(self.peer, self.fast);
            }
            Message::Unchoke => {
                crate::debug!(
                    "peer {} {address}: gives us blocks from now on",
                    Short(&hash)
                );
                swarm.unchoke(self.peer);
            }
            Message::Have(piece) => swarm.have(self.peer, piece, pieces),
            Message::Reject(block) => swarm.reject(self.peer, &block),
            _ => {}
        }
        if let (Some(has), Some(peer)) = (has, swarm.peers.get_mut(&self.peer)) {
            peer.pieces = has;
        }
        Ok(())
    }

    fn extended(
        &mut self,
        shared: &Rc<Shared>,
        state: &mut State,
        id: u8,
        payload: &[u8],
        now: Instant,
    ) -> io::Result<()> {
        let Some(torrent) = state.torrents.get_mut(&self.torrent) else {
            return Ok(());
        };
        let (hash, address) = (torrent.hash, self.address);
        let hash = Short(&hash);
        let limits = state.limits;
        let pex = limits.pex && !torrent.is_private();
        let Some(link) = torrent.links.get_mut(&self.peer) else {
            return Ok(());
        };
        match id {
            0 => {
                let theirs = extension::Handshake::parse(payload).map_err(invalid)?;
                crate::debug!(
                    "peer {hash} {address}: is {:?}, takes {} requests at once, has {} of the \
                     list of files",
                    String::from_utf8_lossy(theirs.client.unwrap_or_default()),
                    theirs.reqq.unwrap_or_default(),
                    Size(theirs.metadata_size.unwrap_or_default().into())
                );
                if let (Some(peer), Some(limit)) = (torrent.peers.get_mut(&self.peer), theirs.reqq)
                {
                    peer.limit(limit);
                }
                if let Some(client) = theirs.client {
                    // It is shown to people: a bounded length and nothing that moves a cursor.
                    let client = String::from_utf8_lossy(client);
                    let client = client.chars().filter(|it| !it.is_control()).take(64);
                    link.client = Some(client.collect());
                }
                link.metadata = theirs.ut_metadata.unwrap_or(link.metadata);
                link.upload.donthave = theirs.lt_donthave.unwrap_or(link.upload.donthave);
                if let Some(size) = theirs.metadata_size
                    && torrent.info.is_none()
                    && link.metadata != 0
                {
                    torrent.metadata.offer(self.peer, size, now);
                }
            }
            UT_METADATA => match MetadataMessage::parse(payload).map_err(invalid)? {
                MetadataMessage::Request(piece) if link.metadata != 0 => {
                    link.send_metadata(MetadataMessage::Reject(piece));
                }
                MetadataMessage::Reject(_) => torrent.metadata.refuse(self.peer, now),
                MetadataMessage::Data {
                    piece,
                    total_size,
                    data,
                } => {
                    torrent.worked(self.peer);
                    let metadata = &mut torrent.metadata;
                    match metadata.arrived(self.peer, piece, total_size, data, now) {
                        Arrived::More => {}
                        Arrived::Whole(info) => {
                            shared.learn(state, self.torrent, info);
                            // Before what comes next.
                            self.catch_up(shared, state, now)?;
                        }
                        Arrived::Liar(peer) => {
                            torrent.ban(peer, &mut state.cache, now);
                        }
                    }
                }
                _ => {}
            },
            UT_PEX if pex && link.told.is_none_or(|at| now - at > TELLS) => {
                self.exchanged.extend(pex::parse(payload).map_err(invalid)?);
                if !self.exchanged.is_empty() {
                    let count = self.exchanged.len();
                    crate::debug!("peer {hash} {address}: names others: {count}");
                    link.told = Some(now);
                }
            }
            UT_HOLEPUNCH if pex && limits.utp && link.pointed.is_none_or(|at| now - at > CALLS) => {
                self.called = holepunch::parse(payload).map_err(invalid)?;
                if let Some(other) = self.called {
                    crate::debug!("peer {hash} {address}: has us call {other}");
                    link.pointed = Some(now);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tsr_wire::torrent::BLOCK;

    use super::*;
    use crate::state::tests::{rivals, seed};

    #[tokio::test(flavor = "local")]
    async fn what_a_liar_has_sent_is_asked_for_anew() {
        let (shared, [_, id]) = rivals();
        let mut now = Instant::now();
        shared.tick(now);
        let mut state = shared.state.borrow_mut();
        seed(&mut state, id, id + 1);
        let mut liar = Connection::new(id, id, ([8, 8, 8, 8], 1).into());
        // The first is of a piece not whole yet when the other turns out to be wrong.
        for (index, begin) in [(1, 0), (0, 0), (0, BLOCK)] {
            now += Duration::from_millis(100);
            let length = BLOCK;
            let block = Block {
                index,
                begin,
                length,
            };
            liar.begin(&mut state, block, &[], now).unwrap();
            liar.finish(&mut state, now);
        }
        assert!(!state.cache.lacks(id));
    }
}
