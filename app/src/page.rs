//! The web interface: one page that has its scripts and styles in it, and what a system needs to
//! keep it among its applications.

use std::cell::OnceCell;
use std::io;

use rustls::crypto::ring::cipher_suite::TLS13_AES_128_GCM_SHA256;
use tsr_wire::head::Request;

use crate::access::base64;
use crate::http::{Connection, Head};

const PAGE: &str = include_str!("../ui/dist/index.html");
/// Path, type and content.
const FILES: [(&str, &str, &[u8]); 12] = [
    ("/", "text/html; charset=utf-8", PAGE.as_bytes()),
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
        include_bytes!("../sound/ac3.wasm"),
    ),
    (
        "/dts.wasm",
        "application/wasm",
        include_bytes!("../sound/dts.wasm"),
    ),
    // Only asked for by who has turned the dancers on, by the height of a dancer in dots.
    (
        "/dancers/80.json",
        "application/json",
        include_bytes!("page/dancers/80.json"),
    ),
    (
        "/dancers/120.json",
        "application/json",
        include_bytes!("page/dancers/120.json"),
    ),
    (
        "/dancers/160.json",
        "application/json",
        include_bytes!("page/dancers/160.json"),
    ),
    (
        "/dancers/200.json",
        "application/json",
        include_bytes!("page/dancers/200.json"),
    ),
    (
        "/dancers/250.json",
        "application/json",
        include_bytes!("page/dancers/250.json"),
    ),
    (
        "/dancers/320.json",
        "application/json",
        include_bytes!("page/dancers/320.json"),
    ),
    (
        "/dancers/400.json",
        "application/json",
        include_bytes!("page/dancers/400.json"),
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
    policy: String,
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
            policy: policy(PAGE),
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
                .header("Content-Security-Policy", self.policy.as_str())
                .header("X-Frame-Options", "DENY")
                .header("X-Content-Type-Options", "nosniff")
                .header("Referrer-Policy", "no-referrer")
        };
        let known = request.header("if-none-match").unwrap_or_default();
        // A proxy that compresses the page makes the tag a weak one.
        if known.strip_prefix(b"W/").unwrap_or(known) == file.tag().as_bytes() {
            return to.respond_head(&common(304)).await;
        }
        let head = common(200).header("Content-Type", file.kind);
        to.respond(head, file.bytes).await
    }
}

/// Lets the page run the scripts in it and none that got in later, and talk to this server only: so
/// a decoder in WASM can come from nowhere else either.
/// Posters are from anywhere, and subtitles are blobs the page has made.
fn policy(page: &str) -> String {
    let mut scripts = String::new();
    let mut rest = page;
    while let Some((_, script)) = rest.split_once("<script")
        && let Some((_, script)) = script.split_once('>')
        && let Some((script, after)) = script.split_once("</script>")
    {
        // The browser takes the hash after it has done so.
        let script = script.replace("\r\n", "\n");
        scripts.push_str(&format!(" 'sha256-{}'", sha256(script.as_bytes())));
        rest = after;
    }
    format!(
        "default-src 'none'; script-src{scripts} 'wasm-unsafe-eval'; style-src 'unsafe-inline'; \
         img-src 'self' http: https: data:; media-src 'self' blob:; connect-src 'self'; manifest-src 'self'; \
         base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    )
}

fn sha256(bytes: &[u8]) -> String {
    let rustls::SupportedCipherSuite::Tls13(suite) = TLS13_AES_128_GCM_SHA256 else {
        unreachable!("it is a suite of TLS 1.3");
    };
    base64(suite.common.hash_provider.hash(bytes).as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_scripts_of_the_page_may_run() {
        let page =
            "<script type=\"module\">alert(1)</script><p><script>let a = '<script>';\r\n</script>";
        let policy = policy(page);
        // Of `printf 'alert(1)' | openssl dgst -sha256 -binary | base64`.
        let first = "'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='";
        assert!(
            policy.contains(&format!("script-src {first} 'sha256-")),
            "{policy}"
        );
        assert_eq!(policy.matches("'sha256-").count(), 2);
    }
}
