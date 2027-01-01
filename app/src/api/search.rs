//! Torrents are looked for at Torznab indexers, such as Jackett and Prowlarr. The server asks, so
//! that their key stays with it.

use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::time::Duration;

use tsr_engine::fetch::Fetched;
use tsr_wire::json::Value;
use tsr_wire::url::Url;
use tsr_wire::xml::{attribute, tags, text};

use super::{App, error, json};
use crate::http::Connection;
use crate::outside;

/// Searches at once: each may hold a long answer.
pub const SLOTS: usize = 4;
/// An indexer asks many sites before it answers.
const PATIENCE: Duration = Duration::from_secs(30);

/// Before the name of a link that was found.
const FOUND: &str = "found:";
const MAX_LINKS: usize = 4096;
const MAX_LINK: usize = 4096;
const STRANGE: &str = "not a Torznab answer";

/// The links to torrent files that were found last. Indexers put their key into them, so others
/// get only a name for each.
#[derive(Default)]
pub struct Found {
    /// Names from before a restart are to mean nothing.
    hasher: RandomState,
    links: VecDeque<(u64, String)>,
}

impl Found {
    fn keep(&mut self, link: String) -> String {
        let name = self.hasher.hash_one(&link);
        self.links.retain(|(known, _)| *known != name);
        if self.links.len() == MAX_LINKS {
            self.links.pop_front();
        }
        self.links.push_back((name, link));
        format!("{FOUND}{name:016x}")
    }

    /// The link that `text` is the name of, or else `text` itself; None for one that is forgotten.
    pub fn link(&self, text: String) -> Option<String> {
        let Some(name) = text.strip_prefix(FOUND) else {
            return Some(text);
        };
        let name = u64::from_str_radix(name, 16).ok()?;
        let (_, link) = self.links.iter().find(|(known, _)| *known == name)?;
        Some(link.clone())
    }
}

/// What an `item` of a Torznab answer says; None if there is nothing to add it by.
fn result(item: &str, found: &mut Found) -> Option<Value> {
    let attributes = tags(item, "torznab:attr").chain(tags(item, "newznab:attr"));
    let attributes: Vec<_> = attributes
        .filter_map(|(it, _)| Some((attribute(it, "name")?, attribute(it, "value")?)))
        .collect();
    let attr = |name: &str| {
        let mut named = attributes.iter();
        let (_, value) = named.find(|(known, _)| known.eq_ignore_ascii_case(name))?;
        Some(value.clone())
    };
    let enclosure = tags(item, "enclosure").next().map(|(it, _)| it);
    let of_file = |name| enclosure.and_then(|it| attribute(it, name));
    let count = |text: Option<String>| text?.trim().parse::<u64>().ok();
    let title = text(item, "title").filter(|it| !it.trim().is_empty())?;
    let starts = |text: &str, with: &str| {
        let start = text.get(..with.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(with))
    };
    // A magnet needs no key. A file is next: of a private tracker a bare hash finds nobody.
    let links = [attr("magneturl"), of_file("url"), text(item, "link")];
    let link = links.into_iter().flatten().find_map(|link| {
        let link = link.trim();
        if starts(link, "magnet:") {
            return Some(link.to_string());
        }
        let is_file = starts(link, "http://") || starts(link, "https://");
        (is_file && link.len() <= MAX_LINK).then(|| found.keep(link.to_string()))
    });
    let is_hash = |it: &String| it.len() == 40 && it.bytes().all(|it| it.is_ascii_hexdigit());
    let link = link.or_else(|| attr("infohash").filter(is_hash))?;
    let size = count(text(item, "size")).or_else(|| count(attr("size")));
    let size = size.or_else(|| count(of_file("length")));
    let peers = count(attr("leechers")).or_else(|| count(attr("peers")));
    let indexer = text(item, "jackettindexer").or_else(|| text(item, "prowlarrindexer"));
    let number = |it: Option<u64>| it.map_or(Value::Null, Value::from);
    let members = [
        ("title", title.trim().into()),
        ("link", link.as_str().into()),
        ("bytes", size.unwrap_or(0).into()),
        ("seeders", number(count(attr("seeders")))),
        ("peers", number(peers)),
        ("indexer", indexer.unwrap_or_default().trim().into()),
    ];
    let members = members.map(|(name, value)| (name.to_string(), value));
    Some(Value::Object(members.into()))
}

/// Tells our page what the indexer number `indexer` finds for `query`.
pub async fn find(app: &App, to: &mut Connection, query: &str) -> io::Result<()> {
    let settings = app.config.settings();
    if settings.torznab_urls.is_empty() {
        return error(to, 404, "torznab_urls is not set").await;
    }
    let number = outside::value(query, "indexer").and_then(|it| it.parse::<usize>().ok());
    let Some(base) = number.and_then(|number| settings.torznab_urls.get(number)) else {
        return error(to, 400, "no such indexer").await;
    };
    let key = match settings.torznab_key() {
        Ok(key) => key,
        Err(invalid) => return error(to, 502, &invalid.to_string()).await,
    };
    let Some(url) = address(base, &key, query) else {
        return error(
            to,
            400,
            "nothing to look for, or torznab_key is not an API key",
        )
        .await;
    };
    // It is often at home or on this machine, but is not to send us to others there.
    let rules = |url: &Url| app.library.rules_for(url);
    let search = async {
        let _slot = app.searches.acquire().await;
        match outside::ask(&url, rules, 8 << 20, PATIENCE).await {
            Ok(Fetched::Body(body)) => {
                let body = String::from_utf8_lossy(&body);
                results(&body, &mut app.found.borrow_mut())
            }
            Ok(Fetched::Magnet(_)) => Err(STRANGE.to_string()),
            // It tells the status, never the address, which has the key.
            Err(failure) => Err(failure.to_string()),
        }
    };
    match to.wait(search).await? {
        Ok(results) => json(to, 200, &results).await,
        Err(text) => error(to, 502, &text).await,
    }
}

/// What a Torznab answer has, or why it has nothing.
fn results(body: &str, found: &mut Found) -> Result<Value, String> {
    if tags(body, "rss").next().is_none() {
        let refusal = tags(body, "error").next();
        let text = refusal.and_then(|(it, _)| attribute(it, "description"));
        return Err(text.unwrap_or_else(|| STRANGE.to_string()));
    }
    // The links of more would push out those of the first.
    let items = tags(body, "item").take(MAX_LINKS);
    let results = items.filter_map(|(_, it)| result(it, found));
    Ok(Value::Array(results.collect()))
}

/// None if `query` asks for nothing, or something would get into the address that should not.
fn address(base: &str, key: &str, query: &str) -> Option<String> {
    let wanted = outside::value(query, "query")?;
    let safe = |byte: u8| byte.is_ascii_alphanumeric() || b"-_".contains(&byte);
    if !key.bytes().all(safe) {
        return None;
    }
    let base = base.trim_end_matches('/');
    // As TorrServer does: what Jackett and Prowlarr show is the address without it.
    let api = if base.ends_with("/api") { "" } else { "/api" };
    // Films and series.
    Some(format!(
        "{base}{api}?apikey={key}&t=search&cat=5000,2000&q={wanted}"
    ))
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;
    use tokio::task::spawn_local;
    use tokio::time::timeout;

    use super::*;
    use crate::stand::{Client, Directory, Server, post, put, run, serve};

    #[test]
    fn nothing_but_the_search_gets_into_the_address() {
        let found = address(
            "http://nas:9117/torznab/",
            "a1",
            "indexer=0&query=a%26t%3Dcaps",
        );
        let wanted = "http://nas:9117/torznab/api?apikey=a1&t=search&cat=5000,2000&q=a%26t%3Dcaps";
        assert_eq!(found.as_deref(), Some(wanted));
        let found = address("http://nas/1/api", "", "query=a").unwrap();
        assert!(found.starts_with("http://nas/1/api?apikey=&t="), "{found}");
        for query in ["", "query=", "query=a b", "query=a#b"] {
            assert_eq!(address("http://nas", "a1", query), None, "{query}");
        }
        assert_eq!(address("http://nas", "a1&t=caps", "query=a"), None);
    }

    #[test]
    fn an_indexer_is_asked_and_only_its_kind_of_answer_is_passed_on() {
        run(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let answers = ["<rss></rss>", "<html>private</html>"];
            let answers = answers.map(|body| format!("HTTP/1.1 200 OK\r\n\r\n{body}"));
            spawn_local(serve(listener, answers.into()));
            let server = Server::new(Directory::new(), None);
            let ask = "GET /api/search?indexer=0&query=a HTTP/1.1\r\n\r\n";
            let (head, _) = server.ask(ask).await;
            assert!(head.starts_with("HTTP/1.1 404"), "{head}");
            let urls = format!(
                r#"{{"torznab_urls":["http://127.0.0.1:{port}"],"torznab_key":"hushhush"}}"#
            );
            let (head, body) = server.ask(put(&urls)).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert!(!String::from_utf8(body).unwrap().contains("hushhush"));
            // Without a password torrent files are fetched from home for the indexer alone.
            let is_let_home = |url: &str| {
                let url = Url::parse(url).unwrap();
                server.app.library.rules_for(&url).private
            };
            assert!(is_let_home(&format!("http://127.0.0.1:{port}/a.torrent")));
            assert!(!is_let_home("http://127.0.0.1:1/a.torrent"));
            assert!(!is_let_home(&format!("http://10.0.0.1:{port}/a.torrent")));
            let (head, body) = server.ask(ask).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert_eq!(body, b"[]");
            let (head, body) = server.ask(ask).await;
            assert!(head.starts_with("HTTP/1.1 502"), "{head}");
            assert!(!String::from_utf8(body).unwrap().contains("private"));
            // Jackett gives the name in small letters.
            server.app.library.set_indexers(&["http://NAS:9117".into()]);
            assert!(is_let_home("http://nas:9117/a.torrent"));
        });
    }

    const HASH: &str = "08ada5a7a6183aae1e09d831df6748d566095a10";

    fn told(item: &str, name: &str) -> Option<String> {
        let result = result(item, &mut Found::default())?;
        let mut out = String::new();
        match result.get(name)? {
            Value::String(text) => out.clone_from(text),
            value => value.write(&mut out),
        }
        Some(out)
    }

    #[test]
    fn a_magnet_goes_before_a_file_and_a_file_before_a_bare_hash() {
        let title = "<title>Sintel &amp; co</title>";
        let file =
            "<enclosure url=\"http://nas/dl?apikey=1&amp;b\" length=\"2048\" type=\"a/b\" />";
        let hash = format!("<torznab:attr name=\"infohash\" value=\"{HASH}\" />");
        let magnet = "<torznab:attr name=\"magneturl\" value=\"magnet:?xt=a&amp;tr=b\" />";
        let link = |item: &str| told(&format!("{title}{item}"), "link");
        assert_eq!(
            link(&format!("{file}{hash}{magnet}")).as_deref(),
            Some("magnet:?xt=a&tr=b")
        );
        let named = link(&format!("{file}{hash}")).unwrap();
        assert!(named.starts_with(FOUND), "{named}");
        assert_eq!(link(&hash).as_deref(), Some(HASH));
        assert_eq!(link("<link>javascript:alert(1)</link>"), None);
        assert_eq!(told(file, "link"), None);
        assert_eq!(
            told(&format!("{title}{file}"), "title").as_deref(),
            Some("Sintel & co")
        );
        assert_eq!(
            told(&format!("{title}{file}"), "bytes").as_deref(),
            Some("2048")
        );
        let peers = "<newznab:attr name=\"leechers\" value=\"x\"/>\
                     <newznab:attr name=\"Peers\" value=\"7\"/>\
                     <jackettindexer id=\"a\">A</jackettindexer>";
        let item = format!("{title}{file}{peers}");
        let all = ["seeders", "peers", "indexer"].map(|name| told(&item, name).unwrap());
        assert_eq!(all, ["null", "7", "A"]);
    }

    #[test]
    fn links_are_kept_by_names_and_only_so_many() {
        let mut found = Found::default();
        let first = found.keep("http://a".to_string());
        assert_eq!(found.keep("http://a".to_string()), first);
        assert_eq!(found.links.len(), 1);
        assert_eq!(found.link(first.clone()).as_deref(), Some("http://a"));
        assert_eq!(found.link("magnet:a".into()).as_deref(), Some("magnet:a"));
        for number in 0..MAX_LINKS {
            found.keep(number.to_string());
        }
        assert_eq!(found.links.len(), MAX_LINKS);
        assert_eq!(found.link(first), None);
    }

    #[test]
    fn what_is_found_is_added_without_its_key_being_told() {
        run(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let found = format!(
                "HTTP/1.1 200 OK\r\n\r\n\
                 <rss><item><title>a</title><guid>http://nas/hushhush</guid>\
                 <link>http://127.0.0.1:{port}/dl?apikey=hushhush</link></item></rss>"
            );
            let magnet =
                format!("HTTP/1.1 302 Found\r\nLocation: magnet:?xt=urn:btih:{HASH}\r\n\r\n");
            let asked = spawn_local(serve(listener, vec![found, magnet]));
            let server = Server::new(Directory::new(), None);
            let urls = format!(
                r#"{{"torznab_urls":["http://127.0.0.1:{port}"],"torznab_key":"hushhush"}}"#
            );
            server.ask(put(&urls)).await;
            let ask = "GET /api/search?indexer=0&query=a HTTP/1.1\r\n\r\n";
            let (_, body) = server.ask(ask).await;
            let body = String::from_utf8(body).unwrap();
            assert!(!body.contains("hushhush"), "{body}");
            let (_, name) = body.split_once(FOUND).unwrap();
            let add = |name: &str| {
                let body = format!(r#"{{"action":"add","link":"{FOUND}{name}"}}"#);
                server.ask(post("/torrents", &body))
            };
            let (head, body) = add(&name[..16]).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let body = String::from_utf8(body).unwrap();
            assert!(body.contains(HASH) && !body.contains("hushhush"), "{body}");
            for request in asked.await.unwrap() {
                assert!(request.contains("apikey=hushhush"), "{request}");
            }
            let (head, _) = add("0").await;
            assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        });
    }

    #[test]
    fn an_answer_gives_no_more_than_is_kept() {
        let item = "<item><title>a</title><link>magnet:a</link></item>";
        let answer = format!("<rss>{}</rss>", item.repeat(MAX_LINKS + 1));
        let Ok(Value::Array(results)) = results(&answer, &mut Found::default()) else {
            panic!("it is refused");
        };
        assert_eq!(results.len(), MAX_LINKS);
    }

    #[test]
    fn searches_wait_for_their_turn_and_end_with_their_clients() {
        run(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = Server::new(Directory::new(), None);
            let urls = format!(r#"{{"torznab_urls":["http://127.0.0.1:{port}"]}}"#);
            server.ask(put(&urls)).await;
            let ask = "GET /api/search?indexer=0&query=a HTTP/1.1\r\n\r\n";
            let mut first = Client::new(server.address).await;
            first.send(ask).await;
            let (mut asked, _) = listener.accept().await.unwrap();
            let (mut clients, mut others) = (Vec::new(), Vec::new());
            for number in 1..=SLOTS {
                let mut client = Client::new(server.address).await;
                client.send(ask).await;
                clients.push(client);
                if number < SLOTS {
                    others.push(listener.accept().await.unwrap());
                }
            }
            let one_more = timeout(Duration::from_millis(200), listener.accept()).await;
            assert!(one_more.is_err(), "there is no end of them");
            drop(first);
            asked.read_to_end(&mut Vec::new()).await.unwrap();
            listener.accept().await.unwrap();
        });
    }

    #[test]
    fn an_indexer_does_not_send_us_to_others_at_home() {
        run(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let answer = "HTTP/1.1 302 Found\r\nLocation: http://10.0.0.1/\r\n\r\n".to_string();
            // It is asked again over IPv6.
            spawn_local(serve(listener, vec![answer; 2]));
            let server = Server::new(Directory::new(), None);
            let urls = format!(r#"{{"torznab_urls":["http://127.0.0.1:{port}"]}}"#);
            server.ask(put(&urls)).await;
            let ask = "GET /api/search?indexer=0&query=a HTTP/1.1\r\n\r\n";
            let (head, body) = server.ask(ask).await;
            assert!(head.starts_with("HTTP/1.1 502"), "{head}");
            let body = String::from_utf8(body).unwrap();
            assert!(body.contains("not allowed"), "{body}");
        });
    }
}
