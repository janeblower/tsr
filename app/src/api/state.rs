//! How the server is doing as a whole.

use tsr_engine::log;
use tsr_wire::json::Value;

use super::App;
use crate::memory;
use crate::status::member;

/// What `/api/status` tells. Keeps no torrent open.
pub fn describe(app: &App) -> Value {
    let engine = &app.library.engine;
    let mut open = engine.list();
    open.retain(|torrent| torrent.open);
    let usage = engine.usage();
    let sum = |of: fn(&tsr_engine::Status) -> u64| open.iter().map(of).sum::<u64>();
    let mut members = vec![
        member("version", env!("CARGO_PKG_VERSION")),
        member("system", system().as_str()),
        member("uptime", app.started.elapsed().as_secs()),
    ];
    if let Some(memory) = memory::taken() {
        members.push(member("memory", memory));
    }
    let viewers = app.connections.borrow().viewers();
    members.extend([
        member("buffer", usage.held),
        member("buffer_limit", usage.limit),
        member("torrents", open.len() as u64),
        member("viewers", viewers as u64),
        member("peers", sum(|torrent| torrent.peers.connected as u64)),
        member("download_speed", sum(|torrent| torrent.download_rate)),
        member("upload_speed", sum(|torrent| torrent.upload_rate)),
        member("downloaded", usage.downloaded),
        member("uploaded", usage.uploaded),
        // Whoever has the log asks for it again only when there is more of it.
        member("log", log::written()),
    ]);
    Value::Object(members)
}

/// The kernel is what tells a router from a NAS.
fn system() -> String {
    let (system, processor) = (std::env::consts::OS, std::env::consts::ARCH);
    match std::fs::read_to_string("/proc/sys/kernel/osrelease") {
        Ok(kernel) => format!("{system} {} {processor}", kernel.trim()),
        Err(_) => format!("{system} {processor}"),
    }
}

#[cfg(test)]
mod tests {
    use crate::stand::{
        Client, Directory, LENGTH, Server, form, length, number, put, run, show, start,
    };
    use std::time::Duration;
    use tokio::time::sleep;
    use tsr_wire::json::{self, Value};
    use tsr_wire::link::hex;

    async fn told(server: &Server) -> Value {
        let (head, body) = server.ask("GET /api/status HTTP/1.1\r\n\r\n").await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        json::parse(&body).unwrap()
    }

    #[test]
    fn a_player_is_one_viewer() {
        run(async {
            let server = Server::new(Directory::new(), None);
            server.ask(form(&[], &show())).await;
            let hash = hex(&server.engine.list()[0].hash);
            // Nobody has it, so the players wait.
            let mut players = Vec::new();
            for index in [1, 1, 2] {
                let mut player = Client::new(server.address).await;
                let play = format!("GET /play/{hash}/{index} HTTP/1.1\r\n\r\n");
                player.send(play).await;
                assert!(player.head().await.starts_with("HTTP/1.1 200"));
                players.push(player);
            }
            assert_eq!(number(&told(&server).await, "viewers"), 2);
            drop(players);
            while number(&told(&server).await, "viewers") > 0 {
                sleep(Duration::from_millis(10)).await;
            }
        });
    }

    #[test]
    fn traffic_is_counted_past_the_end_of_a_torrent() {
        run(async {
            let (server, link) = start().await;
            for index in [1, 2] {
                let mut player = Client::new(server.address).await;
                let play = format!("GET /stream?{link}&index={index}&play HTTP/1.1\r\n\r\n");
                player.send(play).await;
                let head = player.head().await;
                player.body(length(&head)).await;
            }
            let now = told(&server).await;
            assert_eq!(number(&now, "torrents"), 1);
            assert_eq!(number(&now, "peers"), 1);
            assert!(number(&now, "buffer") >= LENGTH as u64);
            assert!(number(&now, "buffer") <= number(&now, "buffer_limit"));
            let downloaded = number(&now, "downloaded");
            assert!(downloaded >= LENGTH as u64);

            server.engine.remove(&server.engine.list()[0].hash);
            let now = told(&server).await;
            assert_eq!(number(&now, "torrents") + number(&now, "buffer"), 0);
            assert_eq!(number(&now, "downloaded"), downloaded);
        });
    }

    #[test]
    fn the_log_has_no_secrets() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let set = r#"{"auth":"me:hush-hush","s3_access_key":"hush-hush",
                "s3_secret_key":"hush-hush"}"#;
            let (head, _) = server.ask(put(set)).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let log = "GET /api/log HTTP/1.1\r\nAuthorization: Basic bWU6aHVzaC1odXNo\r\n\r\n";
            let (head, log) = server.ask(log).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let log = String::from_utf8(log).unwrap();
            assert!(log.contains(" info  settings changed: "), "{log}");
            assert!(!log.contains("hush") && !log.contains("bWU6"), "{log}");
        });
    }
}
