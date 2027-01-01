//! One `GET` over HTTP or HTTPS, for torrent files and trackers.

use std::io::{self, ErrorKind};
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use rustls::crypto::{CryptoProvider, ring};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tsr_wire::url::Url;

use crate::address::Rules;
use crate::http1::{Body, read_head};
use crate::log::Took;

const REDIRECTS: usize = 5;
/// How long one address of a host may take to answer: there may be others.
const CONNECT: Duration = Duration::from_secs(10);
/// Each takes a thread and a socket, and goes on when nobody waits for it any more.
static LOOKUPS: Semaphore = Semaphore::const_new(64);

/// What was found at an address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fetched {
    Body(Vec<u8>),
    /// The address leads to this `magnet:` link.
    Magnet(String),
}

/// Asks for `url` and follows where it leads. `rules` says for every URL on the way which addresses
/// its host may have. The body is of `max` bytes at most, and all of it takes no longer than
/// `patience`.
pub async fn get(
    url: &str,
    rules: impl Fn(&Url) -> Rules,
    max: u64,
    patience: Duration,
) -> io::Result<Fetched> {
    timeout(patience, follow(url, rules, max, tls())).await?
}

pub(crate) fn tls() -> &'static Arc<ClientConfig> {
    static TLS: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    TLS.get_or_init(|| {
        client(RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        })
    })
}

/// What TLS is made of, here and in the server.
#[expect(
    deprecated,
    reason = "rustls wants aws-lc for its post-quantum keys, which no player has; ring is smaller"
)]
pub fn cryptography() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

fn client(roots: RootCertStore) -> Arc<ClientConfig> {
    let config = ClientConfig::builder_with_provider(cryptography())
        .with_safe_default_protocol_versions()
        .expect("ring serves both versions")
        .with_root_certificates(roots);
    Arc::new(config.with_no_client_auth())
}

fn invalid(text: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, text.into())
}

async fn follow(
    url: &str,
    rules: impl Fn(&Url) -> Rules,
    max: u64,
    tls: &Arc<ClientConfig>,
) -> io::Result<Fetched> {
    let mut url =
        Url::parse(&escape(url)).map_err(|error| io::Error::new(ErrorKind::Unsupported, error))?;
    for _ in 0..=REDIRECTS {
        let mut stream = connect(&url, rules(&url), tls).await?;
        let request = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: TSR/{}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
            url.target,
            url.authority(),
            env!("CARGO_PKG_VERSION"),
        );
        stream.write_all(request.as_bytes()).await?;
        stream.flush().await?;
        let mut reader = BufReader::new(stream);
        let head = read_head(&mut reader).await?;
        match head.status {
            200 => {
                let mut body = Vec::new();
                Body::new(reader, &head, max)?
                    .read_to_end(&mut body)
                    .await?;
                return Ok(Fetched::Body(body));
            }
            301 | 302 | 303 | 307 | 308 => {
                let to = head.header("location").map(String::from_utf8_lossy);
                let to = to.ok_or_else(|| invalid("redirect to nowhere"))?;
                let magnet = |scheme: &str| scheme.eq_ignore_ascii_case("magnet:");
                if to.get(..7).is_some_and(magnet) {
                    return Ok(Fetched::Magnet(to.into_owned()));
                }
                let next = Url::parse(&url.join(&escape(&to))).map_err(invalid)?;
                crate::debug!("fetch {}: leads to {}", url.endpoint(), next.endpoint());
                url = next;
            }
            status => return Err(invalid(format!("status {status}"))),
        }
    }
    Err(invalid("too many redirects"))
}

/// Sites write names of files into addresses as they are.
fn escape(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for byte in url.bytes() {
        match byte {
            b' ' | 0x80.. => out.push_str(&format!("%{byte:02X}")),
            _ => out.push(char::from(byte)),
        }
    }
    out
}

/// The addresses of a host.
pub async fn resolve(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let turn = LOOKUPS.acquire().await.map_err(io::Error::other)?;
    let name = (host.to_owned(), port);
    let lookup = move || {
        let _turn = turn;
        #[cfg(target_os = "linux")]
        if name.0.parse::<std::net::IpAddr>().is_err()
            && let Some(netd) = crate::netd::connect()
        {
            return crate::netd::lookup(netd, &name.0, name.1);
        }
        Ok(name.to_socket_addrs()?.collect())
    };
    let begun = Instant::now();
    let found: io::Result<Vec<SocketAddr>> = spawn_blocking(lookup).await?;
    let took = Took(begun.elapsed());
    match &found {
        Ok(addresses) => crate::debug!("dns {host}: {addresses:?} in {took}"),
        Err(error) => crate::debug!("dns {host}: {error}, in {took}"),
    }
    found
}

pub trait Stream: AsyncRead + AsyncWrite + Unpin {}

impl<T: AsyncRead + AsyncWrite + Unpin> Stream for T {}

pub(crate) async fn connect(
    url: &Url,
    rules: Rules,
    tls: &Arc<ClientConfig>,
) -> io::Result<Box<dyn Stream>> {
    let mut last = io::Error::new(
        ErrorKind::PermissionDenied,
        format!("{} is at an address that is not allowed", url.host),
    );
    for address in resolve(&url.host, url.port).await? {
        if !rules.allow(address.ip()) {
            continue;
        }
        let connected = timeout(CONNECT, TcpStream::connect(address)).await;
        let stream = match connected.unwrap_or_else(|_| Err(ErrorKind::TimedOut.into())) {
            Ok(stream) => stream,
            Err(error) => {
                crate::debug!("fetch {} at {address}: {error}", url.endpoint());
                last = error;
                continue;
            }
        };
        if !url.https {
            return Ok(Box::new(stream));
        }
        let name = ServerName::try_from(url.host.clone()).map_err(io::Error::other)?;
        let connector = TlsConnector::from(Arc::clone(tls));
        return Ok(Box::new(connector.connect(name, stream).await?));
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::ServerConfig;
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    const PEM: &[u8] = include_bytes!("../../../tests/localhost.pem");
    const STAND: Rules = Rules {
        private: false,
        loopback: true,
        v4_only: false,
    };

    fn certificate() -> CertificateDer<'static> {
        CertificateDer::from_pem_slice(PEM).unwrap()
    }

    fn trusting() -> Arc<ClientConfig> {
        let mut roots = RootCertStore::empty();
        roots.add(certificate()).unwrap();
        client(roots)
    }

    /// Answers one connection after another with these, and gives what was asked of it.
    async fn serve(listener: TcpListener, tls: bool, answers: Vec<String>) -> Vec<String> {
        let key = PrivateKeyDer::from_pem_slice(PEM).unwrap();
        let config = ServerConfig::builder_with_provider(cryptography())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate()], key)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let mut asked = Vec::new();
        for answer in answers {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream: Box<dyn Stream> = match tls {
                true => match acceptor.accept(stream).await {
                    Ok(stream) => Box::new(stream),
                    Err(_) => continue,
                },
                false => Box::new(stream),
            };
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                assert!(stream.read_buf(&mut head).await.unwrap() > 0);
            }
            stream.write_all(answer.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
            asked.push(String::from_utf8(head).unwrap());
        }
        asked
    }

    async fn listen() -> (TcpListener, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    fn redirect(to: &str) -> String {
        format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n\r\n")
    }

    const HELLO: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";

    #[tokio::test]
    async fn redirects_are_followed_from_http_to_https() {
        let (plain, port) = listen().await;
        let (secret, secret_port) = listen().await;
        let to = format!("https://localhost:{secret_port}/b/фильм 1.torrent");
        let url = format!("http://127.0.0.1:{port}/a?b=c d");
        let tls = trusting();
        let (fetched, first, second) = tokio::join!(
            follow(&url, |_| STAND, 5, &tls),
            serve(plain, false, vec![redirect("/a/../next"), redirect(&to)]),
            serve(secret, true, vec![HELLO.to_string()]),
        );
        assert_eq!(fetched.unwrap(), Fetched::Body(b"hello".to_vec()));
        assert!(
            first[0].starts_with("GET /a?b=c%20d HTTP/1.1\r\n"),
            "{first:?}"
        );
        assert!(first[1].starts_with("GET /next HTTP/1.1\r\n"), "{first:?}");
        let expected = "GET /b/%D1%84%D0%B8%D0%BB%D1%8C%D0%BC%201.torrent HTTP/1.1\r\n";
        assert!(second[0].starts_with(expected), "{second:?}");
        assert!(second[0].contains(&format!("Host: localhost:{secret_port}\r\n")));
    }

    #[tokio::test]
    async fn a_redirect_may_lead_to_a_magnet() {
        let (listener, port) = listen().await;
        let url = format!("http://127.0.0.1:{port}/");
        let (fetched, _) = tokio::join!(
            get(&url, |_| STAND, 5, CONNECT),
            serve(listener, false, vec![redirect("Magnet:?xt=urn:btih:a")]),
        );
        let expected = Fetched::Magnet("Magnet:?xt=urn:btih:a".to_string());
        assert_eq!(fetched.unwrap(), expected);
    }

    #[tokio::test]
    async fn answers_are_bounded() {
        let long = "HTTP/1.1 200 OK\r\n\r\nhello!".to_string();
        let missing = "HTTP/1.1 404 Not Found\r\n\r\n".to_string();
        for (answers, error) in [
            (vec![long], "exceeds the 5-byte limit"),
            (vec![missing], "status 404"),
            (vec![redirect("/"); REDIRECTS + 1], "too many redirects"),
            (vec![redirect("ftp://a/")], "unsupported protocol"),
            (vec![redirect("//u:p@a/")], "credentials"),
        ] {
            let (listener, port) = listen().await;
            let url = format!("http://127.0.0.1:{port}/");
            let (fetched, _) = tokio::join!(
                get(&url, |_| STAND, 5, CONNECT),
                serve(listener, false, answers),
            );
            let actual = fetched.unwrap_err().to_string();
            assert!(actual.contains(error), "{actual}");
        }
        let (_listener, port) = listen().await;
        let url = format!("http://127.0.0.1:{port}/");
        let patience = Duration::from_millis(50);
        let error = get(&url, |_| STAND, 5, patience).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }

    /// The first address is fine and the next is not: rules hold for every step.
    #[tokio::test]
    async fn no_step_leaves_the_rules() {
        for to in [
            "http://169.254.169.254/",
            "http://[::ffff:10.0.0.1]/",
            "https://192.168.1.1/",
        ] {
            let (listener, port) = listen().await;
            let url = format!("http://127.0.0.1:{port}/");
            let (fetched, _) = tokio::join!(
                get(&url, |_| STAND, 5, CONNECT),
                serve(listener, false, vec![redirect(to)]),
            );
            assert_eq!(
                fetched.unwrap_err().kind(),
                ErrorKind::PermissionDenied,
                "{to}"
            );
        }
        let error = get("http://localhost/", |_| Rules::default(), 5, CONNECT);
        assert_eq!(error.await.unwrap_err().kind(), ErrorKind::PermissionDenied);
    }

    #[tokio::test]
    async fn a_stranger_in_place_of_the_site_is_told() {
        let (listener, port) = listen().await;
        let url = format!("https://localhost:{port}/");
        let (fetched, _) = tokio::join!(
            get(&url, |_| STAND, 5, CONNECT),
            serve(listener, true, vec![HELLO.to_string()]),
        );
        let error = fetched.unwrap_err().to_string();
        assert!(error.contains("certificate"), "{error}");
    }
}
