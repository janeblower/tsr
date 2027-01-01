//! What it takes of S3 to store files: requests signed by AWS Signature Version 4, buckets in the
//! path.

use std::fmt::Write as _;
use std::io::{self, ErrorKind};
use std::time::{Duration, Instant};

use ring::{digest, hmac};
use rustls::CertificateError;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::time::timeout;
use tsr_wire::head::Response;
use tsr_wire::link::hex;
use tsr_wire::url::Url;
use tsr_wire::xml;

use crate::address::Rules;
use crate::clock;
use crate::fetch::{Stream, connect, tls};
use crate::http1::{Body, read_head};
use crate::log::Took;

/// How long the server may take to answer, or to take more of a body.
const STEP: Duration = Duration::from_secs(60);
/// The same for putting the parts of a file together.
const COMPLETE: Duration = Duration::from_secs(600);
/// The longest answer that is not a file: a list of a thousand parts.
const MAX_ANSWER: u64 = 4 << 20;
/// Lists of parts come in as many pages at most: there are no more than 10 000 parts.
const MAX_PAGES: usize = 100;
/// The most of what a server says of an error that is shown.
const MAX_SHOWN: usize = 300;

/// Where files go in S3.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bucket {
    /// `http://` or `https://`, and the host.
    pub endpoint: String,
    pub region: String,
    pub name: String,
    /// What the names of all objects begin with; without slashes around it.
    pub prefix: String,
}

#[derive(Clone, Default)]
pub struct Keys {
    pub access: String,
    pub secret: String,
}

type Reader = BufReader<Box<dyn Stream>>;

/// A part of a file, or a whole one, on its way.
pub struct Upload<'a> {
    bucket: &'a Bucket,
    stream: Box<dyn Stream>,
    name: String,
    begun: Instant,
}

/// A part the server has.
pub struct Part {
    pub number: u32,
    pub size: u64,
    tag: String,
}

/// A text as a part of a path or a query, with `slash` as it is or not.
fn encode(text: &str, slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            b'/' if slash => out.push('/'),
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

/// What a request is signed for.
struct Signed<'a> {
    method: &'a str,
    /// Both encoded, the query in the order of its names.
    path: &'a str,
    query: &'a str,
    host: &'a str,
    date: &'a str,
    /// The hash of the body.
    body: &'a str,
}

impl Signed<'_> {
    /// The `Authorization` header.
    fn sign(&self, region: &str, keys: &Keys) -> String {
        const HEADERS: &str = "host;x-amz-content-sha256;x-amz-date";
        let Signed {
            method,
            path,
            query,
            host,
            date,
            body,
        } = self;
        let request = format!(
            "{method}\n{path}\n{query}\nhost:{host}\nx-amz-content-sha256:{body}\n\
             x-amz-date:{date}\n\n{HEADERS}\n{body}"
        );
        let day = &date[..8];
        let scope = format!("{day}/{region}/s3/aws4_request");
        let request = digest::digest(&digest::SHA256, request.as_bytes());
        let text = format!(
            "AWS4-HMAC-SHA256\n{date}\n{scope}\n{}",
            hex(request.as_ref())
        );
        let sign = |key: &[u8], text: &str| {
            hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), text.as_bytes())
        };
        let mut key = sign(format!("AWS4{}", keys.secret).as_bytes(), day);
        for text in [region, "s3", "aws4_request"] {
            key = sign(key.as_ref(), text);
        }
        let signature = hex(sign(key.as_ref(), &text).as_ref());
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={HEADERS}, Signature={signature}",
            keys.access
        )
    }
}

fn query(pairs: &[(&str, &str)]) -> String {
    let pairs = pairs
        .iter()
        .map(|(name, value)| format!("{name}={}", encode(value, false)));
    pairs.collect::<Vec<_>>().join("&")
}

/// All of the body of an answer.
async fn body(reader: Reader, head: &Response) -> io::Result<String> {
    let mut bytes = Vec::new();
    Body::new(reader, head, MAX_ANSWER)?
        .read_to_end(&mut bytes)
        .await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// What a server says is wrong.
fn failure(status: u16, answer: &str) -> io::Error {
    let kind = match status {
        403 => ErrorKind::PermissionDenied,
        404 => ErrorKind::NotFound,
        _ => ErrorKind::Other,
    };
    let code = xml::text(answer, "Code").unwrap_or_else(|| format!("status {status}"));
    let mut text = match xml::text(answer, "Message") {
        Some(message) => format!("S3: {code}: {message}"),
        None => format!("S3: {code}"),
    };
    text.truncate(text.floor_char_boundary(MAX_SHOWN));
    io::Error::new(kind, text.replace(char::is_control, " "))
}

impl Bucket {
    /// Whether requests can be made of it.
    pub fn check(endpoint: &str) -> Result<(), String> {
        Url::parse(endpoint)?;
        // The URL is without what follows a `#`, but a path would be added after it.
        match endpoint.contains(['?', '#']) {
            true => Err("a query or a # has no place here".to_string()),
            false => Ok(()),
        }
    }

    /// The name of an object as people have it.
    pub fn shown(&self, key: &str) -> String {
        format!("s3://{}/{}", self.name, self.key(key))
    }

    /// Names the server in an error of the connection.
    pub fn at(&self, error: &io::Error) -> io::Error {
        let host = self.endpoint.split_once("//").map_or("", |(_, host)| host);
        let tls = error.get_ref().and_then(|error| error.downcast_ref());
        let text = match tls {
            Some(rustls::Error::InvalidCertificate(
                CertificateError::UnknownIssuer | CertificateError::Other(_),
            )) => "its certificate is not trusted".to_string(),
            _ => error.to_string(),
        };
        io::Error::new(error.kind(), format!("S3 at {host}: {text}"))
    }

    /// Runs `work` with a time limit. Errors S3 answers with are part of its result, not of `Err`.
    pub async fn within<T>(
        &self,
        patience: Duration,
        work: impl Future<Output = io::Result<T>>,
    ) -> io::Result<T> {
        let late = |_| Err(io::Error::new(ErrorKind::TimedOut, "no answer"));
        let done = timeout(patience, work).await.unwrap_or_else(late);
        done.map_err(|error| self.at(&error))
    }

    fn key(&self, name: &str) -> String {
        match self.prefix.as_str() {
            "" => name.to_string(),
            prefix => format!("{prefix}/{name}"),
        }
    }

    /// Sends the head of a request. The body is `length` bytes with this hash, or not signed.
    async fn start(
        &self,
        keys: &Keys,
        method: &str,
        path: &str,
        query: &str,
        more: &str,
        content: Option<(u64, &str)>,
    ) -> io::Result<Box<dyn Stream>> {
        let url = Url::parse(&self.endpoint).map_err(io::Error::other)?;
        let base = url.target.trim_end_matches('/');
        let path = format!("{base}/{}{path}", encode(&self.name, false));
        let host = url.authority();
        let date = clock::date();
        let empty;
        let (length, hash) = match content {
            Some((length, hash)) => (format!("Content-Length: {length}\r\n"), hash),
            None => {
                empty = hex(digest::digest(&digest::SHA256, b"").as_ref());
                (String::new(), empty.as_str())
            }
        };
        let signed = Signed {
            method,
            path: &path,
            query,
            host: &host,
            date: &date,
            body: hash,
        };
        let authorization = signed.sign(&self.region, keys);
        let mark = if query.is_empty() { "" } else { "?" };
        let head = format!(
            "{method} {path}{mark}{query} HTTP/1.1\r\nHost: {host}\r\n\
             User-Agent: TSR/{}\r\nx-amz-content-sha256: {hash}\r\nx-amz-date: {date}\r\n\
             Authorization: {authorization}\r\n{length}{more}Connection: close\r\n\r\n",
            env!("CARGO_PKG_VERSION"),
        );
        // The owner of this server has named it, so it may well be at home.
        let rules = Rules {
            private: true,
            loopback: true,
            v4_only: false,
        };
        let work = async {
            let mut stream = connect(&url, rules, tls()).await?;
            stream.write_all(head.as_bytes()).await?;
            stream.flush().await?;
            Ok(stream)
        };
        self.within(STEP, work).await
    }

    /// Asks for something with a small body or none. The answer may be an error.
    async fn ask(
        &self,
        keys: &Keys,
        method: &str,
        path: &str,
        query: &str,
        content: Option<&str>,
        patience: Duration,
    ) -> io::Result<(Response, String)> {
        let hash = content
            .map(|content| hex(digest::digest(&digest::SHA256, content.as_bytes()).as_ref()));
        let sized = content.zip(hash.as_deref());
        let sized = sized.map(|(content, hash)| (content.len() as u64, hash));
        let begun = Instant::now();
        let mut stream = self.start(keys, method, path, query, "", sized).await?;
        self.within(patience, async {
            stream
                .write_all(content.unwrap_or_default().as_bytes())
                .await?;
            stream.flush().await?;
            let mut reader = BufReader::new(stream);
            let head = read_head(&mut reader).await?;
            let (status, took) = (head.status, Took(begun.elapsed()));
            crate::debug!(
                "storage: {method} s3://{}{path}: {status} in {took}",
                self.name
            );
            let answer = match method {
                "HEAD" => String::new(),
                _ => body(reader, &head).await?,
            };
            Ok((head, answer))
        })
        .await
    }

    fn path(&self, name: &str) -> String {
        format!("/{}", encode(&self.key(name), true))
    }

    /// The length of an object, if there is one.
    pub async fn length(&self, keys: &Keys, name: &str) -> io::Result<Option<u64>> {
        let path = self.path(name);
        let (head, _) = self.ask(keys, "HEAD", &path, "", None, STEP).await?;
        match head.status {
            200 => {
                let length = head.header("content-length");
                let length = length.and_then(|length| std::str::from_utf8(length).ok());
                Ok(length.and_then(|length| length.parse().ok()))
            }
            404 => Ok(None),
            // There is no text with it.
            403 => Err(io::Error::other(
                "S3: access denied: the keys are wrong or may not do this",
            )),
            status => Err(failure(status, "")),
        }
    }

    /// Whether there is an object of this name, or any in this folder if it ends with a slash. This
    /// takes a list: an answer to `HEAD` does not say what is wrong.
    pub async fn is_taken(&self, keys: &Keys, name: &str) -> io::Result<bool> {
        let query = query(&[
            ("list-type", "2"),
            ("max-keys", "1"),
            ("prefix", &self.key(name)),
        ]);
        let (head, answer) = self.ask(keys, "GET", "", &query, None, STEP).await?;
        match head.status {
            // The list is sorted: the object itself comes before longer names.
            200 => Ok(xml::tags(&answer, "Contents")
                .next()
                .is_some_and(|(_, first)| {
                    name.ends_with('/') || xml::text(first, "Key") == Some(self.key(name))
                })),
            status => Err(failure(status, &answer)),
        }
    }

    /// Starts a file that comes in parts. Gives what the parts are to name.
    pub async fn begin(&self, keys: &Keys, name: &str) -> io::Result<String> {
        let path = self.path(name);
        let asked = self.ask(keys, "POST", &path, "uploads=", Some(""), STEP);
        let (head, answer) = asked.await?;
        match (head.status, xml::text(&answer, "UploadId")) {
            (200, Some(id)) => Ok(id),
            (status, _) => Err(failure(status, &answer)),
        }
    }

    /// The parts that came of a file. An error of [`ErrorKind::NotFound`] if it is not one that
    /// comes in parts any more.
    pub async fn parts(&self, keys: &Keys, name: &str, id: &str) -> io::Result<Vec<Part>> {
        let path = self.path(name);
        let mut parts = Vec::new();
        let mut marker = String::from("0");
        for _ in 0..MAX_PAGES {
            let query = query(&[("part-number-marker", &marker), ("uploadId", id)]);
            let (head, answer) = self.ask(keys, "GET", &path, &query, None, STEP).await?;
            if head.status != 200 {
                return Err(failure(head.status, &answer));
            }
            let number = |xml: &str, name| xml::text(xml, name)?.parse::<u64>().ok();
            for (_, part) in xml::tags(&answer, "Part") {
                parts.extend((|| {
                    Some(Part {
                        number: number(part, "PartNumber")?.try_into().ok()?,
                        size: number(part, "Size")?,
                        tag: xml::text(part, "ETag")?,
                    })
                })());
            }
            let next = xml::text(&answer, "NextPartNumberMarker");
            match next.filter(|_| xml::text(&answer, "IsTruncated").as_deref() == Some("true")) {
                Some(next) if next != marker => marker = next,
                _ => return Ok(parts),
            }
        }
        Err(io::Error::other("S3: a list of parts without an end"))
    }

    /// Makes a file of its parts.
    pub async fn complete(
        &self,
        keys: &Keys,
        name: &str,
        id: &str,
        parts: &[Part],
    ) -> io::Result<()> {
        let mut list = String::from("<CompleteMultipartUpload>");
        for Part { number, tag, .. } in parts {
            let tag = xml::escape(tag);
            let _ = write!(
                list,
                "<Part><PartNumber>{number}</PartNumber><ETag>{tag}</ETag></Part>"
            );
        }
        list.push_str("</CompleteMultipartUpload>");
        let (path, query) = (self.path(name), query(&[("uploadId", id)]));
        let asked = self.ask(keys, "POST", &path, &query, Some(&list), COMPLETE);
        let (head, answer) = asked.await?;
        // It may fail after it has begun to answer.
        match head.status == 200 && xml::text(&answer, "Code").is_none() {
            true => Ok(()),
            false => Err(failure(head.status, &answer)),
        }
    }

    /// Drops the parts of a file. Says whether there were any.
    pub async fn abort(&self, keys: &Keys, name: &str, id: &str) -> io::Result<bool> {
        let (path, query) = (self.path(name), query(&[("uploadId", id)]));
        let (head, answer) = self.ask(keys, "DELETE", &path, &query, None, STEP).await?;
        match head.status {
            200..=299 => Ok(true),
            404 => Ok(false),
            status => Err(failure(status, &answer)),
        }
    }

    pub async fn delete(&self, keys: &Keys, name: &str) -> io::Result<()> {
        let path = self.path(name);
        let (head, answer) = self.ask(keys, "DELETE", &path, "", None, STEP).await?;
        match head.status {
            200..=299 | 404 => Ok(()),
            status => Err(failure(status, &answer)),
        }
    }

    /// Whether what is sent is to be hashed before: TLS sees to it that it comes as it was.
    pub fn wants_hash(&self) -> bool {
        !self.endpoint.starts_with("https:")
    }

    /// Starts to send a file, or a part of one.
    pub async fn put(
        &self,
        keys: &Keys,
        name: &str,
        part: Option<(u32, &str)>,
        length: u64,
        hash: Option<digest::Digest>,
    ) -> io::Result<Upload<'_>> {
        let query = match part {
            Some((number, id)) => query(&[("partNumber", &number.to_string()), ("uploadId", id)]),
            None => String::new(),
        };
        let hash = hash.map_or("UNSIGNED-PAYLOAD".to_string(), |hash| hex(hash.as_ref()));
        let content = Some((length, hash.as_str()));
        let path = self.path(name);
        let begun = Instant::now();
        let start = self.start(keys, "PUT", &path, &query, "", content);
        let stream = start.await?;
        Ok(Upload {
            bucket: self,
            stream,
            name: path,
            begun,
        })
    }

    /// Opens an object from a place in it on.
    pub async fn get(
        &self,
        keys: &Keys,
        name: &str,
        from: u64,
        length: u64,
    ) -> io::Result<Body<Box<dyn Stream>>> {
        let range = format!("Range: bytes={from}-{}\r\n", length - 1);
        let path = self.path(name);
        let begun = Instant::now();
        let stream = self.start(keys, "GET", &path, "", &range, None).await?;
        self.within(STEP, async {
            let mut reader = BufReader::new(stream);
            let head = read_head(&mut reader).await?;
            let (status, took) = (head.status, Took(begun.elapsed()));
            crate::debug!(
                "storage: GET s3://{}{path} from {from}: {status} in {took}",
                self.name
            );
            let whole = format!("bytes {from}-{}/{length}", length - 1);
            if head.status == 206 && head.header("content-range") == Some(whole.as_bytes()) {
                return Ok(Ok(Body::new(reader, &head, u64::MAX)?));
            }
            Ok(Err(match head.status {
                // It is not the file that was stored there.
                200 | 206 | 416 => ErrorKind::NotFound.into(),
                status => failure(status, &body(reader, &head).await?),
            }))
        })
        .await?
    }
}

impl Upload<'_> {
    /// Sends more. If the server takes no more, it has said why.
    pub async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let written = self.stream.write_all(bytes);
        self.bucket.within(STEP, written).await
    }

    /// Waits until the server has all of it.
    pub async fn finish(mut self) -> io::Result<()> {
        let answered = async {
            // An error shows in what the server says, if it was sent.
            let _ = self.stream.flush().await;
            let mut reader = BufReader::new(self.stream);
            let head = read_head(&mut reader).await?;
            let (status, took) = (head.status, Took(self.begun.elapsed()));
            crate::debug!(
                "storage: PUT s3://{}{}: {status} in {took}",
                self.bucket.name,
                self.name
            );
            Ok(match head.status {
                200 => Ok(()),
                status => Err(failure(status, &body(reader, &head).await?)),
            })
        };
        self.bucket.within(STEP, answered).await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The examples of the documentation of AWS.
    #[test]
    fn requests_are_signed_as_documented() {
        let keys = Keys {
            access: "AKIAIOSFODNN7EXAMPLE".to_string(),
            secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string(),
        };
        for (query, signature) in [
            (
                "lifecycle=",
                "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543",
            ),
            (
                "max-keys=2&prefix=J",
                "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7",
            ),
        ] {
            let signed = Signed {
                method: "GET",
                path: "/",
                query,
                host: "examplebucket.s3.amazonaws.com",
                date: "20130524T000000Z",
                body: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            };
            let actual = signed.sign("us-east-1", &keys);
            assert!(actual.ends_with(signature), "{query}: {actual}");
        }
    }

    #[test]
    fn a_certificate_nobody_vouches_for_is_told_of_in_words() {
        let bucket = Bucket {
            endpoint: "https://minio:9000".to_string(),
            region: String::new(),
            name: String::new(),
            prefix: String::new(),
        };
        let tls = rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer);
        let error = bucket.at(&io::Error::new(ErrorKind::InvalidData, tls));
        let expected = "S3 at minio:9000: its certificate is not trusted";
        assert_eq!(error.to_string(), expected);
    }

    #[test]
    fn names_are_encoded_byte_by_byte() {
        assert_eq!(encode("a b/я~+", true), "a%20b/%D1%8F~%2B");
        assert_eq!(encode("a/b", false), "a%2Fb");
    }
}
