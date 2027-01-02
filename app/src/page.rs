//! The web interface: one page that has its scripts and styles in it, and what a system needs to
//! keep it among its applications.

use std::cell::OnceCell;
use std::io;

use rustls::crypto::ring::cipher_suite::TLS13_AES_128_GCM_SHA256;
use tsr_wire::head::Request;

use crate::access::base64;
use crate::http::{Connection, Head};

/// Lets the page run the scripts in it and none that got in later, and talk to this server only: so
/// a decoder in WASM can come from nowhere else either.
/// Posters are from anywhere, and subtitles are blobs the page has made.
const POLICY: &str = concat!(
    "default-src 'none'; script-src ",
    include_str!("../ui/dist/scripts.txt"),
    " 'wasm-unsafe-eval'; style-src 'unsafe-inline'; img-src 'self' http: https: data:; \
     media-src 'self' blob:; connect-src 'self'; manifest-src 'self'; base-uri 'none'; \
     form-action 'none'; frame-ancestors 'none'"
);
/// What is in gzip begins with it.
const GZIP: &[u8] = b"\x1f\x8b";
/// Path, type and content. What gzip makes smaller is there only so, from app/ui/embed.ts, and is sent
/// so to everyone: no browser does without it, and to unpack it here would take code and memory.
const FILES: [(&str, &str, &[u8]); 8] = [
    (
        "/",
        "text/html; charset=utf-8",
        include_bytes!("../ui/dist/index.html.gz"),
    ),
    (
        "/manifest.webmanifest",
        "application/manifest+json",
        include_bytes!("page/manifest.json"),
    ),
    ("/icon.png", "image/png", include_bytes!("page/icon.png")),
    // Only asked for when a film has such a sound and the browser does not know it.
    (
        "/ac3.wasm",
        "application/wasm",
        include_bytes!("../ui/dist/ac3.wasm.gz"),
    ),
    (
        "/dts.wasm",
        "application/wasm",
        include_bytes!("../ui/dist/dts.wasm.gz"),
    ),
    // app/dancers makes them, and features/dancers/unpack.ts knows what is in them.
    (
        "/dancers/cyber.pack",
        "application/octet-stream",
        include_bytes!("../ui/dist/dancers/cyber.pack"),
    ),
    (
        "/dancers/goth.pack",
        "application/octet-stream",
        include_bytes!("../ui/dist/dancers/goth.pack"),
    ),
    (
        "/dancers/sport.pack",
        "application/octet-stream",
        include_bytes!("../ui/dist/dancers/sport.pack"),
    ),
];

pub struct File {
    path: &'static str,
    kind: &'static str,
    bytes: &'static [u8],
    /// Not before somebody asks: to make it of the decoder is to load all of that into memory.
    tag: OnceCell<String>,
}

impl File {
    fn tag(&self) -> &str {
        self.tag
            .get_or_init(|| format!("\"{}\"", sha256(self.bytes)))
    }
}

pub struct Page {
    files: [File; FILES.len()],
}

impl Page {
    pub fn new() -> Page {
        Page {
            files: FILES.map(|(path, kind, bytes)| File {
                path,
                kind,
                bytes,
                tag: OnceCell::new(),
            }),
        }
    }

    pub fn file(&self, path: &str) -> Option<&File> {
        self.files.iter().find(|file| file.path == path)
    }

    pub async fn answer(
        &self,
        to: &mut Connection,
        request: &Request,
        file: &File,
    ) -> io::Result<()> {
        let common = |status| {
            Head::new(status)
                .header("ETag", file.tag())
                .header("Cache-Control", "no-cache")
                .header("Content-Security-Policy", POLICY)
                .header("X-Frame-Options", "DENY")
                .header("X-Content-Type-Options", "nosniff")
                .header("Referrer-Policy", "no-referrer")
        };
        let known = request.header("if-none-match").unwrap_or_default();
        // A proxy that compresses the page makes the tag a weak one.
        if known.strip_prefix(b"W/").unwrap_or(known) == file.tag().as_bytes() {
            return to.respond_head(&common(304)).await;
        }
        let mut head = common(200).header("Content-Type", file.kind);
        if file.bytes.starts_with(GZIP) {
            head = head.header("Content-Encoding", "gzip");
        }
        to.respond(head, file.bytes).await
    }
}

fn sha256(bytes: &[u8]) -> String {
    let rustls::SupportedCipherSuite::Tls13(suite) = TLS13_AES_128_GCM_SHA256 else {
        unreachable!("it is a suite of TLS 1.3");
    };
    base64(suite.common.hash_provider.hash(bytes).as_ref())
}
