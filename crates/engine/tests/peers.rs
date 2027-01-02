//! The engine against peers and trackers on the loopback, some of them hostile.

mod fronts;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::{self, IoSlice, IoSliceMut};
use std::net::{Ipv4Addr, SocketAddr};
use std::ops::Range;
use std::panic;
use std::pin::pin;
use std::rc::Rc;
use std::sync::Once;
use std::time::{Duration, Instant};

use sha1::{Digest, Sha1};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::runtime::{Builder, LocalOptions};
use tokio::task::spawn_local;
use tokio::time::{sleep, timeout};
use tsr_engine::{Config, Engine, InfoHash, Limits, Mode, OpenError, Reader, Source, Trouble};
use tsr_utp::Endpoint;
use tsr_wire::extension::{self, UT_HOLEPUNCH, UT_METADATA, UT_PEX};
use tsr_wire::metadata::Message as Metadata;
use tsr_wire::peer::{Block, Frame, Handshake, Message, parse, piece_header};
use tsr_wire::torrent::Torrent;

const PIECE: usize = 64 << 10;
const LENGTH: usize = 40 * PIECE + 12_345;

thread_local! {
    static PANICS: Cell<usize> = const { Cell::new(0) };
}

/// Runs a test the way the program runs, and not forever. A panic in any of its tasks fails it.
fn run(test: impl Future<Output = ()>) {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let report = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            PANICS.set(PANICS.get() + 1);
            report(info);
        }));
    });
    PANICS.set(0);
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build_local(LocalOptions::default())
        .unwrap();
    let test = async { timeout(Duration::from_secs(20), test).await };
    runtime.block_on(test).expect("the test hangs");
    assert_eq!(PANICS.get(), 0, "a task has panicked");
}

fn film() -> Rc<[u8]> {
    let word = |at: u64| (at + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15).to_be_bytes();
    let mut film: Vec<u8> = (0..LENGTH as u64 / 8 + 1).flat_map(word).collect();
    film.truncate(LENGTH);
    film.into()
}

fn torrent(film: &[u8], tracker: &str) -> Vec<u8> {
    torrent_of(film, tracker, false)
}

fn torrent_of(film: &[u8], tracker: &str, private: bool) -> Vec<u8> {
    let hashes: Vec<u8> = film.chunks(PIECE).flat_map(Sha1::digest).collect();
    let mut out = format!(
        "d8:announce{}:{tracker}4:infod6:lengthi{}e4:name4:film12:piece lengthi{PIECE}e6:pieces{}:",
        tracker.len(),
        film.len(),
        hashes.len()
    )
    .into_bytes();
    out.extend(hashes);
    out.extend(if private {
        &b"7:privatei1eee"[..]
    } else {
        b"ee"
    });
    out
}

fn magnet(film: &[u8], private: bool) -> String {
    let file = torrent_of(film, "", private);
    let hash = Torrent::parse(&file).unwrap().info_hash;
    let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("magnet:?xt=urn:btih:{hash}&dn=Film")
}

fn engine(cache: usize) -> Engine {
    Engine::new(Config {
        limits: Limits {
            cache,
            ..Limits::default()
        },
        allow_loopback: true,
        trackers: Vec::new(),
    })
}

/// What a peer does out of the ordinary.
#[derive(Clone, Copy, Default)]
struct Manner {
    /// It sends blocks in two parts with a pause between them.
    halves: Option<Duration>,
    /// It chokes for a moment after every so many blocks, forgetting the requests.
    chokes_every: usize,
    /// With the fast extension it refuses every such request once.
    rejects_every: usize,
    /// It hangs up in the middle of this block.
    hangs_up_at: usize,
    /// It changes a byte in every block.
    lies: bool,
    /// Bytes per second it sends, without limit if none.
    slow: usize,
    /// The time before it answers a request.
    far: Duration,
    /// It says over and over that it does not choke, and sends nothing.
    repeats_unchoke: bool,
    /// Before that it chokes every time.
    flaps: bool,
    /// It hangs up when it was asked for nothing for this long.
    impatient: Option<Duration>,
    /// The only piece it has not.
    lacks: Option<u32>,
    /// It sends nothing for this long after so many blocks, once.
    hiccup: Option<(usize, Duration)>,
    /// It refuses to give the info dictionary, or gives another.
    keeps_info: bool,
    lies_of_info: bool,
    /// It tells of this peer.
    knows: Option<SocketAddr>,
    /// It says that this one is about to call us.
    announces: Option<SocketAddr>,
    /// Its torrent is private.
    private: bool,
}

/// Starts a peer that has all of the film. It counts the connections it understands.
async fn seed(film: &Rc<[u8]>, manner: Manner) -> (SocketAddr, Rc<Cell<usize>>) {
    seed_at(Ipv4Addr::LOCALHOST, film, manner).await
}

async fn seed_at(
    address: Ipv4Addr,
    film: &Rc<[u8]>,
    manner: Manner,
) -> (SocketAddr, Rc<Cell<usize>>) {
    let (socket, taken) = fronts::port(address).await;
    let listener = socket.listen(1024).unwrap();
    let address = listener.local_addr().unwrap();
    let film = Rc::clone(film);
    let count = Rc::new(Cell::new(0));
    let connections = Rc::clone(&count);
    spawn_local(async move {
        let _taken = taken;
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (film, connections) = (Rc::clone(&film), Rc::clone(&connections));
            spawn_local(async move {
                if greet(&mut stream).await.is_ok() {
                    connections.set(connections.get() + 1);
                    let _ = serve(stream, &film, manner).await;
                }
            });
        }
    });
    (address, count)
}

async fn greet(stream: &mut TcpStream) -> io::Result<()> {
    let mut hello = [0; Handshake::LEN];
    stream.read_exact(&mut hello).await?;
    // One that is called in a language it does not know hangs up.
    let Ok(theirs) = Handshake::parse(&hello) else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let ours = Handshake::new(theirs.info_hash, [7; 20]);
    stream.write_all(&ours.encode()).await
}

/// Waits for a connection that begins with an open handshake.
async fn accept(listener: &TcpListener) -> TcpStream {
    loop {
        let (mut stream, _) = listener.accept().await.unwrap();
        if greet(&mut stream).await.is_ok() {
            return stream;
        }
    }
}

async fn serve(mut stream: TcpStream, film: &[u8], manner: Manner) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let mut out = Vec::new();
    let file = torrent_of(film, "", manner.private);
    let info = Torrent::parse(&file).unwrap().info_bytes;
    let mut payload = Vec::new();
    let ours = extension::Handshake {
        ut_metadata: Some(9),
        metadata_size: Some(info.len() as u32),
        ..Default::default()
    };
    ours.encode(&mut payload);
    let id = 0;
    let payload = &payload;
    Message::Extended { id, payload }.encode(&mut out);
    if let Some(SocketAddr::V4(peer)) = manner.knows {
        let mut payload = b"d5:added6:".to_vec();
        payload.extend(peer.ip().octets());
        payload.extend(peer.port().to_be_bytes());
        payload.push(b'e');
        let (id, payload) = (UT_PEX, &payload);
        Message::Extended { id, payload }.encode(&mut out);
    }
    if let Some(SocketAddr::V4(peer)) = manner.announces {
        let port = peer.port().to_be_bytes();
        let payload = &[&[1, 0], &peer.ip().octets()[..], &port].concat();
        let id = UT_HOLEPUNCH;
        Message::Extended { id, payload }.encode(&mut out);
    }
    match manner.lacks {
        None => Message::HaveAll.encode(&mut out),
        Some(lacking) => {
            let pieces = (film.len().div_ceil(PIECE) as u32).next_multiple_of(8);
            let has = |piece| piece != lacking && (piece as usize) < film.len().div_ceil(PIECE);
            let bits: Vec<u8> = (0..pieces / 8)
                .map(|at| (0..8).fold(0, |byte, bit| byte << 1 | u8::from(has(at * 8 + bit))))
                .collect();
            Message::Bitfield(&bits).encode(&mut out);
        }
    }
    Message::Unchoke.encode(&mut out);
    stream.write_all(&out).await?;
    if manner.repeats_unchoke {
        out.clear();
        if manner.flaps {
            Message::Choke.encode(&mut out);
        }
        Message::Unchoke.encode(&mut out);
        loop {
            sleep(Duration::from_millis(20)).await;
            stream.write_all(&out).await?;
            let _ = stream.try_read(&mut [0; 4096]);
        }
    }
    let (mut input, mut queue) = (Vec::new(), VecDeque::<Block>::new());
    let mut answers = Vec::new();
    let mut sent = 0;
    loop {
        // Requests are read as they come; one block is sent between two looks at them.
        // Not with a timer of no length: it takes a tick of the clock, 15 ms on Windows.
        let idle = async {
            if queue.is_empty() {
                sleep(manner.impatient.unwrap_or(Duration::from_secs(60))).await;
            }
        };
        tokio::select! {
            biased;
            count = stream.read_buf(&mut input) => {
                if count? == 0 {
                    return Ok(());
                }
            }
            () = idle => {
                if queue.is_empty() {
                    return Ok(());
                }
            }
        }
        loop {
            let used = match parse(&input).unwrap() {
                Frame::Message(message, used) => {
                    match message {
                        Message::Request(block) => queue.push_back(block),
                        Message::Cancel(block) => queue.retain(|queued| *queued != block),
                        Message::Extended { id: 9, payload } => {
                            let Ok(Metadata::Request(piece)) = Metadata::parse(payload) else {
                                panic!("a seed was sent something of an info dictionary");
                            };
                            let mut lie = info.to_vec();
                            lie[20] ^= u8::from(manner.lies_of_info);
                            let answer = match manner.keeps_info {
                                true => Metadata::Reject(piece),
                                false => Metadata::answer(&lie, piece),
                            };
                            let mut payload = Vec::new();
                            answer.encode(&mut payload);
                            let (id, payload) = (UT_METADATA, &payload);
                            Message::Extended { id, payload }.encode(&mut answers);
                        }
                        _ => {}
                    }
                    used
                }
                Frame::More(_) => break,
                Frame::Piece(_) => panic!("a block for a seed"),
            };
            input.drain(..used);
        }
        stream.write_all(&answers).await?;
        answers.clear();
        let Some(block) = queue.pop_front() else {
            continue;
        };
        if !manner.far.is_zero() {
            sleep(manner.far).await;
        }
        sent += 1;
        if let Some((_, pause)) = manner.hiccup.filter(|&(at, _)| at == sent) {
            sleep(pause).await;
            queue.push_front(block);
            // What was cancelled meanwhile is read before anything is sent.
            input.reserve(1 << 16);
            continue;
        }
        let nth = |every: usize| every > 0 && sent % every == 0;
        out.clear();
        if nth(manner.rejects_every) {
            Message::Reject(block).encode(&mut out);
            stream.write_all(&out).await?;
            continue;
        }
        if nth(manner.chokes_every) {
            Message::Choke.encode(&mut out);
            for block in queue.drain(..).chain([block]) {
                Message::Reject(block).encode(&mut out);
            }
            Message::Unchoke.encode(&mut out);
            stream.write_all(&out).await?;
            continue;
        }
        let start = block.index as usize * PIECE + block.begin as usize;
        let mut data = film[start..start + block.length as usize].to_vec();
        data[1000] ^= u8::from(manner.lies);
        out.extend(piece_header(&block));
        out.extend(data);
        if sent == manner.hangs_up_at {
            return stream.write_all(&out[..out.len() / 2]).await;
        }
        if let Some(pause) = manner.halves {
            let half = out.len() / 2;
            stream.write_all(&out[..half]).await?;
            sleep(pause).await;
            out.drain(..half);
        }
        if manner.slow > 0 {
            for part in out.chunks(manner.slow.div_ceil(20)) {
                stream.write_all(part).await?;
                sleep(Duration::from_millis(50)).await;
            }
            continue;
        }
        stream.write_all(&out).await?;
    }
}

/// Reads up to `size` bytes and no more, checking every one.
async fn read(reader: &mut Reader, film: &[u8], at: usize, size: usize) -> io::Result<()> {
    let mut got = 0;
    while got < size && reader.left() > 0 {
        reader.ready().await?;
        got += reader.give(|parts| {
            let mut place = at + got;
            for part in parts {
                // More may be ready than was asked for: that is left to the next call.
                let part = &part[..part.len().min(at + size - place)];
                assert!(film[place..].starts_with(part), "wrong bytes at {place}");
                place += part.len();
            }
            Ok(place - at - got)
        })?;
    }
    Ok(())
}

async fn open(engine: &Engine, hash: &InfoHash, range: Range<usize>) -> Reader {
    let range = range.start as u64..range.end as u64;
    engine.open(hash, 0, range).await.unwrap()
}

#[test]
fn a_file_comes_whole_from_odd_peers() {
    run(async {
        let film = film();
        for manner in [
            Manner::default(),
            Manner {
                chokes_every: 7,
                rejects_every: 5,
                ..Manner::default()
            },
            Manner {
                hangs_up_at: 30,
                ..Manner::default()
            },
        ] {
            let engine = engine(4 * PIECE);
            let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
            let (peer, _) = seed(&film, manner).await;
            engine.add_peers(&hash, [peer]);
            let mut reader = open(&engine, &hash, 0..LENGTH).await;
            read(&mut reader, &film, 0, LENGTH).await.unwrap();
            assert_eq!(reader.left(), 0);
            let status = engine.status(&hash).unwrap();
            assert!(status.downloaded >= LENGTH as u64);
            assert_eq!((status.peers.connected, status.peers.seeds), (1, 1));
            let cache = engine.cache(&hash).unwrap();
            assert!(cache.filled <= cache.capacity, "{cache:?}");
        }
    });
}

/// A film ends so where subtitles follow it, and those have been read.
#[test]
fn a_range_may_end_right_before_a_short_piece() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        engine.add_peers(&hash, [seed(&film, Manner::default()).await.0]);
        let mut tail = open(&engine, &hash, 39 * PIECE..LENGTH).await;
        read(&mut tail, &film, 39 * PIECE, LENGTH).await.unwrap();
        for end in [40 * PIECE - 1, 40 * PIECE] {
            let mut reader = open(&engine, &hash, 39 * PIECE..end).await;
            read(&mut reader, &film, 39 * PIECE, LENGTH).await.unwrap();
        }
    });
}

#[test]
fn half_a_block_does_not_get_into_a_piece_started_over() {
    run(async {
        let film = film();
        let engine = engine(2 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let halves = Some(Duration::from_millis(30));
        for _ in 0..4 {
            let manner = Manner {
                halves,
                ..Manner::default()
            };
            engine.add_peers(&hash, [seed(&film, manner).await.0]);
        }
        for i in 0..12 {
            let (here, there) = (i * 3 * PIECE + 100, (39 - i) * PIECE);
            for (at, time) in [(here, 15), (there, 5)] {
                let reader = open(&engine, &hash, at..LENGTH).await;
                sleep(Duration::from_millis(time)).await;
                drop(reader);
            }
            let mut reader = open(&engine, &hash, here..LENGTH).await;
            read(&mut reader, &film, here, PIECE).await.unwrap();
        }
    });
}

#[test]
fn a_liar_is_left_and_its_reader_told() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let liar = Manner {
            lies: true,
            // The reader has taken some of a piece before all of it is here to be checked.
            far: Duration::from_millis(20),
            ..Manner::default()
        };
        let (peer, connections) = seed(&film, liar).await;
        engine.add_peers(&hash, [peer]);
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        // The start is given before it can be checked, to nobody who would compare it here.
        let error = loop {
            match reader.ready().await {
                Ok(()) => reader.give(|parts| Ok(parts.iter().map(|part| part.len()).sum())),
                Err(error) => break error,
            }
            .unwrap();
        };
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        assert!(
            reader.left() >= (LENGTH - PIECE) as u64,
            "a wrong piece was given whole"
        );
        engine.add_peers(&hash, [seed(&film, Manner::default()).await.0]);
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        read(&mut reader, &film, 0, LENGTH).await.unwrap();
        sleep(Duration::from_millis(1500)).await;
        assert_eq!(connections.get(), 1, "the liar is asked again");
    });
}

/// Whatever a peer says, the others go on.
#[test]
fn hostile_messages_end_only_their_connection() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let block = |index, begin, length| {
            piece_header(&Block {
                index,
                begin,
                length,
            })
            .to_vec()
        };
        let message = |message: Message<'_>| {
            let mut out = Vec::new();
            message.encode(&mut out);
            out
        };
        let request = |index, begin, length| {
            Message::Request(Block {
                index,
                begin,
                length,
            })
        };
        let hostile = [
            b"\xff\xff\xff\xff\x05".to_vec(),
            message(Message::Bitfield(&[0xff; 6])),
            message(Message::Bitfield(&[0xff; 5])),
            message(Message::Have(41)),
            message(Message::Have(u32::MAX)),
            [message(Message::HaveAll), message(Message::HaveNone)].concat(),
            block(41, 0, 16384),
            block(0, u32::MAX - 5, 16384),
            block(40, 0, 16384),
            message(Message::Extended {
                id: 0,
                payload: b"d1:m",
            }),
            [block(0, 0, 16384), vec![0; 16384]].concat().repeat(300),
            message(request(41, 0, 16384)),
            message(request(0, u32::MAX - 5, 16384)),
            message(request(40, 0, 16384)),
        ];
        let still = Rc::new(RefCell::new(vec![true; hostile.len()]));
        for (at, bytes) in hostile.into_iter().enumerate() {
            let (socket, taken) = fronts::port(Ipv4Addr::LOCALHOST).await;
            let listener = socket.listen(16).unwrap();
            engine.add_peers(&hash, [listener.local_addr().unwrap()]);
            let still = Rc::clone(&still);
            spawn_local(async move {
                let _taken = taken;
                let mut stream = accept(&listener).await;
                let _ = stream.write_all(&bytes).await;
                while stream
                    .read(&mut [0; 1024])
                    .await
                    .is_ok_and(|count| count > 0)
                {}
                still.borrow_mut()[at] = false;
            });
        }
        while still.borrow().contains(&true) {
            sleep(Duration::from_millis(10)).await;
        }
        engine.add_peers(&hash, [seed(&film, Manner::default()).await.0]);
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        read(&mut reader, &film, 0, LENGTH).await.unwrap();
    });
}

#[test]
fn trackers_are_asked_through_redirects() {
    run(async {
        let film = film();
        let (peer, _) = seed(&film, Manner::default()).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tracker = format!("http://{}/a?key=1", listener.local_addr().unwrap());
        let asked = Rc::new(RefCell::new(Vec::new()));
        let log = Rc::clone(&asked);
        spawn_local(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    stream.read_buf(&mut request).await.unwrap();
                }
                let line = String::from_utf8(request).unwrap();
                let line = line.lines().next().unwrap().to_string();
                let mut answer = b"HTTP/1.1 302 Found\r\nLocation: /b?c\r\n\r\n".to_vec();
                if line.starts_with("GET /b?c ") {
                    answer = b"HTTP/1.0 200 OK\r\n\r\nd8:intervali1800e5:peers6:".to_vec();
                    let SocketAddr::V4(peer) = peer else {
                        panic!("{peer}");
                    };
                    answer.extend(peer.ip().octets());
                    answer.extend(peer.port().to_be_bytes());
                    answer.push(b'e');
                }
                log.borrow_mut().push(line);
                stream.write_all(&answer).await.unwrap();
            }
        });
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, &tracker))).unwrap();
        let mut reader = open(&engine, &hash, 1000..LENGTH).await;
        read(&mut reader, &film, 1000, LENGTH).await.unwrap();
        assert!(asked.borrow()[0].starts_with("GET /a?key=1&info_hash="));
        let told = format!("&uploaded=0&downloaded=0&left={LENGTH}&");
        assert!(asked.borrow()[0].contains(&told), "{:?}", asked.borrow()[0]);
        assert!(asked.borrow()[0].contains("&event=started"));
        engine.close(&hash);
        assert!(!engine.list()[0].open);
        assert_eq!(engine.cache(&hash).unwrap().filled, 0);
        assert!(reader.left() == 0 || reader.ready().await.is_err());
        while !asked
            .borrow()
            .iter()
            .any(|line| line.contains("&event=stopped"))
        {
            sleep(Duration::from_millis(10)).await;
        }
    });
}

#[test]
fn what_cannot_be_read_is_refused() {
    run(async {
        let film = film();
        let small = engine(PIECE - 1);
        let error = small.add(Source::File(&torrent(&film, ""))).unwrap_err();
        assert!(error.contains("the limit for video"), "{error}");
        let engine = engine(PIECE);
        assert!(engine.add(Source::File(b"d4:infodee")).is_err());
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let end = LENGTH as u64;
        for (hash, file, range) in [
            (&[0; 20], 0, 0..1),
            (&hash, 1, 0..1),
            (&hash, 0, 0..end + 1),
        ] {
            let refused = engine.open(hash, file, range).await.err();
            assert_eq!(refused, Some(OpenError::NotFound));
        }
        let empty = engine.open(&hash, 0, end..end).await.unwrap();
        assert_eq!(empty.left(), 0);
        // One piece fits, and the first reader has it for as long as it goes on waiting for data.
        let mut first = open(&engine, &hash, 0..LENGTH).await;
        let waits = async { first.ready().await };
        let second = engine.open(&hash, 0, end / 2..end);
        tokio::select! {
            ready = waits => panic!("{ready:?}"),
            second = second => assert_eq!(second.err(), Some(OpenError::Busy)),
        }
        // The torrent may go away while a reader waits for room.
        let (second, ()) = tokio::join!(engine.open(&hash, 0, end / 2..end), async {
            sleep(Duration::from_millis(50)).await;
            engine.close(&hash);
        });
        assert_eq!(second.err(), Some(OpenError::NotFound));
        assert!(first.ready().await.is_err());
        assert!(engine.remove(&hash) && !engine.remove(&hash));
        assert!(engine.list().is_empty());
    });
}

/// Waits until all of them give blocks: the first to come would be asked for all there is to ask.
/// Gives how many connections each has had.
async fn swarm(
    film: &Rc<[u8]>,
    engine: &Engine,
    hash: &InfoHash,
    peers: &[Manner],
) -> Vec<Rc<Cell<usize>>> {
    let mut connections = Vec::new();
    for &manner in peers {
        let (peer, count) = seed(film, manner).await;
        engine.add_peers(hash, [peer]);
        connections.push(count);
    }
    let giving = || engine.peers().iter().filter(|peer| !peer.choking).count();
    while giving() < peers.len() {
        sleep(Duration::from_millis(5)).await;
    }
    connections
}

#[test]
fn many_slow_peers_are_worth_something() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let slow = Manner {
            slow: 6000,
            ..Manner::default()
        };
        swarm(&film, &engine, &hash, &[slow; 30]).await;
        // Together they give 180 KB/s: this is two seconds of it.
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        read(&mut reader, &film, 0, 5 * PIECE).await.unwrap();
    });
}

#[test]
fn a_peer_that_repeats_unchoke_does_not_get_every_request() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let far = Duration::from_millis(10);
        let good = Manner {
            far,
            ..Manner::default()
        };
        let idle = Manner {
            repeats_unchoke: true,
            ..Manner::default()
        };
        let flaps = Manner {
            flaps: true,
            ..idle
        };
        swarm(&film, &engine, &hash, &[good, good, good, idle, flaps]).await;
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        let all = read(&mut reader, &film, 0, LENGTH);
        timeout(Duration::from_secs(8), all).await.unwrap().unwrap();
    });
}

/// A peer that says more than is read in the time is always there to be read, and the others have
/// their turn all the same.
#[test]
fn a_peer_that_never_stops_talking_leaves_the_thread_to_others() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let (socket, _taken) = fronts::port(Ipv4Addr::LOCALHOST).await;
        let listener = socket.listen(16).unwrap();
        engine.add_peers(&hash, [listener.local_addr().unwrap()]);
        let stream = accept(&listener).await;
        // It calls itself by the next number every time, which tells how much of that was heard.
        let (mut said, names) = (Vec::new(), 50_000);
        for at in 0..names {
            let name = format!("{at:05}");
            let ours = extension::Handshake {
                client: Some(name.as_bytes()),
                ..Default::default()
            };
            let mut payload = Vec::new();
            ours.encode(&mut payload);
            let (id, payload) = (0, &payload);
            Message::Extended { id, payload }.encode(&mut said);
        }
        let each = said.len() / names;
        // As much as the sockets take: all of it is there before any is read.
        let mut sent = 0;
        stream.writable().await.unwrap();
        while let Ok(count @ 1..) = stream.try_write(&said[sent..]) {
            sent += count;
        }
        let heard = || {
            let peers = engine.peers();
            let name = peers.first().and_then(|peer| peer.client.parse().ok());
            name.map_or(0, |at: usize| at + 1)
        };
        let (mut before, mut most) = (0, 0);
        while before < sent / each {
            tokio::task::yield_now().await;
            let now = heard();
            most = most.max(now - before);
            before = now;
        }
        // 16 reads are of 16 KiB each and a little. No time is measured: a slow machine changes
        // nothing.
        let most = most * each;
        assert!(most < 300 << 10, "{most} bytes were read between two turns");
    });
}

#[test]
fn a_liar_among_honest_peers_is_left_alone() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let far = Duration::from_millis(5);
        let good = Manner {
            far,
            ..Manner::default()
        };
        let liar = Manner { lies: true, ..good };
        let connections = swarm(&film, &engine, &hash, &[liar, good, good, good, good]).await;
        // Not all that comes before the liar is found is right, so the bytes are looked at after.
        let mut at = 0;
        let mut cut = 0;
        while at < LENGTH {
            let mut reader = open(&engine, &hash, at..LENGTH).await;
            while reader.left() > 0 && reader.ready().await.is_ok() {
                at += reader
                    .give(|parts| Ok(parts.iter().map(|part| part.len()).sum()))
                    .unwrap();
            }
            cut += usize::from(at < LENGTH);
        }
        assert!(cut <= 3, "cut off {cut} times");
        sleep(Duration::from_millis(1200)).await;
        assert_eq!(connections[0].get(), 1, "the liar is asked again");
        assert_eq!(engine.status(&hash).unwrap().peers.connected, 4);
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        read(&mut reader, &film, 0, LENGTH).await.unwrap();
    });
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "needs 127.0.0.2: sudo ifconfig lo0 alias 127.0.0.2"
)]
fn a_liar_has_no_other_port_to_come_back_from() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let (hash, us) = at_tracker(&engine, &film).await;
        let manner = Manner {
            lies: true,
            ..Manner::default()
        };
        let mut ports = Vec::new();
        for _ in 0..4 {
            ports.push(seed_at(Ipv4Addr::new(127, 0, 0, 2), &film, manner).await.0);
        }
        let status = || engine.status(&hash).unwrap().peers;
        engine.add_peers(&hash, ports[..3].to_vec());
        while status().connected < 3 {
            sleep(Duration::from_millis(5)).await;
        }
        while status().known > 0 {
            let mut reader = open(&engine, &hash, 0..PIECE).await;
            while reader.left() > 0 {
                // Nobody compares what comes unchecked.
                match timeout(Duration::from_millis(100), reader.ready()).await {
                    Ok(Ok(())) => _ = reader.give(|parts| Ok(parts[0].len())).unwrap(),
                    _ => break,
                }
            }
        }
        assert_eq!(status().connected, 0);
        engine.add_peers(&hash, ports.clone());
        assert_eq!(status().known, 0);
        fronts::calls(us, ports[3], hash, false).await;
        for _ in 0..100 {
            sleep(Duration::from_millis(2)).await;
            assert_eq!(status().known, 0);
        }
    });
}

#[test]
fn peers_that_left_an_idle_player_are_back_at_once() {
    run(async {
        let film = film();
        let engine = engine(4 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let impatient = Manner {
            impatient: Some(Duration::from_millis(100)),
            ..Manner::default()
        };
        for _ in 0..2 {
            engine.add_peers(&hash, [seed(&film, impatient).await.0]);
        }
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        read(&mut reader, &film, 0, PIECE).await.unwrap();
        // They were connected to again and left again, and are given a rest.
        sleep(Duration::from_secs(3)).await;
        assert_eq!(engine.status(&hash).unwrap().peers.connected, 0);
        let rest = read(&mut reader, &film, PIECE, LENGTH);
        timeout(Duration::from_secs(4), rest)
            .await
            .unwrap()
            .unwrap();
    });
}

#[test]
fn a_near_peer_that_refuses_does_not_keep_others_from_the_last_blocks() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let good = Manner {
            far: Duration::from_millis(120),
            ..Manner::default()
        };
        let refuses = Manner {
            rejects_every: 1,
            far: Duration::from_millis(30),
            ..Manner::default()
        };
        swarm(&film, &engine, &hash, &[refuses, good, good]).await;
        let start = 40 * PIECE;
        let mut reader = open(&engine, &hash, start..LENGTH).await;
        let end = read(&mut reader, &film, start, LENGTH - start);
        timeout(Duration::from_secs(5), end).await.unwrap().unwrap();
    });
}

#[test]
fn a_peer_that_paused_is_asked_again_for_what_only_it_has() {
    run(async {
        let film = film();
        let engine = engine(64 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let without = Manner {
            lacks: Some(20),
            ..Manner::default()
        };
        let pauses = Manner {
            hiccup: Some((2, Duration::from_secs(3))),
            ..Manner::default()
        };
        swarm(&film, &engine, &hash, &[without, pauses]).await;
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        let all = read(&mut reader, &film, 0, LENGTH);
        timeout(Duration::from_secs(8), all).await.unwrap().unwrap();
    });
}

#[test]
fn new_addresses_are_tried_after_many_dead_ones() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let dead = (1..=500).map(|port| SocketAddr::from(([127, 9, 9, 9], port)));
        engine.add_peers(&hash, dead);
        engine.add_peers(&hash, [seed(&film, Manner::default()).await.0]);
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        let some = read(&mut reader, &film, 0, PIECE);
        timeout(Duration::from_secs(10), some)
            .await
            .unwrap()
            .unwrap();
    });
}

#[test]
fn a_torrent_is_removed_while_it_is_read() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let (peer, _) = seed(&film, Manner::default()).await;
        for round in 0..40 {
            let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
            engine.add_peers(&hash, [peer]);
            let readers: Vec<_> = (0..4)
                .map(|at| {
                    let (film, engine) = (Rc::clone(&film), engine.clone());
                    spawn_local(async move {
                        let start = at * 9 * PIECE + round;
                        let range = start as u64..LENGTH as u64;
                        match engine.open(&hash, 0, range).await {
                            Ok(mut reader) => {
                                while reader.left() > 0 {
                                    let at = LENGTH - reader.left() as usize;
                                    if read(&mut reader, &film, at, 70_000).await.is_err() {
                                        break;
                                    }
                                    tokio::task::yield_now().await;
                                }
                            }
                            Err(error) => assert_eq!(error, OpenError::NotFound),
                        }
                    })
                })
                .collect();
            sleep(Duration::from_millis(round as u64 / 2)).await;
            assert!(engine.remove(&hash));
            for reader in readers {
                reader.await.unwrap();
            }
            assert!(engine.status(&hash).is_none());
        }
    });
}

#[test]
fn a_magnet_link_plays_over_the_connections_that_gave_its_files() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let link = magnet(&film, false);
        let hash = engine.add(Source::Magnet(&link)).unwrap();
        let status = engine.status(&hash).unwrap();
        assert_eq!((status.name.as_str(), status.info), ("Film", None));
        assert_eq!(engine.info_bytes(&hash), None);
        let refused = engine.open(&hash, 0, 0..1).await.err();
        assert_eq!(refused, Some(OpenError::NotFound));
        // The dictionary comes last from the one that has it all.
        let mut peers = Vec::new();
        for manner in [
            Manner {
                lies_of_info: true,
                ..Manner::default()
            },
            Manner {
                keeps_info: true,
                ..Manner::default()
            },
            Manner {
                lacks: Some(3),
                far: Duration::from_millis(1),
                ..Manner::default()
            },
        ] {
            let (peer, connections) = seed(&film, manner).await;
            engine.add_peers(&hash, [peer]);
            sleep(Duration::from_millis(50)).await;
            peers.push(connections);
        }
        let info = engine.metadata(&hash).await.unwrap();
        assert_eq!((info.name.as_str(), info.length), ("film", LENGTH as u64));
        let file = torrent(&film, "");
        let bytes = Torrent::parse(&file).unwrap().info_bytes;
        assert_eq!(engine.info_bytes(&hash).unwrap()[..], *bytes);
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        read(&mut reader, &film, 0, LENGTH).await.unwrap();
        let status = engine.status(&hash).unwrap();
        // The pieces were told of before the files were known, and one peer lied.
        assert_eq!((status.peers.connected, status.peers.seeds), (2, 1));
        assert_eq!(peers.iter().map(|peer| peer.get()).max(), Some(1));
    });
}

#[test]
fn a_wait_for_files_ends_with_the_torrent() {
    run(async {
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::Magnet(&magnet(&film(), false))).unwrap();
        let (info, ()) = tokio::join!(engine.metadata(&hash), async {
            sleep(Duration::from_millis(20)).await;
            assert!(engine.remove(&hash));
        });
        assert_eq!(info, None);
        // The files of a torrent whose pieces do not fit are known, but it is not open.
        let film = film();
        let small = self::engine(PIECE - 1);
        let hash = small.add(Source::Magnet(&magnet(&film, false))).unwrap();
        small.add_peers(&hash, [seed(&film, Manner::default()).await.0]);
        assert!(small.metadata(&hash).await.is_some());
        assert!(!small.status(&hash).unwrap().open);
        let refused = small.open(&hash, 0, 0..1).await.err();
        assert_eq!(refused, Some(OpenError::TooLarge));
    });
}

#[test]
fn peers_are_reached_whatever_they_speak() {
    run(async {
        let film = film();
        for (utp, method) in [
            (false, None),
            (false, Some(fronts::RC4)),
            (true, None),
            (true, Some(fronts::RC4)),
        ] {
            let engine = engine(8 * PIECE);
            let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
            let (mut peer, mut refused) = (seed(&film, Manner::default()).await.0, None);
            if let Some(method) = method {
                let (front, count) = fronts::encrypted(peer, hash, method).await;
                (peer, refused) = (front, Some(count));
            }
            if utp {
                peer = fronts::utp(peer).await;
            }
            // The second time the way is known.
            for _ in 0..2 {
                engine.add_peers(&hash, [peer]);
                let mut reader = open(&engine, &hash, 0..LENGTH).await;
                read(&mut reader, &film, 0, LENGTH).await.unwrap();
                assert_eq!(engine.status(&hash).unwrap().peers.connected, 1);
                engine.close(&hash);
                assert_eq!(refused.as_ref().map_or(0, |count| count.get()), 0);
            }
        }
    });
}

#[test]
fn encryption_moves_to_its_thread_and_back_while_a_film_is_read() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let peer = seed(&film, Manner::default()).await.0;
        let peer = fronts::encrypted(peer, hash, fronts::RC4).await.0;
        engine.add_peers(&hash, [peer]);
        for encryption_thread in [true, false, true] {
            engine.configure(Limits {
                cache: 8 * PIECE,
                encryption_thread,
                ..Limits::default()
            });
            let mut reader = open(&engine, &hash, 0..LENGTH).await;
            read(&mut reader, &film, 0, LENGTH).await.unwrap();
            assert_eq!(engine.status(&hash).unwrap().peers.connected, 1);
        }
    });
}

/// Clients that take the second of two connections for the good one leave us with none if we do
/// the reverse.
#[test]
fn a_peer_is_not_greeted_over_two_ways_at_once() {
    run(async {
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film(), ""))).unwrap();
        let (listener, socket) = fronts::port(Ipv4Addr::LOCALHOST).await;
        let listener = listener.listen(16).unwrap();
        let address = listener.local_addr().unwrap();
        let endpoint = Endpoint::new(socket, 1 << 20).unwrap();
        let mut incoming = endpoint.listen();
        engine.add_peers(&hash, [address]);
        let (tcp, utp) = tokio::join!(listener.accept(), incoming.recv());
        let (mut tcp, utp) = (tcp.unwrap().0, utp.unwrap());
        let mut hello = [0; Handshake::LEN];
        tokio::select! {
            ready = tcp.readable() => ready.unwrap(),
            ready = utp.readable() => ready.unwrap(),
        }
        sleep(Duration::from_millis(200)).await;
        let first = tcp.try_read(&mut hello).is_ok();
        let second = utp.try_read_vectored(&mut [IoSliceMut::new(&mut hello)]);
        assert_ne!(first, second.is_ok());
        // Nothing of use comes from the first, so the other gets its turn.
        if first {
            tcp.write_all(&[0; Handshake::LEN]).await.unwrap();
            utp.readable().await.unwrap();
        } else {
            utp.try_write_vectored(&[IoSlice::new(&[0; Handshake::LEN])])
                .unwrap();
            tcp.read_exact(&mut hello).await.unwrap();
        }
    });
}

#[test]
fn peers_tell_of_others() {
    run(async {
        let film = film();
        for private in [false, true] {
            let engine = engine(8 * PIECE);
            let file = torrent_of(&film, "", private);
            let hash = engine.add(Source::File(&file)).unwrap();
            let (other, connections) = seed(&film, Manner::default()).await;
            let manner = Manner {
                knows: Some(other),
                private,
                ..Manner::default()
            };
            swarm(&film, &engine, &hash, &[manner]).await;
            if private {
                sleep(Duration::from_millis(300)).await;
                assert_eq!(connections.get(), 0);
            }
            while !private && connections.get() == 0 {
                sleep(Duration::from_millis(5)).await;
            }
        }
    });
}

#[test]
fn a_peer_about_to_call_us_is_called() {
    run(async {
        let film = film();
        for private in [false, true] {
            let engine = engine(8 * PIECE);
            let file = torrent_of(&film, "", private);
            let hash = engine.add(Source::File(&file)).unwrap();
            let (other, connections) = seed(&film, Manner::default()).await;
            let manner = Manner {
                announces: Some(fronts::utp(other).await),
                private,
                ..Manner::default()
            };
            swarm(&film, &engine, &hash, &[manner]).await;
            if private {
                sleep(Duration::from_millis(300)).await;
                assert_eq!(connections.get(), 0);
            }
            while !private && connections.get() == 0 {
                sleep(Duration::from_millis(5)).await;
            }
        }
    });
}

/// Behind its router it could not be reached before.
#[test]
fn a_peer_about_to_call_us_is_offered_encryption() {
    run(async {
        let film = film();
        for secret in [false, true] {
            let engine = engine(8 * PIECE);
            let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
            let mut friend = Leech::meet(&engine, hash, None, 1 << 20).await;
            let (taken, socket) = fronts::port(Ipv4Addr::LOCALHOST).await;
            let address = socket.local_addr().unwrap();
            engine.add_peers(&hash, [address]);
            while engine.status(&hash).unwrap().peers.connecting > 0 {
                sleep(Duration::from_millis(10)).await;
            }
            // Its silence was heard: from here on it answers.
            while socket.try_recv_from(&mut [0; 1500]).is_ok() {}

            let (mut peer, connections) = seed(&film, Manner::default()).await;
            let mut refused = None;
            if secret {
                let (front, count) = fronts::encrypted(peer, hash, fronts::RC4).await;
                (peer, refused) = (front, Some(count));
            }
            fronts::utp_at((taken, socket), peer);
            let port = address.port().to_be_bytes();
            let payload = &[&[1, 0, 127, 0, 0, 1][..], &port].concat();
            let id = UT_HOLEPUNCH;
            friend.say(&[Message::Extended { id, payload }]);
            while connections.get() == 0 {
                sleep(Duration::from_millis(5)).await;
            }
            assert!(refused.is_none_or(|count| count.get() == 0));
        }
    });
}

/// Peers may name others once a minute, and every address costs a look at all that are known.
#[test]
fn a_peer_that_names_others_all_the_time_is_not_heard() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let mut peer = Leech::meet(&engine, hash, None, 1 << 20).await;
        for (id, before, after) in [
            (UT_PEX, &b"d5:added6:"[..], &b"e"[..]),
            (UT_HOLEPUNCH, &[1, 0], &[]),
        ] {
            for at in 1..=9 {
                let payload = &[before, &[127, 0, id, at, 0, 9], after].concat();
                peer.say(&[Message::Extended { id, payload }]);
            }
        }
        let known = || engine.status(&hash).unwrap().peers.known;
        while known() < 3 {
            sleep(Duration::from_millis(5)).await;
        }
        sleep(Duration::from_millis(100)).await;
        assert_eq!(known(), 3);
    });
}

/// People are shown it, in terminals too.
#[test]
fn what_a_peer_calls_itself_is_cut_and_cleaned() {
    run(async {
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film(), ""))).unwrap();
        let mut peer = Leech::meet(&engine, hash, None, 1 << 20).await;
        let name = ["\x1b[2J\n\u{9b}", &"я".repeat(100)].concat();
        let ours = extension::Handshake {
            client: Some(name.as_bytes()),
            ..Default::default()
        };
        let mut payload = Vec::new();
        ours.encode(&mut payload);
        let (id, payload) = (0, &payload);
        peer.say(&[Message::Extended { id, payload }]);
        let shown = format!("[2J{}", "я".repeat(61));
        while !engine.peers().iter().any(|peer| peer.client == shown) {
            sleep(Duration::from_millis(5)).await;
        }
    });
}

/// Adds the film with a tracker of its own. Gives where that is told the engine takes connections.
async fn at_tracker(engine: &Engine, film: &[u8]) -> (InfoHash, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tracker = format!("http://{}/a", listener.local_addr().unwrap());
    let hash = engine.add(Source::File(&torrent(film, &tracker))).unwrap();
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        stream.read_buf(&mut request).await.unwrap();
    }
    let request = String::from_utf8(request).unwrap();
    let port = request.split("&port=").nth(1).unwrap();
    let port: u16 = port.split('&').next().unwrap().parse().unwrap();
    (hash, SocketAddr::from(([127, 0, 0, 1], port)))
}

#[test]
fn peers_connect_to_the_port_trackers_are_told() {
    run(async {
        let film = film();
        for encrypted in [false, true] {
            let engine = engine(8 * PIECE);
            let (hash, us) = at_tracker(&engine, &film).await;
            let (peer, _) = seed(&film, Manner::default()).await;
            // What it sends for a torrent we have not must not count.
            fronts::calls(us, peer, [1; 20], encrypted).await;
            fronts::calls(us, peer, hash, encrypted).await;
            let mut reader = open(&engine, &hash, 0..LENGTH).await;
            read(&mut reader, &film, 0, LENGTH).await.unwrap();
            assert_eq!(engine.status(&hash).unwrap().peers.connected, 1);
            // All it says of itself is an id of control characters.
            assert_eq!(engine.peers()[0].client, "");
            // Those that come for something get it.
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let (mut leech, ()) = tokio::join!(
                async { Leech::greet(accept(&listener).await) },
                fronts::calls(us, address, hash, encrypted)
            );
            assert!(matches!(leech.told(&film).await, Told::Pieces(_)));
            leech.say(&[Message::Interested]);
            assert_eq!(leech.told(&film).await, Told::Unchoke);
            let block = leech.ask(39, 16000, 16384);
            assert_eq!(leech.told(&film).await, Told::Block(block));
            let dials = engine.network().dials;
            let all = 2 * u64::from(encrypted);
            assert_eq!((dials.incoming, dials.encrypted), (2, all));
            engine.close(&hash);
        }
    });
}

/// A connection of a peer to us over TCP. `None` if it is not answered.
async fn call(us: SocketAddr, hash: InfoHash, id: u8) -> Option<TcpStream> {
    let mut stream = TcpStream::connect(us).await.ok()?;
    let hello = Handshake::new(hash, [id; 20]).encode();
    stream.write_all(&hello).await.ok()?;
    let mut answer = [0; Handshake::LEN];
    stream.read_exact(&mut answer).await.ok()?;
    Some(stream)
}

#[test]
fn peers_connect_over_tcp_to_a_port_set_by_hand() {
    run(async {
        let film = film();
        // The system gives none of these to those who ask for any.
        let mut ports = 20_000 + (std::process::id() % 10_000) as u16..32_000;
        let mut free = async || {
            let (tcp, _udp) = fronts::port_of(Ipv4Addr::UNSPECIFIED, &mut ports).await;
            tcp.local_addr().unwrap().port()
        };
        let limits = |port, utp| Limits {
            cache: 64 * PIECE,
            port,
            utp,
            ..Limits::default()
        };
        for utp in [true, false] {
            let engine = engine(64 * PIECE);
            engine.configure(limits(free().await, utp));
            let (hash, us) = at_tracker(&engine, &film).await;
            assert!(call(us, [1; 20], 1).await.is_none(), "another torrent");
            let seed = call(us, hash, 1).await.unwrap();
            let theirs = Rc::clone(&film);
            let seed = spawn_local(async move { serve(seed, &theirs, Manner::default()).await });
            let mut reader = open(&engine, &hash, 0..LENGTH).await;
            read(&mut reader, &film, 0, LENGTH).await.unwrap();
            assert!(call(us, hash, 1).await.is_none(), "it is here already");

            let mut leech = Leech::greet(call(us, hash, 2).await.unwrap());
            assert!(matches!(leech.told(&film).await, Told::Pieces(_)));
            leech.say(&[Message::Interested]);
            assert_eq!(leech.told(&film).await, Told::Unchoke);
            let block = leech.ask(39, 16000, 16384);
            assert_eq!(leech.told(&film).await, Told::Block(block));

            // Those that say nothing keep nobody out.
            let mut silent = Vec::new();
            for _ in 0..40 {
                silent.push(TcpStream::connect(us).await.unwrap());
            }
            let start = Instant::now();
            assert!(call(us, hash, 4).await.is_some());
            assert!(start.elapsed() < Duration::from_secs(1));

            // Nobody can be called at the port it came from.
            seed.abort();
            let peers = || engine.status(&hash).unwrap().peers;
            while peers().known > 1 {
                sleep(Duration::from_millis(5)).await;
            }
            // Those that came over TCP stay when the port changes.
            let other = free().await;
            engine.configure(limits(other, utp));
            assert!(TcpStream::connect(us).await.is_err());
            let us = SocketAddr::from((us.ip(), other));
            let _third = call(us, hash, 3).await.unwrap();
            while peers().connected < 2 {
                sleep(Duration::from_millis(5)).await;
            }
            engine.close(&hash);
            assert!(TcpStream::connect(us).await.is_err());
        }
    });
}

#[test]
fn a_port_that_is_taken_gives_way_to_another() {
    run(async {
        let film = film();
        for over_tcp in [false, true] {
            let (tcp, udp) = fronts::port(Ipv4Addr::UNSPECIFIED).await;
            let port = tcp.local_addr().unwrap().port();
            let _taken = match over_tcp {
                true => (Some(tcp.listen(1).unwrap()), None),
                false => (None, Some(udp)),
            };
            let engine = engine(8 * PIECE);
            assert!(engine.try_port(port).is_err());
            engine.configure(Limits {
                port,
                ..Limits::default()
            });
            let (hash, us) = at_tracker(&engine, &film).await;
            assert_ne!(us.port(), port);
            assert!(TcpStream::connect(us).await.is_err());
            let (peer, _) = seed(&film, Manner::default()).await;
            fronts::calls(us, peer, hash, false).await;
            while engine.status(&hash).unwrap().peers.connected == 0 {
                sleep(Duration::from_millis(5)).await;
            }
        }
    });
}

#[test]
fn a_peer_waits_for_those_that_say_nothing() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let (hash, us) = at_tracker(&engine, &film).await;
        let (peer, _) = seed(&film, Manner::default()).await;
        let silent = Endpoint::new(UdpSocket::bind("127.0.0.1:0").await.unwrap(), 1 << 20).unwrap();
        let mut streams = Vec::new();
        for _ in 0..16 {
            streams.push(silent.connect(us).await.unwrap());
        }
        fronts::calls(us, peer, hash, false).await;
        while engine.status(&hash).unwrap().peers.connected == 0 {
            sleep(Duration::from_millis(20)).await;
        }
    });
}

/// Two sockets that datagrams between `one` and `other` go through, as behind two routers: at the
/// first `one` sees the other, at the second `other` sees the first.
async fn relay(one: SocketAddr, other: SocketAddr, delay: Duration) -> [SocketAddr; 2] {
    let (near_taken, near) = fronts::port(Ipv4Addr::LOCALHOST).await;
    let (far_taken, far) = fronts::port(Ipv4Addr::LOCALHOST).await;
    let (near, far) = (Rc::new(near), Rc::new(far));
    let addresses = [&near, &far].map(|socket| socket.local_addr().unwrap());
    for (from, to, at, taken) in [
        (Rc::clone(&near), Rc::clone(&far), other, near_taken),
        (far, near, one, far_taken),
    ] {
        spawn_local(async move {
            let _taken = taken;
            let mut buffer = vec![0; 65536];
            loop {
                let (length, _) = from.recv_from(&mut buffer).await.unwrap();
                let (packet, to) = (buffer[..length].to_vec(), Rc::clone(&to));
                spawn_local(async move {
                    sleep(delay).await;
                    let _ = to.send_to(&packet, at).await;
                });
            }
        });
    }
    addresses
}

/// Peers told of each other by a third call at the same time, and one of the calls has to stay.
#[test]
fn calls_that_cross_leave_one_connection() {
    run(async {
        let film = film();
        let mut pairs = Vec::new();
        for (delay, lag) in [(10, 0), (30, 0), (30, 10), (30, 40), (30, 70), (30, 100)] {
            let film = Rc::clone(&film);
            pairs.push(spawn_local(async move {
                let engines = [engine(8 * PIECE), engine(8 * PIECE)];
                let (hash, one) = at_tracker(&engines[0], &film).await;
                let (_, other) = at_tracker(&engines[1], &film).await;
                let delay = Duration::from_millis(delay);
                let [near, far] = relay(one, other, delay).await;
                engines[0].add_peers(&hash, [near]);
                sleep(Duration::from_millis(lag)).await;
                engines[1].add_peers(&hash, [far]);
                let peers = |engine: &Engine| engine.status(&hash).unwrap().peers.connected;
                let mut connected = [0, 0];
                // Longer than a call takes, and less than until the next.
                for _ in 0..4 {
                    sleep(Duration::from_secs(1)).await;
                    connected = engines.each_ref().map(peers);
                    if connected == [1, 1] {
                        break;
                    }
                }
                (delay, lag, connected)
            }));
        }
        for pair in pairs {
            let (delay, lag, peers) = pair.await.unwrap();
            assert_eq!(peers, [1, 1], "{delay:?} each way, {lag} ms between");
        }
    });
}

#[test]
fn trackers_that_hang_do_not_keep_other_torrents_waiting() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tracker = format!("&tr=http://{}/", listener.local_addr().unwrap());
        let trackers: String = (0..100).map(|at| format!("{tracker}{at}")).collect();
        let hash = engine
            .add(Source::Magnet(&(magnet(&film, false) + &trackers)))
            .unwrap();
        let mut hung = Vec::new();
        while let Ok(stream) = timeout(Duration::from_millis(300), listener.accept()).await {
            hung.push(stream.unwrap());
        }
        let other: Rc<[u8]> = film.iter().map(|byte| !byte).collect();
        assert_ne!(at_tracker(&engine, &other).await.0, hash);
    });
}

#[test]
fn a_tracker_that_fails_is_asked_again_soon_if_there_are_no_peers() {
    run(async {
        let film = film();
        let (peer, _) = seed(&film, Manner::default()).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tracker = format!("http://{}/a", listener.local_addr().unwrap());
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, &tracker))).unwrap();
        drop(listener.accept().await.unwrap());
        let (mut stream, _) = timeout(Duration::from_secs(8), listener.accept())
            .await
            .unwrap()
            .unwrap();
        while stream.read_u8().await.unwrap() != b'\n' {}
        let SocketAddr::V4(peer) = peer else {
            panic!("{peer}");
        };
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 17\r\n\r\nd5:peers6:";
        let body = [&peer.ip().octets()[..], &peer.port().to_be_bytes()].concat();
        let answer = [head.as_bytes(), &body, b"e"].concat();
        stream.write_all(&answer).await.unwrap();
        while engine.status(&hash).unwrap().peers.connected == 0 {
            sleep(Duration::from_millis(10)).await;
        }
    });
}

/// A tracker over UDP that knows one peer, and what it was told: the torrent and the event.
async fn udp_tracker(peer: SocketAddr) -> (String, Rc<RefCell<Vec<(InfoHash, u8)>>>) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let url = format!("udp://{}/announce", socket.local_addr().unwrap());
    let told = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&told);
    spawn_local(async move {
        let mut packet = [0; 200];
        let mut lost = false;
        loop {
            let (length, from) = socket.recv_from(&mut packet).await.unwrap();
            let mut answer = packet[8..16].to_vec();
            if length == 16 {
                // The first datagram is lost.
                if !std::mem::replace(&mut lost, true) {
                    continue;
                }
                answer.extend([5; 8]);
            } else {
                assert_eq!(packet[..8], [5; 8]);
                let hash = packet[16..36].try_into().unwrap();
                log.borrow_mut().push((hash, packet[83]));
                answer.extend([0, 0, 7, 8, 0, 0, 0, 0, 0, 0, 0, 1]);
                let SocketAddr::V4(peer) = peer else {
                    panic!("{peer}");
                };
                answer.extend(peer.ip().octets());
                answer.extend(peer.port().to_be_bytes());
            }
            socket.send_to(&answer, from).await.unwrap();
        }
    });
    (url, told)
}

#[test]
fn private_torrents_have_only_trackers_of_their_own() {
    run(async {
        let film = film();
        let (peer, _) = seed(&film, Manner::default()).await;
        let (url, told) = udp_tracker(peer).await;
        let private = Manner {
            private: true,
            ..Manner::default()
        };
        let engine = Engine::new(Config {
            limits: Limits {
                cache: 8 * PIECE,
                ..Limits::default()
            },
            allow_loopback: true,
            trackers: vec![url.clone()],
        });
        let closed = engine.add(Source::File(&torrent_of(&film, "", true)));
        let open = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        while engine.status(&open).unwrap().peers.connected == 0 {
            sleep(Duration::from_millis(10)).await;
        }
        engine.close(&open);
        while told.borrow().len() < 2 {
            sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(told.take(), [(open, 2), (open, 3)]);
        // Of a magnet link that is known only after its files are.
        assert!(engine.remove(&closed.unwrap()));
        let link = magnet(&film, true);
        let hash = engine.add(Source::Magnet(&link)).unwrap();
        while told.borrow().is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
        engine.add_peers(&hash, [seed(&film, private).await.0]);
        assert!(engine.metadata(&hash).await.unwrap().private);
        while told.borrow().len() < 2 {
            sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(told.take(), [(hash, 2), (hash, 3)]);
        // Its own tracker is told, and once.
        engine.remove(&hash);
        let file = torrent_of(&film, &url, true);
        assert_eq!(engine.add(Source::File(&file)), Ok(hash));
        while told.borrow().is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
        sleep(Duration::from_millis(200)).await;
        assert_eq!(told.take(), [(hash, 2)]);
    });
}

/// What a peer without the film is told.
#[derive(Debug, PartialEq, Eq)]
enum Told {
    Choke,
    Unchoke,
    Pieces(Vec<u8>),
    Nothing,
    Have(u32),
    Lost(u32),
    Reject(Block),
    /// A block, all of it right.
    Block(Block),
}

/// The connection of a peer without the film.
struct Leech {
    stream: TcpStream,
    input: Vec<u8>,
}

const LOST: u8 = 77;

impl Leech {
    /// Waits for the engine to connect, over a front if there is one.
    async fn meet(engine: &Engine, hash: InfoHash, method: Option<u8>, buffer: u32) -> Leech {
        let (socket, _taken) = fronts::port(Ipv4Addr::LOCALHOST).await;
        socket.set_recv_buffer_size(buffer).unwrap();
        let listener = socket.listen(1).unwrap();
        let mut address = listener.local_addr().unwrap();
        if let Some(method) = method {
            address = fronts::encrypted(address, hash, method).await.0;
        }
        engine.add_peers(&hash, [address]);
        Leech::greet(accept(&listener).await)
    }

    fn greet(stream: TcpStream) -> Leech {
        let input = Vec::new();
        let mut leech = Leech { stream, input };
        let ours = extension::Handshake {
            lt_donthave: Some(LOST),
            ..Default::default()
        };
        let mut payload = Vec::new();
        ours.encode(&mut payload);
        let (id, payload) = (0, &payload);
        leech.say(&[Message::HaveNone, Message::Extended { id, payload }]);
        leech
    }

    /// Few enough are said for the socket to take them.
    fn say(&mut self, messages: &[Message<'_>]) {
        let mut out = Vec::new();
        messages.iter().for_each(|message| message.encode(&mut out));
        assert_eq!(self.stream.try_write(&out).unwrap(), out.len());
    }

    fn ask(&mut self, index: u32, begin: u32, length: u32) -> Block {
        let block = Block {
            index,
            begin,
            length,
        };
        self.say(&[Message::Request(block)]);
        block
    }

    /// The next message that is not about what the engine wants.
    async fn told(&mut self, film: &[u8]) -> Told {
        loop {
            let (told, used) = match parse(&self.input).unwrap() {
                Frame::Message(message, used) => {
                    let told = match message {
                        Message::Choke => Some(Told::Choke),
                        Message::Unchoke => Some(Told::Unchoke),
                        Message::Bitfield(bits) => Some(Told::Pieces(bits.to_vec())),
                        Message::HaveNone => Some(Told::Nothing),
                        Message::Have(piece) => Some(Told::Have(piece)),
                        Message::Reject(block) => Some(Told::Reject(block)),
                        Message::Extended { id: LOST, payload } => {
                            Some(Told::Lost(extension::parse_donthave(payload).unwrap()))
                        }
                        _ => None,
                    };
                    (told, used)
                }
                Frame::Piece(block) if self.input.len() >= 13 + block.length as usize => {
                    let data = &self.input[13..][..block.length as usize];
                    let start = block.index as usize * PIECE + block.begin as usize;
                    assert!(film[start..].starts_with(data), "wrong bytes in {block:?}");
                    (Some(Told::Block(block)), 13 + data.len())
                }
                Frame::More(_) | Frame::Piece(_) => {
                    assert!(self.stream.read_buf(&mut self.input).await.unwrap() > 0);
                    continue;
                }
            };
            self.input.drain(..used);
            if let Some(told) = told {
                return told;
            }
        }
    }
}

#[test]
fn peers_are_given_what_is_checked() {
    run(async {
        let film = film();
        for method in [None, Some(fronts::RC4)] {
            let engine = engine(8 * PIECE);
            let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
            let mut early = Leech::meet(&engine, hash, method, 1 << 20).await;
            assert_eq!(early.told(&film).await, Told::Nothing);
            // Before it wants anything it is not let in.
            let block = early.ask(0, 0, 16384);
            assert_eq!(early.told(&film).await, Told::Reject(block));
            engine.add_peers(&hash, [seed(&film, Manner::default()).await.0]);
            let mut reader = open(&engine, &hash, 0..2 * PIECE).await;
            read(&mut reader, &film, 0, 2 * PIECE).await.unwrap();
            early.say(&[Message::Interested]);
            let mut told = Vec::new();
            while told.len() < 3 {
                told.push(early.told(&film).await);
            }
            for expected in [Told::Have(0), Told::Have(1), Told::Unchoke] {
                assert!(told.contains(&expected), "{expected:?}: {told:?}");
            }
            // A piece whole, a block across two of ours, one too long, and one of a piece that is
            // not here.
            for begin in 0..4 {
                let block = early.ask(1, begin * 16384, 16384);
                assert_eq!(early.told(&film).await, Told::Block(block));
            }
            let block = early.ask(0, 16000, 1000);
            assert_eq!(early.told(&film).await, Told::Block(block));
            let block = early.ask(0, 0, 16385);
            assert_eq!(early.told(&film).await, Told::Reject(block));
            let block = early.ask(20, 0, 16384);
            assert_eq!(early.told(&film).await, Told::Reject(block));
            let status = engine.status(&hash).unwrap();
            assert_eq!(status.uploaded, PIECE as u64 + 1000);
            let mut late = Leech::meet(&engine, hash, method, 1 << 20).await;
            assert_eq!(
                late.told(&film).await,
                Told::Pieces(vec![0xc0, 0, 0, 0, 0, 0])
            );
        }
    });
}

/// A peer stops to read in the middle of a block, and the piece leaves the cache.
#[test]
fn a_block_begun_is_sent_to_the_end() {
    run(async {
        let film = film();
        for method in [None, Some(fronts::RC4)] {
            let engine = engine(32 * PIECE);
            let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
            engine.add_peers(&hash, [seed(&film, Manner::default()).await.0]);
            let mut reader = open(&engine, &hash, 0..32 * PIECE).await;
            read(&mut reader, &film, 0, 32 * PIECE).await.unwrap();
            let mut leech = Leech::meet(&engine, hash, method, 4096).await;
            leech.say(&[Message::Interested]);
            while leech.told(&film).await != Told::Unchoke {}
            let blocks: Vec<Block> = (0..128)
                .map(|at| leech.ask(at / 4, at % 4 * 16384, 16384))
                .collect();
            let uploaded = || engine.status(&hash).unwrap().uploaded;
            loop {
                let before = uploaded();
                sleep(Duration::from_millis(200)).await;
                if uploaded() == before && before > 0 {
                    break;
                }
            }
            // How much the sockets take is up to the system: here only some has to be left.
            assert!(uploaded() < 128 * 16384, "{method:?}: all was taken");
            let rest = Manner {
                far: Duration::from_millis(5),
                ..Manner::default()
            };
            let other: Rc<[u8]> = film.iter().map(|byte| !byte).collect();
            let second = engine.add(Source::File(&torrent(&other, ""))).unwrap();
            engine.add_peers(&second, [seed(&other, rest).await.0]);
            drop(reader);
            let mut reader = open(&engine, &second, 0..32 * PIECE).await;
            read(&mut reader, &other, 0, 32 * PIECE).await.unwrap();
            assert!(engine.cache(&hash).unwrap().pieces.is_empty());
            let (mut given, mut refused, mut lost) = (Vec::new(), Vec::new(), 0);
            while given.len() + refused.len() < blocks.len() {
                match leech.told(&film).await {
                    Told::Block(block) => given.push(block),
                    Told::Reject(block) => refused.push(block),
                    Told::Lost(_) => lost += 1,
                    other => panic!("{other:?}"),
                }
            }
            assert_eq!([given, refused].concat(), blocks);
            assert_eq!(lost, 32);
        }
    });
}

#[test]
fn peers_wait_while_a_reader_does() {
    run(async {
        let film = film();
        let engine = engine(32 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let manner = Manner {
            lacks: Some(2),
            ..Manner::default()
        };
        engine.add_peers(&hash, [seed(&film, manner).await.0]);
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        read(&mut reader, &film, 0, 2 * PIECE).await.unwrap();
        let mut leech = Leech::meet(&engine, hash, None, 1 << 20).await;
        leech.say(&[Message::Interested]);
        while leech.told(&film).await != Told::Unchoke {}
        while !engine.details(&hash).unwrap().paused {
            sleep(Duration::from_millis(5)).await;
        }
        let block = leech.ask(3, 0, 16384);
        let given = async { while leech.told(&film).await != Told::Block(block) {} };
        let mut given = pin!(given);
        let early = timeout(Duration::from_millis(500), &mut given).await;
        assert!(early.is_err(), "a block was given while the reader waits");
        drop(reader);
        // A reader of another torrent waits, and that is no reason.
        let other: Rc<[u8]> = film.iter().map(|byte| !byte).collect();
        let second = engine.add(Source::File(&torrent(&other, ""))).unwrap();
        let _waiting = open(&engine, &second, 0..PIECE).await;
        given.await;
    });
}

#[test]
fn a_limit_holds_for_all_peers_together() {
    run(async {
        let film = film();
        for limit in [0, 160 << 10] {
            let engine = Engine::new(Config {
                limits: Limits {
                    cache: 8 * PIECE,
                    upload: Some(limit),
                    ..Limits::default()
                },
                allow_loopback: true,
                trackers: Vec::new(),
            });
            let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
            engine.add_peers(&hash, [seed(&film, Manner::default()).await.0]);
            let mut reader = open(&engine, &hash, 0..PIECE).await;
            read(&mut reader, &film, 0, PIECE).await.unwrap();
            let mut one = Leech::meet(&engine, hash, None, 1 << 20).await;
            let mut two = Leech::meet(&engine, hash, None, 1 << 20).await;
            for leech in [&mut one, &mut two] {
                leech.say(&[Message::Interested]);
                for at in 0..64 {
                    leech.ask(0, at % 4 * 16384, 16384);
                }
            }
            if limit == 0 {
                assert_eq!(one.told(&film).await, Told::Nothing);
                assert!(matches!(one.told(&film).await, Told::Reject(_)));
                assert_eq!(engine.status(&hash).unwrap().uploaded, 0);
                continue;
            }
            let count = async |leech: &mut Leech| {
                let mut count = 0;
                let blocks = async {
                    loop {
                        count += u64::from(matches!(leech.told(&film).await, Told::Block(_)));
                    }
                };
                assert!(timeout(Duration::from_secs(2), blocks).await.is_err());
                count
            };
            let (one, two) = tokio::join!(count(&mut one), count(&mut two));
            assert!(one.abs_diff(two) <= 1, "{one} and {two} blocks");
            // Twenty in two seconds; a slow machine may do less.
            assert!((10..=21).contains(&(one + two)), "{} blocks", one + two);
            let rate = engine.status(&hash).unwrap().upload_rate;
            assert!((40 << 10..200 << 10).contains(&rate), "{rate} bytes/s");
        }
    });
}

#[test]
fn the_cache_changes_its_size_under_a_reader() {
    run(async {
        let film = film();
        let engine = engine(32 * PIECE);
        let file = torrent(&film, "");
        let hash = engine.add(Source::File(&file)).unwrap();
        for _ in 0..3 {
            engine.add_peers(&hash, [seed(&film, Manner::default()).await.0]);
        }
        let limits = |cache| Limits {
            cache,
            ..Limits::default()
        };
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        for (at, pieces) in [3, 24, 2, 5, 1, 32].into_iter().enumerate() {
            // Some blocks are on their way.
            let place = LENGTH - reader.left() as usize;
            read(&mut reader, &film, place, 40_000).await.unwrap();
            engine.configure(limits(pieces * PIECE));
            let cache = engine.cache(&hash).unwrap();
            assert_eq!(cache.capacity, (pieces * PIECE) as u64, "change {at}");
            assert!(cache.filled <= cache.capacity, "{cache:?}");
        }
        let at = LENGTH - reader.left() as usize;
        read(&mut reader, &film, at, LENGTH / 2).await.unwrap();

        // The first may have nothing left to read.
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        engine.configure(limits(PIECE / 2));
        let error = reader.ready().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        assert!(!engine.status(&hash).unwrap().open);
        let again = engine.open(&hash, 0, 0..1).await.map(|_| ());
        assert_eq!(again, Err(OpenError::TooLarge));
        assert!(engine.add(Source::File(&file)).is_err());
        engine.configure(limits(8 * PIECE));
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        read(&mut reader, &film, 0, LENGTH).await.unwrap();
    });
}

#[test]
fn peers_are_asked_for_no_more_than_the_limit() {
    run(async {
        let film = film();
        let engine = engine(16 * PIECE);
        let slow = |download| Limits {
            cache: 16 * PIECE,
            download,
            ..Limits::default()
        };
        engine.configure(slow(Some(160 << 10)));
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        for _ in 0..3 {
            engine.add_peers(&hash, [seed(&film, Manner::default()).await.0]);
        }
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        let start = Instant::now();
        // What the reader needs comes first, though the whole cache is to be filled.
        read(&mut reader, &film, 0, 4 * PIECE).await.unwrap();
        let time = start.elapsed();
        assert!(time > Duration::from_millis(1300), "{time:?}");
        let got = engine.status(&hash).unwrap().downloaded;
        assert!(got <= 5 * PIECE as u64, "{got} bytes, most not needed yet");
        engine.configure(slow(None));
        let at = LENGTH - reader.left() as usize;
        let rest = read(&mut reader, &film, at, LENGTH);
        timeout(Duration::from_secs(4), rest)
            .await
            .unwrap()
            .unwrap();
    });
}

#[test]
fn peers_over_the_limit_are_left() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        for _ in 0..3 {
            engine.add_peers(&hash, [seed(&film, Manner::default()).await.0]);
        }
        let (socket, _taken) = fronts::port(Ipv4Addr::LOCALHOST).await;
        let listener = socket.listen(16).unwrap();
        engine.add_peers(&hash, [listener.local_addr().unwrap()]);
        let mut choking = accept(&listener).await;
        let connected = || engine.status(&hash).unwrap().peers.connected;
        while connected() < 4 {
            sleep(Duration::from_millis(10)).await;
        }
        engine.configure(Limits {
            cache: 8 * PIECE,
            connections: 2,
            ..Limits::default()
        });
        assert_eq!(connected(), 2);
        // The least useful goes first, and its connection does not stay open.
        let _ = choking.read_to_end(&mut Vec::new()).await;
        sleep(Duration::from_millis(300)).await;
        assert_eq!(connected(), 2);
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        read(&mut reader, &film, 0, LENGTH).await.unwrap();
    });
}

#[test]
fn nothing_is_said_in_the_open_when_all_is_to_be_encrypted() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let connected = || engine.status(&hash).unwrap().peers.connected;
        let plain = seed(&film, Manner::default()).await.0;
        engine.add_peers(&hash, [plain]);
        while connected() == 0 {
            sleep(Duration::from_millis(10)).await;
        }
        engine.configure(Limits {
            cache: 8 * PIECE,
            encryption: Mode::Always,
            ..Limits::default()
        });
        assert_eq!(connected(), 0);

        let peer = seed(&film, Manner::default()).await.0;
        let (half, _) = fronts::encrypted(peer, hash, fronts::PLAIN).await;
        engine.add_peers(&hash, [half]);
        sleep(Duration::from_millis(300)).await;
        assert_eq!(connected(), 0, "one takes only the handshake encrypted");

        let (whole, refused) = fronts::encrypted(peer, hash, fronts::RC4).await;
        engine.add_peers(&hash, [whole, fronts::utp(whole).await]);
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        read(&mut reader, &film, 0, LENGTH).await.unwrap();
        assert_eq!(refused.get(), 0, "an open handshake was tried");
    });
}

#[test]
fn nothing_is_encrypted_when_that_is_turned_off() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let (hash, us) = at_tracker(&engine, &film).await;
        let connected = || engine.status(&hash).unwrap().peers.connected;
        let peer = seed(&film, Manner::default()).await.0;
        let (secret, refused) = fronts::encrypted(peer, hash, fronts::RC4).await;
        engine.add_peers(&hash, [secret]);
        while connected() == 0 {
            sleep(Duration::from_millis(10)).await;
        }
        engine.configure(Limits {
            cache: 8 * PIECE,
            encryption: Mode::Never,
            ..Limits::default()
        });
        assert_eq!(connected(), 0);

        fronts::calls(us, peer, hash, true).await;
        let (secret, tried) = fronts::encrypted(peer, hash, fronts::RC4).await;
        engine.add_peers(&hash, [secret]);
        while tried.get() == 0 {
            sleep(Duration::from_millis(10)).await;
        }
        sleep(Duration::from_millis(300)).await;
        assert_eq!((connected(), refused.get()), (0, 0));

        engine.add_peers(&hash, [peer]);
        let mut reader = open(&engine, &hash, 0..LENGTH).await;
        read(&mut reader, &film, 0, LENGTH).await.unwrap();
    });
}

/// Every request is refused while the peer is choked, whether it reads that or not.
#[test]
fn a_peer_that_does_not_read_is_left() {
    run(async {
        let film = film();
        let engine = engine(8 * PIECE);
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        let (socket, _taken) = fronts::port(Ipv4Addr::LOCALHOST).await;
        socket.set_recv_buffer_size(4096).unwrap();
        let listener = socket.listen(1).unwrap();
        engine.add_peers(&hash, [listener.local_addr().unwrap()]);
        let mut stream = accept(&listener).await;
        let block = Block {
            index: 0,
            begin: 0,
            length: 16384,
        };
        let mut out = Vec::new();
        for _ in 0..1000 {
            Message::Request(block).encode(&mut out);
        }
        for _ in 0..1000 {
            if stream.write_all(&out).await.is_err() {
                return;
            }
        }
        panic!("17 MB of requests were taken, and as much waits to be sent");
    });
}

#[test]
fn a_wait_for_files_keeps_the_torrent_open() {
    run(async {
        let engine = engine(8 * PIECE);
        engine.configure(Limits {
            cache: 8 * PIECE,
            idle: Duration::from_secs(5),
            ..Limits::default()
        });
        let hash = engine.add(Source::Magnet(&magnet(&film(), false))).unwrap();
        let wait = timeout(Duration::from_secs(7), engine.metadata(&hash));
        assert!(wait.await.is_err());
        assert!(engine.list()[0].open);
    });
}

#[test]
fn peers_met_before_giving_was_turned_on_get_their_share() {
    run(async {
        let film = film();
        let limits = |upload| Limits {
            cache: 8 * PIECE,
            upload,
            ..Limits::default()
        };
        let engine = engine(8 * PIECE);
        engine.configure(limits(Some(0)));
        let hash = engine.add(Source::File(&torrent(&film, ""))).unwrap();
        engine.add_peers(&hash, [seed(&film, Manner::default()).await.0]);
        let mut leech = Leech::meet(&engine, hash, None, 1 << 20).await;
        leech.say(&[Message::Interested]);
        let mut reader = open(&engine, &hash, 0..PIECE).await;
        read(&mut reader, &film, 0, PIECE).await.unwrap();
        assert_eq!(leech.told(&film).await, Told::Nothing);
        engine.configure(limits(None));
        assert_eq!(leech.told(&film).await, Told::Have(0));
        assert_eq!(leech.told(&film).await, Told::Unchoke);
        engine.configure(limits(Some(0)));
        let told = [leech.told(&film).await, leech.told(&film).await];
        assert!(told.contains(&Told::Choke) && told.contains(&Told::Lost(0)));
    });
}

#[test]
fn trackers_learn_that_peers_can_connect_now() {
    run(async {
        let limits = |utp| Limits {
            cache: 8 * PIECE,
            utp,
            ..Limits::default()
        };
        let (url, told) = udp_tracker("127.0.0.1:9".parse().unwrap()).await;
        let engine = engine(8 * PIECE);
        engine.configure(limits(false));
        engine.add(Source::File(&torrent(&film(), &url))).unwrap();
        while told.borrow().is_empty() {
            sleep(Duration::from_millis(50)).await;
        }
        engine.configure(limits(true));
        while told.borrow().len() < 2 {
            sleep(Duration::from_millis(50)).await;
        }
    });
}

#[test]
fn it_is_told_why_nothing_comes() {
    run(async {
        let refusing = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let own = format!("http://{}/announce", refusing.local_addr().unwrap());
        spawn_local(async move {
            loop {
                let (mut stream, _) = refusing.accept().await.unwrap();
                let _ = stream.read(&mut [0; 4096]).await;
                let answer =
                    b"HTTP/1.1 200 OK\r\nContent-Length: 27\r\n\r\nd14:failure reason6:no keye";
                stream.write_all(answer).await.unwrap();
            }
        });
        let engine = engine(8 * PIECE);
        let link = magnet(&film(), false);
        let hash = engine.add(Source::Magnet(&format!("{link}&tr={own}")));
        let hash = hash.unwrap();
        let trouble = || engine.status(&hash).unwrap().trouble;
        let told = async {
            while trouble().is_none() {
                sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::select! {
            _ = engine.metadata(&hash) => panic!("nobody has the files"),
            () = told => {}
        }
        // It did answer: the network is fine.
        assert_eq!(trouble(), Some(Trouble::Nobody));
        engine.add_peers(&hash, [SocketAddr::from(([127, 0, 0, 1], 1))]);
        assert_eq!(trouble(), Some(Trouble::Unreachable));
    });
}

/// A peer that is connected to us calls from the same address: it must not take our answer for a
/// second connection, or it may leave the first for it.
#[test]
fn a_peer_that_is_here_already_is_not_answered() {
    /// The call, if the engine answers it.
    async fn call(endpoint: &Endpoint, us: SocketAddr, hash: InfoHash) -> Option<tsr_utp::Stream> {
        let call = endpoint.connect(us).await.unwrap();
        let hello = Handshake::new(hash, [7; 20]).encode();
        call.try_write_vectored(&[IoSlice::new(&hello)]).unwrap();
        call.readable().await.unwrap();
        let answer = call.try_read_vectored(&mut [IoSliceMut::new(&mut [0; 100])]);
        matches!(answer, Ok(1..)).then_some(call)
    }
    run(async {
        let film = film();
        // Which of two calls stays depends on the ports.
        for is_higher in [false, true] {
            let engine = engine(8 * PIECE);
            let (hash, us) = at_tracker(&engine, &film).await;
            let ports: &mut dyn Iterator<Item = u16> = if is_higher {
                &mut (us.port()..=u16::MAX).skip(1)
            } else {
                &mut (1024..us.port()).rev()
            };
            let (socket, udp) = fronts::port_of(Ipv4Addr::LOCALHOST, ports).await;
            let listener = socket.listen(16).unwrap();
            let address = listener.local_addr().unwrap();
            engine.add_peers(&hash, [address]);
            let _ours = accept(&listener).await;
            while engine.status(&hash).unwrap().peers.connected == 0 {
                sleep(Duration::from_millis(5)).await;
            }
            let endpoint = Endpoint::new(udp, 1 << 20).unwrap();
            assert!(call(&endpoint, us, hash).await.is_none(), "we called it");
            assert_eq!(engine.status(&hash).unwrap().peers.connected, 1);

            // One that called us first.
            let (_taken, udp) = fronts::port(Ipv4Addr::LOCALHOST).await;
            let endpoint = Endpoint::new(udp, 1 << 20).unwrap();
            let _theirs = call(&endpoint, us, hash).await.unwrap();
            while engine.status(&hash).unwrap().peers.connected == 1 {
                sleep(Duration::from_millis(5)).await;
            }
            assert!(call(&endpoint, us, hash).await.is_none(), "it called us");
            assert_eq!(engine.status(&hash).unwrap().peers.connected, 2);
        }
    });
}
