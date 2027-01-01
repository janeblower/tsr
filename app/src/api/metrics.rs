//! The numbers of `/api/stats` for Prometheus. Neither addresses of peers nor names of files.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Write};

use tsr_engine::{TorrentStats, TrackerStats, log};
use tsr_wire::link::hex;

use super::App;
use crate::http::ROUTES;
use crate::{host, memory};

/// The text exposition format of Prometheus.
#[derive(Default)]
struct Page(String);

impl Page {
    fn family(&mut self, name: &str, kind: &str, help: &str) {
        let _ = writeln!(self.0, "# HELP {name} {help}\n# TYPE {name} {kind}");
    }

    fn sample(&mut self, name: &str, labels: &str, value: impl Display) {
        let _ = writeln!(self.0, "{name}{labels} {value}");
    }

    fn gauge(&mut self, name: &str, help: &str, value: impl Display) {
        self.family(name, "gauge", help);
        self.sample(name, "", value);
    }

    fn counter(&mut self, name: &str, help: &str, value: impl Display) {
        self.family(name, "counter", help);
        self.sample(name, "", value);
    }

    fn labelled<V: Display>(
        &mut self,
        name: &str,
        kind: &str,
        help: &str,
        samples: impl IntoIterator<Item = (String, V)>,
    ) {
        self.family(name, kind, help);
        for (labels, value) in samples {
            self.sample(name, &labels, value);
        }
    }
}

/// A value between the quotes of a label.
fn escaped(value: &str) -> String {
    value
        .replace('\\', r"\\")
        .replace('"', r#"\""#)
        .replace('\n', r"\n")
}

fn label(name: &str, value: &str) -> String {
    format!("{{{name}=\"{}\"}}", escaped(value))
}

/// What `/metrics` tells. Keeps no torrent open.
pub fn describe(app: &App) -> String {
    let mut page = Page::default();
    server(app, &mut page);
    engine(app, &mut page);
    peers(app, &mut page);
    torrents(app, &mut page);
    http(app, &mut page);
    page.0
}

fn server(app: &App, page: &mut Page) {
    let version = label("version", env!("CARGO_PKG_VERSION"));
    page.labelled("tsr_build_info", "gauge", "Version.", [(version, 1)]);
    let uptime = app.started.elapsed().as_secs();
    page.gauge("tsr_uptime_seconds", "Time since the start.", uptime);
    if let Some(bytes) = memory::taken() {
        page.gauge("tsr_memory_bytes", "Memory of the server.", bytes);
    }
    if let Some(bytes) = memory::total() {
        page.gauge("tsr_memory_total_bytes", "Memory of the machine.", bytes);
    }
    if let Some(millis) = host::cpu_millis() {
        let seconds = format!("{}.{:03}", millis / 1000, millis % 1000);
        page.counter("tsr_cpu_seconds_total", "Processor time.", seconds);
    }
    if let Some(count) = host::threads() {
        page.gauge("tsr_threads", "Threads.", count);
    }
    if let Some(count) = host::descriptors() {
        page.gauge("tsr_open_descriptors", "Open files and sockets.", count);
    }
    let (warnings, errors, lost) = log::counts();
    page.labelled(
        "tsr_log_messages_total",
        "counter",
        "Lines of the log that tell of trouble.",
        [("warning", warnings), ("error", errors)]
            .map(|(level, count)| (label("level", level), count)),
    );
    page.counter("tsr_log_lost_total", "Lines of the log lost.", lost);
}

fn engine(app: &App, page: &mut Page) {
    let engine = &app.library.engine;
    let usage = engine.usage();
    let it = engine.network();
    page.gauge("tsr_cache_bytes", "Pieces in memory.", usage.held);
    page.gauge(
        "tsr_cache_limit_bytes",
        "Most that pieces in memory may take.",
        usage.limit,
    );
    page.gauge(
        "tsr_cache_readers",
        "Open readers of files.",
        it.cache.readers,
    );
    page.counter(
        "tsr_downloaded_bytes_total",
        "Received from peers.",
        usage.downloaded,
    );
    page.counter("tsr_uploaded_bytes_total", "Sent to peers.", usage.uploaded);
    let viewers = app.connections.borrow().viewers();
    page.gauge("tsr_viewers", "Who is watching.", viewers);
    let tally = it.tally;
    for (name, help, value) in [
        (
            "tsr_pieces_verified_total",
            "Pieces with the right hash.",
            tally.verified,
        ),
        (
            "tsr_pieces_corrupt_total",
            "Pieces with a wrong hash.",
            tally.corrupt,
        ),
        ("tsr_wasted_bytes_total", "Bytes of no use.", tally.wasted),
        (
            "tsr_block_repeats_total",
            "Blocks asked of a second peer.",
            tally.repeats,
        ),
        (
            "tsr_pieces_evicted_total",
            "Pieces that made room.",
            tally.evicted,
        ),
    ] {
        page.counter(name, help, value);
    }
    let dials = it.dials;
    page.labelled(
        "tsr_dials_total",
        "counter",
        "Connections to peers.",
        [
            ("tcp", "ok", dials.tcp),
            ("tcp", "failed", dials.tcp_failed),
            ("utp", "ok", dials.utp),
            ("utp", "failed", dials.utp_failed),
        ]
        .map(|(transport, result, count)| {
            let labels = format!("{{transport=\"{transport}\",result=\"{result}\"}}");
            (labels, count)
        }),
    );
    page.labelled(
        "tsr_incoming_total",
        "counter",
        "Peers that called.",
        [("ok", dials.incoming), ("failed", dials.incoming_failed)]
            .map(|(result, count)| (label("result", result), count)),
    );
    page.counter(
        "tsr_encrypted_connections_total",
        "Connections that were encrypted.",
        dials.encrypted,
    );
    page.gauge("tsr_dht_nodes", "Nodes of the DHT known.", it.dht.nodes);
    page.gauge(
        "tsr_dht_searches",
        "Searches in the DHT going on.",
        it.dht.searches,
    );
    page.counter(
        "tsr_dht_queries_total",
        "Questions asked in the DHT.",
        it.dht.queries,
    );
    page.counter(
        "tsr_dht_answers_total",
        "Answers got from the DHT.",
        it.dht.answers,
    );
    page.gauge(
        "tsr_utp_connections",
        "uTP connections.",
        it.utp_connections,
    );
    page.gauge(
        "tsr_utp_buffer_bytes",
        "Buffers of uTP connections.",
        it.utp_memory,
    );
    page.gauge("tsr_announces", "Trackers asked now.", it.announcing);
    page.gauge(
        "tsr_cache_slabs",
        "Blocks of 1 MiB taken for pieces.",
        it.cache.slabs,
    );
    page.gauge(
        "tsr_pieces_unjudged",
        "Pieces waiting for a check.",
        it.cache.unjudged,
    );
    let (ordered, done) = it.cache.batches;
    page.counter(
        "tsr_hasher_batches_total",
        "Batches handed to the hashing thread.",
        ordered,
    );
    page.counter(
        "tsr_hasher_batches_done_total",
        "Batches the hashing thread has done.",
        done,
    );
    let limits = app.config.settings().limits;
    // No sample where there is no limit.
    if let Some(limit) = limits.download {
        page.gauge(
            "tsr_download_limit_bytes_per_second",
            "Limit of receiving.",
            limit,
        );
    }
    if let Some(limit) = limits.upload {
        page.gauge(
            "tsr_upload_limit_bytes_per_second",
            "Limit of sending.",
            limit,
        );
    }
    page.gauge(
        "tsr_torrent_connections_limit",
        "Most peers of a torrent.",
        limits.connections,
    );
}

/// The peers counted. Not by their program: they name it themselves, as they like.
fn peers(app: &App, page: &mut Page) {
    let mut counts = BTreeMap::new();
    for peer in app.library.engine.peers() {
        let labels = format!(
            "{{transport=\"{}\",encrypted=\"{}\",direction=\"{}\",source=\"{}\"}}",
            if peer.utp.is_some() { "utp" } else { "tcp" },
            peer.encrypted,
            if peer.incoming { "in" } else { "out" },
            peer.source
        );
        *counts.entry(labels).or_insert(0u64) += 1;
    }
    page.labelled("tsr_peers", "gauge", "Connected peers.", counts);
}

/// The open ones: the others have nothing to tell.
fn torrents(app: &App, page: &mut Page) {
    let engine = &app.library.engine;
    let mut open = Vec::new();
    for (hash, status) in app.library.list() {
        let Some(status) = status else {
            continue;
        };
        let title = app.library.with(&hash, |entry| entry.title().to_string());
        let labels = format!(
            "{{hash=\"{}\",name=\"{}\"}}",
            hex(&hash),
            escaped(&title.unwrap_or_default())
        );
        open.push((labels, status, engine.details(&hash)));
    }
    page.gauge("tsr_torrents", "Open torrents.", open.len());
    let mut family = |name, kind, help, of: &dyn Fn(usize) -> Option<u64>| {
        let samples = open.iter().enumerate();
        let samples = samples.filter_map(|(at, (labels, ..))| Some((labels.clone(), of(at)?)));
        page.labelled(name, kind, help, samples);
    };
    family("tsr_torrent_peers", "gauge", "Connected peers.", &|at| {
        Some(open[at].1.peers.connected as u64)
    });
    family("tsr_torrent_seeds", "gauge", "Connected seeds.", &|at| {
        Some(open[at].1.peers.seeds as u64)
    });
    family(
        "tsr_torrent_download_bytes_per_second",
        "gauge",
        "Speed of receiving.",
        &|at| Some(open[at].1.download_rate),
    );
    family(
        "tsr_torrent_upload_bytes_per_second",
        "gauge",
        "Speed of sending.",
        &|at| Some(open[at].1.upload_rate),
    );
    family(
        "tsr_torrent_cache_bytes",
        "gauge",
        "Its pieces in memory.",
        &|at| open[at].2.as_ref().map(|it| it.held),
    );
    family(
        "tsr_torrent_downloaded_bytes_total",
        "counter",
        "Received since it was added.",
        &|at| open[at].2.as_ref().map(|it| it.downloaded),
    );
    family(
        "tsr_torrent_uploaded_bytes_total",
        "counter",
        "Sent since it was added.",
        &|at| open[at].2.as_ref().map(|it| it.uploaded),
    );
    family(
        "tsr_torrent_known_addresses",
        "gauge",
        "Addresses of peers known.",
        &|at| Some(open[at].1.peers.known as u64),
    );
    family(
        "tsr_torrent_corrupt_pieces_total",
        "counter",
        "Pieces with a wrong hash.",
        &|at| open[at].2.as_ref().map(|it| it.tally.corrupt),
    );
    family(
        "tsr_torrent_wasted_bytes_total",
        "counter",
        "Bytes of no use.",
        &|at| open[at].2.as_ref().map(|it| it.tally.wasted),
    );
    family(
        "tsr_torrent_stalled",
        "gauge",
        "1 while nothing comes though wanted.",
        &|at| Some(u64::from(open[at].1.trouble.is_some())),
    );
    trackers(
        open.iter().filter_map(|(_, _, details)| details.as_ref()),
        page,
    );
}

/// What the trackers said the last time.
fn trackers<'a>(torrents: impl Iterator<Item = &'a TorrentStats>, page: &mut Page) {
    // Two addresses at one host are one once the paths are gone, and a series may come only once.
    let mut seen = BTreeSet::new();
    let mut all = Vec::new();
    for torrent in torrents {
        for tracker in &torrent.trackers {
            let labels = format!(
                "{{hash=\"{}\",tracker=\"{}\"}}",
                hex(&torrent.hash),
                escaped(&tracker.url)
            );
            if seen.insert(labels.clone()) {
                all.push((labels, tracker));
            }
        }
    }
    let mut family = |name, help, of: fn(&TrackerStats) -> Option<u64>| {
        let samples = all.iter();
        let samples = samples.filter_map(|(labels, tracker)| Some((labels.clone(), of(tracker)?)));
        page.labelled(name, "gauge", help, samples);
    };
    family("tsr_tracker_up", "1 if the tracker has answered.", |it| {
        Some(u64::from(it.answered && it.error.is_none()))
    });
    family("tsr_tracker_peers", "Peers the tracker named.", |it| {
        Some(it.peers as u64)
    });
    family("tsr_tracker_seeds", "Seeds the tracker counts.", |it| {
        it.seeds.map(u64::from)
    });
    family(
        "tsr_tracker_leechers",
        "Leechers the tracker counts.",
        |it| it.leechers.map(u64::from),
    );
}

fn http(app: &App, page: &mut Page) {
    let it = app.counters.get();
    let connections = app.connections.borrow();
    page.gauge(
        "tsr_http_connections",
        "Open connections.",
        connections.open.len(),
    );
    page.labelled(
        "tsr_http_requests_total",
        "counter",
        "Requests by what they ask for.",
        ROUTES
            .iter()
            .zip(it.routes)
            .map(|(route, count)| (label("route", route), count)),
    );
    page.labelled(
        "tsr_http_responses_total",
        "counter",
        "Answers by the class of their status.",
        [
            ("2xx", it.ok),
            ("3xx", it.redirected),
            ("4xx", it.refused),
            ("5xx", it.failed),
        ]
        .map(|(class, count)| (label("class", class), count)),
    );
    page.counter(
        "tsr_http_denied_total",
        "Requests without or with a wrong password.",
        it.denied,
    );
    page.counter(
        "tsr_http_sent_bytes_total",
        "Sent to clients.",
        it.sent + connections.sending(),
    );
}

#[cfg(test)]
mod tests {
    use crate::stand::{Client, Directory, Server, length, run, start};

    async fn told(server: &Server) -> (String, String) {
        let (head, body) = server.ask("GET /metrics HTTP/1.1\r\n\r\n").await;
        (head, String::from_utf8(body).unwrap())
    }

    #[test]
    fn metrics_tell_of_torrents_and_of_nobody() {
        run(async {
            let (server, link) = start().await;
            let mut player = Client::new(server.address).await;
            let play = format!("GET /stream?{link}&index=1&play HTTP/1.1\r\n\r\n");
            player.send(play).await;
            let head = player.head().await;
            player.body(length(&head)).await;

            let (head, body) = told(&server).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert!(!head.contains("Access-Control"), "{head}");
            assert!(body.contains("\ntsr_torrents 1\n"), "{body}");
            assert!(body.contains("\ntsr_torrent_peers{hash=\""), "{body}");
            assert!(
                body.contains("tsr_http_requests_total{route=\"stream\"} 1\n"),
                "{body}"
            );
            assert!(body.contains("\ntsr_peers{transport=\""), "{body}");
            // Each family once, as the format asks.
            let families: Vec<_> = body.lines().filter(|it| it.starts_with("# TYPE")).collect();
            let unique: std::collections::BTreeSet<_> = families.iter().collect();
            assert_eq!(unique.len(), families.len());
            // No addresses of peers or viewers. The tracker of the stand is here too, and is told.
            let mut others = body.lines().filter(|it| !it.starts_with("tsr_tracker_"));
            assert!(others.all(|it| !it.contains("127.0.0.1")), "{body}");
        });
    }

    #[test]
    fn metrics_need_the_password() {
        run(async {
            let server = Server::new(Directory::new(), Some("me:secret"));
            let (head, _) = told(&server).await;
            assert!(head.starts_with("HTTP/1.1 401"), "{head}");
        });
    }

    #[test]
    fn a_label_cannot_be_broken_out_of() {
        assert_eq!(super::escaped("a\"b\\c\nd"), r#"a\"b\\c\nd"#);
    }
}
