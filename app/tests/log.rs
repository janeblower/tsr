//! The log as whoever runs the server gets it, for a torrent from its beginning to its end.
#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tsr_wire::peer::{Frame, Handshake, Message, parse, piece_header};
use tsr_wire::torrent::{Torrent, info_hash};

const LENGTH: usize = 300_000;
const PIECE: usize = 16384 * 8;
/// Of a user of a tracker.
const KEY: &str = "0123456789abcdef0123456789abcdef";

fn film() -> Vec<u8> {
    (0..LENGTH as u32 / 4).flat_map(u32::to_be_bytes).collect()
}

fn torrent(tracker: &str) -> Vec<u8> {
    let name = "Film\x1b[2J\nerror";
    let mut out = format!(
        "d8:announce{}:{tracker}4:infod6:lengthi{LENGTH}e4:name{}:{name}12:piece lengthi{PIECE}e6:pieces60:",
        tracker.len(),
        name.len()
    )
    .into_bytes();
    out.extend(film().chunks(PIECE).flat_map(info_hash));
    out.extend(b"ee");
    out
}

fn listen() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

/// Names one peer to everybody.
fn track(listener: &TcpListener, peer: SocketAddr) {
    for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        let _ = stream.read(&mut [0; 4096]);
        let mut body = b"d8:intervali1800e5:peers6:\x7f\0\0\x01".to_vec();
        body.extend(peer.port().to_be_bytes());
        body.push(b'e');
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        let _ = stream.write_all(&[head.as_bytes(), &body].concat());
    }
}

/// Gives every block it is asked for. It knows nothing of encryption.
fn seed(mut stream: TcpStream) -> std::io::Result<()> {
    let film = film();
    let mut hello = [0; Handshake::LEN];
    stream.read_exact(&mut hello)?;
    let Ok(theirs) = Handshake::parse(&hello) else {
        return Ok(());
    };
    let mut out = Handshake::new(theirs.info_hash, *b"-XX0000-abcdefghijkl")
        .encode()
        .to_vec();
    Message::Bitfield(&[0b1110_0000]).encode(&mut out);
    Message::Unchoke.encode(&mut out);
    let mut input = Vec::new();
    loop {
        stream.write_all(&out)?;
        out.clear();
        let mut part = [0; 4096];
        let count = stream.read(&mut part)?;
        if count == 0 {
            return Ok(());
        }
        input.extend(&part[..count]);
        while let Ok(Frame::Message(message, used)) = parse(&input) {
            if let Message::Request(block) = message {
                let start = block.index as usize * PIECE + block.begin as usize;
                out.extend(piece_header(&block));
                out.extend(&film[start..start + block.length as usize]);
            }
            input.drain(..used);
        }
    }
}

struct Server {
    process: Child,
    address: SocketAddr,
    directory: PathBuf,
}

impl Server {
    /// At an IP of its own, else another test may be given the same port.
    fn start(name: &str, ip: &str) -> Server {
        let directory = format!("tsr-log-{name}-{}", std::process::id());
        let directory = std::env::temp_dir().join(directory);
        fs::create_dir(&directory).unwrap();
        let free = UdpSocket::bind((ip, 0)).unwrap();
        let address = free.local_addr().unwrap();
        let process = Command::new(env!("CARGO_BIN_EXE_tsr"))
            .args([
                "--log",
                "debug",
                "--allow-loopback",
                "--trackers",
                "/dev/null",
            ])
            .args(["--listen", &address.to_string(), "--dir"])
            .arg(&directory)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while TcpStream::connect(address).is_err() {
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(10));
        }
        Server {
            process,
            address,
            directory,
        }
    }

    fn ask(&self, request: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let mut stream = TcpStream::connect(self.address).unwrap();
        let patience = Some(Duration::from_secs(20));
        stream.set_read_timeout(patience).unwrap();
        let head = format!(
            "{request} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        assert!(answer.starts_with(b"HTTP/1.1 20"), "{request}");
        answer
    }

    /// All it said, once it has ended.
    fn end(&mut self) -> String {
        let id = self.process.id().to_string();
        let sent = Command::new("kill").args(["-s", "TERM", &id]).status();
        assert!(sent.unwrap().success());
        let mut said = String::new();
        let mut from = self.process.stderr.take().unwrap();
        from.read_to_string(&mut said).unwrap();
        assert!(self.process.wait().unwrap().success());
        said
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_dir_all(&self.directory);
    }
}

#[test]
fn a_film_from_its_beginning_to_its_end() {
    let (peers, peer) = listen();
    let (trackers, tracker) = listen();
    thread::spawn(move || {
        for stream in peers.incoming() {
            thread::spawn(|| seed(stream.unwrap()));
        }
    });
    thread::spawn(move || track(&trackers, peer));
    let file = torrent(&format!("http://{tracker}/{KEY}/announce"));
    let hash = info_hash(Torrent::parse(&file).unwrap().info_bytes);
    let hash = tsr_wire::link::hex(&hash);
    let short = &hash[..8];

    let mut server = Server::start("film", "127.0.1.1");
    let form = [
        &b"--x\r\nContent-Disposition: form-data; name=save\r\n\r\n1\r\n\
           --x\r\nContent-Disposition: form-data; name=f; filename=t\r\n\r\n"[..],
        &file,
        b"\r\n--x--\r\n",
    ];
    let kind = "Content-Type: multipart/form-data; boundary=x\r\n";
    server.ask("POST /torrent/upload", kind, &form.concat());
    let play = format!("GET /stream/a.mkv?link={hash}&index=1&play&token=hush-hush");
    let secret = "Range: bytes=0-\r\nUser-Agent: Player\r\nAuthorization: Basic hush-hush\r\n\
                  Cookie: hush-hush\r\n";
    assert!(server.ask(&play, secret, b"").ends_with(&film()));
    // A jump is no other film.
    server.ask(&play, "Range: bytes=200000-\r\n", b"");
    let first = String::from_utf8(server.ask("GET /api/log", "", b"")).unwrap();
    let (head, first) = first.split_once("\r\n\r\n").unwrap();
    let mut counts = head
        .lines()
        .filter_map(|line| line.strip_prefix("X-Log-Lines: "));
    let count = counts.next().unwrap();
    assert_eq!(count, first.lines().count().to_string());
    let remove = format!(r#"{{"action":"rem","hash":"{hash}"}}"#);
    server.ask("POST /torrents", "", remove.as_bytes());
    let next = format!("GET /api/log?after={count}");
    let next = String::from_utf8(server.ask(&next, "", b"")).unwrap();
    let (_, next) = next.split_once("\r\n\r\n").unwrap();
    let said = server.end();

    assert!(!said.contains(KEY) && !said.contains(&hash), "{said}");
    assert!(!said.contains("hush") && !said.contains('\x1b'), "{said}");
    assert!(next.contains(": removed ") && said.starts_with(&format!("{first}{next}")));

    let mut infos = Vec::new();
    for line in said.lines() {
        let (time, rest) = line.split_at(21);
        assert!(time.ends_with("Z "), "{line}");
        match rest.split_at(6) {
            ("info  ", text) => infos.push(text),
            ("debug ", _) => {}
            _ => panic!("{line}"),
        }
    }
    let name = r#""Film_[2J_error""#;
    let version = env!("CARGO_PKG_VERSION");
    let expected = [
        format!("tsr {version} serves http://{}", server.address),
        format!("torrent {short}: opened {name}"),
        format!("torrent {short}: added {name} of 293 KiB, saved"),
        format!("torrent {short}: 127.0.0.1 watches {name}"),
        format!("torrent {short}: closed {name}, 293 KiB from peers and 0 B to them"),
        format!("torrent {short}: removed {name}"),
        "stopping".to_string(),
    ];
    let (last, others) = infos.split_last().unwrap();
    assert_eq!(others, expected, "{said}");
    let film = format!("torrent {short}: 127.0.0.1 has left {name} after ");
    assert!(last.starts_with(&film), "{last}");
    assert!(last.contains(", took 391 KiB and waited "), "{last}");

    for part in [
        format!("tracker {short} http://{tracker}/…: asked, Started, "),
        format!("tracker {short} http://{tracker}/…: peers: 1, in "),
        format!("peer {short} {peer}: takes no encryption: "),
        format!("peer {short} {peer}: connected over TCP, open, in "),
        format!("peer {short} {peer}: has 3 of 3 pieces"),
        format!("peer {short} {peer}: gives us blocks from now on"),
        format!("piece {short} 0-2: here and right"),
        format!("reader {short} 1: comes to piece 0 for 293 KiB of {name}"),
        format!("reader {short} 1: gives its first bytes after "),
        format!("reader {short} 1: leaves at piece "),
        format!(
            "asks GET /stream/a.mkv?link={short}…&index=1&play&token=… range \"bytes=0-\" by \"Player\""
        ),
        format!("GET /stream/a.mkv?link={short}…&index=1&play&token=… got 206, 293 KiB in "),
        format!("tracker {short} http://{tracker}/…: knows that we leave"),
    ] {
        assert!(said.contains(&part), "{part}: {said}");
    }
}

#[test]
fn nobody_waits_for_whoever_reads_the_log() {
    let mut server = Server::start("pipe", "127.0.1.2");
    let start = Instant::now();
    // Many times what a pipe holds.
    for number in 0..3000 {
        server.ask(
            &format!("GET /echo?{number}"),
            "User-Agent: Player\r\n",
            b"",
        );
    }
    assert!(start.elapsed() < Duration::from_secs(60));
    let said = server.end();
    assert!(said.contains("?2999 got 200"), "{said}");
}
