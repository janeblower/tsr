//! All that is known of the server, its torrents and their peers, for the page of statistics.
//! Asking keeps no torrent open.

use std::collections::BTreeMap;
use std::time::Duration;

use tsr_engine::{InfoHash, PeerStats, Tally, TorrentStats, log};
use tsr_wire::json::Value;
use tsr_wire::link::hex;
use tsr_wire::magnet::parse_hash;

use super::{App, state};
use crate::history::{PERIOD, SERVER, Series, TORRENT};
use crate::status::{member, place_name, trouble_name};
use crate::{host, memory};

fn object<const N: usize>(members: [(&str, Value); N]) -> Value {
    let members = members
        .into_iter()
        .filter(|(_, value)| *value != Value::Null);
    Value::Object(members.map(|(name, value)| member(name, value)).collect())
}

fn list<T>(items: impl IntoIterator<Item = T>, one: impl FnMut(T) -> Value) -> Value {
    Value::Array(items.into_iter().map(one).collect())
}

fn number(value: impl TryInto<u64>) -> Value {
    value.try_into().unwrap_or(u64::MAX).into()
}

fn maybe(value: Option<impl TryInto<u64>>) -> Value {
    value.map_or(Value::Null, number)
}

fn millis(value: Duration) -> Value {
    number(value.as_millis())
}

fn text(value: &str) -> Value {
    value.into()
}

fn series<const N: usize>(names: [&str; N], series: Option<&Series<N>>) -> Value {
    let columns = names.into_iter().enumerate().map(|(at, name)| {
        let column = series.map_or_else(Vec::new, |series| series.column(at).map(number).collect());
        member(name, Value::Array(column))
    });
    Value::Object(columns.collect())
}

fn tally(it: Tally) -> Value {
    object([
        ("verified", number(it.verified)),
        ("corrupt", number(it.corrupt)),
        ("wasted", number(it.wasted)),
        ("repeats", number(it.repeats)),
        ("evicted", number(it.evicted)),
    ])
}

/// The title of each torrent of the list.
fn titles(app: &App) -> BTreeMap<InfoHash, String> {
    let shown = app.library.list().into_iter();
    shown
        .filter_map(|(hash, _)| {
            let title = app.library.with(&hash, |entry| entry.title().to_string())?;
            Some((hash, title))
        })
        .collect()
}

/// What `/api/stats` tells.
pub fn describe(app: &App) -> Value {
    let engine = &app.library.engine;
    let history = app.history.borrow();
    object([
        ("server", server(app)),
        ("period", number(PERIOD)),
        ("history", series(SERVER, Some(&history.server))),
        ("watchers", watchers(app)),
        ("network", network(app)),
        ("torrents", torrents(app)),
        ("clients", summary(&engine.peers())),
        ("http", http(app)),
        ("log", journal()),
    ])
}

/// What `/api/status` tells, and more of the machine.
fn server(app: &App) -> Value {
    let Value::Object(mut members) = state::describe(app) else {
        return Value::Null;
    };
    for (name, value) in [
        ("memory_total", maybe(memory::total())),
        ("cpu_millis", maybe(host::cpu_millis())),
        ("threads", maybe(host::threads())),
        ("descriptors", maybe(host::descriptors())),
        ("load", host::load().map_or(Value::Null, |it| text(&it))),
        (
            "processors",
            maybe(std::thread::available_parallelism().ok().map(usize::from)),
        ),
    ] {
        if value != Value::Null {
            members.push(member(name, value));
        }
    }
    Value::Object(members)
}

fn watchers(app: &App) -> Value {
    let titles = titles(app);
    let films = app.connections.borrow().films();
    list(films, |film| {
        let title = titles.get(&film.hash).map_or("", String::as_str);
        object([
            ("client", text(&film.client.to_string())),
            ("hash", text(&hex(&film.hash))),
            ("title", text(title)),
            ("file", text(&film.path)),
            ("given", number(film.given)),
            ("speed", number(film.rate)),
            ("waited", millis(film.waited)),
            ("lasted", millis(film.lasted)),
            ("connections", number(film.connections)),
        ])
    })
}

fn network(app: &App) -> Value {
    let engine = &app.library.engine;
    let it = engine.network();
    let settings = app.config.settings();
    let limits = settings.limits;
    let address = |secret| {
        let address = app.doors.borrow().address(secret);
        address.map_or(Value::Null, |it| text(&it.to_string()))
    };
    let dials = it.dials;
    let dht = it.dht;
    object([
        ("port", maybe(it.port)),
        ("port_v6", maybe(it.port_v6)),
        ("chosen_port", number(limits.port)),
        ("ipv6", Value::Bool(it.ipv6)),
        ("tcp_listening", Value::Bool(it.tcp_listening)),
        ("utp", Value::Bool(limits.utp)),
        ("dht_on", Value::Bool(limits.dht)),
        ("pex", Value::Bool(limits.pex)),
        ("download_limit", maybe(limits.download)),
        ("upload_limit", maybe(limits.upload)),
        ("connections_limit", number(limits.connections)),
        ("utp_connections", number(it.utp_connections)),
        ("utp_memory", number(it.utp_memory)),
        (
            "dht",
            object([
                ("nodes", number(dht.nodes)),
                ("searches", number(dht.searches)),
                ("in_flight", number(dht.in_flight)),
                ("queries", number(dht.queries)),
                ("answers", number(dht.answers)),
            ]),
        ),
        (
            "dials",
            object([
                ("tcp", number(dials.tcp)),
                ("tcp_failed", number(dials.tcp_failed)),
                ("utp", number(dials.utp)),
                ("utp_failed", number(dials.utp_failed)),
                ("encrypted", number(dials.encrypted)),
                ("incoming", number(dials.incoming)),
                ("incoming_failed", number(dials.incoming_failed)),
            ]),
        ),
        ("announcing", number(it.announcing)),
        ("announces_limit", number(it.announces_limit)),
        (
            "cache",
            object([
                ("held", number(engine.usage().held)),
                ("limit", number(engine.usage().limit)),
                ("slabs", number(it.cache.slabs)),
                ("readers", number(it.cache.readers)),
                ("unjudged", number(it.cache.unjudged)),
                ("hasher", Value::Bool(it.cache.hasher)),
                ("read_ahead", number(limits.ahead)),
                ("batches", number(it.cache.batches.0)),
                ("batches_done", number(it.cache.batches.1)),
            ]),
        ),
        ("tally", tally(it.tally)),
        ("http_address", address(false)),
        ("https_address", address(true)),
        (
            "mdns_name",
            match settings.mdns {
                true => text(&settings.mdns_name),
                false => Value::Null,
            },
        ),
    ])
}

/// All torrents of the list, open or not.
fn torrents(app: &App) -> Value {
    let engine = &app.library.engine;
    list(app.library.list(), |(hash, status)| {
        let details = engine.details(&hash);
        let open = status.as_ref();
        let entry = app.library.with(&hash, |entry| {
            let storage = entry.storage.as_ref();
            object([
                ("hash", text(&hex(&hash))),
                ("title", text(entry.title())),
                ("category", text(&entry.details.category)),
                ("size", number(entry.length)),
                ("added", number(entry.added)),
                ("saved", Value::Bool(entry.saved)),
                ("open", Value::Bool(open.is_some())),
                (
                    "storage",
                    storage.map_or(Value::Null, |it| text(place_name(&it.place))),
                ),
                ("stored", maybe(storage.map(|it| it.stored()))),
                ("download_speed", maybe(open.map(|it| it.download_rate))),
                ("upload_speed", maybe(open.map(|it| it.upload_rate))),
                ("peers", maybe(open.map(|it| it.peers.connected))),
                ("seeds", maybe(open.map(|it| it.peers.seeds))),
                ("known", maybe(open.map(|it| it.peers.known))),
                (
                    "downloaded",
                    maybe(details.as_ref().map(|it| it.downloaded)),
                ),
                ("uploaded", maybe(details.as_ref().map(|it| it.uploaded))),
                ("buffer", maybe(details.as_ref().map(|it| it.held))),
                ("viewed", number(app.library.viewed.count(&hash))),
                (
                    "trouble",
                    open.and_then(|it| it.trouble)
                        .map_or(Value::Null, |it| text(trouble_name(it))),
                ),
            ])
        });
        entry.unwrap_or(Value::Null)
    })
}

/// The peers counted by what they are.
fn summary(peers: &[PeerStats]) -> Value {
    let count = |of: fn(&PeerStats) -> String| {
        let mut counts = BTreeMap::new();
        for peer in peers {
            *counts.entry(of(peer)).or_insert(0u64) += 1;
        }
        let members = counts.into_iter();
        Value::Object(members.map(|(name, count)| (name, count.into())).collect())
    };
    object([
        // By the program, whatever its version.
        (
            "programs",
            count(|peer| {
                let name = peer.client.split([' ', '/']).next().unwrap_or_default();
                name.to_string()
            }),
        ),
        (
            "transport",
            count(|peer| if peer.utp.is_some() { "uTP" } else { "TCP" }.to_string()),
        ),
        (
            "encryption",
            count(|peer| if peer.encrypted { "yes" } else { "no" }.to_string()),
        ),
        ("source", count(|peer| peer.source.to_string())),
        (
            "direction",
            count(|peer| if peer.incoming { "in" } else { "out" }.to_string()),
        ),
    ])
}

fn http(app: &App) -> Value {
    let it = app.counters.get();
    let connections = app.connections.borrow();
    object([
        ("connections", number(connections.open.len())),
        ("most", number(crate::listen::MAX_CONNECTIONS)),
        ("requests", number(it.requests)),
        ("ok", number(it.ok)),
        ("redirected", number(it.redirected)),
        ("refused", number(it.refused)),
        ("failed", number(it.failed)),
        ("denied", number(it.denied)),
        ("sent", number(it.sent + connections.sending())),
        (
            "routes",
            Value::Object(
                crate::http::ROUTES
                    .iter()
                    .zip(it.routes)
                    .filter(|&(_, count)| count > 0)
                    .map(|(name, count)| member(name, count))
                    .collect(),
            ),
        ),
    ])
}

fn journal() -> Value {
    let (warnings, errors, lost) = log::counts();
    object([
        ("lines", number(log::written())),
        ("warnings", number(warnings)),
        ("errors", number(errors)),
        ("lost", number(lost)),
    ])
}

/// What `/api/stats/peers` tells.
pub fn peers(app: &App) -> Value {
    let titles = titles(app);
    let peers = app.library.engine.peers();
    list(peers, |peer| {
        let title = titles.get(&peer.hash).map_or("", String::as_str);
        let utp = peer.utp.map(|it| {
            object([
                ("rtt", number(it.rtt / 1000)),
                ("window", number(it.window)),
                ("in_flight", number(it.in_flight)),
                ("resent", number(it.resent)),
                ("expired", number(it.expired)),
            ])
        });
        object([
            ("hash", text(&hex(&peer.hash))),
            ("title", text(title)),
            ("address", text(&peer.address.to_string())),
            ("client", text(&peer.client)),
            ("utp", utp.unwrap_or(Value::Null)),
            ("encrypted", Value::Bool(peer.encrypted)),
            ("incoming", Value::Bool(peer.incoming)),
            ("source", text(peer.source)),
            ("connected", millis(peer.connected)),
            ("download_speed", number(peer.download_rate)),
            ("upload_speed", number(peer.upload_rate)),
            ("downloaded", number(peer.downloaded)),
            ("uploaded", number(peer.uploaded)),
            ("pieces", number(peer.pieces)),
            ("of", number(peer.of)),
            ("choking", Value::Bool(peer.choking)),
            ("choked", Value::Bool(peer.choked)),
            ("interested", Value::Bool(peer.interested)),
            ("owed", number(peer.owed)),
            ("waiting", number(peer.pace.waiting)),
            ("limit", number(peer.pace.limit)),
            (
                "round_trip",
                maybe(peer.pace.round_trip.map(|it| it.as_millis())),
            ),
            (
                "per_block",
                maybe(peer.pace.per_block.map(|it| it.as_micros())),
            ),
            ("snubbed", Value::Bool(peer.pace.snubbed)),
        ])
    })
}

/// What `/api/stats/torrent/{hash}` tells. `None` if there is no such torrent.
pub fn torrent(app: &App, hash: &str) -> Option<Value> {
    let hash = parse_hash(hash)?;
    if !app.library.knows(&hash) {
        return None;
    }
    let engine = &app.library.engine;
    let details = engine.details(&hash);
    // Unlike `status` this keeps no torrent open.
    let status = engine.list().into_iter().find(|it| it.hash == hash);
    let info = status.and_then(|it| it.info);
    let history = app.history.borrow();
    app.library.with(&hash, |entry| {
        let preload = entry.preload.as_ref().map(|it| {
            object([
                ("planned", number(it.planned)),
                ("given", number(it.given.get())),
                ("running", Value::Bool(it.running.get())),
            ])
        });
        let storage = entry.storage.as_ref().map(|it| {
            object([
                ("path", text(&it.location())),
                ("stored", number(it.stored())),
                ("whole", Value::Bool(it.is_whole())),
                ("error", it.error().map_or(Value::Null, |it| text(&it))),
            ])
        });
        object([
            ("hash", text(&hex(&hash))),
            ("title", text(entry.title())),
            ("name", text(&entry.name)),
            ("size", number(entry.length)),
            ("added", number(entry.added)),
            ("files", maybe(info.as_ref().map(|it| it.files.len()))),
            ("pieces", maybe(info.as_ref().map(|it| it.pieces.len()))),
            (
                "piece_length",
                maybe(info.as_ref().map(|it| it.piece_length)),
            ),
            ("preload", preload.unwrap_or(Value::Null)),
            ("storage", storage.unwrap_or(Value::Null)),
            ("period", number(PERIOD)),
            ("history", series(TORRENT, history.torrents.get(&hash))),
            ("engine", details.map_or(Value::Null, |it| live(&it))),
        ])
    })
}

fn live(it: &TorrentStats) -> Value {
    let addresses = it.addresses;
    object([
        ("open", Value::Bool(it.open)),
        ("joined", Value::Bool(it.joined)),
        ("private", Value::Bool(it.private)),
        ("opened", it.opened.map_or(Value::Null, millis)),
        ("download_speed", number(it.download_rate)),
        ("upload_speed", number(it.upload_rate)),
        ("downloaded", number(it.downloaded)),
        ("uploaded", number(it.uploaded)),
        ("tally", tally(it.tally)),
        ("cached", number(it.cached)),
        ("checked", number(it.checked)),
        ("held", number(it.held)),
        ("describing", number(it.describing)),
        ("metadata_pieces", maybe(it.metadata.map(|it| it.1))),
        ("metadata_got", maybe(it.metadata.map(|it| it.0))),
        ("paused", Value::Bool(it.paused)),
        (
            "trouble",
            it.trouble.map_or(Value::Null, |it| text(trouble_name(it))),
        ),
        ("closes_in", it.closes_in.map_or(Value::Null, millis)),
        (
            "addresses",
            object([
                ("known", number(addresses.known)),
                ("pex", number(addresses.pex)),
                ("dht", number(addresses.dht)),
                ("tracker", number(addresses.tracker)),
                ("retracker", number(addresses.retracker)),
                ("connecting", number(addresses.connecting)),
                ("connected", number(addresses.connected)),
                ("failed", number(addresses.failed)),
                ("worked", number(addresses.worked)),
                ("banned", number(addresses.banned)),
            ]),
        ),
        (
            "trackers",
            list(&it.trackers, |tracker| {
                object([
                    ("url", text(&tracker.url)),
                    ("source", text(tracker.source)),
                    ("answered", Value::Bool(tracker.answered)),
                    ("ago", tracker.ago.map_or(Value::Null, millis)),
                    ("peers", number(tracker.peers)),
                    ("seeds", maybe(tracker.seeds)),
                    ("leechers", maybe(tracker.leechers)),
                    ("interval", maybe(tracker.interval)),
                    ("next", tracker.next.map_or(Value::Null, millis)),
                    ("error", tracker.error.as_deref().map_or(Value::Null, text)),
                ])
            }),
        ),
        (
            "readers",
            list(&it.readers, |reader| {
                object([
                    ("position", number(reader.position)),
                    ("start", number(reader.window.start)),
                    ("end", number(reader.window.end)),
                    ("rate", number(reader.rate)),
                    ("pace", maybe(reader.pace)),
                    ("waiting", reader.waiting.map_or(Value::Null, millis)),
                    ("blocked", reader.blocked.map_or(Value::Null, millis)),
                ])
            }),
        ),
        (
            "storing",
            it.storing
                .map_or(Value::Null, |(all, stored, writing, failed)| {
                    object([
                        ("parts", number(all)),
                        ("stored", number(stored)),
                        ("writing", Value::Bool(writing)),
                        ("failed", Value::Bool(failed)),
                    ])
                }),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history;
    use crate::stand::{Client, Directory, Server, length, number, run, start};
    use tokio::time::sleep;
    use tsr_wire::json;

    async fn told(server: &Server, path: &str) -> Value {
        let (head, body) = server.ask(format!("GET {path} HTTP/1.1\r\n\r\n")).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        json::parse(&body).unwrap()
    }

    fn items(value: &Value) -> &[Value] {
        match value {
            Value::Array(items) => items,
            other => panic!("not a list: {other:?}"),
        }
    }

    #[test]
    fn a_film_that_is_watched_shows_its_peer_and_viewer() {
        run(async {
            let (server, link) = start().await;
            let mut player = Client::new(server.address).await;
            let play = format!("GET /stream?{link}&index=1&play HTTP/1.1\r\n\r\n");
            player.send(play).await;
            let head = player.head().await;
            player.body(length(&head)).await;
            history::sample(&server.app, 0, 0);

            let all = told(&server, "/api/stats").await;
            let torrents = items(all.get("torrents").unwrap());
            assert_eq!(number(&torrents[0], "peers"), 1);
            let watchers = items(all.get("watchers").unwrap());
            assert_eq!(number(&watchers[0], "given"), length(&head) as u64);
            let history = all.get("history").unwrap();
            assert_eq!(items(history.get("peers").unwrap()), [Value::from(1u64)]);

            // The sample has measured what was given: it is a speed now.
            assert!(number(&watchers[0], "speed") > 0);
            let routes = all.get("http").unwrap().get("routes").unwrap();
            assert_eq!(number(routes, "stream"), 1);

            let peers = told(&server, "/api/stats/peers").await;
            assert!(number(&items(&peers)[0], "downloaded") >= length(&head) as u64);

            let hash = server.engine.list()[0].hash;
            // What ends a pause is seen only at the next tick.
            while server.engine.details(&hash).unwrap().paused {
                sleep(Duration::from_millis(10)).await;
            }
            let hash = hex(&hash);
            let one = told(&server, &format!("/api/stats/torrent/{hash}")).await;
            assert_eq!(number(&one, "period"), PERIOD);
            let engine = one.get("engine").unwrap();
            assert!(number(engine.get("tally").unwrap(), "verified") > 0);
            assert_eq!(number(engine.get("addresses").unwrap(), "connected"), 1);
            // Its reader may be gone or not: either way nothing is paused or in trouble.
            assert_eq!(engine.get("paused"), Some(&Value::Bool(false)));
            assert_eq!(engine.get("trouble"), None);

            let none = format!("GET /api/stats/torrent/{} HTTP/1.1\r\n\r\n", "0".repeat(40));
            let (head, _) = server.ask(none).await;
            assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        });
    }

    #[test]
    fn statistics_need_the_password() {
        run(async {
            let server = Server::new(Directory::new(), Some("me:secret"));
            for path in ["/api/stats", "/api/stats/peers", "/api/stats/torrent/x"] {
                let (head, _) = server.ask(format!("GET {path} HTTP/1.1\r\n\r\n")).await;
                assert!(head.starts_with("HTTP/1.1 401"), "{path}: {head}");
            }
        });
    }
}
