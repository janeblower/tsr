//! What the tests share: a small torrent, a peer that has it, a server and a client.

use std::cell::Cell;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;
use std::{fs, io, panic};

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::runtime::{Builder, LocalOptions};
use tokio::task::spawn_local;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tsr_engine::Engine;
use tsr_engine::fetch::cryptography;
use tsr_wire::extension::{self, UT_METADATA};
use tsr_wire::json::{self, Value};
use tsr_wire::link::hex;
use tsr_wire::metadata::Message as Metadata;
use tsr_wire::peer::{Frame, Handshake, Message, parse, piece_header};
use tsr_wire::torrent::{Torrent, info_hash};

use crate::api::App;
use crate::config::Config;
use crate::options::{self, Command};

pub const LENGTH: usize = 300_000;
/// Pieces of one length, all alike: only this app checks where bytes go.
const PIECE: usize = 16384 * 8;
pub const CACHE: usize = 16 << 20;

/// A certificate for `localhost` and its key.
pub const PEM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/localhost.pem");

/// Trusts that certificate alone.
pub fn connector() -> TlsConnector {
    let mut roots = RootCertStore::empty();
    let own = CertificateDer::from_pem_file(PEM).unwrap();
    roots.add(own).unwrap();
    let config = ClientConfig::builder_with_provider(cryptography())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

thread_local! {
    static PANICKED: Cell<bool> = const { Cell::new(false) };
}

/// Runs a test. A panic in any of its tasks fails it, though the runtime hides those.
pub fn run(test: impl Future<Output = ()>) {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let shown = panic::take_hook();
        panic::set_hook(Box::new(move |panic| {
            PANICKED.set(true);
            shown(panic);
        }));
    });
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build_local(LocalOptions::default())
        .unwrap();
    let test = async { timeout(Duration::from_secs(20), test).await };
    runtime.block_on(test).expect("the test hangs");
    assert!(!PANICKED.get(), "a task has panicked");
}

pub fn film() -> Vec<u8> {
    (0..LENGTH as u32 / 4).flat_map(u32::to_be_bytes).collect()
}

/// The files, in this order, make up the film.
pub fn torrent(name: &str, files: &[(&str, usize)]) -> Vec<u8> {
    // The hash of a torrent is the SHA-1 at hand here.
    let pieces: Vec<u8> = film().chunks(PIECE).flat_map(info_hash).collect();
    let mut out = b"d8:announce31:http://127.0.0.1:1/announce?key4:infod5:filesl".to_vec();
    for (path, length) in files {
        out.extend(format!("d6:lengthi{length}e4:pathl").into_bytes());
        for part in path.split('/') {
            out.extend(format!("{}:{part}", part.len()).into_bytes());
        }
        out.extend(b"ee");
    }
    let info = format!(
        "e4:name{}:{name}12:piece lengthi{PIECE}e6:pieces60:",
        name.len()
    );
    out.extend(info.into_bytes());
    out.extend(pieces);
    out.extend(b"ee");
    out
}

/// Two episodes that make up the film, the second of them first.
pub fn show() -> Vec<u8> {
    torrent(
        "Show",
        &[("e10.mkv", 100_000), ("e9.mp4", LENGTH - 100_000)],
    )
}

pub fn form(fields: &[(&str, &str)], file: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in fields {
        let part = format!("--x\r\nContent-Disposition: form-data; name={name}\r\n\r\n{value}\r\n");
        body.extend(part.into_bytes());
    }
    body.extend(b"--x\r\nContent-Disposition: form-data; name=f; filename=t\r\n\r\n");
    body.extend(file);
    body.extend(b"\r\n--x--\r\n");
    let mut out = format!(
        "POST /torrent/upload HTTP/1.1\r\nHost: a\r\nContent-Type: multipart/form-data; boundary=x\r\n\
         Content-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend(body);
    out
}

pub fn post(path: &str, body: &str) -> String {
    let length = body.len();
    format!("POST {path} HTTP/1.1\r\nContent-Length: {length}\r\n\r\n{body}")
}

pub fn put(body: &str) -> String {
    let length = body.len();
    format!(
        "PUT /api/settings HTTP/1.1\r\nContent-Type: application/json\r\n\
         Content-Length: {length}\r\n\r\n{body}"
    )
}

fn extended(id: u8, payload: &[u8], out: &mut Vec<u8>) {
    Message::Extended { id, payload }.encode(out);
}

/// Gives every block it is asked for, and the files of the show.
async fn seed(listener: TcpListener) -> io::Result<()> {
    let film = film();
    let show = show();
    let info = Torrent::parse(&show).unwrap().info_bytes;
    let mut hello_too = Vec::new();
    let ours = extension::Handshake {
        ut_metadata: Some(1),
        metadata_size: Some(info.len() as u32),
        ..Default::default()
    };
    ours.encode(&mut hello_too);
    loop {
        let (mut stream, _) = listener.accept().await?;
        let mut hello = [0; Handshake::LEN];
        stream.read_exact(&mut hello).await?;
        // It knows nothing of encryption.
        let Ok(theirs) = Handshake::parse(&hello) else {
            continue;
        };
        let mut out = Handshake::new(theirs.info_hash, [7; 20]).encode().to_vec();
        Message::HaveAll.encode(&mut out);
        extended(0, &hello_too, &mut out);
        Message::Unchoke.encode(&mut out);
        let mut input = Vec::new();
        while stream.write_all(&out).await.is_ok() {
            out.clear();
            if !stream.read_buf(&mut input).await.is_ok_and(|n| n > 0) {
                break;
            }
            while let Frame::Message(message, used) = parse(&input).unwrap() {
                match message {
                    Message::Request(block) => {
                        let start = block.index as usize * PIECE + block.begin as usize;
                        out.extend(piece_header(&block));
                        out.extend(&film[start..start + block.length as usize]);
                    }
                    Message::Extended { id: 1, payload } => {
                        if let Ok(Metadata::Request(piece)) = Metadata::parse(payload) {
                            let mut part = Vec::new();
                            Metadata::answer(info, piece).encode(&mut part);
                            extended(UT_METADATA, &part, &mut out);
                        }
                    }
                    _ => {}
                }
                input.drain(..used);
            }
        }
    }
}

/// A directory of its own for each test, gone after it.
pub struct Directory(pub PathBuf);

impl Directory {
    pub fn new() -> Directory {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let number = LAST.fetch_add(1, Ordering::Relaxed);
        let name = format!("tsr-test-{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir_all(&path).unwrap();
        Directory(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Server {
    pub app: Rc<App>,
    pub engine: Engine,
    pub directory: Directory,
    pub address: SocketAddr,
}

impl Server {
    /// A server without torrents that asks for this account, if any.
    pub fn new(directory: Directory, account: Option<&str>) -> Server {
        let config = directory.0.join("config.json");
        // A port nobody has, which may be changed.
        fs::write(&config, r#"{"listen":"127.0.0.1:0"}"#).unwrap();
        let path = directory.0.display();
        let flags = format!(
            "--allow-loopback --mdns false --cache {} --dir {path} --downloads {path}/downloads",
            CACHE >> 20
        );
        let account = account.map(|account| ["--auth", account]);
        let flags = flags.split(' ').chain(account.into_iter().flatten());
        let Ok(Command::Run(options)) = options::parse(flags.map(Into::into), |_| None) else {
            panic!("the flags are refused");
        };
        let app = App::open(&directory.0, Config::open(options).unwrap()).unwrap();
        let address = app.doors.borrow().address(false).unwrap();
        let engine = app.library.engine.clone();
        Server {
            app,
            engine,
            directory,
            address,
        }
    }

    /// Adds a torrent and a peer that has it. Gives the hash.
    pub async fn add(&self, torrent: &[u8]) -> String {
        let (head, _) = self.ask(form(&[], torrent)).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        let hash = info_hash(Torrent::parse(torrent).unwrap().info_bytes);
        self.meet_peer(&hash).await;
        hex(&hash)
    }

    pub async fn meet_peer(&self, hash: &[u8; 20]) {
        let peers = TcpListener::bind("127.0.0.1:0").await.unwrap();
        self.engine.add_peers(hash, [peers.local_addr().unwrap()]);
        spawn_local(seed(peers));
    }

    /// One request over a connection of its own.
    pub async fn ask(&self, request: impl AsRef<[u8]>) -> (String, Vec<u8>) {
        let mut client = Client::new(self.address).await;
        client.send(&request).await;
        let head = client.head().await;
        let bodiless = request.as_ref().starts_with(b"HEAD");
        let body = client.body(if bodiless { 0 } else { length(&head) }).await;
        (head, body)
    }
}

/// A server with the show, and the query that names it.
pub async fn start() -> (Server, String) {
    let server = Server::new(Directory::new(), None);
    let hash = server.add(&show()).await;
    (server, format!("link={hash}"))
}

pub struct Client<S = TcpStream> {
    pub stream: S,
    input: Vec<u8>,
}

impl Client {
    pub async fn new(address: SocketAddr) -> Client {
        Client::over(TcpStream::connect(address).await.unwrap())
    }

    /// One that comes from this address of the machine, not from the one it calls.
    pub async fn of(ip: [u8; 4], address: SocketAddr) -> Client {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind((ip, 0).into()).unwrap();
        Client::over(socket.connect(address).await.unwrap())
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Client<S> {
    pub fn over(stream: S) -> Client<S> {
        let input = Vec::new();
        Client { stream, input }
    }

    pub async fn send(&mut self, request: impl AsRef<[u8]>) {
        self.stream.write_all(request.as_ref()).await.unwrap();
        self.stream.flush().await.unwrap();
    }

    /// The head of the next response.
    pub async fn head(&mut self) -> String {
        loop {
            if let Some(end) = self.input.windows(4).position(|end| end == b"\r\n\r\n") {
                let head: Vec<u8> = self.input.drain(..end + 4).collect();
                return String::from_utf8(head).unwrap();
            }
            assert!(self.stream.read_buf(&mut self.input).await.unwrap() > 0);
        }
    }

    pub async fn body(&mut self, length: usize) -> Vec<u8> {
        while self.input.len() < length {
            assert!(self.stream.read_buf(&mut self.input).await.unwrap() > 0);
        }
        self.input.drain(..length).collect()
    }

    pub async fn is_closed(&mut self) -> bool {
        let more = self.stream.read_buf(&mut self.input);
        !more.await.is_ok_and(|n| n > 0)
    }
}

pub fn length(head: &str) -> usize {
    let mut lines = head.lines();
    let line = lines.find_map(|line| line.strip_prefix("Content-Length: "));
    line.map_or(0, |length| length.parse().unwrap())
}

/// The torrent TorrServer was asked about.
pub fn season() -> Vec<u8> {
    torrent(
        "Show 100% Pure",
        &[
            ("s1/Show S01E10.mkv", 100_000),
            ("s1/Show S01E1.mkv", 120_000),
            ("s1/Show S01E1.rus.mka", 20_000),
            ("s1/Show S01E2.mp4", 50_000),
            ("readme.txt", 10_000),
        ],
    )
}

pub fn field<'a>(value: &'a Value, name: &str) -> &'a str {
    match value.get(name) {
        Some(Value::String(text)) => text,
        other => panic!("{name}: {other:?}"),
    }
}

pub async fn command(server: &Server, path: &str, body: &str) -> Value {
    let (head, body) = server.ask(post(path, body)).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    match body.is_empty() {
        true => Value::Null,
        false => json::parse(&body).unwrap(),
    }
}

pub fn number(value: &Value, name: &str) -> u64 {
    match value.get(name) {
        None => 0,
        Some(Value::Number(number)) => number.parse().unwrap(),
        other => panic!("{name}: {other:?}"),
    }
}

/// Answers one connection after another with these, and gives what was asked of it.
pub async fn serve(listener: TcpListener, answers: Vec<String>) -> Vec<String> {
    let mut asked = Vec::new();
    for answer in answers {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            assert!(stream.read_buf(&mut head).await.unwrap() > 0);
        }
        stream.write_all(answer.as_bytes()).await.unwrap();
        asked.push(String::from_utf8(head).unwrap());
    }
    asked
}

/// A site with one file. Gives its address.
pub async fn site(file: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    spawn_local(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_buf(&mut head).await.unwrap();
            }
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", file.len());
            stream.write_all(head.as_bytes()).await.unwrap();
            stream.write_all(&file).await.unwrap();
        }
    });
    format!("http://{address}")
}
