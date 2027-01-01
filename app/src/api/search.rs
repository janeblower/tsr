//! Torrents are looked for at Torznab indexers, such as Jackett and Prowlarr. The server asks, so
//! that their key stays with it.

use std::io;
use std::time::Duration;

use tsr_engine::fetch::Fetched;
use tsr_wire::url::Url;

use super::{App, error, outside, raw};
use crate::http::{Connection, Head};

/// An indexer asks many sites before it answers.
const PATIENCE: Duration = Duration::from_secs(30);

/// Passes on what the indexer number `indexer` answers to the search for `query` of our page.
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
    // An error tells the status, never the address, which has the key.
    match outside::ask(&url, rules, 8 << 20, PATIENCE).await {
        Ok(Fetched::Body(body)) => {
            let body = String::from_utf8_lossy(&body);
            // Whatever else is at that address is not for the page to read.
            if !(body.contains("<rss") || body.contains("<error")) {
                return error(to, 502, "not a Torznab answer").await;
            }
            raw(to, Head::new(200), &body).await
        }
        Ok(Fetched::Magnet(_)) => error(to, 502, "not a Torznab answer").await,
        Err(failure) => error(to, 502, &failure.to_string()).await,
    }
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
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::stand::{Directory, Server, put, run};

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
            tokio::task::spawn_local(async move {
                for answer in ["<rss></rss>", "<html>private</html>"] {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut request = [0; 1024];
                    let _ = stream.read(&mut request).await.unwrap();
                    let length = answer.len();
                    let answer =
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{answer}");
                    stream.write_all(answer.as_bytes()).await.unwrap();
                }
            });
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
            assert_eq!(body, b"<rss></rss>");
            let (head, body) = server.ask(ask).await;
            assert!(head.starts_with("HTTP/1.1 502"), "{head}");
            assert!(!String::from_utf8(body).unwrap().contains("private"));
            // Jackett gives the name in small letters.
            server.app.library.set_indexers(&["http://NAS:9117".into()]);
            assert!(is_let_home("http://nas:9117/a.torrent"));
        });
    }

    #[test]
    fn an_indexer_does_not_send_us_to_others_at_home() {
        run(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::task::spawn_local(async move {
                // It is asked again over IPv6.
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut request = [0; 1024];
                    let _ = stream.read(&mut request).await.unwrap();
                    let answer = "HTTP/1.1 302 Found\r\nLocation: http://10.0.0.1/\r\n\r\n";
                    stream.write_all(answer.as_bytes()).await.unwrap();
                }
            });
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
