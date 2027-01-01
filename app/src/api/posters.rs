//! Posters of films are looked for at TMDB. The server asks, so that the key stays with it.

use std::io;

use tsr_engine::fetch::Fetched;

use super::{App, error, outside, raw};
use crate::http::{Connection, Head};

/// Passes on what TMDB answers to the search for `query` of our page.
pub async fn find(app: &App, to: &mut Connection, query: &str) -> io::Result<()> {
    let settings = app.config.settings();
    let key = match settings.tmdb_key() {
        Ok(key) if key.is_empty() => return error(to, 404, "tmdb_key is not set").await,
        Ok(key) => key,
        Err(invalid) => return error(to, 502, &invalid.to_string()).await,
    };
    let Some(url) = address(&settings.tmdb_url, &key, query) else {
        return error(
            to,
            400,
            "nothing to look for, or tmdb_key is not an API key",
        )
        .await;
    };
    // An error tells the status, never the address, which has the key.
    match outside::get(&url, false, 1 << 20).await {
        Ok(Fetched::Body(body)) => {
            let body = String::from_utf8_lossy(&body);
            // The page puts the posters together from there.
            let head = Head::new(200).header("X-Images", &settings.tmdb_image_url);
            raw(to, head, &body).await
        }
        Ok(Fetched::Magnet(_)) => error(to, 502, "TMDB: not an answer").await,
        Err(failure) => error(to, 502, &format!("TMDB: {failure}")).await,
    }
}

/// None if `query` asks for nothing, or something would get into the address that should not.
fn address(base: &str, key: &str, query: &str) -> Option<String> {
    let value = |name: &str| {
        let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        pairs.find(|(known, _)| *known == name).map(|(_, it)| it)
    };
    // As `encodeURIComponent` leaves it.
    let is_safe = |text: &str| {
        let safe = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.!~*'()%".contains(&byte);
        !text.is_empty() && text.bytes().all(safe)
    };
    let wanted = value("query").filter(|text| is_safe(text))?;
    let language = value("language")
        .filter(|text| is_safe(text))
        .unwrap_or("en");
    key.bytes()
        .all(|byte| byte.is_ascii_alphanumeric())
        .then(|| format!("{base}/3/search/multi?api_key={key}&language={language}&query={wanted}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand::{Directory, Server, put, run};

    #[test]
    fn nothing_but_the_search_gets_into_the_address() {
        let base = "https://api.example";
        let found = address(base, "a1", "query=Sintel%202010&language=ru&api_key=other");
        let wanted = format!("{base}/3/search/multi?api_key=a1&language=ru&query=Sintel%202010");
        assert_eq!(found, Some(wanted));
        for query in ["", "query=", "query=a b", "query=a#b", "language=ru"] {
            assert_eq!(address(base, "a1", query), None, "{query}");
        }
        assert_eq!(address(base, "a1&x=1", "query=a"), None);
    }

    #[test]
    fn without_a_key_nobody_is_asked() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let ask = "GET /api/posters?query=a HTTP/1.1\r\n\r\n";
            let (head, _) = server.ask(ask).await;
            assert!(head.starts_with("HTTP/1.1 404"), "{head}");
            let (head, body) = server.ask(put(r#"{"tmdb_key":"hushhush"}"#)).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            // The key is not given back.
            assert!(!String::from_utf8(body).unwrap().contains("hushhush"));
        });
    }
}
