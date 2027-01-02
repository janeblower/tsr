//! Getting through to a peer: over TCP or uTP, in the open or with an encrypted handshake.

use std::cell::RefCell;
use std::fmt;
use std::io::{self, ErrorKind};
use std::iter;
use std::net::SocketAddr;
use std::pin::pin;
use std::time::{Duration, Instant};

use tokio::net::TcpSocket;
use tokio::sync::Mutex;
use tokio::time::{sleep, timeout};
use tsr_wire::mse::{self, KEY, MAX_CHOICE, MAX_OFFER, MAX_PAD};
use tsr_wire::peer::Handshake;

use crate::Mode;
use crate::cache::TorrentId;
use crate::keystream::Cipher;
use crate::log::{Short, Took};
use crate::state::{Shared, Torrent, random};
use crate::transport::{Stream, Transport};

/// Most addresses are dead, and one that is not answers sooner.
const CONNECT: Duration = Duration::from_secs(1);
/// The same where a peer is likely to be, or while no other address waits for the place. The first
/// datagram may get lost, if only at the router of a peer about to call us, and the next goes out
/// only after a second.
const RECONNECT: Duration = Duration::from_secs(2);
/// How often to look whether others have come to wait.
const LOOK: Duration = Duration::from_millis(100);
const HANDSHAKE: Duration = Duration::from_secs(5);
/// Requests wait behind the blocks that are in the socket already. The system doubles this.
pub const SEND_BUFFER: u32 = 64 << 10;

/// A way to reach a peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Way {
    pub utp: bool,
    pub encrypted: bool,
}

impl fmt::Display for Way {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let how = if self.encrypted { "encrypted" } else { "open" };
        write!(f, "{}, {how}", if self.utp { "uTP" } else { "TCP" })
    }
}

/// A peer that has answered with its handshake.
pub struct Met {
    pub transport: Transport,
    pub theirs: Handshake,
    /// What came right after the handshake.
    pub rest: Vec<u8>,
    pub way: Way,
    /// The peer has called us.
    pub incoming: bool,
}

/// Goes the way that worked the last time. If none is known, tries TCP and uTP at once, as a
/// third of the peers has only one of them, and takes the first to answer.
pub async fn meet(
    shared: &Shared,
    peer: SocketAddr,
    ours: &Handshake,
    known: Option<Way>,
) -> io::Result<Met> {
    let encryption = shared.state.borrow().limits.encryption;
    let patience = match known {
        Some(_) => RECONNECT,
        None => CONNECT,
    };
    // Some clients take the second of two handshakes and hang up on the first, while we do the
    // reverse: whichever gets through later waits until the other has failed.
    let turn = Mutex::new(());
    let turn = &turn;
    let call = async |mut way: Way| {
        way.encrypted ^= encryption.forbids(way.encrypted);
        let (begun, hash) = (Instant::now(), Short(&ours.info_hash));
        let met = persuade(shared, peer, ours, way, encryption, patience, turn).await;
        let took = Took(begun.elapsed());
        let mut dials = shared.dials.get();
        match &met {
            Ok(met) => {
                *match met.way.utp {
                    true => &mut dials.utp,
                    false => &mut dials.tcp,
                } += 1;
                dials.encrypted += u64::from(met.way.encrypted);
            }
            // Nobody is called over uTP while it is off.
            Err(error) if error.kind() == ErrorKind::Unsupported => {}
            Err(_) if way.utp => dials.utp_failed += 1,
            Err(_) => dials.tcp_failed += 1,
        }
        shared.dials.set(dials);
        match &met {
            Ok(Met { way, theirs, .. }) => {
                let client = String::from_utf8_lossy(&theirs.peer_id[..8]);
                crate::debug!("peer {hash} {peer}: connected over {way}, in {took}, is {client:?}");
            }
            Err(error) => {
                let over = if way.utp { "uTP" } else { "TCP" };
                crate::debug!("peer {hash} {peer}: not reached over {over}: {error}, in {took}");
            }
        }
        met
    };
    if let Some(way) = known {
        return call(way).await;
    }
    let first = |utp| Way {
        utp,
        encrypted: true,
    };
    let mut tcp = pin!(call(first(false)));
    let mut utp = pin!(call(first(true)));
    tokio::select! {
        Ok(met) = &mut tcp => Ok(met),
        Ok(met) = &mut utp => Ok(met),
        else => Err(ErrorKind::HostUnreachable.into()),
    }
}

/// A peer that knows nothing of encryption takes its handshake for noise: it hangs up, or waits
/// for more. If it may, it then gets an open one.
async fn persuade(
    shared: &Shared,
    peer: SocketAddr,
    ours: &Handshake,
    way: Way,
    encryption: Mode,
    patience: Duration,
    turn: &Mutex<()>,
) -> io::Result<Met> {
    let stream = connect(shared, peer, ours, way.utp, patience).await?;
    let _turn = turn.lock().await;
    match greet(shared, stream, peer, ours, way).await {
        Err(error)
            if way.encrypted
                && encryption == Mode::Auto
                && error.kind() != ErrorKind::InvalidData =>
        {
            let hash = Short(&ours.info_hash);
            crate::debug!("peer {hash} {peer}: takes no encryption: {error}, called without");
            let stream = connect(shared, peer, ours, way.utp, patience).await?;
            let encrypted = false;
            greet(shared, stream, peer, ours, Way { encrypted, ..way }).await
        }
        met => met,
    }
}

async fn connect(
    shared: &Shared,
    peer: SocketAddr,
    ours: &Handshake,
    utp: bool,
    patience: Duration,
) -> io::Result<Stream> {
    let call = async {
        let stream = match utp {
            false => {
                let socket = match peer.is_ipv6() {
                    true => TcpSocket::new_v6()?,
                    false => TcpSocket::new_v4()?,
                };
                socket.set_send_buffer_size(SEND_BUFFER)?;
                let stream = socket.connect(peer).await?;
                stream.set_nodelay(true)?;
                Stream::Tcp(stream)
            }
            true if !shared.state.borrow().limits.utp => {
                return Err(ErrorKind::Unsupported.into());
            }
            true => Stream::Utp(shared.utp(peer.is_ipv6())?.connect(peer).await?),
        };
        shared.reached(&ours.info_hash, peer);
        Ok(stream)
    };
    let enough = async {
        let begun = tokio::time::Instant::now();
        sleep(patience).await;
        while begun.elapsed() < RECONNECT && !shared.is_crowded(&ours.info_hash) {
            sleep(LOOK).await;
        }
    };
    tokio::select! {
        stream = call => stream,
        () = enough => Err(ErrorKind::TimedOut.into()),
    }
}

/// The data is invalid only if the peer has understood us and is not one for us.
async fn greet(
    shared: &Shared,
    stream: Stream,
    peer: SocketAddr,
    ours: &Handshake,
    way: Way,
) -> io::Result<Met> {
    timeout(
        HANDSHAKE,
        shake_hands(shared, Transport::new(stream), peer, ours, way),
    )
    .await?
}

async fn shake_hands(
    shared: &Shared,
    mut transport: Transport,
    peer: SocketAddr,
    ours: &Handshake,
    way: Way,
) -> io::Result<Met> {
    let mut input = Vec::new();
    if way.encrypted {
        input = encrypt(shared, &mut transport, ours).await?;
    } else {
        transport.write_all(&ours.encode()).await?;
    }
    while input.len() < Handshake::LEN {
        transport.read_more(&mut input, Handshake::LEN).await?;
    }
    let rest = input.split_off(Handshake::LEN);
    let theirs = input.first_chunk().map(Handshake::parse);
    let theirs = theirs.unwrap_or(Err("no handshake")).map_err(invalid)?;
    if theirs.info_hash != ours.info_hash {
        return Err(invalid("another torrent"));
    }
    if theirs.peer_id == ours.peer_id {
        shared.met_ourselves(&ours.info_hash, peer);
        return Err(invalid("connected to ourselves"));
    }
    Ok(Met {
        transport,
        theirs,
        rest,
        way,
        incoming: false,
    })
}

/// Shakes hands with a peer that has connected to us, and tells which torrent it is for.
pub async fn answer(
    shared: &Shared,
    stream: Stream,
    peer: SocketAddr,
) -> io::Result<(TorrentId, Met)> {
    timeout(HANDSHAKE, async {
        let utp = matches!(stream, Stream::Utp(_));
        let mut transport = Transport::new(stream);
        let mut input = Vec::new();
        while input.len() < Handshake::LEN {
            transport.read_more(&mut input, KEY).await?;
        }
        let encrypted = !input.starts_with(b"\x13BitTorrent protocol");
        let encryption = shared.state.borrow().limits.encryption;
        if encryption.forbids(encrypted) {
            return Err(invalid("encrypted, or not, against the settings"));
        }
        if encrypted {
            input = decrypt(shared, &mut transport, input).await?;
        }
        while input.len() < Handshake::LEN {
            transport.read_more(&mut input, Handshake::LEN).await?;
        }
        let rest = input.split_off(Handshake::LEN);
        let theirs = input.first_chunk().map(Handshake::parse);
        let theirs = theirs.unwrap_or(Err("no handshake")).map_err(invalid)?;
        let id = {
            let state = shared.state.borrow();
            let mut torrents = state.torrents.iter();
            let ours = |(_, torrent): &(&TorrentId, &Torrent)| {
                torrent.open && torrent.hash == theirs.info_hash
            };
            let torrent = torrents.find(ours);
            *torrent.ok_or_else(|| invalid("another torrent"))?.0
        };
        let ourselves = theirs.peer_id == shared.peer_id;
        if ourselves && utp {
            shared.met_ourselves(&theirs.info_hash, peer);
            return Err(invalid("connected to ourselves"));
        }
        // Once we have answered, the peer drops its side of ours.
        if shared.keeps_own(id, peer, &theirs.peer_id, utp) {
            return Err(invalid("a call that crosses ours"));
        }
        let mut ours = Handshake::new(theirs.info_hash, shared.peer_id).encode();
        transport.seal(&mut ours);
        transport.write_all(&ours).await?;
        if ourselves {
            // Only the other end knows the address that it has called.
            return Err(invalid("connected to ourselves"));
        }
        let way = Way { utp, encrypted };
        let met = Met {
            transport,
            theirs,
            rest,
            way,
            incoming: true,
        };
        Ok((id, met))
    })
    .await?
}

/// Goes through the encrypted handshake of a peer. Gives what has come of its stream.
async fn decrypt(
    shared: &Shared,
    transport: &mut Transport,
    mut input: Vec<u8>,
) -> io::Result<Vec<u8>> {
    let key = loop {
        if let Some(key) = input.first_chunk::<KEY>() {
            break *key;
        }
        transport.read_more(&mut input, KEY).await?;
    };
    let (accepting, hello) = mse::accept(secret(), &key, &pad());
    transport.write_all(&hello).await?;
    input.clear();
    let pad = pad();
    let accepted = loop {
        transport.read_more(&mut input, MAX_OFFER).await?;
        let hashes: Vec<_> = {
            let state = shared.state.borrow();
            let open = state.torrents.values().filter(|torrent| torrent.open);
            open.map(|torrent| torrent.hash).collect()
        };
        let accepted = accepting.finish(&input, hashes, &pad);
        if let Some(accepted) = accepted.map_err(invalid)? {
            break accepted;
        }
    };
    transport.write_all(&accepted.reply).await?;
    let mut stream = input.split_off(accepted.agreed.used);
    let mut cipher = Cipher::new(accepted.agreed.cipher, &shared.maker);
    cipher.receive.apply(&mut stream);
    transport.cipher = Some(Box::new(RefCell::new(cipher)));
    Ok([accepted.first, stream].concat())
}

fn noise(length: usize) -> Vec<u8> {
    let bytes = iter::repeat_with(random).flat_map(u64::to_ne_bytes);
    bytes.take(length).collect()
}

fn pad() -> Vec<u8> {
    noise(random() as usize % (MAX_PAD + 1))
}

fn secret() -> [u8; 20] {
    std::array::from_fn(|_| random() as u8)
}

/// Sends our handshake encrypted. Gives what has come of the peer's stream after its choice.
async fn encrypt(
    shared: &Shared,
    transport: &mut Transport,
    ours: &Handshake,
) -> io::Result<Vec<u8>> {
    let (begun, hello) = mse::begin(secret(), &pad());
    transport.write_all(&hello).await?;
    let mut input = Vec::new();
    let key = loop {
        if let Some(key) = input.first_chunk::<KEY>() {
            break *key;
        }
        transport.read_more(&mut input, KEY).await?;
    };
    let (offered, offer) = begun.answer(&key, ours, &pad());
    transport.write_all(&offer).await?;
    input.clear();
    let agreed = loop {
        transport.read_more(&mut input, MAX_CHOICE).await?;
        if let Some(agreed) = offered.finish(&input).map_err(io::Error::other)? {
            break agreed;
        }
    };
    let mut stream = input.split_off(agreed.used);
    let mut cipher = Cipher::new(agreed.cipher, &shared.maker);
    cipher.receive.apply(&mut stream);
    transport.cipher = Some(Box::new(RefCell::new(cipher)));
    Ok(stream)
}

pub fn invalid(text: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, text)
}
