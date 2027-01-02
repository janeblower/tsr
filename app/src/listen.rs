//! The addresses connections are taken at, and the connections there are.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Arguments;
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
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
use tsr_engine::log::{Short, Size, Took};
use tsr_wire::head::Request;

use crate::access;
use crate::api::App;
use crate::file;
use crate::http::{Connection, HEAD};
use crate::settings::Invalid;
use crate::socket::Socket;

/// A player has two or three connections, a page of Lampa a few more.
pub const MAX_CONNECTIONS: usize = 64;
/// How many of them one address may have: else it could keep all others out. All clients of a
/// proxy that is not trusted are one.
const SHARE: usize = 48;
/// How often it is said that no connection can be taken.
const AGAIN: Duration = Duration::from_secs(60);
/// A client that has said nothing for so long is asked by the system whether it is still there,
/// and then so often. One that waits for data would otherwise be waited on forever.
const PROBE: (Duration, Duration) = (Duration::from_secs(60), Duration::from_secs(10));
/// Players open a connection for every jump, and some for every few seconds of a film: one that asks
/// again within this time goes on with it.
const PAUSE: Duration = Duration::from_secs(20);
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
    loop {
        let (stream, client) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                // Mostly there are no descriptors left: some may be by then.
                app.connections.borrow_mut().tell(format_args!("{error}"));
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let whose = owner(&app, client.ip());
        if !app.connections.borrow_mut().make_room(whose, client.ip()) {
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
        let place = Place::new(&app, client);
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
                    failed => {
                        let why = failed.map(|it| it.err());
                        tsr_engine::debug!("http {client}: no TLS: {why:?}");
                        return;
                    }
                },
            };
            // The client is gone or was told what is wrong.
            let _ = Connection::new(socket, place).run(&served).await;
        });
        let mut connections = app.connections.borrow_mut();
        connections.next = id + 1;
        let since = Some(Instant::now());
        let task = task.abort_handle();
        connections.open.insert(id, (since, whose, task));
    }
}

/// Whose a connection from `ip` is that asks for nothing: nobody's, if it is that of a proxy.
fn owner(app: &App, ip: IpAddr) -> Option<IpAddr> {
    let proxies = &app.config.settings().trusted_proxies;
    let is_proxy = proxies.iter().any(|proxy| proxy.has(ip));
    (!is_proxy).then(|| holder(ip))
}

/// Who a client counts as. A customer of a provider has 2^64 addresses of IPv6.
fn holder(client: IpAddr) -> IpAddr {
    match client.to_canonical() {
        IpAddr::V6(ip) => Ipv6Addr::from_bits(ip.to_bits() >> 64 << 64).into(),
        ip => ip,
    }
}

/// The connections there are: since when each has had nothing asked, if so, whose it is, if
/// somebody's, and its task.
#[derive(Default)]
pub struct Connections {
    next: u64,
    pub open: BTreeMap<u64, (Option<Instant>, Option<IpAddr>, AbortHandle)>,
    /// When it was last said that there is no room.
    told: Option<Instant>,
    /// Those that a file is given over: to whom, and which of what torrent.
    watched: BTreeMap<u64, (Watched, Rc<Cell<u64>>)>,
    /// For the log: those that were begun and not ended.
    films: BTreeMap<Watched, Film>,
}

/// To whom which file of what torrent is given.
type Watched = (IpAddr, InfoHash, usize);

/// Somebody who watches a film.
pub struct Viewer {
    pub client: IpAddr,
    pub hash: InfoHash,
    pub path: String,
    pub given: u64,
    /// Bytes per second, as last measured.
    pub rate: u64,
    pub waited: Duration,
    pub lasted: Duration,
    pub connections: usize,
}

struct Film {
    path: String,
    begun: Instant,
    /// Until when some of it was given.
    last: Instant,
    /// The connections it is given over, and how many there have been.
    now: usize,
    all: u64,
    given: u64,
    waited: Duration,
    /// When the rate was last measured, what had been given by then, and the rate.
    measured: (Instant, u64),
    rate: u64,
}

impl Film {
    fn tell_end(&self, (client, hash, _): &Watched) {
        tsr_engine::info!(
            "torrent {}: {client} has left {:?} after {}, took {} and waited {}",
            Short(hash),
            self.path,
            Took(self.last - self.begun),
            Size(self.given),
            Took(self.waited)
        );
    }
}

impl Connections {
    pub fn close(&mut self) {
        for (.., task) in self.open.values() {
            task.abort();
        }
    }

    /// A player that has several connections for one file is one viewer.
    pub fn viewers(&self) -> usize {
        let watched = self.watched.values().map(|(watched, _)| watched);
        watched.collect::<BTreeSet<_>>().len()
    }

    /// The bytes given by the requests that still go on.
    pub fn sending(&self) -> u64 {
        self.watched.values().map(|(_, given)| given.get()).sum()
    }

    /// Takes the speed at which each film has been given since the last call.
    pub fn measure(&mut self) {
        let now = Instant::now();
        for (watched, film) in &mut self.films {
            let live = self.watched.values().filter(|(other, _)| other == watched);
            let given = film.given + live.map(|(_, given)| given.get()).sum::<u64>();
            let (at, before) = film.measured;
            let passed = now.saturating_duration_since(at).as_millis().max(1);
            let rate = u128::from(given.saturating_sub(before)) * 1000 / passed;
            film.rate = u64::try_from(rate).unwrap_or(u64::MAX);
            film.measured = (now, given);
        }
    }

    /// The films that are watched, or were a moment ago.
    pub fn films(&self) -> Vec<Viewer> {
        let films = self.films.iter().map(|(watched, film)| {
            let live = self.watched.values().filter(|(other, _)| other == watched);
            let (client, hash, _) = *watched;
            Viewer {
                client,
                hash,
                path: film.path.clone(),
                given: film.given + live.map(|(_, given)| given.get()).sum::<u64>(),
                rate: film.rate,
                waited: film.waited,
                lasted: film.begun.elapsed(),
                connections: film.now,
            }
        });
        films.collect()
    }

    /// Logs the end of the films, as that of the server comes.
    pub fn end_films(&mut self) {
        for (watched, film) in std::mem::take(&mut self.films) {
            film.tell_end(&watched);
        }
    }

    /// It goes on for as long as somebody asks.
    fn tell(&mut self, text: Arguments<'_>) {
        if self.told.is_none_or(|told| told.elapsed() >= AGAIN) {
            self.told = Some(Instant::now());
            tsr_engine::warning!("cannot take a connection: {text}");
        }
    }

    fn has_share(&self, client: Option<IpAddr>) -> bool {
        let held = self.open.values().filter(|(_, whose, _)| *whose == client);
        client.is_some() && held.count() >= SHARE
    }

    /// Sees to it that there may be one more. The one that has asked for nothing the longest makes
    /// way for it: else whoever can connect could keep all others out by saying nothing. An
    /// address that has its share gets the place of one of its own.
    fn make_room(&mut self, client: Option<IpAddr>, ip: IpAddr) -> bool {
        let has_share = self.has_share(client);
        if self.open.len() < MAX_CONNECTIONS && !has_share {
            return true;
        }
        let silent = self.open.iter().filter_map(|(&id, (since, whose, _))| {
            let yields = !has_share || *whose == client;
            Some((since.filter(|_| yields)?, id))
        });
        let Some((_, id)) = silent.min() else {
            self.tell(format_args!("all places of {ip} are taken"));
            return false;
        };
        if let Some((.., task)) = self.open.remove(&id) {
            task.abort();
        }
        true
    }
}

/// One of the connections, until dropped.
pub struct Place {
    pub app: Rc<App>,
    id: u64,
    /// Who has connected, a proxy perhaps.
    peer: SocketAddr,
    /// Who asks. The port is always that of `peer`: it tells connections apart in the log.
    pub client: SocketAddr,
}

impl Place {
    fn new(app: &Rc<App>, client: SocketAddr) -> Place {
        let id = app.connections.borrow().next;
        let app = Rc::clone(app);
        // At `[::]` one of IPv4 looks like one of IPv6.
        let peer = SocketAddr::new(client.ip().to_canonical(), client.port());
        Place {
            app,
            id,
            peer,
            client: peer,
        }
    }

    /// Notes which file the client is given now, if any.
    /// Gives the count of the bytes given for it, to be kept up by whoever gives them.
    pub fn set_watched(&self, file: Option<(InfoHash, usize)>) -> Rc<Cell<u64>> {
        let given = Rc::<Cell<u64>>::default();
        let watched = &mut self.app.connections.borrow_mut().watched;
        match file {
            Some((hash, number)) => {
                let file = (self.client.ip(), hash, number);
                watched.insert(self.id, (file, Rc::clone(&given)))
            }
            None => watched.remove(&self.id),
        };
        given
    }

    /// A film is given over this connection. Logged if it was not before.
    pub fn begin(&self, (hash, number): (InfoHash, usize), path: &str) {
        let watched = (self.client.ip(), hash, number);
        let now = Instant::now();
        let films = &mut self.app.connections.borrow_mut().films;
        let film = films.entry(watched).or_insert_with(|| {
            let (hash, client) = (Short(&hash), self.client.ip());
            tsr_engine::info!("torrent {hash}: {client} watches {path:?}");
            Film {
                path: path.to_string(),
                begun: now,
                last: now,
                now: 0,
                all: 0,
                given: 0,
                waited: Duration::ZERO,
                measured: (now, 0),
                rate: 0,
            }
        });
        (film.now, film.all) = (film.now + 1, film.all + 1);
    }

    /// So much of a film was given over this connection, which had to wait for so long.
    pub fn end(&self, (hash, number): (InfoHash, usize), given: u64, waited: Duration) {
        let watched = (self.client.ip(), hash, number);
        let films = &mut self.app.connections.borrow_mut().films;
        let Some(film) = films.get_mut(&watched) else {
            return;
        };
        (film.now, film.last) = (film.now - 1, Instant::now());
        (film.given, film.waited) = (film.given + given, film.waited + waited);
        // As the server ends it tells of all films by itself.
        if film.now > 0 || self.app.stopping.get() {
            return;
        }
        let (app, all) = (Rc::clone(&self.app), film.all);
        tokio::task::spawn_local(async move {
            sleep(PAUSE).await;
            let films = &mut app.connections.borrow_mut().films;
            if films.get(&watched).is_some_and(|film| film.all == all)
                && let Some(film) = films.remove(&watched)
            {
                film.tell_end(&watched);
            }
        });
    }

    /// Nothing is asked for now. What a proxy asks for next may be for somebody else.
    pub fn set_silent(&mut self) {
        self.client = self.peer;
        let whose = owner(&self.app, self.peer.ip());
        self.hold(Some(Instant::now()), whose);
    }

    /// Notes who asks. False if they have their share of places without this one, which then stays
    /// one that makes way for others.
    pub fn set_asked(&mut self, request: &Request) -> bool {
        let proxies = &self.app.config.settings().trusted_proxies;
        let ip = access::client(self.peer.ip(), request, proxies);
        self.client.set_ip(ip);
        let whose = Some(holder(ip));
        {
            let connections = &mut *self.app.connections.borrow_mut();
            let held = connections.open.get(&self.id);
            let is_theirs = held.is_some_and(|(_, held, _)| *held == whose);
            if !is_theirs && connections.has_share(whose) && !connections.make_room(whose, ip) {
                return false;
            }
        }
        self.hold(None, whose);
        true
    }

    fn hold(&self, silent: Option<Instant>, whose: Option<IpAddr>) {
        let mut connections = self.app.connections.borrow_mut();
        if let Some(held) = connections.open.get_mut(&self.id) {
            (held.0, held.1) = (silent, whose);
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
    use crate::api::WRONG;
    use crate::stand::{
        Client, Directory, LENGTH, PEM, Server, connector, film, length, put, run, start,
    };
    use rustls::pki_types::ServerName;
    use tokio::net::TcpStream;

    async fn is_served(client: &mut Client) {
        client.send("GET /echo HTTP/1.1\r\n\r\n").await;
        let head = client.head().await;
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        client.body(length(&head)).await;
    }

    async fn is_refused(mut client: Client) {
        let head = client.head().await;
        assert!(head.starts_with("HTTP/1.1 503"), "{head}");
        let body = client.body(length(&head)).await;
        assert_eq!(body, br#"{"error":"too many connections"}"#);
    }

    #[test]
    fn silent_connections_do_not_keep_a_client_out() {
        run(async {
            let (server, link) = start().await;
            // Not silent for long, though it came first.
            let mut player = Client::new(server.address).await;
            let mut silent = Vec::new();
            for number in 0..SHARE - 1 {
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
    #[cfg_attr(
        target_os = "macos",
        ignore = "needs 127.0.0.2: sudo ifconfig lo0 alias 127.0.0.2"
    )]
    fn one_address_does_not_keep_the_others_out() {
        run(async {
            let (server, _) = start().await;
            let connect = || Client::of([127, 0, 0, 2], server.address);
            let mut greedy = Vec::new();
            for _ in 0..SHARE {
                let mut client = Client::new(server.address).await;
                client.send("GET /download/99 HTTP/1.1\r\n\r\n").await;
                client.head().await;
                greedy.push(client);
            }
            is_refused(Client::new(server.address).await).await;
            let mut others = Vec::new();
            for _ in SHARE..MAX_CONNECTIONS {
                let mut client = connect().await;
                is_served(&mut client).await;
                others.push(client);
            }
            // It gets no place of the others, though they ask for nothing now.
            is_refused(Client::new(server.address).await).await;
            let mut one_more = connect().await;
            is_served(&mut one_more).await;
            assert!(others[0].is_closed().await);
            for client in &mut others[1..] {
                is_served(client).await;
            }
        });
    }

    #[test]
    fn a_guesser_that_hangs_up_gets_no_new_place_at_once() {
        run(async {
            let server = Server::new(Directory::new(), Some("me:x"));
            let guess = "GET /api/status HTTP/1.1\r\nAuthorization: Basic bWU6eQ==\r\n\r\n";
            for _ in 0..SHARE {
                Client::new(server.address).await.send(guess).await;
            }
            let waiting = || {
                let connections = server.app.connections.borrow();
                let mut all = connections.open.values();
                all.len() == SHARE && all.all(|(since, ..)| since.is_none())
            };
            while !waiting() {
                sleep(Duration::from_millis(1)).await;
            }
            is_refused(Client::new(server.address).await).await;
            sleep(WRONG).await;
            is_served(&mut Client::new(server.address).await).await;
        });
    }

    /// Makes this machine a proxy.
    async fn trust(server: &Server) {
        let (head, _) = server
            .ask(put(r#"{"trusted_proxies":["127.0.0.1"]}"#))
            .await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    }

    fn of(client: &str, target: &str) -> String {
        format!("GET {target} HTTP/1.1\r\nX-Forwarded-For: 198.51.100.1, {client}\r\n\r\n")
    }

    #[test]
    fn a_client_behind_a_proxy_does_not_keep_the_others_out() {
        run(async {
            let (server, _) = start().await;
            trust(&server).await;
            // Those that a proxy keeps for later are nobody's.
            let mut kept = Vec::new();
            for _ in 0..SHARE + 1 {
                kept.push(Client::new(server.address).await);
            }
            is_served(&mut Client::new(server.address).await).await;
            for client in &mut kept[..SHARE] {
                client.send(of("192.0.2.1", "/download/99")).await;
                assert!(client.head().await.starts_with("HTTP/1.1 200"));
            }
            let shared = &mut kept[SHARE];
            for _ in 0..2 {
                shared.send(of("192.0.2.1", "/echo")).await;
                let head = shared.head().await;
                assert!(head.starts_with("HTTP/1.1 503"), "{head}");
                shared.body(length(&head)).await;
                shared.send(of("192.0.2.2", "/echo")).await;
                let head = shared.head().await;
                assert!(head.starts_with("HTTP/1.1 200"), "{head}");
                shared.body(length(&head)).await;
            }
            // Those of the first one are still served when the others want all places.
            for _ in 0..MAX_CONNECTIONS {
                let mut client = Client::new(server.address).await;
                client.send(of("192.0.2.2", "/echo")).await;
                assert!(client.head().await.starts_with("HTTP/1.1 200"));
                kept.push(client);
            }
            kept[0].body(1 << 20).await;
            assert!(kept[SHARE].is_closed().await);
        });
    }

    #[test]
    fn a_guesser_behind_a_proxy_holds_up_nobody_else() {
        run(async {
            let server = Server::new(Directory::new(), None);
            trust(&server).await;
            let (head, _) = server.ask(put(r#"{"auth":"me:x"}"#)).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let guess = of("192.0.2.1", "/api/status");
            let guess = guess.replace("\r\n\r\n", "\r\nAuthorization: Basic bWU6eQ==\r\n\r\n");
            let begun = Instant::now();
            let mut guessers = Vec::new();
            for _ in 0..SHARE {
                let mut guesser = Client::new(server.address).await;
                guesser.send(&guess).await;
                guessers.push(guesser);
            }
            let (head, _) = server.ask(&guess).await;
            assert!(head.starts_with("HTTP/1.1 503"), "{head}");
            let (head, _) = server.ask(of("192.0.2.2", "/echo")).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert!(begun.elapsed() < WRONG);
        });
    }

    #[test]
    fn a_proxy_is_believed_as_soon_as_it_is_trusted() {
        run(async {
            let (server, link) = start().await;
            let play = |client| of(client, &format!("/stream?{link}&index=2&play"));
            let mut proxy = Client::new(server.address).await;
            let mut watch = async |client| {
                proxy.send(play(client)).await;
                let head = proxy.head().await;
                proxy.body(length(&head)).await;
                let films = server.app.connections.borrow().films();
                let clients = films.iter().map(|film| film.client.to_string());
                clients.collect::<Vec<_>>()
            };
            assert_eq!(watch("192.0.2.1").await, ["127.0.0.1"]);
            trust(&server).await;
            assert_eq!(watch("192.0.2.1").await, ["127.0.0.1", "192.0.2.1"]);
            let all = ["127.0.0.1", "192.0.2.1", "2001:db8::1"];
            assert_eq!(watch("2001:db8::1").await, all);
            let (head, _) = server.ask(put(r#"{"trusted_proxies":null}"#)).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert_eq!(watch("192.0.2.9").await, all);
        });
    }

    #[test]
    fn a_customer_of_a_provider_is_one_client() {
        let holder = |ip: &str| holder(ip.parse().unwrap());
        assert_eq!(holder("2001:db8:0:1::2"), holder("2001:db8:0:1:9::3"));
        assert_ne!(holder("2001:db8:0:1::2"), holder("2001:db8:0:2::2"));
        assert_eq!(holder("::ffff:10.0.0.1"), holder("10.0.0.1"));
        assert_ne!(holder("10.0.0.1"), holder("10.0.0.2"));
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
            for _ in 0..SHARE - 1 {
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
            is_refused(Client::new(address).await).await;
            drop(idle);
            sleep(Duration::from_millis(200)).await;
            let mut client = Client::new(address).await;
            client.send("GET /x HTTP/1.1\r\n\r\n").await;
            assert!(client.head().await.starts_with("HTTP/1.1 404"));
        });
    }
}
