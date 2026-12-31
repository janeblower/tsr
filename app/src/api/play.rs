//! What players ask for: the files of torrents, and lists of them.

use std::io;
use std::rc::Rc;

use tokio::task::spawn_local;
use tsr_engine::{InfoHash, OpenError};
use tsr_wire::head::Request;
use tsr_wire::link::{Link, decode, hex};
use tsr_wire::magnet::parse_hash;
use tsr_wire::range::{self, Answer};

use super::{App, Outcome, Refusal, error, fail, json, refuse, tell, unauthorized};
use crate::files::{self, Files};
use crate::http::{Connection, Head};
use crate::library::{Details, Library};
use crate::sound::{self, Place};
use crate::{playlist, preload, status};

/// The value of a parameter of a query; it may be there without one.
fn parameter<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (key == name).then_some(value)
    })
}

/// The file a playlist is to start from.
fn first(library: &Library, query: &str, hash: &InfoHash) -> Option<usize> {
    match parameter(query, "index").filter(|index| !index.is_empty()) {
        Some(index) => index.parse().ok(),
        None => parameter(query, "fromlast")
            .and_then(|_| library.viewed.last(hash))
            .map(|number| number as usize),
    }
}

/// Waits for the files of a torrent.
async fn ready(library: &Rc<Library>, hash: InfoHash) -> Outcome<(InfoHash, Rc<Files>)> {
    match library.wake(&hash).await {
        Ok(true) => match library.ready(&hash).await {
            Some(files) => Ok((hash, files)),
            None => refuse(500, "torrent connection timeout"),
        },
        Ok(false) => refuse(404, "torrent not found"),
        Err(error) => refuse(500, error),
    }
}

/// Finds the torrent a link names, adding it if it is new, and waits for its files.
async fn find(
    library: Rc<Library>,
    link: Link,
    details: Details,
) -> Outcome<(InfoHash, Rc<Files>)> {
    let known = match &link {
        Link::Magnet(hash, _) => Some(*hash).filter(|hash| library.knows(hash)),
        // Players ask again for every jump: the file is not fetched each time.
        Link::Url(address) => library.at(address),
    };
    let hash = match known {
        Some(hash) => hash,
        None => {
            let added = library.add_link(link, details, false, None, None).await;
            added.map_err(|error| Refusal(400, error))?
        }
    };
    ready(&library, hash).await
}

/// `/stream`: plays a file, preloads it, lists the files or tells how the torrent is doing.
pub async fn stream(
    app: &App,
    to: &mut Connection,
    request: &Request,
    name: &str,
    query: &str,
    admitted: bool,
) -> io::Result<()> {
    let has = |name| parameter(query, name).is_some();
    let value = |name| decode(parameter(query, name).unwrap_or_default()).into_owned();
    let link = value("link");
    if link.is_empty() {
        return error(to, 400, "link should not be empty").await;
    }
    let link = match Link::parse(&link) {
        Ok(link) => link,
        // Some clients encode the link twice.
        Err(text) => match Link::parse(&decode(&link)) {
            Ok(link) => link,
            Err(_) => return error(to, 400, &text).await,
        },
    };
    if !admitted {
        // Players have no password, so what is known already can be read without it.
        let known = matches!(&link, Link::Magnet(hash, _) if app.library.knows(hash));
        if !known || has("stat") || !(has("play") || has("m3u")) {
            return unauthorized(to).await;
        }
    }
    let details = Details {
        title: value("title"),
        category: value("category"),
        poster: value("poster"),
        data: String::new(),
    };
    let index = parameter(query, "index").and_then(|number| number.parse::<usize>().ok());
    let found = find(Rc::clone(&app.library), link, details);
    let found = match has("preload") && admitted {
        // It goes on when the client hangs up, and clients do so on purpose.
        true => {
            let (library, settings) = (Rc::clone(&app.library), app.config.settings());
            let task = spawn_local(async move {
                let (hash, files) = found.await?;
                let number = if files.len() == 1 { Some(1) } else { index };
                let file = files.position(number.unwrap_or(1));
                if let Some(file) = file
                    && let Some(task) = preload::start(&library, hash, &files, file, &settings)
                {
                    let _ = task.await;
                }
                Ok((hash, files))
            });
            to.wait(task).await?.map_err(io::Error::from)?
        }
        false => to.wait(found).await?,
    };
    let (hash, files) = match found {
        Ok(found) => found,
        Err(refusal) => return tell(to, refusal).await,
    };
    if has("save")
        && admitted
        && let Err(text) = app.library.save(&hash).await
    {
        return error(to, 500, &text).await;
    }
    if has("stat") {
        return match status::full(&app.library, &hash, false) {
            Some(value) => json(to, 200, &value).await,
            None => error(to, 404, "torrent not found").await,
        };
    }
    if has("m3u") {
        let from = first(&app.library, query, &hash);
        return list(to, request, name, &hash, &files, from).await;
    }
    if !has("play") {
        return to.respond(Head::new(200), b"").await;
    }
    // TorrServer needs no number for the only file.
    let number = if files.len() == 1 { Some(1) } else { index };
    match number {
        Some(number) => {
            let hidden = parameter(query, "hide").unwrap_or_default().split(',');
            let hidden: Vec<u64> = hidden.map_while(|at| at.parse().ok()).take(100).collect();
            give(app, to, request, &hash, &files, number, &hidden).await
        }
        None => error(to, 400, "\"index\" is empty or wrong").await,
    }
}

/// `/play/hash/number`: a file of a known torrent.
pub async fn play(
    app: &App,
    to: &mut Connection,
    request: &Request,
    hash: &str,
    number: &str,
    admitted: bool,
) -> io::Result<()> {
    let hash = match parse_hash(hash).filter(|hash| app.library.knows(hash)) {
        Some(hash) => hash,
        None if !admitted => return unauthorized(to).await,
        None => return error(to, 404, "torrent not found").await,
    };
    let files = match to.wait(ready(&app.library, hash)).await? {
        Ok((_, files)) => files,
        Err(refusal) => return tell(to, refusal).await,
    };
    let number = if files.len() == 1 {
        Ok(1)
    } else {
        number.parse()
    };
    match number {
        Ok(number) => give(app, to, request, &hash, &files, number, &[]).await,
        Err(_) => error(to, 400, "file \"index\" is wrong").await,
    }
}

/// `/api/sound`: the frames of one track of a file, from an element of it on.
pub async fn sound(app: &App, to: &mut Connection, query: &str) -> io::Result<()> {
    let hash = parse_hash(parameter(query, "hash").unwrap_or_default());
    let number = |name| parameter(query, name).and_then(|text| text.parse::<u64>().ok());
    let (Some(hash), Some(index), Some(track), Some(at), Some(until)) = (
        hash,
        number("index"),
        number("track"),
        number("at"),
        number("until"),
    ) else {
        return error(to, 400, "a parameter is missing or wrong").await;
    };
    let work = async {
        let (_, files) = ready(&app.library, hash).await?;
        let file = files.position(index as usize);
        let file = file.map(|file| (file, files.info.files[file].length));
        let Some((file, length)) = file.filter(|&(_, length)| at <= length) else {
            return refuse(404, "no such place in the torrent");
        };
        let engine = &app.library.engine;
        let reader = engine.open_along(&hash, file, at..length, sound::STEP);
        let mut reader = reader
            .await
            .map_err(|error| Refusal(503, error.to_string()))?;
        let cluster = number("cluster").unwrap_or(0);
        let frames = sound::cut(&mut reader, track, Place { at, cluster }, until).await;
        frames.map_err(|error| Refusal(503, error.to_string()))
    };
    match to.wait(work).await? {
        Ok(frames) => {
            let head = Head::new(200)
                .header("Content-Type", "application/octet-stream")
                .header("Cache-Control", "no-store");
            to.respond(head, &frames).await
        }
        Err(refusal) => tell(to, refusal).await,
    }
}

/// `/playlist?hash=`: the files of a known torrent, to anyone, as in TorrServer.
pub async fn playlist(
    app: &App,
    to: &mut Connection,
    request: &Request,
    name: &str,
    query: &str,
) -> io::Result<()> {
    let hash = parameter(query, "hash").unwrap_or_default();
    if hash.is_empty() {
        return error(to, 400, "hash is empty").await;
    }
    let Some(hash) = parse_hash(hash).filter(|hash| app.library.knows(hash)) else {
        return error(to, 404, "torrent not found").await;
    };
    match to.wait(ready(&app.library, hash)).await? {
        Ok((_, files)) => {
            let from = first(&app.library, query, &hash);
            list(to, request, name, &hash, &files, from).await
        }
        Err(refusal) => tell(to, refusal).await,
    }
}

/// The playlists of all torrents in one, or of those of a category and with a text in the title.
pub async fn playlist_of_all(
    app: &App,
    to: &mut Connection,
    request: &Request,
    query: &str,
) -> io::Result<()> {
    let value = |name| decode(parameter(query, name).unwrap_or_default());
    let (category, search) = (value("category"), value("search").to_lowercase());
    let origin = playlist::origin(request, to.is_secret());
    let mut body = "#EXTM3U\n".to_string();
    for (hash, _) in app.library.list() {
        app.library.with(&hash, |entry| {
            let own = &entry.details.category;
            let wanted = match &*category {
                "" => true,
                "uncategorized" => own.is_empty(),
                category => own == category,
            };
            let title = entry.title();
            if wanted && title.to_lowercase().contains(&search) {
                let poster = &entry.details.poster;
                playlist::write_torrent(&mut body, &hex(&hash), title, poster, &origin);
            }
        });
    }
    attach(to, "all.m3u", &body).await
}

async fn list(
    to: &mut Connection,
    request: &Request,
    name: &str,
    hash: &InfoHash,
    files: &Files,
    from: Option<usize>,
) -> io::Result<()> {
    let origin = playlist::origin(request, to.is_secret());
    let body = playlist::write(files, &hex(hash), &origin, from);
    let name = decode(name).replace(|c: char| c == '/' || c == '"' || c.is_control(), "");
    let name = match name.to_ascii_lowercase() {
        lower if lower.is_empty() => format!("{}.m3u", files.info.name.replace('"', "")),
        lower if lower.ends_with(".m3u") || lower.ends_with(".m3u8") => name,
        _ => format!("{name}.m3u"),
    };
    attach(to, &name, &body).await
}

async fn attach(to: &mut Connection, name: &str, body: &str) -> io::Result<()> {
    let head = Head::new(200)
        .header("Content-Type", "audio/x-mpegurl")
        // The links are as the client has asked, others may reach us by another name.
        .header("Cache-Control", "no-store")
        .header(
            "Content-Disposition",
            format!("attachment; filename=\"{name}\""),
        );
    to.respond(head, body.as_bytes()).await
}

/// Gives a file, or a part of it, as it comes from the peers. What is `hidden` are the places of
/// the types of tracks in MKV: a browser plays the first sound it finds and offers no choice.
async fn give(
    app: &App,
    to: &mut Connection,
    request: &Request,
    hash: &InfoHash,
    files: &Files,
    number: usize,
    hidden: &[u64],
) -> io::Result<()> {
    let Some(at) = files.position(number) else {
        let text = format!("file with id {number} not found");
        return to.text(404, &text).await;
    };
    let file = &files.info.files[at];
    let changed: String = hidden.iter().map(|at| format!("-{at}")).collect();
    let tag = format!("\"{}-{number}{changed}\"", hex(hash));
    let common = |status| {
        Head::new(status)
            .header("Accept-Ranges", "bytes")
            .header("ETag", tag.as_str())
    };
    let known = request.header("if-none-match");
    if known.is_some_and(|known| known == b"*" || known == tag.as_bytes()) {
        return to.respond_head(&common(304)).await;
    }
    // A part is only of use next to parts of the same file.
    let same = request
        .header("if-range")
        .is_none_or(|known| known == tag.as_bytes());
    let answer = match request.header("range").filter(|_| same) {
        Some(header) => range::parse(header, file.length),
        None => Answer::Whole,
    };
    let (head, part) = match answer {
        Answer::Whole => (common(200), 0..file.length),
        Answer::Part(part) => {
            let shown = format!("bytes {}-{}/{}", part.start, part.end - 1, file.length);
            (common(206).header("Content-Range", shown), part)
        }
        Answer::Unsatisfiable => {
            let head = common(416).header("Content-Range", format!("bytes */{}", file.length));
            return to.respond(head, b"").await;
        }
    };
    let mut head = head.header("Content-Type", files::content_type(&file.path));
    if request.method == "HEAD" {
        head.length = part.end - part.start;
        return to.respond_head(&head).await;
    }
    let end = part.end;
    match to.wait(app.library.engine.open(hash, at, part)).await? {
        Ok(reader) => {
            // Our page looks into a file to tell what it is; its player cannot send this.
            let film = request.header("x-tsr").is_none().then_some(&*file.path);
            if film.is_some() {
                app.library.watched(hash, number as u32);
            }
            let file = (*hash, number);
            to.stream(head, reader, file, film, end, hidden).await
        }
        Err(OpenError::NotFound) => error(to, 404, "torrent not found").await,
        Err(OpenError::TooLarge) => error(to, 500, &OpenError::TooLarge.to_string()).await,
        Err(OpenError::Busy) => {
            let head = Head::new(503).header("Retry-After", "5");
            fail(to, head, &OpenError::Busy.to_string()).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand::{
        Directory, LENGTH, Server, command, field, form, length, number, post, run, season, show,
        site, start,
    };
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio::time::sleep;
    use tsr_wire::json::{self, Value};
    use tsr_wire::torrent::{Torrent, info_hash};

    #[test]
    fn a_preload_goes_on_without_its_client() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let file = show();
            let (head, _) = server.ask(form(&[], &file)).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let info = info_hash(Torrent::parse(&file).unwrap().info_bytes);
            let link = format!("/stream/a?link={}&index=1", hex(&info));
            // No peer has come yet, so the client leaves before anything is there.
            let mut client = crate::stand::Client::new(server.address).await;
            let request = format!("GET {link}&preload HTTP/1.1\r\n\r\n");
            client.send(&request).await;
            sleep(Duration::from_millis(50)).await;
            drop(client);
            let stat = format!("GET {link}&stat HTTP/1.1\r\n\r\n");
            let (_, body) = server.ask(&stat).await;
            let status = json::parse(&body).unwrap();
            assert_eq!(number(&status, "stat"), 2);
            assert_eq!(number(&status, "preload_size"), LENGTH as u64 - 100_000);
            assert_eq!(number(&status, "preloaded_bytes"), 0);
            // A second preload has nothing to wait for.
            let (head, body) = server.ask(&request).await;
            assert!(
                head.starts_with("HTTP/1.1 200") && body.is_empty(),
                "{head}"
            );
            server.meet_peer(&info).await;
            loop {
                let (_, body) = server.ask(&stat).await;
                let status = json::parse(&body).unwrap();
                if number(&status, "stat") == 3 {
                    let ready = number(&status, "preloaded_bytes");
                    assert!(ready >= number(&status, "preload_size"), "{ready}");
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        });
    }

    #[test]
    fn the_playlist_of_all_leads_to_those_of_the_torrents() {
        run(async {
            let server = Server::new(Directory::new(), Some("me:x"));
            let ask = async |request: &str, known: bool| {
                let known = if known {
                    "Authorization: Basic bWU6eA==\r\n"
                } else {
                    ""
                };
                let (head, rest) = request.split_once("\r\n").unwrap();
                let request = format!("{head}\r\nHost: nas\r\n{known}{rest}");
                let (head, body) = server.ask(request).await;
                (head, String::from_utf8(body).unwrap())
            };
            let film = "ab".repeat(20);
            let other = "cd".repeat(20);
            for (hash, title, more, added) in [
                (
                    &film,
                    "A film",
                    r#","category":"movie","poster":"http://p/\"1""#,
                    "7",
                ),
                (&other, "Two\\n#EXTINF", "", "99999999999"),
            ] {
                let add = format!(
                    r#"{{"action":"add","save_to_db":true,"link":"{hash}",
                        "title":"{title}","timestamp":{added}{more}}}"#
                );
                let (head, _) = ask(&post("/torrents", &add), true).await;
                assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            }
            let get = |query: &str| format!("GET /playlistall/all.m3u{query} HTTP/1.1\r\n\r\n");
            let (head, body) = ask(&get(""), false).await;
            assert!(
                head.starts_with("HTTP/1.1 401") && body.is_empty(),
                "{head}"
            );
            let (head, body) = ask(&get(""), true).await;
            assert!(head.contains("filename=\"all.m3u\""), "{head}");
            let one = format!(
                "#EXTINF:0 tvg-logo=\"http://p/1\" type=\"playlist\",A film\n\
                 http://nas/stream/A%20film.m3u?link={film}&m3u&fn=file.m3u\n"
            );
            let two = format!(
                "#EXTINF:0 type=\"playlist\",Two #EXTINF\n\
                 http://nas/stream/Two%20%23EXTINF.m3u?link={other}&m3u&fn=file.m3u\n"
            );
            // Nothing was added later than now.
            assert_eq!(body, format!("#EXTM3U\n{two}{one}"));
            for (query, wanted) in [
                ("?category=movie", &one),
                ("?category=uncategorized", &two),
                ("?search=a+FILM", &one),
                ("?category=tv", &String::new()),
            ] {
                let (_, body) = ask(&get(query), true).await;
                assert_eq!(body, format!("#EXTM3U\n{wanted}"), "{query}");
            }
            let (_, list) = ask(&post("/torrents", r#"{"action":"list"}"#), true).await;
            let Value::Array(list) = json::parse(list.as_bytes()).unwrap() else {
                panic!("not a list");
            };
            assert!(number(&list[0], "timestamp") < 99_999_999_999);
            assert_eq!(number(&list[1], "timestamp"), 7);
        });
    }

    #[test]
    fn torrents_nobody_uses_or_saved_are_forgotten() {
        run(async {
            let (server, link) = start().await;
            let hash = parse_hash(&link["link=".len()..]).unwrap();
            // The engine does so once nobody has asked for a while.
            server.engine.close(&hash);
            let list = r#"{"action":"list"}"#;
            let shown = command(&server, "/torrents", list).await;
            assert_eq!(shown, Value::Array(Vec::new()));
            // A player that was paused comes back to it all the same.
            let play =
                format!("GET /stream?{link}&index=2&play HTTP/1.1\r\nRange: bytes=4-7\r\n\r\n");
            assert_eq!(server.ask(&play).await.1, [0, 0, 0, 1]);
            server.engine.close(&hash);
            server.ask(form(&[], &season())).await;
            assert_eq!(server.engine.list().len(), 1);
            let play = format!("GET /play/{}/1 HTTP/1.1\r\n\r\n", hex(&hash));
            assert!(server.ask(&play).await.0.starts_with("HTTP/1.1 404"));
        });
    }

    #[test]
    fn a_reader_passes_over_what_nobody_wants() {
        run(async {
            let (server, link) = start().await;
            let hash = parse_hash(&link["link=".len()..]).unwrap();
            for stored in [false, true] {
                if stored {
                    server.ask(form(&[("storage", "folder")], &show())).await;
                    let is_whole = |entry: &mut crate::library::Entry| {
                        let storage = entry.storage.as_ref();
                        storage.is_some_and(|storage| storage.is_whole())
                    };
                    while server.app.library.with(&hash, is_whole) != Some(true) {
                        sleep(Duration::from_millis(10)).await;
                    }
                }
                let mut reader = server.engine.open(&hash, 0, 0..100_000).await.unwrap();
                let mut at = 0;
                for step in [0, 4, 40_000, 3, 50_000] {
                    reader.skip(step);
                    at += step;
                    let mut part = Vec::new();
                    let taken = sound::Source::take(&mut reader, 4, &mut part);
                    taken.await.unwrap();
                    assert_eq!(part, crate::stand::film()[at as usize..][..4], "{at}");
                    at += 4;
                }
                reader.skip(u64::MAX);
                assert_eq!(reader.left(), 0);
                assert!(reader.ready().await.is_ok());
            }
        });
    }

    #[test]
    fn a_sound_is_for_those_who_have_the_password() {
        run(async {
            let server = Server::new(Directory::new(), Some("me:x"));
            let ask = async |query: &str, known: &str| {
                let request = format!("GET /api/sound?{query} HTTP/1.1\r\n{known}\r\n");
                server.ask(request).await.0
            };
            let known = "Authorization: Basic bWU6eA==\r\n";
            let query = format!("hash={}&index=1&track=2&at=0&until=9", "ab".repeat(20));
            for (query, known, status) in [
                (&*query, "", "401"),
                (&*query, known, "404"),
                (&query[..query.len() - 8], known, "400"),
            ] {
                let head = ask(query, known).await;
                assert!(head.starts_with(&format!("HTTP/1.1 {status}")), "{head}");
            }
        });
    }

    #[test]
    fn few_links_are_fetched_at_a_time() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let site = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = site.local_addr().unwrap();
            for at in 0..20 {
                let mut client = crate::stand::Client::new(server.address).await;
                let link = format!("link=http://{address}/{at}&preload");
                client
                    .send(format!("GET /stream?{link} HTTP/1.1\r\n\r\n"))
                    .await;
                // The client hangs up, and the preload goes on.
                sleep(Duration::from_millis(5)).await;
            }
            let mut asked = Vec::new();
            let wait = Duration::from_millis(300);
            while let Ok(stream) = tokio::time::timeout(wait, site.accept()).await {
                asked.push(stream.unwrap());
            }
            assert_eq!(asked.len(), 4);
            asked.clear();
            assert!(site.accept().await.is_ok(), "the next has its turn");
        });
    }

    #[test]
    fn a_link_to_a_file_is_fetched_once() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let site = site(season()).await;
            let query = format!("link={}&index=1&play", site.replace(':', "%3A"));
            let head = format!("HEAD /stream?{query} HTTP/1.1\r\n\r\n");
            let (answer, _) = server.ask(&head).await;
            assert_eq!(length(&answer), 10_000, "{answer}");
            let hash = server.engine.list()[0].hash;
            let library = |link: &str| {
                let request = format!("GET /stream?link={link}&stat HTTP/1.1\r\n\r\n");
                server.ask(request)
            };
            let twice = site.replace(':', "%253A").replace('/', "%252F");
            for link in [&site, &twice, &hex(&hash)] {
                let (_, body) = library(link).await;
                let status = json::parse(&body).unwrap();
                assert_eq!(field(&status, "hash"), hex(&hash));
            }
            for link in ["http://127.0.0.1:1/", "http://192.168.1.1/a.torrent"] {
                let (head, _) = library(link).await;
                assert!(head.starts_with("HTTP/1.1 400"), "{head}");
            }
        });
    }
}
