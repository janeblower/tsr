//! Reading the head of an HTTP/1.x request from a client or of a response from a server.

use std::fmt;

/// The most a head may take. Players put whole magnet links in the request target.
pub const MAX_HEAD: usize = 32 << 10;

/// Header fields in arrival order, names as sent; a value is bytes, in no particular encoding.
type Headers = Vec<(String, Vec<u8>)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The head is longer than [`MAX_HEAD`].
    TooLarge,
    /// The first line names an HTTP version other than 1.x.
    BadVersion,
    /// The first line is not `METHOD TARGET VERSION`, or `VERSION STATUS TEXT` of a response.
    BadStart,
    /// A header line is not `Name: value`.
    BadHeader,
    DuplicateHost,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::TooLarge => "HTTP head too large",
            Error::BadVersion => "unsupported HTTP version",
            Error::BadStart => "malformed first line of an HTTP message",
            Error::BadHeader => "malformed HTTP header",
            Error::DuplicateHost => "duplicate Host header",
        })
    }
}

impl std::error::Error for Error {}

/// A head and how many bytes of the buffer it took; `None` while its end has not arrived.
type Read<T> = Result<Option<(T, usize)>, Error>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// The request target as written, bytes outside ASCII percent-encoded.
    pub target: String,
    /// The minor version: 0 or 1, or what a later 1.x client says.
    pub minor: u8,
    pub headers: Headers,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Headers,
}

/// The first value of the header `name`, written in lower or upper case.
fn first<'a>(headers: &'a Headers, name: &str) -> Option<&'a [u8]> {
    all(headers, name).next()
}

fn all<'a>(headers: &'a Headers, name: &str) -> impl DoubleEndedIterator<Item = &'a [u8]> {
    headers
        .iter()
        .filter(move |(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_slice())
}

impl Request {
    /// The first value of a header, named in any case.
    pub fn header(&self, name: &str) -> Option<&[u8]> {
        first(&self.headers, name)
    }

    /// Every value of a header, in order.
    pub fn header_all(&self, name: &str) -> impl DoubleEndedIterator<Item = &[u8]> {
        all(&self.headers, name)
    }

    /// Whether any value of `name` has `token` in its comma-separated list.
    pub fn has_token(&self, name: &str, token: &str) -> bool {
        all(&self.headers, name).any(|value| {
            value.split(|&byte| byte == b',').any(|candidate| {
                candidate
                    .trim_ascii()
                    .eq_ignore_ascii_case(token.as_bytes())
            })
        })
    }

    /// Whether the connection stays open after this request: the client asked for it, and the
    /// body has no other framing that a front end could have gone by (RFC 9112, section 6.1).
    pub fn keep_alive(&self) -> bool {
        let http10 = self.minor == 0;
        if self.header("transfer-encoding").is_some()
            && (http10 || self.header("content-length").is_some())
        {
            return false;
        }
        match http10 {
            true => self.has_token("connection", "keep-alive"),
            false => !self.has_token("connection", "close"),
        }
    }

    /// Reads the request head `buffer` starts with. `seen` is how much of the buffer earlier
    /// calls have searched for its end: 0 for a new head, then left to this function, so a head
    /// that comes byte by byte is not read from the start each time.
    pub fn parse(buffer: &[u8], seen: &mut usize) -> Read<Request> {
        let Some((start, end)) = find(buffer, seen)? else {
            return Ok(None);
        };
        let mut lines = Lines(&buffer[start..end]);
        let (method, target, version) = request_line(lines.next().ok_or(Error::BadStart)?)?;
        let mut headers = Headers::new();
        for line in lines {
            // Folded lines are how requests are smuggled past a proxy: servers refuse them.
            if line.starts_with(b" ") || line.starts_with(b"\t") {
                return Err(Error::BadHeader);
            }
            push(&mut headers, line, false)?;
        }
        // So is a second `Host`: the two ends may go by different ones.
        if all(&headers, "host").nth(1).is_some() {
            return Err(Error::DuplicateHost);
        }
        let request = Request {
            method,
            target,
            minor: version,
            headers,
        };
        Ok(Some((request, end)))
    }
}

impl Response {
    /// The first value of a header, named in any case.
    pub fn header(&self, name: &str) -> Option<&[u8]> {
        first(&self.headers, name)
    }

    /// Every value of a header, in order.
    pub fn header_all(&self, name: &str) -> impl Iterator<Item = &[u8]> {
        all(&self.headers, name)
    }

    /// Reads the response head `buffer` starts with; `seen` as in [`Request::parse`].
    pub fn parse(buffer: &[u8], seen: &mut usize) -> Read<Response> {
        let Some((start, end)) = find(buffer, seen)? else {
            return Ok(None);
        };
        let mut lines = Lines(&buffer[start..end]);
        let mut words = lines
            .next()
            .ok_or(Error::BadStart)?
            .splitn(3, |&byte| byte == b' ');
        let minor = version(words.next().ok_or(Error::BadStart)?)?;
        let status = words
            .next()
            .filter(|code| code.len() == 3 && code.iter().all(u8::is_ascii_digit))
            .and_then(|code| std::str::from_utf8(code).ok()?.parse().ok())
            .ok_or(Error::BadStart)?;
        let mut headers = Headers::new();
        for line in lines {
            push(&mut headers, line, true)?;
        }
        if minor == 0 {
            // HTTP/1.0 has no transfer codings, whatever its head says.
            headers.retain(|(name, _)| !name.eq_ignore_ascii_case("transfer-encoding"));
        }
        Ok(Some((Response { status, headers }, end)))
    }
}

/// Where the head starts, past the empty lines a client may send before it, and where it ends,
/// with the empty line that ends it.
fn find(buffer: &[u8], seen: &mut usize) -> Result<Option<(usize, usize)>, Error> {
    let mut start = 0;
    while buffer[start..].starts_with(b"\r\n") {
        start += 2;
    }
    let limit = buffer.len().min(MAX_HEAD);
    // An ending cut by the last read is found from its first byte.
    let from = seen.saturating_sub(2).max(start).min(limit);
    let end = buffer[from..limit]
        .iter()
        .enumerate()
        .filter(|&(_, &byte)| byte == b'\n')
        .find_map(|(at, _)| {
            let after = from + at + 1;
            match &buffer[after..limit] {
                [b'\n', ..] => Some(after + 1),
                [b'\r', b'\n', ..] => Some(after + 2),
                _ => None,
            }
        });
    *seen = limit;
    match end {
        Some(end) => Ok(Some((start, end))),
        None if buffer.len() >= MAX_HEAD => Err(Error::TooLarge),
        None => Ok(None),
    }
}

/// The lines of a whole head up to the empty one. A bare `\n` ends a line too, as Go reads it.
struct Lines<'a>(&'a [u8]);

impl<'a> Iterator for Lines<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let (line, rest) = self.0.split_once(|&byte| byte == b'\n')?;
        self.0 = rest;
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        (!line.is_empty()).then_some(line)
    }
}

fn request_line(line: &[u8]) -> Result<(String, String, u8), Error> {
    let mut parts = line.split(|&byte| byte == b' ');
    let (Some(method), Some(target), Some(number), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(Error::BadStart);
    };
    if method.is_empty()
        || !method.iter().all(|&byte| is_token_byte(byte))
        || target.is_empty()
        || target.iter().any(|&byte| byte < 0x21 || byte == 0x7f)
    {
        return Err(Error::BadStart);
    }
    let mut encoded = String::with_capacity(target.len());
    for &byte in target {
        match byte.is_ascii() {
            true => encoded.push(char::from(byte)),
            false => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    let method = String::from_utf8_lossy(method).into_owned();
    Ok((method, encoded, version(number)?))
}

/// The minor version of `HTTP/1.x`.
fn version(text: &[u8]) -> Result<u8, Error> {
    match text {
        [
            b'H',
            b'T',
            b'T',
            b'P',
            b'/',
            b'1',
            b'.',
            minor @ b'0'..=b'9',
        ] => Ok(minor - b'0'),
        [b'H', b'T', b'T', b'P', b'/', ..] => Err(Error::BadVersion),
        _ => Err(Error::BadStart),
    }
}

/// Adds `line` to `headers`. A `lenient` reader, that of responses, takes what Go's
/// `net/textproto` takes: a line that starts with a blank continues the last value, and a name
/// keeps the spaces before its colon, so `Content-Length : 5` frames nothing.
fn push(headers: &mut Headers, line: &[u8], lenient: bool) -> Result<(), Error> {
    if line.iter().any(|b| b.is_ascii_control() && *b != b'\t') {
        return Err(Error::BadHeader);
    }
    if line.starts_with(b" ") || line.starts_with(b"\t") {
        let (_, value) = headers.last_mut().ok_or(Error::BadHeader)?;
        if !value.is_empty() {
            value.push(b' ');
        }
        value.extend_from_slice(trim(line));
        return Ok(());
    }
    let (name, value) = line
        .split_once(|&byte| byte == b':')
        .ok_or(Error::BadHeader)?;
    let named = |&byte: &u8| is_token_byte(byte) || lenient && byte == b' ';
    if name.is_empty() || !name.iter().all(named) {
        return Err(Error::BadHeader);
    }
    headers.push((
        String::from_utf8_lossy(name).into_owned(),
        trim(value).to_vec(),
    ));
    Ok(())
}

/// RFC 9110 `tchar`.
fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

/// Strips the spaces and tabs around a header value.
fn trim(mut value: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] | [rest @ .., b' ' | b'\t'] = value {
        value = rest;
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(buffer: &[u8]) -> Read<Request> {
        Request::parse(buffer, &mut 0)
    }

    fn done(buffer: &[u8]) -> (Request, usize) {
        request(buffer).unwrap().expect("a whole head")
    }

    #[test]
    fn a_request_is_read_up_to_its_body() {
        let wire = b"\r\n\r\nGET /stream/a?link=b HTTP/1.1\r\nHost: a:80\r\nX:  one \t\r\nx: two\r\n\r\nbody";
        let (request, used) = done(wire);
        assert_eq!(&wire[used..], b"body");
        assert_eq!(
            (&*request.method, &*request.target, request.minor),
            ("GET", "/stream/a?link=b", 1)
        );
        assert_eq!(request.header("HOST"), Some(&b"a:80"[..]));
        assert_eq!(request.header("x"), Some(&b"one"[..]));
        assert_eq!(request.header("y"), None);
        assert_eq!(request.headers.len(), 3);
    }

    /// Whatever the reads cut, the head is the same and ends at the same byte.
    #[test]
    fn a_head_may_come_in_pieces() {
        for wire in [
            &b"GET / HTTP/1.1\r\nHost: a\r\n\r\nrest"[..],
            b"GET / HTTP/1.1\nHost: a\n\nrest",
            b"GET / HTTP/1.1\r\nHost: a\n\r\nrest",
            b"\r\n\r\nGET / HTTP/1.1\r\nHost: a\r\n\r\nrest",
        ] {
            let whole = done(wire);
            for step in 1..wire.len() {
                let mut seen = 0;
                let read = (step..wire.len() + step).step_by(step).find_map(|end| {
                    Request::parse(&wire[..end.min(wire.len())], &mut seen).unwrap()
                });
                assert_eq!(read.as_ref(), Some(&whole), "step {step}");
            }
            for end in 0..whole.1 {
                assert_eq!(request(&wire[..end]), Ok(None), "cut at {end}");
            }
        }
    }

    #[test]
    fn what_is_not_a_request_is_refused() {
        for (line, error) in [
            ("GET / HTTP/2.0", Error::BadVersion),
            ("GET / HTTP/0.9", Error::BadVersion),
            ("GET / HTTP/1.10", Error::BadVersion),
            ("GET / HTTP/1", Error::BadVersion),
            ("GET / http/1.1", Error::BadStart),
            ("GET /", Error::BadStart),
            ("GET / HTTP/1.1 extra", Error::BadStart),
            ("GET  HTTP/1.1", Error::BadStart),
            (" / HTTP/1.1", Error::BadStart),
            ("G\u{e9}T / HTTP/1.1", Error::BadStart),
            ("GET /\x01 HTTP/1.1", Error::BadStart),
            ("GET /\t HTTP/1.1", Error::BadStart),
            ("GET /\x7f HTTP/1.1", Error::BadStart),
            ("GET / HTTP/1.1\r\nno colon", Error::BadHeader),
            ("GET / HTTP/1.1\r\nBad Name: x", Error::BadHeader),
            ("GET / HTTP/1.1\r\nName : x", Error::BadHeader),
            ("GET / HTTP/1.1\r\n: x", Error::BadHeader),
            ("GET / HTTP/1.1\r\nA: b\r\n c", Error::BadHeader),
            ("GET / HTTP/1.1\r\nA: b\rc", Error::BadHeader),
            ("GET / HTTP/1.1\r\nA: \0", Error::BadHeader),
            ("GET / HTTP/1.1\r\nA: \x0bb", Error::BadHeader),
            ("GET / HTTP/1.1\r\nHost: a\r\nhost: b", Error::DuplicateHost),
        ] {
            let wire = format!("{line}\r\n\r\n");
            assert_eq!(request(wire.as_bytes()), Err(error), "{line:?}");
        }
    }

    #[test]
    fn values_and_targets_are_bytes() {
        let (request, _) = done(b"GET /\xe9?b HTTP/1.1\r\nX: \xe9\xff\r\n\r\n");
        assert_eq!(request.target, "/%E9?b");
        assert_eq!(request.header("x"), Some(&b"\xe9\xff"[..]));
    }

    #[test]
    fn heads_are_bounded() {
        let head = |fill: usize| {
            let start = "GET / HTTP/1.1\r\nX: ";
            format!("{start}{}\r\n\r\n", "x".repeat(fill - start.len() - 4))
        };
        assert_eq!(done(head(MAX_HEAD).as_bytes()).1, MAX_HEAD);
        assert_eq!(request(head(MAX_HEAD + 1).as_bytes()), Err(Error::TooLarge));
        assert_eq!(request(&[b'a'; MAX_HEAD]), Err(Error::TooLarge));
        assert_eq!(request(&b"\r\n".repeat(MAX_HEAD)), Err(Error::TooLarge));
    }

    #[test]
    fn keep_alive_follows_the_version() {
        for (head, expected) in [
            ("1.1", true),
            ("1.1\r\nConnection: x, Close", false),
            ("1.0", false),
            ("1.0\r\nConnection: Keep-Alive", true),
            ("1.1\r\nTransfer-Encoding: chunked", true),
            (
                "1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 5",
                false,
            ),
            (
                "1.0\r\nConnection: keep-alive\r\nTransfer-Encoding: chunked",
                false,
            ),
        ] {
            let (request, _) = done(format!("POST / HTTP/{head}\r\n\r\n").as_bytes());
            assert_eq!(request.keep_alive(), expected, "{head:?}");
        }
    }

    #[test]
    fn a_response_is_read_as_go_reads_it() {
        let read = |wire: &[u8]| Response::parse(wire, &mut 0);
        let wire = b"HTTP/1.1 404 \xe9t\xe9\r\nX: a\r\n  b\r\nContent-Length : 3\r\n\r\nbody";
        let (response, used) = read(wire).unwrap().unwrap();
        assert_eq!((response.status, &wire[used..]), (404, &b"body"[..]));
        assert_eq!(response.header("x"), Some(&b"a b"[..]));
        assert_eq!(response.header("content-length"), None);
        let (response, _) = read(b"HTTP/1.0 200\r\nTransfer-Encoding: chunked\r\n\r\n")
            .unwrap()
            .unwrap();
        assert_eq!((response.status, response.headers.len()), (200, 0));
        for (wire, error) in [
            ("garbage", Error::BadStart),
            ("HTTP/2 200 OK", Error::BadVersion),
            ("HTTP/1.1", Error::BadStart),
            ("HTTP/1.1 2000 OK", Error::BadStart),
            ("HTTP/1.1 +20 OK", Error::BadStart),
            ("HTTP/1.1 200 OK\r\n folded", Error::BadHeader),
        ] {
            let wire = format!("{wire}\r\n\r\n");
            assert_eq!(read(wire.as_bytes()), Err(error), "{wire:?}");
        }
    }
}
