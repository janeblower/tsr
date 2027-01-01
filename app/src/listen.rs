//! The addresses connections are taken at, and the connections there are.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Arguments;
use std::future::poll_fn;
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::pin::pin;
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

use crate::api::App;
use crate::file;
use crate::http::{Connection, HEAD};
use crate::settings::Invalid;
use crate::socket::Socket;

/// A player has two or three connections, a page of Lampa a few more.
pub const MAX_CONNECTIONS: usize = 64;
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
        let full = app.connections.borrow_mut().make_room(client).is_err();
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
        let place = Place::new(&app, client);
        let (id, whose) = (place.id, place.client);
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
        let open = Open {
            client: whose,
            silent: Some(Instant::now()),
            stalled: None,
            task: task.abort_handle(),
        };
        connections.open.insert(id, open);
    }
}

/// Whose a connection is, whatever the port. A customer of a provider has 2^64 addresses of IPv6.
fn holder(client: SocketAddr) -> IpAddr {
    match client.ip().to_canonical() {
        IpAddr::V6(ip) => Ipv6Addr::from_bits(ip.to_bits() >> 64 << 64).into(),
        ip => ip,
    }
}

/// The connections there are.
#[derive(Default)]
pub struct Connections {
    next: u64,
    pub open: BTreeMap<u64, Open>,
    /// Those that a file is given over: to whom, and which of what torrent.
    watched: BTreeMap<u64, (Watched, Rc<Cell<u64>>)>,
    /// For the log: those that were begun and not ended.
    films: BTreeMap<Watched, Film>,
}

/// One of the connections, and its task.
pub struct Open {
    client: SocketAddr,
    /// Since when it has had nothing asked, if so.
    silent: Option<Instant>,
    /// Since when it waits for its client to take or to send more, or for what its client waits
    /// for, if so.
    stalled: Option<Instant>,
    task: AbortHandle,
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
        for open in self.open.values() {
            open.task.abort();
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

    /// Sees to it that there may be one more, for `client`. Only the address that has the most
    /// makes way, and for one that has fewer: else whoever can connect could keep all others out,
    /// by saying nothing or by not taking what it asked for. Of its connections the one goes that
    /// has asked for nothing the longest, else the one that has waited the longest. None goes that
    /// is at work: its client could not cut it off there either, and a command would be left half
    /// done. A client of that address itself gets the place of one of its own that asks for
    /// nothing, or none: else it would have the places of the others back.
    fn make_room(&mut self, client: SocketAddr) -> Result<(), ()> {
        if self.open.len() < MAX_CONNECTIONS {
            return Ok(());
        }
        let mut held = BTreeMap::<IpAddr, usize>::new();
        for open in self.open.values() {
            *held.entry(holder(open.client)).or_default() += 1;
        }
        let most = held.values().max().copied().unwrap_or_default();
        let ours = holder(client);
        let has_fewer = held.get(&ours).copied().unwrap_or_default() < most;
        let yielding = self.open.iter().filter(|(_, open)| {
            let theirs = holder(open.client);
            match has_fewer {
                true => held.get(&theirs) == Some(&most),
                false => theirs == ours,
            }
        });
        let turn = |open: &Open| match (open.silent, open.stalled) {
            (Some(since), _) => Some((false, since)),
            (None, Some(since)) if has_fewer => Some((true, since)),
            _ => None,
        };
        let waiting = yielding.filter_map(|(&id, open)| Some((turn(open)?, id)));
        let (_, id) = waiting.min().ok_or(())?;
        if let Some(open) = self.open.remove(&id) {
            if open.silent.is_none() {
                tsr_engine::debug!("http {}: makes way for another", open.client);
            }
            open.task.abort();
        }
        Ok(())
    }
}

/// One of the connections, until dropped.
pub struct Place {
    pub app: Rc<App>,
    id: u64,
    pub client: SocketAddr,
}

impl Place {
    fn new(app: &Rc<App>, client: SocketAddr) -> Place {
        let id = app.connections.borrow().next;
        let app = Rc::clone(app);
        // At `[::]` one of IPv4 looks like one of IPv6.
        let client = SocketAddr::new(client.ip().to_canonical(), client.port());
        Place { app, id, client }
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

    /// Says whether the client is one that has asked for nothing.
    pub fn set_silent(&self, silent: bool) {
        let mut connections = self.app.connections.borrow_mut();
        if let Some(open) = connections.open.get_mut(&self.id) {
            open.silent = silent.then(Instant::now);
        }
    }

    /// Says whether the connection waits, though its client has asked for something.
    fn set_stalled(&self, stalled: bool) {
        let mut connections = self.app.connections.borrow_mut();
        if let Some(open) = connections.open.get_mut(&self.id) {
            open.stalled = stalled.then(Instant::now);
        }
    }

    /// Waits for the client to take or to send more, or for what the client waits for itself, and
    /// notes that meanwhile: a connection may be closed for another only where its client could
    /// have closed it.
    pub async fn stalled<T>(&self, wait: impl Future<Output = T>) -> T {
        /// What was noted, until dropped: the wait may be given up.
        struct Noted<'a>(&'a Place, bool);

        impl Drop for Noted<'_> {
            fn drop(&mut self) {
                if self.1 {
                    self.0.set_stalled(false);
                }
            }
        }

        let mut noted = Noted(self, false);
        let mut wait = pin!(wait);
        poll_fn(|cx| {
            let done = wait.as_mut().poll(cx);
            // Mostly there is no wait at all, and that costs nothing.
            if done.is_pending() && !noted.1 {
                noted.1 = true;
                self.set_stalled(true);
            }
            done
        })
        .await
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut connections = self.app.connections.borrow_mut();
        // What was given for a request that is cut off with its connection is counted nowhere else.
        if let Some((_, given)) = connections.watched.remove(&self.id) {
            let mut counters = self.app.counters.get();
            counters.sent += given.get();
            self.app.counters.set(counters);
        }
        connections.open.remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand::{
        Client, Directory, LENGTH, PEM, Server, connector, film, form, length, post, put, run,
        show, start,
    };
    use rustls::pki_types::ServerName;
    use tokio::net::TcpStream;
    use tsr_wire::link::hex;

    /// Another address of this machine.
    const OTHER: [u8; 4] = [127, 0, 0, 2];

    /// A server with a torrent that nobody has, and the request for a file of it.
    async fn stuck() -> (Server, String) {
        let server = Server::new(Directory::new(), None);
        let (head, _) = server.ask(form(&[], &show())).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        let hash = hex(&server.engine.list()[0].hash);
        (server, format!("GET /play/{hash}/1 HTTP/1.1\r\n\r\n"))
    }

    /// Clients of the first address of this machine with this request each, once all of them wait
    /// with it, or are at work on it if not `stalled`.
    async fn crowd(server: &Server, request: &str, count: usize, stalled: bool) -> Vec<Client> {
        let mut crowd = Vec::new();
        for _ in 0..count {
            let mut client = Client::new(server.address).await;
            client.send(request).await;
            crowd.push(client);
        }
        let connections = || server.app.connections.borrow();
        let settled = |open: &&Open| open.silent.is_none() && open.stalled.is_some() == stalled;
        while connections().open.values().filter(settled).count() < count {
            sleep(Duration::from_millis(5)).await;
        }
        crowd
    }

    async fn is_served(client: &mut Client) {
        client.send("GET /echo HTTP/1.1\r\n\r\n").await;
        let head = client.head().await;
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        client.body(length(&head)).await;
    }

    async fn is_refused(mut one_more: Client) {
        let head = one_more.head().await;
        assert!(head.starts_with("HTTP/1.1 503"), "{head}");
        let body = one_more.body(length(&head)).await;
        assert_eq!(body, br#"{"error":"too many connections"}"#);
    }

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
    #[cfg_attr(
        target_os = "macos",
        ignore = "needs 127.0.0.2: sudo ifconfig lo0 alias 127.0.0.2"
    )]
    fn files_that_are_not_taken_keep_no_other_address_out() {
        run(async {
            let server = Server::new(Directory::new(), Some("me:x"));
            // Given without the password, and more of them than fits on the way to a client.
            let files = "GET /ac3.wasm HTTP/1.1\r\n\r\n".repeat(100);
            let _crowd = crowd(&server, &files, MAX_CONNECTIONS, true).await;
            let mut other = Client::of(OTHER, server.address).await;
            is_served(&mut other).await;
            // Though the other one asks for nothing now.
            is_refused(Client::new(server.address).await).await;
            is_served(&mut other).await;
        });
    }

    /// For a file of a torrent that nobody has, for the files of a magnet that nobody has, and
    /// for the body of a command that does not come.
    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "needs 127.0.0.2: sudo ifconfig lo0 alias 127.0.0.2"
    )]
    fn requests_that_wait_keep_no_other_address_out() {
        run(async {
            let magnet = format!("GET /stream?link={}&play HTTP/1.1\r\n\r\n", "ab".repeat(20));
            let command = "POST /torrents HTTP/1.1\r\nContent-Length: 9\r\n\r\n{".to_string();
            for request in [None, Some(magnet), Some(command)] {
                let (server, play) = stuck().await;
                let request = request.unwrap_or(play);
                let _crowd = crowd(&server, &request, MAX_CONNECTIONS, true).await;
                let mut other = Client::of(OTHER, server.address).await;
                is_served(&mut other).await;
                is_refused(Client::new(server.address).await).await;
                is_served(&mut other).await;
            }
        });
    }

    /// Else whoever has the most would have the place back at once: on its way in a client is
    /// silent, and over TLS for long.
    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "needs 127.0.0.2: sudo ifconfig lo0 alias 127.0.0.2"
    )]
    fn a_client_that_has_not_asked_yet_keeps_its_place() {
        run(async {
            let (server, play) = stuck().await;
            let _crowd = crowd(&server, &play, MAX_CONNECTIONS, true).await;
            let mut quiet = Client::of(OTHER, server.address).await;
            is_refused(Client::new(server.address).await).await;
            is_served(&mut quiet).await;
        });
    }

    /// A command that is cut off in the middle would leave its work half done: the site that this
    /// one leads to says nothing.
    fn command(site: &TcpListener) -> String {
        let link = format!("http://{}/", site.local_addr().unwrap());
        let add = format!(r#"{{"action":"add","link":"{link}"}}"#);
        post("/torrents", &add)
    }

    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "needs 127.0.0.2: sudo ifconfig lo0 alias 127.0.0.2"
    )]
    fn a_viewer_makes_no_way_for_an_address_that_has_more() {
        run(async {
            let (server, play) = stuck().await;
            let site = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut oldest = crowd(&server, &command(&site), 1, false).await;
            let mut crowd = crowd(&server, &play, MAX_CONNECTIONS - 3, true).await;
            crowd[0].head().await;
            let mut film = Client::of(OTHER, server.address).await;
            film.send(&play).await;
            film.head().await;
            let mut quiet = Client::of(OTHER, server.address).await;
            let mut one_more = Client::of(OTHER, server.address).await;
            is_served(&mut one_more).await;
            is_served(&mut quiet).await;
            // Of the address that has the most, the one that has waited the longest made way.
            assert!(crowd[0].is_closed().await);
            for (client, name) in [(&mut film, "the film"), (&mut oldest[0], "the oldest")] {
                let closed = timeout(Duration::from_millis(100), client.is_closed()).await;
                assert!(closed.is_err(), "{name} is cut off");
            }
        });
    }

    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "needs 127.0.0.2: sudo ifconfig lo0 alias 127.0.0.2"
    )]
    fn clients_at_work_make_no_way() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let site = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _crowd = crowd(&server, &command(&site), MAX_CONNECTIONS, false).await;
            is_refused(Client::of(OTHER, server.address).await).await;
        });
    }

    #[test]
    fn what_was_given_over_a_connection_that_is_cut_off_is_counted() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let place = Place::new(&server.app, server.address);
            place.set_watched(Some(([7; 20], 1))).set(5);
            assert_eq!(server.app.connections.borrow().sending(), 5);
            drop(place);
            let sending = server.app.connections.borrow().sending();
            assert_eq!((server.app.counters.get().sent, sending), (5, 0));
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
