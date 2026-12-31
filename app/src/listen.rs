//! The addresses connections are taken at, and the connections there are.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Arguments;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use rustls::ServerConfig;
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use socket2::{SockRef, TcpKeepalive};
use tokio::net::{TcpListener, TcpSocket};
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep, timeout};
use tokio_rustls::TlsAcceptor;
use tsr_engine::InfoHash;
use tsr_engine::fetch::cryptography;

use crate::api::App;
use crate::file;
use crate::http::{Connection, HEAD};
use crate::settings::Invalid;
use crate::socket::Socket;

/// A player has two or three connections, a page of Lampa a few more.
const MAX_CONNECTIONS: usize = 64;
/// How often it is said that no connection can be taken.
const AGAIN: Duration = Duration::from_secs(60);
/// A client that has said nothing for so long is asked by the system whether it is still there,
/// and then so often. One that waits for data would otherwise be waited on forever.
const PROBE: (Duration, Duration) = (Duration::from_secs(60), Duration::from_secs(10));
/// What may wait in a socket besides what is on its way.
#[cfg(target_os = "linux")]
const UNSENT: u32 = 128 << 10;

/// Takes an address. `ours` are our own listeners on the same port: they share it only while this
/// runs.
pub fn listen(address: SocketAddr, ours: &[&TcpListener]) -> io::Result<TcpListener> {
    let listen = || {
        let socket = match address {
            SocketAddr::V4(_) => TcpSocket::new_v4()?,
            SocketAddr::V6(_) => TcpSocket::new_v6()?,
        };
        // On Windows this would let another program take the port over, and restarts do not need it.
        socket.set_reuseaddr(cfg!(unix))?;
        if address.is_ipv6() {
            // Windows, unlike Linux, would leave IPv4 out of `[::]`.
            SockRef::from(&socket).set_only_v6(false)?;
        }
        // Connections have it from here.
        let probe = TcpKeepalive::new()
            .with_time(PROBE.0)
            .with_interval(PROBE.1);
        SockRef::from(&socket).set_tcp_keepalive(&probe)?;
        // Linux before 3.9, as some Synology have it, knows nothing of sharing.
        if !ours.is_empty() {
            share(&SockRef::from(&socket), true)?;
        }
        socket.bind(address)?;
        let listener = socket.listen(1024)?;
        let _ = share(&SockRef::from(&listener), false);
        Ok(listener)
    };
    let agree = |yes| {
        let mut ours = ours.iter();
        ours.try_for_each(|listener| share(&SockRef::from(*listener), yes))
    };
    let taken = agree(true).and_then(|()| listen());
    let _ = agree(false);
    taken.map_err(|error: io::Error| {
        io::Error::new(error.kind(), format!("cannot listen on {address}: {error}"))
    })
}

/// Whether what is taken at `open` comes for this address too.
pub fn reaches(open: SocketAddr, ip: IpAddr) -> bool {
    open.ip().to_canonical() == ip || open.ip().is_unspecified() && (open.is_ipv6() || ip.is_ipv4())
}

#[cfg(unix)]
fn share(socket: &SockRef<'_>, yes: bool) -> io::Result<()> {
    socket.set_reuse_port(yes)
}

/// Windows has no such thing, but lets `0.0.0.0` be taken next to `127.0.0.1`.
#[cfg(not(unix))]
fn share(_: &SockRef<'_>, _: bool) -> io::Result<()> {
    Ok(())
}

/// Reads a certificate, with those that vouch for it, and its key, all in PEM.
pub fn acceptor(certificate: &Path, key: &Path) -> Result<TlsAcceptor, Invalid> {
    let refused = |name, path: &Path, error: &dyn std::fmt::Display| {
        Invalid::new(name, format!("{}: {error}", path.display()))
    };
    let read = |name, path| file::read(path).map_err(|error| refused(name, path, &error));
    let chain = CertificateDer::pem_slice_iter(&read("cert", certificate)?)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| refused("cert", certificate, &error))?;
    if chain.is_empty() {
        return Err(refused("cert", certificate, &"no certificate in PEM"));
    }
    let private =
        PrivateKeyDer::from_pem_slice(&read("key", key)?).map_err(|error| match error {
            // The headers of an old encrypted key are not base64.
            pem::Error::NoItemsFound | pem::Error::Base64Decode(_) => {
                refused("key", key, &"no valid unencrypted key in PEM")
            }
            error => refused("key", key, &error),
        })?;
    let mut config = ServerConfig::builder_with_provider(cryptography())
        .with_safe_default_protocol_versions()
        .and_then(|config| {
            config
                .with_no_client_auth()
                .with_single_cert(chain, private)
        })
        .map_err(|error| refused("cert", certificate, &error))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

pub async fn accept(listener: Rc<TcpListener>, secret: bool, app: Rc<App>) {
    let mut told = None::<Instant>;
    // It goes on for as long as somebody asks.
    let mut tell = |text: Arguments<'_>| {
        if told.is_none_or(|told| told.elapsed() >= AGAIN) {
            told = Some(Instant::now());
            tsr_engine::warning!("cannot take a connection: {text}");
        }
    };
    loop {
        let (stream, client) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                // Mostly there are no descriptors left: some may be by then.
                tell(format_args!("{error}"));
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let full = app.connections.borrow_mut().make_room().is_err();
        if full {
            tell(format_args!("all {MAX_CONNECTIONS} are taken"));
            if !secret {
                let _ = stream.try_write(
                    b"HTTP/1.1 503 Service Unavailable\r\n\
                      Content-Type: application/json; charset=utf-8\r\n\
                      Content-Length: 32\r\nConnection: close\r\n\r\n\
                      {\"error\":\"too many connections\"}",
                );
            }
            continue;
        }
        let tls = match secret {
            true => app.doors.borrow().acceptor.clone(),
            false => None,
        };
        let place = Place::new(&app, client.ip());
        let id = place.id;
        let served = Rc::clone(&app);
        let task = tokio::task::spawn_local(async move {
            let _ = stream.set_nodelay(true);
            // The kernel would copy megabytes for a player that takes its time.
            #[cfg(target_os = "linux")]
            let _ = SockRef::from(&stream).set_tcp_notsent_lowat(UNSENT);
            let socket = match tls {
                None => Socket::plain(stream),
                Some(tls) => match timeout(HEAD, tls.accept(stream)).await {
                    Ok(Ok(stream)) => Socket::secret(stream),
                    _ => return,
                },
            };
            // The client is gone or was told what is wrong.
            let _ = Connection::new(socket, place).run(&served).await;
        });
        let mut connections = app.connections.borrow_mut();
        connections.next = id + 1;
        let since = Some(Instant::now());
        connections.open.insert(id, (since, task.abort_handle()));
    }
}

/// The connections there are: since when each has had nothing asked, if so, and its task.
#[derive(Default)]
pub struct Connections {
    next: u64,
    pub open: BTreeMap<u64, (Option<Instant>, AbortHandle)>,
    /// Those that a file is given over: to whom, and which of what torrent.
    watched: BTreeMap<u64, (IpAddr, InfoHash, usize)>,
}

impl Connections {
    pub fn close(&mut self) {
        for (_, task) in self.open.values() {
            task.abort();
        }
    }

    /// A player that has several connections for one file is one viewer.
    pub fn viewers(&self) -> usize {
        self.watched.values().collect::<BTreeSet<_>>().len()
    }

    /// Sees to it that there may be one more. The one that has asked for nothing the longest makes
    /// way for it: else whoever can connect could keep all others out by saying nothing.
    fn make_room(&mut self) -> Result<(), ()> {
        if self.open.len() < MAX_CONNECTIONS {
            return Ok(());
        }
        let silent = self.open.iter();
        let silent = silent.filter_map(|(&id, (since, _))| Some(((*since)?, id)));
        let (_, id) = silent.min().ok_or(())?;
        if let Some((_, task)) = self.open.remove(&id) {
            task.abort();
        }
        Ok(())
    }
}

/// One of the connections, until dropped.
pub struct Place {
    pub app: Rc<App>,
    id: u64,
    client: IpAddr,
}

impl Place {
    fn new(app: &Rc<App>, client: IpAddr) -> Place {
        let id = app.connections.borrow().next;
        let app = Rc::clone(app);
        Place { app, id, client }
    }

    /// Notes which file the client is given now, if any.
    pub fn set_watched(&self, file: Option<(InfoHash, usize)>) {
        let watched = &mut self.app.connections.borrow_mut().watched;
        match file {
            Some((hash, number)) => watched.insert(self.id, (self.client, hash, number)),
            None => watched.remove(&self.id),
        };
    }

    /// Says whether the client is one that has asked for nothing.
    pub fn set_silent(&self, silent: bool) {
        let mut connections = self.app.connections.borrow_mut();
        if let Some((since, _)) = connections.open.get_mut(&self.id) {
            *since = silent.then(Instant::now);
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.set_watched(None);
        self.app.connections.borrow_mut().open.remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand::{Client, LENGTH, PEM, connector, film, length, put, run, start};
    use rustls::pki_types::ServerName;
    use tokio::net::TcpStream;

    #[test]
    fn silent_connections_do_not_keep_a_client_out() {
        run(async {
            let (server, link) = start().await;
            // Not silent for long, though it came first.
            let mut player = Client::new(server.address).await;
            let mut silent = Vec::new();
            for number in 0..MAX_CONNECTIONS - 1 {
                let mut client = Client::new(server.address).await;
                // Neither is a head that does not end a request.
                if number % 2 == 0 {
                    client.send("GET /echo HTTP/1.1\r\n").await;
                }
                silent.push(client);
            }
            let play = format!("GET /stream?{link}&index=1&play HTTP/1.1\r\n\r\n");
            player.send(&play).await;
            player.head().await;
            for _ in 0..3 {
                let (head, _) = server
                    .ask("GET /echo HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                    .await;
                assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
            }
            assert!(player.body(200_000).await == film()[100_000..]);
            assert!(silent[0].is_closed().await);
        });
    }

    #[test]
    fn files_are_given_over_tls() {
        run(async {
            let (server, link) = start().await;
            let file = Path::new(PEM);
            let on = format!(r#"{{"listen_tls":"127.0.0.1:0","cert":{file:?},"key":{file:?}}}"#);
            let (head, _) = server.ask(put(&on)).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let address = server.app.doors.borrow().address(true).unwrap();

            let connector = connector();
            // One that says nothing does not keep the others waiting.
            let _silent = TcpStream::connect(address).await.unwrap();
            let stream = TcpStream::connect(address).await.unwrap();
            let name = ServerName::try_from("localhost").unwrap();
            let mut client = Client::over(connector.connect(name, stream).await.unwrap());
            for (index, range) in [(1, 100_000..LENGTH), (2, 0..100_000)] {
                let request = format!(
                    "GET /stream?{link}&index={index}&play HTTP/1.1\r\nRange: bytes=1-\r\n\r\n"
                );
                client.send(&request).await;
                let head = client.head().await;
                assert!(head.starts_with("HTTP/1.1 206"), "{head}");
                let body = client.body(length(&head)).await;
                assert!(body == film()[range.start + 1..range.end], "{index}");
            }
            client
                .send(format!(
                    "GET /stream?{link}&m3u HTTP/1.1\r\nHost: a.lan:1\r\n\r\n"
                ))
                .await;
            let head = client.head().await;
            let list = String::from_utf8(client.body(length(&head)).await).unwrap();
            assert!(list.contains("\nhttps://a.lan:1/stream/e9.mp4?"), "{list}");
        });
    }

    #[test]
    fn clients_that_take_nothing_hold_up_nobody() {
        run(async {
            let (server, link) = start().await;
            let address = server.address;
            // More than fits on the way to a client.
            let much = "GET /download/99 HTTP/1.1\r\n\r\n";
            let mut idle = Vec::new();
            for _ in 0..MAX_CONNECTIONS - 1 {
                let mut client = Client::new(address).await;
                client
                    .send(format!(
                        "GET /stream?{link}&index=1&play HTTP/1.1\r\n\r\n{much}"
                    ))
                    .await;
                idle.push(client);
            }
            let mut client = Client::new(address).await;
            client
                .send(format!("GET /stream?{link}&index=2&play HTTP/1.1\r\n\r\n"))
                .await;
            let head = client.head().await;
            assert!(client.body(length(&head)).await == film()[..100_000]);
            client.send(much).await;
            client.head().await;
            let mut one_more = Client::new(address).await;
            let head = one_more.head().await;
            assert!(head.starts_with("HTTP/1.1 503"));
            let body = one_more.body(length(&head)).await;
            assert_eq!(body, br#"{"error":"too many connections"}"#);
            drop(idle);
            sleep(Duration::from_millis(200)).await;
            let mut client = Client::new(address).await;
            client.send("GET /x HTTP/1.1\r\n\r\n").await;
            assert!(client.head().await.starts_with("HTTP/1.1 404"));
        });
    }
}
