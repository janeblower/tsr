//! What clients rely on and the record of TorrServer does not tell.

use std::collections::BTreeSet;
use std::fs;
use std::time::Duration;

use tokio::time::sleep;
use tsr_engine::{InfoHash, Limits, Trouble};
use tsr_wire::json::{self, Value};
use tsr_wire::link::hex;
use tsr_wire::torrent::{Torrent, info_hash};

use crate::library::{Details, Entry};
use crate::stand::{Client, Directory, LENGTH, Server, film, form, post, run, show, torrent};
use crate::status;

/// In the order of TorrServer.
const SETTINGS: &str = "CacheSize ReaderReadAHead PreloadCache RetrackersMode \
    TorrentDisconnectTimeout ConnectionsLimit DownloadRateLimit UploadRateLimit PeersListenPort \
    TorrentsSavePath FriendlyName ResponsiveMode DisableUPNP DisableUpload UseDisk \
    RemoveCacheOnDrop ForceEncrypt EnableDebug EnableDLNA EnableBonjour EnableRutorSearch \
    EnableTorznabSearch EnableIPv6 DisableTCP DisableUTP DisableDHT DisablePEX EnableLPD LPDIPv6 \
    ShowFSActiveTorr TrackTimecode";

const TORRENT: &str = "title category poster data timestamp name hash stat stat_string \
    loaded_size torrent_size preloaded_bytes preload_size download_speed upload_speed total_peers \
    pending_peers active_peers connected_seeders half_open_peers bytes_written \
    bytes_written_data bytes_read bytes_read_data bytes_read_useful_data storage stored_size \
    storage_path storage_error trouble file_stats";

fn names(value: &Value) -> Vec<&str> {
    let Value::Object(members) = value else {
        panic!("not an object: {value:?}");
    };
    members.iter().map(|(name, _)| name.as_str()).collect()
}

fn hash_of(torrent: &[u8]) -> InfoHash {
    info_hash(Torrent::parse(torrent).unwrap().info_bytes)
}

/// Asks and sees that the status is this one.
async fn expect(server: &Server, request: &str, status: u16) -> (String, Vec<u8>) {
    let (head, body) = server.ask(request).await;
    let wanted = format!("HTTP/1.1 {status} ");
    assert!(head.starts_with(&wanted), "{status}: {request}{head}");
    (head, body)
}

fn is_open(server: &Server, hash: &InfoHash) -> bool {
    let status = server.engine.status(hash);
    status.is_some_and(|status| status.open)
}

#[test]
fn no_name_is_missing_in_what_is_told() {
    run(async {
        let server = Server::new(Directory::new(), None);
        let get = post("/settings", r#"{"action":"get"}"#);
        let settings = json::parse(&expect(&server, &get, 200).await.1).unwrap();
        assert_eq!(names(&settings).join(" "), SETTINGS);

        let hash = server.add(&show()).await;
        let preload = format!("GET /stream?link={hash}&index=1&preload HTTP/1.1\r\n\r\n");
        expect(&server, &preload, 200).await;
        let get = format!(r#"{{"action":"get","hash":"{hash}"}}"#);
        let (_, told) = expect(&server, &post("/torrents", &get), 200).await;
        let told = json::parse(&told).unwrap();
        server.ask(form(&[("storage", "folder")], &show())).await;

        // Those that are zero are left out, and the stand cannot have all others at once.
        let (library, hash) = (&server.app.library, hash_of(&show()));
        library.with(&hash, |entry| {
            let storage = entry.storage.as_ref().unwrap();
            storage.fail(format_args!("Show"), "the disk is full".to_string());
        });
        let mut busy = server.engine.status(&hash).unwrap();
        (busy.download_rate, busy.upload_rate, busy.uploaded) = (1, 1, 1);
        (busy.peers.known, busy.peers.connecting) = (9, 1);
        (busy.peers.connected, busy.peers.seeds) = (1, 1);
        busy.trouble = Some(Trouble::Stalled);
        let busy = status::torrent(library, &hash, Some(&busy), false).unwrap();
        let all: BTreeSet<_> = names(&told).into_iter().chain(names(&busy)).collect();
        assert_eq!(all, TORRENT.split_whitespace().collect());
    });
}

#[test]
fn the_page_is_guarded_and_sent_once() {
    run(async {
        let server = Server::new(Directory::new(), None);
        let get = |known: &str| format!("GET / HTTP/1.1\r\nIf-None-Match: {known}\r\n\r\n");
        let (head, _) = expect(&server, &get("\"old\""), 200).await;
        for line in [
            "Content-Type: text/html; charset=utf-8",
            "Content-Encoding: gzip",
            "Cache-Control: no-cache",
            "Content-Security-Policy: default-src 'none'; script-src 'sha256-",
            "X-Frame-Options: DENY",
            "X-Content-Type-Options: nosniff",
            "Referrer-Policy: no-referrer",
        ] {
            assert!(head.contains(&format!("\r\n{line}")), "{line}: {head}");
        }
        let mut lines = head.lines();
        let tag = lines.find_map(|line| line.strip_prefix("ETag: ")).unwrap();
        expect(&server, &get(tag), 304).await;
        expect(&server, &get(&format!("W/{tag}")), 304).await;
    });
}

/// The system asks for these by itself, and has no password to give.
#[test]
fn the_page_can_be_put_on_the_home_screen() {
    run(async {
        let server = Server::new(Directory::new(), Some("me:x"));
        for (path, kind) in [
            ("/manifest.webmanifest", "application/manifest+json"),
            ("/icon.png", "image/png"),
        ] {
            let get = format!("GET {path} HTTP/1.1\r\n\r\n");
            let (head, _) = expect(&server, &get, 200).await;
            let line = format!("\r\nContent-Type: {kind}\r\n");
            assert!(head.contains(&line), "{head}");
        }
        let manifest = json::parse(include_bytes!("page/manifest.json")).unwrap();
        assert!(names(&manifest).contains(&"start_url"));
    });
}

#[test]
fn requests_are_looked_at_in_one_order() {
    run(async {
        let open = Server::new(Directory::new(), None);
        let closed = Server::new(Directory::new(), Some("me:x"));
        for (server, request, status, header) in [
            (&open, "GET /healthz evil.example", 200, ""),
            (&open, "GET /readyz evil.example", 200, ""),
            (&open, "GET /api/settings evil.example", 403, ""),
            (&open, "OPTIONS /torrents evil.example", 403, ""),
            (&open, "GET /nothing evil.example", 403, ""),
            (&closed, "GET /echo evil.example", 200, ""),
            (
                &closed,
                "PUT /api/nothing nas",
                404,
                "Content-Type: application/json",
            ),
            (&closed, "OPTIONS /api/settings nas", 405, "Allow: GET, PUT"),
            (&closed, "HEAD /api/settings nas", 405, "Allow: GET, PUT"),
            (&closed, "PUT /api/settings nas", 401, ""),
            (&open, "GET /api/log evil.example", 403, ""),
            (&closed, "GET /api/status nas", 401, ""),
            (&closed, "GET /api/log nas", 401, ""),
            (&closed, "PUT /api/log nas", 405, "Allow: GET"),
            (
                &closed,
                "OPTIONS /nothing nas",
                204,
                "Access-Control-Allow-Methods: ",
            ),
            (&closed, "PUT /nothing nas", 404, ""),
            (&closed, "GET /torrents nas", 405, "Allow: POST"),
            (&closed, "POST /stream nas", 405, "Allow: GET, HEAD"),
            // There is no JSON in it either.
            (
                &closed,
                "POST /torrents nas",
                401,
                "WWW-Authenticate: Basic ",
            ),
        ] {
            let (line, host) = request.rsplit_once(' ').unwrap();
            let wire = format!("{line} HTTP/1.1\r\nHost: {host}\r\n\r\n");
            let (head, _) = expect(server, &wire, status).await;
            assert!(head.contains(&format!("\r\n{header}")), "{request}: {head}");
            // Lampa reads errors too, and nobody but our page reads the settings.
            let shared = head.contains("\r\nAccess-Control-Allow-Origin: *\r\n");
            assert_eq!(shared, !request.contains("/api/"), "{request}: {head}");
        }
    });
}

#[test]
fn a_player_may_save_what_it_plays() {
    run(async {
        let server = Server::new(Directory::new(), None);
        let hash = hash_of(&show());
        let query = format!("link={}&title=T%20t&category=tv&poster=p&save", hex(&hash));
        let mut client = Client::new(server.address).await;
        let request = format!("GET /stream?{query} HTTP/1.1\r\n\r\n");
        client.send(request).await;
        while !server.app.library.knows(&hash) {
            sleep(Duration::from_millis(10)).await;
        }
        server.meet_peer(&hash).await;
        assert!(client.head().await.starts_with("HTTP/1.1 200"));
        let saved = |server: &Server| server.directory.0.join(hex(&hash) + ".torrent");
        assert!(Torrent::parse(&fs::read(saved(&server)).unwrap()).is_ok());
        let about = |entry: &mut Entry| {
            let details = &entry.details;
            [&details.title, &details.category, &details.poster].map(String::clone)
        };
        let about = server.app.library.with(&hash, about);
        assert_eq!(about.unwrap(), ["T t", "tv", "p"]);

        // Whoever has no password plays it all the same, and nothing is kept.
        let server = Server::new(Directory::new(), Some("me:x"));
        let library = &server.app.library;
        let file = show();
        let added = library.add_file(&file, Details::default(), false, None);
        assert_eq!(added.await, Ok(hash));
        let request = format!("HEAD /stream?{query}&index=1&play HTTP/1.1\r\n\r\n");
        expect(&server, &request, 200).await;
        assert!(!saved(&server).exists());
    });
}

#[test]
fn players_are_told_when_the_cache_is_too_small() {
    run(async {
        const PIECE: usize = 8 << 20;
        let server = Server::new(Directory::new(), None);
        // The only file needs no number. Nobody has it, and the cache holds two of its pieces.
        let info = format!(
            "d6:lengthi{}e4:name1:f12:piece lengthi{PIECE}e6:pieces80:",
            4 * PIECE
        );
        let film = [b"d4:info", info.as_bytes(), &[0; 80], b"ee"].concat();
        server.ask(form(&[], &film)).await;
        let hash = hex(&hash_of(&film));
        let play = |piece: usize| {
            let start = piece * PIECE;
            format!("GET /stream?link={hash}&play HTTP/1.1\r\nRange: bytes={start}-\r\n\r\n")
        };
        let mut players = Vec::new();
        for piece in [0, 2] {
            let mut player = Client::new(server.address).await;
            player.send(play(piece)).await;
            assert!(player.head().await.starts_with("HTTP/1.1 206"));
            players.push(player);
        }
        let (head, body) = expect(&server, &play(1), 503).await;
        assert!(head.contains("\r\nRetry-After: 5\r\n"), "{head}");
        assert_eq!(body, br#"{"error":"too many readers for the cache"}"#);

        // Nothing waits for room once its player has left.
        let connected = || server.app.connections.borrow().open.len();
        let mut player = Client::new(server.address).await;
        player.send(play(1)).await;
        while connected() < 3 {
            sleep(Duration::from_millis(10)).await;
        }
        sleep(Duration::from_millis(100)).await;
        drop(player);
        sleep(Duration::from_secs(1)).await;
        assert_eq!(connected(), 2);
        let limits = server.app.config.settings().limits;
        server.engine.configure(Limits {
            cache: PIECE / 2,
            ..limits
        });
        expect(&server, &play(1), 500).await;
    });
}

#[cfg(unix)]
#[test]
fn what_is_kept_is_private() {
    use std::os::unix::fs::PermissionsExt;
    run(async {
        let server = Server::new(Directory::new(), None);
        // The stand has made that of the server itself.
        let directory = server.directory.0.join("new");
        let rules = tsr_engine::Rules {
            private: false,
            loopback: false,
            v4_only: false,
        };
        crate::library::Library::open(server.engine, &directory, rules).unwrap();
        let about = fs::metadata(&directory).unwrap();
        assert_eq!(about.permissions().mode() & 0o777, 0o700);
    });
}

#[test]
fn downloads_go_on_after_a_restart_three_at_a_time() {
    run(async {
        let before = Server::new(Directory::new(), None);
        let mut hashes = Vec::new();
        for name in ["A", "B", "C", "D"] {
            let torrent = torrent(name, &[("a", 100_000), ("b", LENGTH - 100_000)]);
            before.ask(form(&[("storage", "folder")], &torrent)).await;
            hashes.push((hash_of(&torrent), name));
        }
        let server = Server::new(Directory(before.directory.0.clone()), None);
        server.app.library.resume();
        let open = || {
            let open = hashes.iter().filter(|(hash, _)| is_open(&server, hash));
            open.copied().collect::<Vec<_>>()
        };
        while open().len() < 3 {
            sleep(Duration::from_millis(10)).await;
        }
        sleep(Duration::from_millis(100)).await;
        let first = open();
        assert_eq!(first.len(), 3);

        // Players close a torrent when they are done with it.
        let (hash, name) = first[0];
        let close = format!(r#"{{"action":"drop","hash":"{}"}}"#, hex(&hash));
        expect(&server, &post("/torrents", &close), 200).await;
        assert!(is_open(&server, &hash));
        server.meet_peer(&hash).await;
        let file = server.directory.0.join("downloads").join(name).join("a");
        while !fs::read(&file).is_ok_and(|bytes| bytes == film()[..100_000]) {
            sleep(Duration::from_millis(10)).await;
        }
        // The last one has its turn.
        while hashes
            .iter()
            .any(|it| !first.contains(it) && !is_open(&server, &it.0))
        {
            sleep(Duration::from_millis(10)).await;
        }
    });
}
