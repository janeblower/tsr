//! Puts settings to work, at the start and while the server runs. All that may fail comes first and
//! changes nothing; what follows cannot fail.

use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::rc::Rc;

use tokio::net::TcpListener;
use tokio::task::{AbortHandle, spawn_local};
use tokio_rustls::TlsAcceptor;
use tsr_engine::{Keys, log};

use crate::access::Accounts;
use crate::api::App;
use crate::api::trackers;
use crate::listen::{accept, acceptor, listen, reaches};
use crate::mdns::{Announcer, Offer};
use crate::settings::{Invalid, Settings};

/// An address that connections are taken at, until dropped.
struct Door {
    /// As in the settings, where the port may be 0.
    address: SocketAddr,
    listener: Rc<TcpListener>,
    task: AbortHandle,
}

impl Drop for Door {
    fn drop(&mut self) {
        tsr_engine::debug!("http {}: closed to new connections", self.address);
        self.task.abort();
    }
}

#[derive(Default)]
pub struct Doors {
    plain: Option<Door>,
    secret: Option<Door>,
    /// For new connections to `secret`.
    pub acceptor: Option<TlsAcceptor>,
}

impl Doors {
    /// Whether the address that a connection came to, `local`, is still open.
    pub fn is_open(&self, local: SocketAddr, secret: bool) -> bool {
        let door = if secret { &self.secret } else { &self.plain };
        let Some(Ok(open)) = door.as_ref().map(|door| door.listener.local_addr()) else {
            return false;
        };
        open.port() == local.port() && reaches(open, local.ip().to_canonical())
    }

    /// Where connections are really taken.
    pub fn address(&self, secret: bool) -> Option<SocketAddr> {
        let door = if secret { &self.secret } else { &self.plain };
        door.as_ref()?.listener.local_addr().ok()
    }

    /// Takes an address, unless `old` has it.
    fn take(&self, address: SocketAddr, old: Option<&Door>) -> io::Result<Option<TcpListener>> {
        if old.is_some_and(|door| door.address == address) {
            return Ok(None);
        }
        let ours = [&self.plain, &self.secret].into_iter().flatten();
        let ours = ours
            .map(|door| &*door.listener)
            .filter(|ours| {
                ours.local_addr()
                    .is_ok_and(|it| it.port() == address.port())
            })
            .collect::<Vec<_>>();
        match listen(address, &[]) {
            // `0.0.0.0` cannot be taken next to our own `127.0.0.1` unless they share the port.
            Err(error) if error.kind() == ErrorKind::AddrInUse && !ours.is_empty() => {
                listen(address, &ours).map(Some)
            }
            taken => taken.map(Some),
        }
    }
}

/// What was read and opened for new settings. None: it stays as it is.
pub struct Ready {
    accounts: Option<Accounts>,
    keys: Option<Keys>,
    acceptor: Option<TlsAcceptor>,
    plain: Option<TcpListener>,
    secret: Option<TcpListener>,
}

/// Reads the files the settings name and takes the addresses. The files may have changed though
/// the settings have not, and one that cannot be read then is no reason to refuse other settings:
/// `asked` says whether any of these was to change.
pub fn prepare(
    settings: &Settings,
    asked: impl Fn(&[&str]) -> bool,
    doors: &Doors,
) -> Result<Ready, Invalid> {
    let tls = settings.tls.as_ref();
    let certificate = tls.map(|tls| acceptor(&tls.certificate, &tls.key));
    let taken = |key, address, old| {
        let taken = doors.take(address, old);
        taken.map_err(|error| Invalid::new(key, error.to_string()))
    };
    Ok(Ready {
        accounts: unless_kept(settings.accounts(), asked(&["auth"]))?,
        keys: unless_kept(settings.keys(), asked(&["s3_access_key", "s3_secret_key"]))?,
        acceptor: match certificate {
            Some(read) => unless_kept(read, asked(&["listen_tls", "cert", "key"]))?,
            None => None,
        },
        plain: taken("listen", settings.listen, doors.plain.as_ref())?,
        secret: match tls {
            Some(tls) => taken("listen_tls", tls.listen, doors.secret.as_ref())?,
            None => None,
        },
    })
}

fn unless_kept<T>(read: Result<T, Invalid>, asked: bool) -> Result<Option<T>, Invalid> {
    match read {
        Ok(read) => Ok(Some(read)),
        Err(error) if asked => Err(error),
        Err(error) => {
            tsr_engine::warning!("{error}, so what was read before stays");
            Ok(None)
        }
    }
}

/// Not async, so that no request sees only some of the settings changed.
pub fn apply(app: &Rc<App>, settings: &Settings, ready: Ready) {
    log::set_level(settings.log);
    if let Some(accounts) = ready.accounts {
        // Whoever has a password may have a server of torrent files at home.
        app.library.set_private(accounts.required());
        app.accounts.replace(accounts);
    }
    if let Some(keys) = ready.keys {
        app.library.account.set_keys(keys);
    }
    app.library.engine.configure(settings.limits);
    app.library.set_indexers(&settings.torznab_urls);
    trackers::apply(app, settings);
    if app.stopping.get() {
        return;
    }
    let doors = &mut *app.doors.borrow_mut();
    let told = ready.plain.is_some()
        || ready.secret.is_some()
        || doors.secret.is_some() && settings.tls.is_none();
    let open = |address, listener, secret| {
        let listener = Rc::new(listener);
        let task = spawn_local(accept(Rc::clone(&listener), secret, Rc::clone(app)));
        let task = task.abort_handle();
        Some(Door {
            address,
            listener,
            task,
        })
    };
    if let Some(listener) = ready.plain {
        doors.plain = open(settings.listen, listener, false);
    }
    if ready.acceptor.is_some() {
        doors.acceptor = ready.acceptor;
    }
    match (&settings.tls, ready.secret) {
        (None, _) => (doors.secret, doors.acceptor) = (None, None),
        (Some(tls), Some(listener)) => {
            doors.secret = open(tls.listen, listener, true);
        }
        (Some(_), None) => {}
    }
    if told {
        let (version, listen) = (env!("CARGO_PKG_VERSION"), settings.listen);
        tsr_engine::info!("tsr {version} serves http://{listen}");
        if let Some(tls) = &settings.tls {
            tsr_engine::info!("tsr {version} serves https://{}", tls.listen);
        }
    }
    let [http, https] = [false, true].map(|secret| doors.address(secret));
    let offer = Offer::new(&settings.mdns_name, http, https).filter(|_| settings.mdns);
    let announcer = &mut *app.announcer.borrow_mut();
    match (offer, &announcer) {
        (Some(offer), Some(announcer)) => announcer.set(offer),
        (Some(offer), None) => *announcer = Some(Announcer::start(offer)),
        (None, _) => *announcer = None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Entry;
    use crate::stand::{Client, Directory, PEM, Server, form, post, put, run, show, start};
    use std::fs;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::time::{sleep, timeout};

    const ECHO: &str = "GET /echo HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";

    async fn change(server: &Server, body: &str, status: u16) -> String {
        let (head, body_of) = server.ask(put(body)).await;
        let expected = format!("HTTP/1.1 {status} ");
        assert!(head.starts_with(&expected), "{body}: {head}");
        String::from_utf8(body_of).unwrap()
    }

    async fn echo(address: SocketAddr) -> bool {
        let Ok(stream) = tokio::net::TcpStream::connect(address).await else {
            return false;
        };
        let mut client = Client::over(stream);
        client.send(ECHO).await;
        client.head().await.starts_with("HTTP/1.1 200")
    }

    #[cfg(unix)]
    fn port() -> u16 {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().port()
    }

    // Only Linux answers at all of 127.0.0.0/8.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_address_is_changed_under_a_viewer() {
        run(async {
            let mut server = Server::new(Directory::new(), None);
            let port = port();
            change(&server, &format!(r#"{{"listen":"127.0.0.1:{port}"}}"#), 200).await;
            assert!(!echo(server.address).await, "the old port is open");
            server.address = SocketAddr::from(([127, 0, 0, 1], port));
            let elsewhere = SocketAddr::from(([127, 0, 0, 2], port));
            assert!(!echo(elsewhere).await);
            // More than fits on the way.
            let play = "GET /download/30 HTTP/1.1\r\n\r\n";
            let mut viewer = Client::new(server.address).await;
            for _ in 0..2 {
                viewer.send(play).await;
                let length = crate::stand::length(&viewer.head().await);
                viewer.body(1000).await;
                let open = format!(r#"{{"listen":"0.0.0.0:{port}","no_auth":true}}"#);
                change(&server, &open, 200).await;
                let is_shared = {
                    let doors = server.app.doors.borrow();
                    socket2::SockRef::from(&*doors.plain.as_ref().unwrap().listener).reuse_port()
                };
                assert!(!is_shared.unwrap(), "another program could take the port");
                assert!(echo(server.address).await && echo(elsewhere).await);
                let mut stranger = Client::new(elsewhere).await;
                stranger.send(ECHO).await;
                let head = stranger.head().await;
                stranger.body(crate::stand::length(&head)).await;
                let late = put(r#"{"upload_limit":5}"#);
                let mut held = Client::new(elsewhere).await;
                held.send(&late[..late.len() - 1]).await;
                assert!(echo(server.address).await);
                let close = format!(r#"{{"listen":"127.0.0.1:{port}"}}"#);
                change(&server, &close, 200).await;
                assert!(echo(server.address).await && !echo(elsewhere).await);
                held.send(&late[late.len() - 1..]).await;
                let head = held.head().await;
                assert!(head.starts_with("HTTP/1.1 401"), "{head}");
                assert!(head.contains("Connection: close\r\n"), "{head}");
                // One that came while the address was open does not stay.
                stranger.send(ECHO).await;
                assert!(stranger.is_closed().await);
                viewer.body(length - 1000).await;
            }
        });
    }

    #[test]
    fn a_change_that_fails_changes_nothing() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let file = server.directory.0.join("config.json");
            let before = fs::read(&file).unwrap();
            let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let busy = holder.local_addr().unwrap();
            let body = format!(r#"{{"listen":"{busy}","auth":"me:x"}}"#);
            let answer = change(&server, &body, 400).await;
            assert!(answer.contains(r#""key":"listen""#), "{answer}");
            let bad = format!(r#"{{"listen_tls":"127.0.0.1:0","cert":{file:?},"key":{file:?}}}"#);
            let refused = change(&server, &bad, 400).await;
            assert!(refused.contains(r#""key":"cert""#), "{refused}");
            assert!(refused.contains("no certificate"), "{refused}");
            let key = server.directory.0.join("key.pem");
            let bad = format!(r#"{{"listen_tls":"127.0.0.1:0","cert":{PEM:?},"key":{key:?}}}"#);
            for (kind, headers) in [
                ("ENCRYPTED PRIVATE KEY", ""),
                ("RSA PRIVATE KEY", "Proc-Type: 4,ENCRYPTED\n\n"),
            ] {
                let pem = format!("-----BEGIN {kind}-----\n{headers}AAAA\n-----END {kind}-----\n");
                fs::write(&key, pem).unwrap();
                let refused = change(&server, &bad, 400).await;
                assert!(refused.contains(r#""key":"key""#), "{refused}");
                assert!(refused.contains("no valid unencrypted key"), "{refused}");
            }
            assert!(!server.app.accounts.borrow().required());
            assert_eq!(fs::read(&file).unwrap(), before);
            assert!(echo(server.address).await);
        });
    }

    // To Windows a directory in the way is a denied file, which is written in place at once.
    #[cfg(unix)]
    #[test]
    fn what_cannot_be_saved_changes_nothing() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let file = server.directory.0.join("config.json");
            let before = fs::read(&file).unwrap();
            let settings = server.app.config.document();
            // A file that can be opened but not replaced.
            let way = server.directory.0.join("config.json.tmp");
            fs::create_dir(&way).unwrap();
            let port = port();
            let body = format!(r#"{{"listen":"127.0.0.1:{port}","auth":"me:x"}}"#);
            change(&server, &body, 500).await;
            // What was opened for it closes a moment later.
            while tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_ok()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            assert!(!server.app.accounts.borrow().required());
            assert_eq!(fs::read(&file).unwrap(), before);
            assert_eq!(server.app.config.document(), settings);
            fs::remove_dir(&way).unwrap();
            assert!(echo(server.address).await);
            change(&server, r#"{"upload_limit":5}"#, 200).await;
        });
    }

    #[test]
    fn a_password_is_asked_for_as_soon_as_it_is_set() {
        run(async {
            let server = Server::new(Directory::new(), None);
            // They came before the password, but do not end before it.
            let late = [
                put(r#"{"auth":"evil:x"}"#),
                post("/settings", r#"{"action":"def"}"#),
                post("/torrents", r#"{"action":"wipe"}"#),
                "POST /torrent/upload HTTP/1.1\r\nContent-Length: 1\r\n\r\n.".to_string(),
            ];
            let mut early = Vec::new();
            for late in &late {
                let mut client = Client::new(server.address).await;
                client.send(&late[..late.len() - 1]).await;
                early.push(client);
            }
            assert!(echo(server.address).await);
            change(&server, r#"{"auth":"me:x"}"#, 200).await;
            assert!(server.app.library.is_private());
            for (late, mut client) in late.iter().zip(early) {
                client.send(&late[late.len() - 1..]).await;
                let head = client.head().await;
                assert!(head.starts_with("HTTP/1.1 401"), "{late}: {head}");
            }
            change(&server, r#"{"auth":null}"#, 401).await;
            let known = "\r\nAuthorization: Basic bWU6eA==\r\n\r\n";
            let off = put(r#"{"auth":null}"#).replacen("\r\n\r\n", known, 1);
            assert!(server.ask(off).await.0.starts_with("HTTP/1.1 200"));
            assert!(!server.app.library.is_private());
            change(&server, "{}", 200).await;
        });
    }

    #[test]
    fn files_are_read_anew_with_each_change() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let accounts = server.directory.0.join("accounts");
            fs::write(&accounts, "me:one").unwrap();
            let named = format!(r#"{{"auth":{:?}}}"#, format!("@{}", accounts.display()));
            change(&server, &named, 200).await;
            let known = |account: &str, request: String| {
                let account = crate::access::base64(account.as_bytes());
                let line = format!("\r\nAuthorization: Basic {account}\r\n\r\n");
                request.replacen("\r\n\r\n", &line, 1)
            };
            let ask = |account: &str, body: &str| known(account, put(body));
            fs::write(&accounts, "me:two").unwrap();
            let (head, _) = server.ask(ask("me:one", "{}")).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let (head, _) = server.ask(ask("me:one", "{}")).await;
            assert!(head.starts_with("HTTP/1.1 401"), "{head}");
            // Without the file the accounts stay, and other settings can be changed.
            fs::remove_file(&accounts).unwrap();
            for (body, status) in [
                (r#"{"upload_limit":5}"#, "200"),
                (&named, "400"),
                ("{}", "400"),
            ] {
                let (head, _) = server.ask(ask("me:two", body)).await;
                assert!(head.starts_with(&format!("HTTP/1.1 {status}")), "{head}");
            }
            // A client of TorrServer that changes nothing does not ask for the file.
            let same = post(
                "/settings",
                r#"{"action":"set","sets":{"UploadRateLimit":5}}"#,
            );
            let (head, _) = server.ask(known("me:two", same)).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        });
    }

    #[test]
    fn a_certificate_is_changed_without_the_address() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let own = server.directory.0.join("own.pem");
            fs::copy(PEM, &own).unwrap();
            let on = format!(r#"{{"listen_tls":"127.0.0.1:0","cert":{own:?},"key":{own:?}}}"#);
            change(&server, &on, 200).await;
            let address = server.app.doors.borrow().address(true).unwrap();
            let shown = || {
                let doors = server.app.doors.borrow();
                Arc::clone(doors.acceptor.as_ref().unwrap().config())
            };
            let first = shown();
            change(
                &server,
                &format!(r#"{{"cert":{PEM:?},"key":{PEM:?}}}"#),
                200,
            )
            .await;
            assert_eq!(server.app.doors.borrow().address(true), Some(address));
            assert!(!Arc::ptr_eq(&first, &shown()));
            change(&server, r#"{"cert":"/dev/null"}"#, 400).await;
            change(
                &server,
                r#"{"listen_tls":null,"cert":null,"key":null}"#,
                200,
            )
            .await;
            assert!(server.app.doors.borrow().address(true).is_none());
            // The listener goes with its task, which may take a moment.
            while tokio::net::TcpStream::connect(address).await.is_ok() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        });
    }

    #[test]
    fn other_trackers_and_keys_are_used_at_once() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let bind = || TcpListener::bind("127.0.0.1:0");
            let (tracker, bucket) = (bind().await.unwrap(), bind().await.unwrap());
            let body = format!(
                r#"{{"trackers":["http://{}/announce"],"s3_endpoint":"http://{}",
                    "s3_bucket":"films","s3_access_key":"me","s3_secret_key":"x"}}"#,
                tracker.local_addr().unwrap(),
                bucket.local_addr().unwrap()
            );
            change(&server, &body, 200).await;
            server.ask(form(&[("storage", "s3")], &show())).await;
            for (listener, said) in [(&tracker, "GET /announce?"), (&bucket, "Credential=me/")] {
                let (stream, _) = listener.accept().await.unwrap();
                let head = Client::over(stream).head().await;
                assert!(head.contains(said), "{head}");
            }
            let hash = server.engine.list()[0].hash;
            let failed = |entry: &mut Entry| entry.storage.as_ref()?.error();
            while server.app.library.with(&hash, failed).flatten().is_none() {
                sleep(Duration::from_millis(10)).await;
            }
            change(&server, r#"{"s3_access_key":"you"}"#, 200).await;
            // Else it would ask again after five seconds.
            let again = timeout(Duration::from_secs(3), bucket.accept()).await;
            let head = Client::over(again.unwrap().unwrap().0).head().await;
            assert!(head.contains("Credential=you/"), "{head}");
            // One key does not change without the other.
            let secret = server.directory.0.join("secret");
            fs::write(&secret, "y").unwrap();
            let named = format!(
                r#"{{"s3_secret_key":{:?}}}"#,
                format!("@{}", secret.display())
            );
            change(&server, &named, 200).await;
            fs::remove_file(&secret).unwrap();
            let answer = change(&server, r#"{"s3_access_key":"me"}"#, 400).await;
            assert!(answer.contains(r#""key":"s3_secret_key""#), "{answer}");
            change(&server, r#"{"upload_limit":5}"#, 200).await;
        });
    }

    #[test]
    fn two_changes_at_once_come_one_after_the_other() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let (first, second) = tokio::join!(
                server.ask(put(r#"{"upload_limit":5}"#)),
                server.ask(put(r#"{"download_limit":6}"#))
            );
            assert!(first.0.starts_with("HTTP/1.1 200") && second.0.starts_with("HTTP/1.1 200"));
            let settings = server.app.config.settings();
            assert_eq!(settings.limits.upload, Some(5 << 10));
            assert_eq!(settings.limits.download, Some(6 << 10));
        });
    }

    #[test]
    fn defaults_come_back_though_the_file_stays() {
        run(async {
            let server = Server::new(Directory::new(), None);
            change(&server, r#"{"connections":60}"#, 200).await;
            // Not even root can write to this one.
            let file = server.directory.0.join("config.json");
            fs::remove_file(&file).unwrap();
            fs::create_dir(&file).unwrap();
            let def = post("/settings", r#"{"action":"def"}"#);
            assert!(server.ask(def).await.0.starts_with("HTTP/1.1 200"));
            let config = &server.app.config;
            assert_eq!(config.settings().limits.connections, 50);
            assert_eq!(config.origin("connections"), "session");
            assert_eq!(config.origin("dht"), "default");
            change(&server, r#"{"reset":["connections"]}"#, 200).await;
            assert_eq!(config.settings().limits.connections, 60);
        });
    }

    #[test]
    fn a_flag_gives_way_until_the_next_start() {
        run(async {
            let (server, _) = start().await;
            let file = server.directory.0.join("config.json");
            let capacity = || {
                let hash = server.engine.list()[0].hash;
                server.engine.cache(&hash).unwrap().capacity >> 20
            };
            assert_eq!(capacity(), 16);
            let answer = change(&server, r#"{"cache":32}"#, 200).await;
            let session = r#""cache":{"value":32,"default":64,"source":"session","config":{"source":"flag","value":16}}"#;
            assert!(answer.contains(session), "{answer}");
            assert_eq!(capacity(), 32);
            let set = r#"{"action":"set","sets":{"CacheSize":50331648}}"#;
            assert!(
                server
                    .ask(post("/settings", set))
                    .await
                    .0
                    .starts_with("HTTP/1.1 200")
            );
            assert_eq!(capacity(), 48);
            let def = post("/settings", r#"{"action":"def"}"#);
            assert!(server.ask(&def).await.0.starts_with("HTTP/1.1 200"));
            assert_eq!(capacity(), 16);
            change(&server, r#"{"cache":32}"#, 200).await;
            assert!(!fs::read_to_string(&file).unwrap().contains("cache"));
            let answer = change(&server, r#"{"reset":["cache"]}"#, 200).await;
            assert!(answer.contains(r#""cache":{"value":16,"default":64,"source":"flag"}"#));
            assert_eq!(capacity(), 16);
        });
    }
}
