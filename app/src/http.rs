//! HTTP/1.1 over one connection: requests and their limits, and sending what a reader has.

use std::cell::Cell;
use std::fmt::Write as _;
use std::io::{self, ErrorKind, IoSlice};
use std::net::SocketAddr;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tokio::time::{sleep, timeout};
use tsr_engine::log::{Size, Took};
use tsr_engine::{InfoHash, Reader};
use tsr_wire::chunked::{Chunked, Next};
use tsr_wire::head::{Error, Request};

use crate::api::{self, App};
use crate::listen::Place;
use crate::socket::Socket;

/// How long a head may take to come, and how long a connection may wait: for the first one as
/// long, for the next ones longer.
pub const HEAD: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(120);
/// How long a body or a short response may take between two parts of it.
const STEP: Duration = Duration::from_secs(30);
/// How long all of a body may take.
const BODY: Duration = Duration::from_secs(60);
/// How long a client may take to be told that nothing more will come, and then to read an error
/// before the connection is closed.
const LINGER: Duration = Duration::from_secs(1);
/// After so many bytes without a pause others get their turn.
const TURN: usize = 4 << 20;
/// How much of a response is written at a time.
const PART: usize = 64 << 10;

/// A response but for its body.
pub struct Head {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    /// The length of the body, sent or not.
    pub length: u64,
}

impl Head {
    pub fn new(status: u16) -> Head {
        Head {
            status,
            headers: Vec::new(),
            length: 0,
        }
    }

    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Head {
        self.headers.push((name, value.into()));
        self
    }
}

/// How much of the body of a request was not read yet.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unread {
    Length(u64),
    Chunked,
}

/// What requests are counted by: the first part of the path.
pub const ROUTES: [&str; 9] = [
    "page", "stream", "playlist", "torrents", "cache", "settings", "api", "metrics", "other",
];

/// Which of [`ROUTES`] a request asks for.
fn route(target: &str) -> usize {
    let path = target.split_once('?').map_or(target, |(path, _)| path);
    let first = path.trim_start_matches('/').split('/').next();
    let name = match first.unwrap_or_default() {
        "" => "page",
        "play" | "stream" => "stream",
        "playlist" | "playlistall" => "playlist",
        "torrents" | "torrent" | "viewed" => "torrents",
        "cache" => "cache",
        "settings" => "settings",
        "api" => "api",
        "metrics" => "metrics",
        _ => "other",
    };
    let at = ROUTES.iter().position(|&route| route == name);
    at.unwrap_or(ROUTES.len() - 1)
}

/// The requests answered since the start.
#[derive(Clone, Copy, Default)]
pub struct Counters {
    pub requests: u64,
    pub ok: u64,
    pub redirected: u64,
    /// With a status of 4xx, the wrong passwords among them.
    pub refused: u64,
    pub failed: u64,
    pub denied: u64,
    /// Bytes of bodies.
    pub sent: u64,
    /// Requests by what they ask for, in the order of [`ROUTES`].
    pub routes: [u64; ROUTES.len()],
}

impl Counters {
    fn count(&mut self, target: &str, status: u16, sent: u64) {
        self.requests += 1;
        self.routes[route(target)] += 1;
        match status {
            200..300 => self.ok += 1,
            300..400 => self.redirected += 1,
            401 => (self.refused, self.denied) = (self.refused + 1, self.denied + 1),
            400..500 => self.refused += 1,
            500.. => self.failed += 1,
            _ => {}
        }
        self.sent += sent;
    }
}

pub struct Connection {
    socket: Socket,
    place: Place,
    /// The connection stays after the current request.
    keep: bool,
    /// The current request was made by `HEAD`: no body is sent.
    bodiless: bool,
    /// Pages of other sites may read the answer to it.
    pub open_to_sites: bool,
    /// A page made it that asks its user for the password itself.
    pub has_form: bool,
    body: Unread,
    /// The status of the answer to the current request and how many bytes went with it, if any.
    answered: (u16, u64),
    /// For the log: what the body of the current request asks for.
    pub wish: String,
}

/// A file that is given, until dropped.
struct Giving<'a> {
    place: &'a Place,
    file: (InfoHash, usize),
    /// Somebody watches it.
    is_film: bool,
    reader: Reader,
    all: u64,
}

impl Giving<'_> {
    fn given(&self) -> u64 {
        self.all - self.reader.left()
    }
}

impl Drop for Giving<'_> {
    fn drop(&mut self) {
        if self.is_film {
            let waited = self.reader.waited();
            self.place.end(self.file, self.given(), waited);
        }
    }
}

impl Connection {
    pub fn new(socket: Socket, place: Place) -> Connection {
        Connection {
            socket,
            place,
            keep: true,
            bodiless: false,
            open_to_sites: true,
            has_form: false,
            body: Unread::Length(0),
            answered: (0, 0),
            wish: String::new(),
        }
    }

    pub fn is_secret(&self) -> bool {
        self.socket.is_secret()
    }

    pub async fn run(&mut self, app: &Rc<App>) -> io::Result<()> {
        let mut patience = HEAD;
        while self.keep {
            self.place.set_silent(true);
            let Some(request) = self.request(patience).await? else {
                break;
            };
            self.place.set_silent(false);
            // Else whoever came in time would stay after the address is closed to others.
            if !self.is_welcome() {
                break;
            }
            patience = IDLE;
            let (client, begun) = (self.place.client, Instant::now());
            // Our page and Prometheus ask these all the time, and would read of little else.
            let is_often = ["/api/status", "/api/log", "/api/stats", "/metrics"];
            let is_often = is_often.iter().any(|path| request.target.starts_with(path));
            let Request { method, target, .. } = &request;
            // Others are answered at once, or tell what they want in the body.
            if method == "GET" && !is_often {
                let said = |name, before| match request.header(name) {
                    Some(value) => format!("{before}{:?}", String::from_utf8_lossy(value)),
                    None => String::new(),
                };
                tsr_engine::debug!(
                    "http {client}: asks {method} {target}{}{}",
                    said("range", " range "),
                    said("user-agent", " by ")
                );
            }
            self.wish.clear();
            self.answered = (0, 0);
            let done = api::answer(app, self, &request).await;
            let ((status, sent), wish) = (self.answered, &self.wish);
            let mut counters = app.counters.get();
            counters.count(&request.target, status, sent);
            app.counters.set(counters);
            if !is_often || status != 200 {
                let (sent, took) = (Size(sent), Took(begun.elapsed()));
                tsr_engine::debug!(
                    "http {client}: {method} {target}{wish} got {status}, {sent} in {took}"
                );
            }
            if let Err(error) = &done {
                tsr_engine::debug!("http {client}: is gone: {error}");
            }
            done?;
            // The rest of a body nobody read would pass for the next request.
            self.keep &= self.body == Unread::Length(0);
        }
        // Over TLS this is written too, and a client that takes nothing would hold it up for good.
        timeout(LINGER, self.socket.finish()).await??;
        // Closing at once would destroy the response while the client still sends.
        let drain = async {
            while self.socket.read().await.is_ok_and(|count| count > 0) {
                self.socket.buffer.clear();
            }
        };
        let _ = timeout(LINGER, drain).await;
        Ok(())
    }

    pub fn client(&self) -> SocketAddr {
        self.place.client
    }

    /// Whether the address the client came to is still open.
    pub fn is_welcome(&self) -> bool {
        let doors = self.place.app.doors.borrow();
        let local = self.socket.local_addr();
        local.is_ok_and(|local| doors.is_open(local, self.is_secret()))
    }

    /// Keeps the client waiting, as one that makes way for others.
    pub async fn delay(&mut self, time: Duration) {
        self.place.set_silent(true);
        sleep(time).await;
        self.place.set_silent(false);
    }

    /// Waits for `work`, but not longer than the client does. Not for a request with a long body
    /// that is yet to be read: it comes meanwhile, and only so much of it is kept.
    pub async fn wait<T>(&mut self, work: impl Future<Output = T>) -> io::Result<T> {
        tokio::select! {
            biased;
            done = self.place.stalled(work) => Ok(done),
            error = self.socket.gone() => Err(error),
        }
    }

    /// Reads the next request but for its body. `None` when the connection is over, a bad request
    /// answered.
    async fn request(&mut self, patience: Duration) -> io::Result<Option<Request>> {
        if self.socket.buffer.is_empty() {
            self.socket.buffer = Vec::new();
            match timeout(patience, self.socket.read()).await {
                Ok(Ok(count)) if count > 0 => {}
                _ => return Ok(None),
            }
        }
        let mut seen = 0;
        let head = async {
            loop {
                match Request::parse(&self.socket.buffer, &mut seen) {
                    Ok(None) => {}
                    other => return other,
                }
                match self.socket.read().await {
                    Ok(count) if count > 0 => {}
                    _ => return Ok(None),
                }
            }
        };
        let parsed = match timeout(HEAD, head).await {
            Ok(parsed) => parsed,
            Err(_) => return self.refuse(408, "request takes too long").await,
        };
        let request = match parsed {
            Ok(Some((mut request, used))) => {
                self.socket.buffer.drain(..used);
                split_target(&mut request);
                request
            }
            Ok(None) => return Ok(None),
            Err(error) => {
                let status = match error {
                    Error::TooLarge => 431,
                    Error::BadVersion => 505,
                    _ => 400,
                };
                return self.refuse(status, &error.to_string()).await;
            }
        };
        self.keep = request.keep_alive();
        self.bodiless = request.method == "HEAD";
        let codings = {
            let mut all = request.header_all("transfer-encoding");
            (all.next(), all.next())
        };
        self.body = match codings {
            (None, _) => match content_length(&request) {
                Some(length) => Unread::Length(length),
                None => return self.refuse(400, "bad Content-Length").await,
            },
            (Some(coding), None) if coding.eq_ignore_ascii_case(b"chunked") => Unread::Chunked,
            _ => return self.refuse(501, "unknown transfer coding").await,
        };
        Ok(Some(request))
    }

    async fn refuse(&mut self, status: u16, text: &str) -> io::Result<Option<Request>> {
        tsr_engine::debug!("http {}: refused with {status}: {text}", self.place.client);
        self.keep = false;
        self.bodiless = false;
        self.text(status, text).await?;
        Ok(None)
    }

    /// Reads the body of the current request, up to `max` bytes. `None` after telling the client
    /// that it is longer, or malformed.
    pub async fn body(&mut self, request: &Request, max: u64) -> io::Result<Option<Vec<u8>>> {
        timeout(BODY, self.read_body(request, max)).await?
    }

    /// Whether the body of the current request may be longer than this.
    pub fn may_exceed(&self, length: u64) -> bool {
        match self.body {
            Unread::Length(left) => left > length,
            Unread::Chunked => true,
        }
    }

    async fn read_body(&mut self, request: &Request, max: u64) -> io::Result<Option<Vec<u8>>> {
        let (mut chunked, mut left) = match self.body {
            Unread::Length(length) => (None, length),
            Unread::Chunked => (Some(Chunked::default()), 0),
        };
        let mut body = Vec::new();
        if left <= max && request.has_token("expect", "100-continue") {
            self.write(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
        }
        loop {
            if let Some(chunked) = &mut chunked {
                left = match chunked.next() {
                    Next::Data(left) => left,
                    Next::Framing => {
                        self.fill().await?;
                        match chunked.feed(&self.socket.buffer) {
                            Ok(used) => self.socket.buffer.drain(..used),
                            Err(error) => {
                                self.text(400, error).await?;
                                return Ok(None);
                            }
                        };
                        continue;
                    }
                    Next::End => break,
                };
            }
            if left > max - body.len() as u64 {
                self.text(413, "request too large").await?;
                return Ok(None);
            }
            if left == 0 {
                break;
            }
            self.fill().await?;
            let part = left.min(self.socket.buffer.len() as u64);
            body.extend(self.socket.buffer.drain(..part as usize));
            left -= part;
            if let Some(chunked) = &mut chunked {
                chunked.took(part);
            }
        }
        self.body = Unread::Length(0);
        Ok(Some(body))
    }

    /// Reads more of a body, unless there is some.
    async fn fill(&mut self) -> io::Result<()> {
        if !self.socket.buffer.is_empty() {
            return Ok(());
        }
        let read = self.place.stalled(self.socket.read());
        if timeout(STEP, read).await?? == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }

    /// A response with a line of text.
    pub async fn text(&mut self, status: u16, text: &str) -> io::Result<()> {
        let head = Head::new(status).header("Content-Type", "text/plain; charset=utf-8");
        self.respond(head, text.as_bytes()).await
    }

    /// A response with a body that is in memory.
    pub async fn respond(&mut self, mut head: Head, body: &[u8]) -> io::Result<()> {
        head.length = body.len() as u64;
        self.keep &= self.body == Unread::Length(0) && self.is_welcome();
        let body = if self.bodiless { &[] } else { body };
        self.answered = (head.status, body.len() as u64);
        let (first, rest) = body.split_at(body.len().min(PART));
        let mut wire = self.encode(&head).into_bytes();
        wire.extend_from_slice(first);
        self.write(&wire).await?;
        self.write(rest).await
    }

    /// A response with only a head: to `HEAD`, or one that has no body.
    pub async fn respond_head(&mut self, head: &Head) -> io::Result<()> {
        self.keep &= self.body == Unread::Length(0) && self.is_welcome();
        self.answered = (head.status, 0);
        let wire = self.encode(head);
        self.write(wire.as_bytes()).await
    }

    /// A response with everything `reader` has to give of a file, up to the place `end` in it. With
    /// the path of the file it is a film that somebody watches.
    pub async fn stream(
        &mut self,
        mut head: Head,
        reader: Reader,
        file: (InfoHash, usize),
        film: Option<&str>,
        end: u64,
        hidden: &[u64],
    ) -> io::Result<()> {
        head.length = reader.left();
        let live = self.place.set_watched(Some(file));
        self.respond_head(&head).await?;
        if let Some(path) = film {
            self.place.begin(file, path);
        }
        let mut giving = Giving {
            place: &self.place,
            file,
            is_film: film.is_some(),
            all: reader.left(),
            reader,
        };
        let (socket, place) = (&mut self.socket, giving.place);
        let sent = send(socket, place, &mut giving.reader, end, hidden, &live).await;
        self.answered.1 = giving.given();
        drop(giving);
        // Counted with the request from here on, also when that has failed.
        self.place.set_watched(None);
        sent
    }

    /// A response with so many zeros.
    pub async fn zeros(&mut self, mut left: u64) -> io::Result<()> {
        static ZEROS: [u8; 64 << 10] = [0; 64 << 10];
        let mut head = Head::new(200).header("Content-Type", "application/octet-stream");
        head.length = left;
        self.respond_head(&head).await?;
        while left > 0 && !self.bodiless {
            let part = left.min(ZEROS.len() as u64);
            self.write(&ZEROS[..part as usize]).await?;
            self.answered.1 += part;
            left -= part;
        }
        Ok(())
    }

    fn encode(&self, head: &Head) -> String {
        let reason = match head.status {
            200 => "OK",
            204 => "No Content",
            206 => "Partial Content",
            304 => "Not Modified",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            408 => "Request Timeout",
            409 => "Conflict",
            413 => "Content Too Large",
            415 => "Unsupported Media Type",
            416 => "Range Not Satisfiable",
            431 => "Request Header Fields Too Large",
            500 => "Internal Server Error",
            501 => "Not Implemented",
            502 => "Bad Gateway",
            503 => "Service Unavailable",
            504 => "Gateway Timeout",
            505 => "HTTP Version Not Supported",
            _ => "Unknown",
        };
        let mut out = format!("HTTP/1.1 {} {reason}\r\n", head.status);
        for (name, value) in &head.headers {
            let _ = write!(out, "{name}: {value}\r\n");
        }
        if !matches!(head.status, 204 | 304) {
            let _ = write!(out, "Content-Length: {}\r\n", head.length);
        }
        let connection = if self.keep { "keep-alive" } else { "close" };
        // Lampa is a page of another site to us, and has to read errors too.
        if self.open_to_sites {
            out.push_str("Access-Control-Allow-Origin: *\r\n");
        }
        let _ = write!(out, "Connection: {connection}\r\n\r\n");
        out
    }

    async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        for part in bytes.chunks(PART) {
            let written = self.place.stalled(self.socket.write(part));
            timeout(STEP, written).await??;
        }
        Ok(())
    }
}

/// A request may name the host in its first line, and then that goes before `Host` (RFC 9112,
/// section 3.2.2).
fn split_target(request: &mut Request) {
    let Some((scheme, rest)) = request.target.split_once("://") else {
        return;
    };
    if !["http", "https"].contains(&scheme.to_ascii_lowercase().as_str()) {
        return;
    }
    let (host, target) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let (host, slash) = (host.into(), if target.starts_with('/') { "" } else { "/" });
    let target = format!("{slash}{target}");
    let headers = &mut request.headers;
    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("host"));
    headers.push(("Host".to_string(), host));
    request.target = target;
}

/// The length of the body, 0 without one. `None` if it is not a number or there are several.
fn content_length(request: &Request) -> Option<u64> {
    let mut lengths = request.header_all("content-length");
    let Some(length) = lengths.next() else {
        return Some(0);
    };
    let digits = !length.is_empty() && length.iter().all(u8::is_ascii_digit);
    let single = lengths.all(|other| other == length);
    let text = std::str::from_utf8(length).ok()?;
    (digits && single).then(|| text.parse().ok())?
}

/// Sends what a reader has as the client takes it. A client may take nothing for as long as it
/// likes: that is a pause. A track whose type is `hidden` becomes one that players pass over.
async fn send(
    socket: &mut Socket,
    place: &Place,
    reader: &mut Reader,
    end: u64,
    hidden: &[u64],
    live: &Cell<u64>,
) -> io::Result<()> {
    /// Of a control track, which nobody plays.
    const PASSED_OVER: [u8; 1] = [0x20];
    let mut burst = 0;
    while reader.left() > 0 {
        tokio::select! {
            biased;
            ready = place.stalled(reader.ready()) => ready?,
            error = socket.gone() => return Err(error),
        }
        let at = end - reader.left();
        let next = hidden
            .iter()
            .filter_map(|place| place.checked_sub(at))
            .min();
        let given = reader.give(|parts| match (next, parts) {
            (Some(0), _) => socket.give(&[IoSlice::new(&PASSED_OVER)]),
            (Some(next), [first, ..]) => {
                let room = first.len().min(usize::try_from(next).unwrap_or(usize::MAX));
                socket.give(&[IoSlice::new(&first[..room])])
            }
            _ => socket.give(parts),
        });
        match given {
            Ok(count) => {
                burst += count;
                live.set(live.get() + count as u64);
                if burst >= TURN {
                    burst = 0;
                    tokio::task::yield_now().await;
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                tokio::select! {
                    biased;
                    room = place.stalled(socket.room()) => room?,
                    () = reader.closed() => return Err(ErrorKind::ConnectionAborted.into()),
                }
            }
            Err(error) => return Err(error),
        }
    }
    place.stalled(socket.flush()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand::{Client, Directory, LENGTH, Server, film, form, length, run, show, start};
    use tokio::time::Instant;
    use tsr_wire::head::MAX_HEAD;
    use tsr_wire::link::hex;

    #[test]
    fn hidden_tracks_are_passed_over() {
        run(async {
            let (server, link) = start().await;
            let ask = |hide: &str, range: &str| {
                server.ask(format!(
                    "GET /stream/a.mkv?{link}&index=2&play{hide} HTTP/1.1\r\nRange: bytes={range}\r\n\r\n"
                ))
            };
            let hide = "&hide=90001,20007,20008,3";
            for (range, from) in [("0-", 0), ("20008-90001", 20_008), ("20009-20020", 20_009)] {
                let (plain, whole) = ask("", range).await;
                let (head, changed) = ask(hide, range).await;
                assert_eq!(length(&head), whole.len(), "{head}");
                let mut wanted = whole;
                for at in [3_usize, 20_007, 20_008, 90_001] {
                    if let Some(byte) = at.checked_sub(from).and_then(|at| wanted.get_mut(at)) {
                        *byte = 0x20;
                    }
                }
                assert!(changed == wanted, "{range}");
                let tag = |head: &str| {
                    head.lines()
                        .find(|line| line.starts_with("ETag"))
                        .unwrap()
                        .to_string()
                };
                assert_ne!(tag(&plain), tag(&head));
            }
        });
    }

    #[test]
    fn parts_of_files_are_given_over_one_connection() {
        run(async {
            let (server, link) = start().await;
            let address = server.address;
            let mut client = Client::new(address).await;
            let film = film();
            let etag = {
                client
                    .send(format!(
                        "HEAD /stream/a.mkv?{link}&index=1&play HTTP/1.1\r\n\r\n"
                    ))
                    .await;
                let head = client.head().await;
                assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
                // The ninth episode comes before the tenth.
                assert_eq!(length(&head), LENGTH - 100_000);
                for line in [
                    "Content-Type: video/mp4",
                    "Accept-Ranges: bytes",
                    "Connection: keep-alive",
                ] {
                    assert!(head.contains(line), "{line}: {head}");
                }
                head.lines()
                    .find_map(|line| line.strip_prefix("ETag: "))
                    .unwrap()
                    .to_string()
            };
            let first = 100_000..LENGTH;
            let second = 0..100_000;
            for (index, headers, status, range) in [
                (1, String::new(), "200 OK", Some(first.clone())),
                (2, String::new(), "200 OK", Some(second.clone())),
                (1, "Range: bytes=0-".to_string(), "206", Some(first.clone())),
                (
                    1,
                    "Range: bytes=70000-140000".to_string(),
                    "206",
                    Some(170_000..240_001),
                ),
                (
                    2,
                    "Range: bytes=-1".to_string(),
                    "206",
                    Some(99_999..100_000),
                ),
                (
                    1,
                    format!("Range: bytes=5-6\r\nIf-Range: {etag}"),
                    "206",
                    Some(100_005..100_007),
                ),
                (
                    1,
                    "Range: bytes=5-6\r\nIf-Range: \"old\"".to_string(),
                    "200",
                    Some(first),
                ),
                (2, "Range: bytes=100000-".to_string(), "416", Some(0..0)),
                (1, format!("If-None-Match: {etag}"), "304", None),
                (3, String::new(), "404", None),
            ] {
                let request =
                    format!("GET /stream?{link}&index={index}&play HTTP/1.1\r\n{headers}\r\n\r\n")
                        .replace("\r\n\r\n\r\n", "\r\n\r\n");
                client.send(&request).await;
                let head = client.head().await;
                assert!(
                    head.starts_with(&format!("HTTP/1.1 {status}")),
                    "{request}{head}"
                );
                let body = client.body(length(&head)).await;
                if let Some(range) = range {
                    assert!(body == film[range.clone()], "{request}{head}");
                    let start = if index == 1 { 100_000 } else { 0 };
                    let total = if index == 1 {
                        LENGTH - 100_000
                    } else {
                        100_000
                    };
                    let shown = match status {
                        "206" => {
                            format!("{}-{}/{total}", range.start - start, range.end - 1 - start)
                        }
                        "416" => format!("*/{total}"),
                        _ => continue,
                    };
                    assert!(
                        head.contains(&format!("Content-Range: bytes {shown}\r\n")),
                        "{head}"
                    );
                }
            }
        });
    }

    /// Lampa asks for `/` to show in its settings whether the server is there.
    #[test]
    fn the_root_says_that_the_server_is_here() {
        run(async {
            let (server, _) = start().await;
            let (head, _) = server
                .ask("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .await;
            assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        });
    }

    #[test]
    fn the_first_line_may_name_the_host() {
        run(async {
            let (server, link) = start().await;
            for (target, host, status) in [
                ("http://127.0.0.1/echo", "evil.example", 200),
                ("HTTP://nas.lan:80/echo", "nas.lan", 200),
                ("http://nas", "nas", 200),
                ("http://nas?a", "nas", 200),
                ("http://evil.example/echo", "127.0.0.1", 403),
                ("ftp://nas/echo", "nas", 404),
                ("http:/echo", "nas", 404),
            ] {
                let request = format!("GET {target} HTTP/1.1\r\nHost: {host}\r\n\r\n");
                let (head, _) = server.ask(&request).await;
                let status = format!("HTTP/1.1 {status} ");
                assert!(head.starts_with(&status), "{request}{head}");
            }
            let list = format!("GET http://nas:1/stream?{link}&m3u HTTP/1.1\r\nHost: b\r\n\r\n");
            let list = String::from_utf8(server.ask(&list).await.1).unwrap();
            assert!(list.contains("\nhttp://nas:1/stream/e9.mp4?"), "{list}");
        });
    }

    #[test]
    fn the_speed_can_be_measured() {
        run(async {
            let server = Server::new(Directory::new(), Some("me:x"));
            let mut client = Client::new(server.address).await;
            for (method, path, account, status, sent) in [
                ("GET", "/download/3", "bWU6eA==", 200, 3 << 20),
                ("HEAD", "/download/17592186044415", "bWU6eA==", 200, 0),
                ("GET", "/download/0", "bWU6eA==", 200, 0),
                ("GET", "/download/17592186044416", "bWU6eA==", 400, 43),
                ("GET", "/download/-1", "bWU6eA==", 400, 43),
                ("GET", "/download/3", "", 401, 0),
            ] {
                let account = match account {
                    "" => String::new(),
                    account => format!("Authorization: Basic {account}\r\n"),
                };
                client
                    .send(format!("{method} {path} HTTP/1.1\r\n{account}\r\n"))
                    .await;
                let head = client.head().await;
                let status = format!("HTTP/1.1 {status} ");
                assert!(head.starts_with(&status), "{path} {head}");
                let body = client.body(sent).await;
                assert!(status != "HTTP/1.1 200 " || body.iter().all(|&byte| byte == 0));
            }
            assert_eq!(server.app.counters.get().sent, (3 << 20) + 2 * 43);
        });
    }

    #[test]
    fn a_request_without_an_answer_counts_no_bytes() {
        run(async {
            let (server, link) = start().await;
            let before = server.app.counters.get();
            let mut client = Client::new(server.address).await;
            let play = format!("GET /stream?{link}&index=1&play HTTP/1.1\r\n\r\n");
            client.send(play).await;
            let sent = length(&client.head().await);
            client.body(sent).await;
            client
                .send("POST /torrents HTTP/1.1\r\nContent-Length: 9\r\n\r\n{")
                .await;
            drop(client);
            while !server.app.connections.borrow().open.is_empty() {
                sleep(Duration::from_millis(10)).await;
            }
            let after = server.app.counters.get();
            assert_eq!(after.requests - before.requests, 2);
            assert_eq!(after.ok - before.ok, 1);
            assert_eq!(after.sent - before.sent, sent as u64);
        });
    }

    #[test]
    fn forms_that_do_not_come_do_not_hold_up_another() {
        run(async {
            let (server, _) = start().await;
            let form = form(&[], &show());
            let mut stuck = Vec::new();
            for _ in 0..2 {
                let mut client = Client::new(server.address).await;
                client.send(&form[..form.len() - 1]).await;
                stuck.push(client);
            }
            tokio::task::yield_now().await;
            let asked = timeout(Duration::from_secs(5), server.ask(&form)).await;
            let (head, _) = asked.expect("the form waits for those of others");
            assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        });
    }

    /// Unlike requests sent ahead, a form may be long, and it comes while it waits for its turn.
    #[test]
    fn a_large_form_comes_while_it_waits_for_its_turn() {
        run(async {
            let (server, _) = start().await;
            let padding = "x".repeat(2 << 20);
            let form = form(&[("padding", &padding)], &show());
            let (all, last) = form.split_at(form.len() - 1);
            let mut stuck = Vec::new();
            for _ in 0..2 {
                let mut client = Client::new(server.address).await;
                client.send(all).await;
                stuck.push(client);
            }
            let others = async {
                sleep(Duration::from_millis(200)).await;
                for client in &mut stuck {
                    client.send(last).await;
                    assert!(client.head().await.starts_with("HTTP/1.1 200 OK\r\n"));
                }
            };
            let ((head, _), ()) = tokio::join!(server.ask(&form), others);
            assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        });
    }

    #[test]
    fn guessing_a_password_takes_long_for_the_guesser_alone() {
        run(async {
            let server = Server::new(Directory::new(), Some("me:x"));
            let list = r#"{"action":"list"}"#;
            let ask = |header: &str| {
                let length = list.len();
                let head = format!("POST /torrents HTTP/1.1\r\nContent-Length: {length}\r\n");
                format!("{head}{header}\r\n{list}")
            };
            let mut guesser = Client::new(server.address).await;
            let start = Instant::now();
            guesser.send(ask("Authorization: Basic bWU6eQ==\r\n")).await;
            sleep(Duration::from_millis(50)).await;
            // Neither is one that has yet to ask its user.
            for (header, status) in [("Authorization: Basic bWU6eA==\r\n", 200), ("", 401)] {
                let (head, _) = server.ask(ask(header)).await;
                assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{head}");
            }
            assert!(start.elapsed() < api::WRONG);
            assert!(guesser.head().await.starts_with("HTTP/1.1 401 "));
            assert!(start.elapsed() >= api::WRONG);
        });
    }

    #[test]
    fn requests_are_answered_in_the_order_they_come() {
        run(async {
            let (server, link) = start().await;
            let address = server.address;
            let mut client = Client::new(address).await;
            let get = |range| {
                format!("GET /stream?{link}&index=2&play HTTP/1.1\r\nRange: bytes={range}\r\n\r\n")
            };
            // The next request is there before the first is done with, and then half of a third.
            client.send([get("0-79999"), get("8-11")].concat()).await;
            client.send(&get("4-7")[..40]).await;
            let film = film();
            for range in [0..80_000, 8..12] {
                let head = client.head().await;
                assert!(client.body(length(&head)).await == film[range]);
            }
            client.send(&get("4-7")[40..]).await;
            let head = client.head().await;
            assert_eq!(client.body(length(&head)).await, film[4..8]);
        });
    }

    #[test]
    fn a_torrent_is_added_by_a_form() {
        run(async {
            let (server, _) = start().await;
            let mut client = Client::new(server.address).await;
            client.send(form(&[], &show())).await;
            let head = client.head().await;
            assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
            client.body(length(&head)).await;
            client.send(form(&[], b"d4:infodee")).await;
            let head = client.head().await;
            assert!(head.starts_with("HTTP/1.1 400"), "{head}");
            assert!(client.body(length(&head)).await.starts_with(b"{\"error\":"));
            // A client that waits for leave to send the body gets it.
            let form = form(&[], &show());
            let split = form.windows(4).position(|end| end == b"\r\n\r\n").unwrap();
            client.send(&form[..split]).await;
            client.send("\r\nExpect: 100-continue\r\n\r\n").await;
            assert_eq!(client.head().await, "HTTP/1.1 100 Continue\r\n\r\n");
            client.send(&form[split + 4..]).await;
            assert!(client.head().await.starts_with("HTTP/1.1 200 OK\r\n"));
        });
    }

    #[test]
    fn bad_requests_are_told_apart() {
        run(async {
            let (server, link) = start().await;
            let address = server.address;
            for (request, status, stays) in [
                ("GET /x HTTP/1.1\r\n\r\n".to_string(), 404, true),
                ("GET /x HTTP/1.0\r\n\r\n".to_string(), 404, false),
                (
                    "GET /x HTTP/1.1\r\nConnection: close\r\n\r\n".to_string(),
                    404,
                    false,
                ),
                (
                    "GET /x HTTP/1.1\r\nContent-Length: 5\r\n\r\nhello".to_string(),
                    404,
                    false,
                ),
                ("PUT /stream HTTP/1.1\r\n\r\n".to_string(), 405, true),
                (
                    "GET /torrent/upload HTTP/1.1\r\n\r\n".to_string(),
                    405,
                    true,
                ),
                ("GET /stream?play HTTP/1.1\r\n\r\n".to_string(), 400, true),
                (
                    format!("GET /stream?{link}&play HTTP/1.1\r\n\r\n"),
                    400,
                    true,
                ),
                (
                    format!("GET /play/{}/1 HTTP/1.1\r\n\r\n", "0".repeat(40)),
                    404,
                    true,
                ),
                ("GET /x HTTP/2.0\r\n\r\n".to_string(), 505, false),
                ("GET /\r\n\r\n".to_string(), 400, false),
                (
                    "GET /x HTTP/1.1\r\nContent-Length: x\r\n\r\n".to_string(),
                    400,
                    false,
                ),
                (
                    "GET /x HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n".to_string(),
                    400,
                    false,
                ),
                (
                    "POST /torrent/upload HTTP/1.1\r\nTransfer-Encoding: gzip\r\n\r\n".to_string(),
                    501,
                    false,
                ),
                (
                    "POST /torrents HTTP/1.1\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n".to_string(),
                    501,
                    false,
                ),
                (
                    "POST /torrents HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\nx\r\n".to_string(),
                    400,
                    false,
                ),
                (
                    "POST /torrents HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\nfffffff\r\n".to_string(),
                    413,
                    false,
                ),
                (
                    "POST /torrents HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n".to_string(),
                    400,
                    true,
                ),
                (
                    "GET /echo HTTP/1.1\r\nHost: evil.example\r\n\r\n".to_string(),
                    403,
                    true,
                ),
                (
                    "POST /torrent/upload HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n".to_string(),
                    413,
                    false,
                ),
                (
                    "POST /torrent/upload HTTP/1.1\r\nContent-Length: 1\r\n\r\nx".to_string(),
                    400,
                    true,
                ),
                (
                    format!("GET /{} HTTP/1.1\r\n\r\n", "x".repeat(40 << 10)),
                    431,
                    false,
                ),
            ] {
                let mut client = Client::new(address).await;
                client.send(&request).await;
                let head = client.head().await;
                let shown = &request[..request.len().min(80)];
                assert!(
                    head.starts_with(&format!("HTTP/1.1 {status} ")),
                    "{shown}\n{head}"
                );
                client.body(length(&head)).await;
                let connection = if stays { "keep-alive" } else { "close" };
                assert!(
                    head.contains(&format!("Connection: {connection}\r\n")),
                    "{shown}\n{head}"
                );
                match stays {
                    true => {
                        client.send("GET /x HTTP/1.1\r\n\r\n").await;
                        assert!(client.head().await.starts_with("HTTP/1.1 404"), "{shown}");
                    }
                    false => assert!(client.is_closed().await, "{shown}"),
                }
            }
        });
    }

    /// What comes after a request is mostly the next one, but may be all there is.
    #[test]
    fn clients_that_leave_while_they_wait_are_noticed() {
        run(async {
            let server = Server::new(Directory::new(), None);
            // Nobody has this torrent: there will be no data to send.
            let (head, _) = server.ask(form(&[], &show())).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let hash = hex(&server.engine.list()[0].hash);
            let play = format!("GET /play/{hash}/1 HTTP/1.1\r\n\r\n");
            // As much as is kept of what a client sends ahead would hide its end.
            for ahead in [1, 1, MAX_HEAD] {
                let mut client = Client::new(server.address).await;
                client.send(&play).await;
                assert_eq!(length(&client.head().await), 200_000);
                client.send("G".repeat(ahead)).await;
                assert!(!server.app.connections.borrow().open.is_empty());
            }
            // Nor has anybody this one, and there is a body that nobody reads.
            let magnet = "ab".repeat(20);
            let mut client = Client::new(server.address).await;
            client
                .send(format!(
                    "GET /stream?link={magnet}&play HTTP/1.1\r\nContent-Length: 1\r\n\r\n"
                ))
                .await;
            while server.engine.list().len() < 2 {
                sleep(Duration::from_millis(10)).await;
            }
            drop(client);
            while !server.app.connections.borrow().open.is_empty() {
                sleep(Duration::from_millis(10)).await;
            }
        });
    }
}

#[cfg(test)]
mod route_tests {
    use super::*;

    #[test]
    fn requests_are_counted_by_the_start_of_their_path() {
        for (target, name) in [
            ("/", "page"),
            ("/stream/film.mkv?link=x&play", "stream"),
            ("/play/hash/1", "stream"),
            ("/playlistall/all.m3u", "playlist"),
            ("/torrents", "torrents"),
            ("/api/stats/peers", "api"),
            ("/metrics", "metrics"),
            ("/favicon.ico", "other"),
        ] {
            assert_eq!(ROUTES[route(target)], name, "{target}");
        }
    }
}
