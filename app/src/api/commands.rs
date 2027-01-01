//! The commands of TorrServer: `POST` with JSON, or with a form.

use std::io;
use std::rc::Rc;

use tsr_engine::{Delete, InfoHash};
use tsr_wire::head::Request;
use tsr_wire::json::Value;
use tsr_wire::link::Link;
use tsr_wire::magnet::parse_hash;
use tsr_wire::{multipart, torrent};

use super::{App, MAX_JSON, Outcome, Refusal, error, json, refuse, torrserver, unauthorized};
use crate::config::Failure;
use crate::http::Connection;
use crate::library::{Details, Library};
use crate::{access, memory, status, viewed};

/// A form with a torrent file of the largest size, and the rest of the form.
const MAX_FORM: u64 = torrent::MAX_SIZE as u64 + (1 << 20);

/// A browser lets any page send the commands of TorrServer, but the clients on such pages know
/// nothing of the disk.
const FOREIGN: &str = "a page of another site may not store or delete files";

/// All torrents as JSON. Together they may be large, so each is written before the next is made.
pub fn list_torrents(library: &Library, brief: bool) -> String {
    let mut out = "[".to_string();
    for (hash, open) in library.list() {
        if let Some(torrent) = status::torrent(library, &hash, open.as_ref(), brief) {
            if out.len() > 1 {
                out.push(',');
            }
            torrent.write(&mut out);
        }
    }
    out.push(']');
    out
}

pub async fn torrents(app: &App, request: &Request, body: &Value) -> Outcome<Option<Value>> {
    let library = &app.library;
    let files = body.get("delete_files") == Some(&Value::Bool(true));
    // Clients of TorrServer do not say, and nobody else would tell their users of what is left.
    let deleted = match body.get("delete_files") {
        Some(Value::Bool(false)) => None,
        _ if files => Some(Delete::All),
        _ => Some(Delete::Uploads),
    };
    let place = text(body, "storage");
    if (files || !place.is_empty()) && access::is_foreign(request) {
        return refuse(403, FOREIGN);
    }
    let failed = |text| Refusal(500, text);
    match text(body, "action").as_str() {
        "add" => {
            let link = text(body, "link").replace("&amp;", "&");
            if link.is_empty() {
                return refuse(400, "link is empty");
            }
            let Some(link) = app.found.borrow().link(link) else {
                return refuse(404, "this was found too long ago: search again");
            };
            let bad = |text| Refusal(400, text);
            let link = Link::parse(&link).map_err(bad)?;
            // Clients that have the word from a form send it as a text.
            let save = match body.get("save_to_db") {
                Some(Value::String(text)) => text == "true",
                save => save == Some(&Value::Bool(true)),
            };
            let place = app.place(&place).map_err(bad)?;
            // Moved from another server, torrents keep their order.
            let since = match body.get("timestamp") {
                Some(Value::Number(since)) => since.parse().ok().filter(|&since| since > 0),
                _ => None,
            };
            let hash = library.add_link(link, details(body), save, place, since);
            Ok(status::full(library, &hash.await.map_err(bad)?, false))
        }
        "get" => {
            let Some(hash) = named(body)? else {
                return refuse(404, "");
            };
            match library.wake(&hash).await.map_err(failed)? {
                true => Ok(status::full(library, &hash, is_brief(body))),
                false => refuse(404, ""),
            }
        }
        "set" => {
            if let Some(hash) = named(body)? {
                library.set(&hash, details(body)).await.map_err(failed)?;
            }
            Ok(None)
        }
        "rem" => {
            if let Some(hash) = named(body)? {
                library.remove(&[hash], deleted).await.map_err(failed)?;
            }
            Ok(None)
        }
        "drop" => {
            if let Some(hash) = named(body)? {
                library.close(&hash);
            }
            Ok(None)
        }
        "wipe" => library.wipe().await.map(|()| None).map_err(failed),
        other => refuse(400, format!("unknown action: {other:?}")),
    }
}

/// The settings as TorrServer has them.
pub async fn settings(
    app: &Rc<App>,
    to: &Connection,
    request: &Request,
    body: &Value,
) -> Outcome<Option<Value>> {
    let now = torrserver::settings(&app.config.settings());
    let (changes, reset) = match text(body, "action").as_str() {
        "get" => return Ok(Some(now)),
        // Any page can send such a request, and a browser that knows the password adds it by
        // itself.
        "set" | "def" if access::is_foreign(request) => {
            return refuse(403, "a page of another site may not change settings");
        }
        "set" => {
            let Some(sets @ Value::Object(_)) = body.get("sets") else {
                return refuse(400, "sets is empty");
            };
            let chosen = matches!(app.config.origin("preload"), "file" | "session");
            let most = memory::most_cache() >> 20;
            (torrserver::changes(sets, &now, chosen, most), Vec::new())
        }
        "def" => {
            let names = torrserver::SETTINGS.map(str::to_string);
            let free = names.iter().filter(|name| !app.config.is_fixed(name));
            let changes = free.map(|name| (name.clone(), Value::Null)).collect();
            (Ok(changes), names.to_vec())
        }
        _ => return refuse(400, "action is empty"),
    };
    let done = match changes {
        // To clients of TorrServer this is not a wish to have files read anew.
        Ok(changes) if changes.is_empty() && reset.is_empty() => Ok(()),
        Ok(changes) => app.configure(to, request, &changes, &reset).await,
        Err(invalid) => Err(invalid.into()),
    };
    done.map(|()| None)
        .map_err(|Failure(status, invalid)| Refusal(status, invalid.to_string()))
}

pub fn cache(app: &App, body: &Value) -> Outcome<Option<Value>> {
    if text(body, "action") != "get" {
        return refuse(400, "");
    }
    match named(body)?.filter(|hash| app.library.knows(hash)) {
        Some(hash) => Ok(Some(status::cache(&app.library, &hash, is_brief(body)))),
        None => refuse(404, ""),
    }
}

/// What was watched, and where it was left.
pub async fn viewed(app: &App, body: &Value) -> Outcome<Option<Value>> {
    let library = &app.library;
    let viewed = &library.viewed;
    let action = text(body, "action");
    match action.as_str() {
        "list" => match text(body, "hash").as_str() {
            "" => return Ok(Some(viewed.list(None))),
            hash => {
                let list = parse_hash(hash).map(|hash| viewed.list(Some(&hash)));
                return Ok(Some(list.unwrap_or(Value::Array(Vec::new()))));
            }
        },
        "set" | "rem" => {}
        _ => return Ok(None),
    }
    let Some(hash) = named(body)? else {
        return Ok(None);
    };
    let rem = action == "rem";
    let number = match body.get("file_index") {
        None | Some(Value::Null) => Some(0),
        Some(Value::Number(number)) if rem && &**number == "-1" => None,
        Some(Value::Number(number)) => match number.parse() {
            Ok(number) => Some(number),
            Err(_) => return refuse(400, "\"file_index\" is wrong"),
        },
        Some(_) => return refuse(400, "\"file_index\" is wrong"),
    };
    let failed = |text| Refusal(500, text);
    match number {
        Some(number) if !rem => {
            let time = match body.get("timecode") {
                None | Some(Value::Null) => 0.0,
                Some(time) => match viewed::time(time) {
                    Some(time) => time,
                    None => return refuse(400, "\"timecode\" is wrong"),
                },
            };
            viewed.set(&hash, number, Some(time)).map_err(failed)?;
        }
        number => viewed.remove(&hash, number),
    }
    library.save_viewed().await.map(|()| None).map_err(failed)
}

/// Adds the torrent files of a form.
pub async fn upload(app: &App, to: &mut Connection, request: &Request) -> io::Result<()> {
    // Few torrents are larger than that, and those have only each other to wait for.
    let _turn = match to.may_exceed(MAX_JSON) {
        true => Some(to.wait(app.uploads.acquire()).await?),
        false => None,
    };
    let Some(body) = to.body(request, MAX_FORM).await? else {
        return Ok(());
    };
    if !app.still_admits(to, request) {
        return unauthorized(to).await;
    }
    let kind = request.header("content-type").unwrap_or_default();
    let parts = match multipart::parse(kind, &body) {
        Ok(parts) => parts,
        Err(text) => return error(to, 400, text).await,
    };
    let field = |name: &str| {
        let mut fields = parts.iter().filter(|part| !part.file);
        let field = fields.find(|part| part.name == name)?;
        Some(String::from_utf8_lossy(field.data).into_owned())
    };
    let details = Details::read(|name| field(name).unwrap_or_default());
    let save = field("save").is_some();
    let place = field("storage").unwrap_or_default();
    if !place.is_empty() && access::is_foreign(request) {
        return error(to, 403, FOREIGN).await;
    }
    let place = match app.place(&place) {
        Ok(place) => place,
        Err(text) => return error(to, 400, &text).await,
    };
    let mut added = Vec::new();
    let mut failed = "a form without a file".to_string();
    for part in parts.iter().filter(|part| part.file) {
        let library = &app.library;
        let hash = library.add_file(part.data, details.clone(), save, place.clone());
        match hash.await {
            Ok(hash) => added.extend(status::full(&app.library, &hash, false)),
            Err(text) => failed = text,
        }
    }
    match added.len() {
        0 => error(to, 400, &failed).await,
        1 => json(to, 200, &added[0]).await,
        _ => json(to, 200, &Value::Array(added)).await,
    }
}

/// A text of a request, empty when there is none.
pub fn text(body: &Value, name: &str) -> String {
    match body.get(name) {
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

/// Whether only what changes is asked for: our own page asks again and again.
pub fn is_brief(body: &Value) -> bool {
    body.get("brief") == Some(&Value::Bool(true))
}

fn details(body: &Value) -> Details {
    Details::read(|name| text(body, name))
}

/// The torrent a command is about.
fn named(body: &Value) -> Outcome<Option<InfoHash>> {
    match text(body, "hash").as_str() {
        "" => refuse(400, "hash is empty"),
        hash => Ok(parse_hash(hash)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand::{
        Directory, LENGTH, Server, command, field, film, form, number, post, run, season, show,
    };
    use std::time::Duration;
    use tokio::time::sleep;
    use tsr_wire::json;
    use tsr_wire::link::hex;
    use tsr_wire::torrent::{Torrent, info_hash};

    #[test]
    fn saved_torrents_outlive_the_server() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let hash = {
                let fields = [
                    ("save", ""),
                    ("title", "Мой <show>"),
                    ("poster", "http://p/1"),
                ];
                let (_, body) = server.ask(form(&fields, &show())).await;
                field(&json::parse(&body).unwrap(), "hash").to_string()
            };
            let (_, other) = server.ask(form(&[], &season())).await;
            let other = json::parse(&other).unwrap();
            let directory = &server.directory.0;
            let file = directory.join(&hash).with_extension("torrent");
            let bytes = std::fs::read(&file).unwrap();
            let saved = Torrent::parse(&bytes).unwrap();
            assert_eq!(saved.trackers, [["http://127.0.0.1:1/announce?key"]]);
            // What does not belong there does no harm.
            for (name, bytes) in [
                ("a.torrent", &b"junk"[..]),
                ("b.torrent", &bytes[..]),
                ("c.torrent.tmp", &bytes[..100]),
                (&format!("{}.torrent", "0".repeat(40)), &bytes[..200]),
            ] {
                std::fs::write(directory.join(name), bytes).unwrap();
            }

            let again = Server::new(Directory(directory.clone()), None);
            let list = r#"{"action":"list"}"#;
            let shown = command(&again, "/torrents", list).await;
            let Value::Array(shown) = &shown else {
                panic!("{shown:?}");
            };
            assert_eq!(shown.len(), 1, "{shown:?}");
            assert_eq!(field(&shown[0], "hash"), hash);
            assert_eq!(field(&shown[0], "title"), "Мой <show>");
            assert_eq!(field(&shown[0], "poster"), "http://p/1");
            assert!(field(&shown[0], "data").starts_with(r#"{"TorrServer":{"Files":[{"id":1,"#));
            assert_eq!(number(&shown[0], "stat"), 5);
            assert_eq!(number(&shown[0], "torrent_size"), LENGTH as u64);
            assert!(
                again.engine.list().is_empty(),
                "nobody has asked for it yet"
            );

            let set = format!(r#"{{"action":"set","hash":"{hash}","category":"tv"}}"#);
            command(&again, "/torrents", &set).await;
            assert!(again.engine.list().is_empty());
            let get = format!(r#"{{"action":"get","hash":"{hash}"}}"#);
            let status = command(&again, "/torrents", &get).await;
            assert_eq!(field(&status, "title"), "Show");
            assert_eq!(field(&status, "category"), "tv");
            assert!(
                matches!(status.get("file_stats"), Some(Value::Array(files)) if files.len() == 2)
            );
            // Our own page asks for less.
            for (path, action, brief) in [
                ("/torrents", "get", false),
                ("/torrents", "get", true),
                ("/torrents", "list", false),
                ("/torrents", "list", true),
                ("/cache", "get", false),
                ("/cache", "get", true),
            ] {
                let body = format!(r#"{{"action":"{action}","hash":"{hash}","brief":{brief}}}"#);
                let told = match command(&again, path, &body).await {
                    Value::Array(list) => list[0].clone(),
                    told => told,
                };
                for name in ["data", "file_stats", "Torrent"] {
                    let expected = !brief && (path == "/cache") == (name == "Torrent");
                    assert_eq!(told.get(name).is_some(), expected, "{path} {brief} {name}");
                }
            }
            let get = format!(r#"{{"action":"get","hash":"{}"}}"#, field(&other, "hash"));
            let (head, _) = again.ask(post("/torrents", &get)).await;
            assert!(head.starts_with("HTTP/1.1 404"), "{head}");

            let info = parse_hash(&hash).unwrap();
            again.meet_peer(&info).await;
            let play = format!("GET /play/{hash}/2 HTTP/1.1\r\nRange: bytes=0-7\r\n\r\n");
            let (_, body) = again.ask(play).await;
            assert_eq!(body, [0, 0, 0, 0, 0, 0, 0, 1]);

            let remove = format!(r#"{{"action":"rem","hash":"{hash}"}}"#);
            command(&again, "/torrents", &remove).await;
            assert!(!file.exists());
            assert_eq!(
                command(&again, "/torrents", list).await,
                Value::Array(Vec::new())
            );
        });
    }

    #[test]
    fn a_magnet_link_is_saved_once_its_files_are_known() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let info = info_hash(Torrent::parse(&show()).unwrap().info_bytes);
            let hash = hex(&info);
            let tracker = "http://127.0.0.1:1/a";
            let add = format!(
                r#"{{"action":"add","save_to_db":true,
                    "link":"magnet:?xt=urn:btih:{hash}&dn=My_show&tr={tracker}"}}"#
            );
            let status = command(&server, "/torrents", &add).await;
            assert_eq!(number(&status, "stat"), 1);
            assert_eq!(field(&status, "title"), "My show");
            assert_eq!(status.get("file_stats"), None);
            // The player comes before the peers do.
            let mut client = crate::stand::Client::new(server.address).await;
            let play = format!(
                "GET /stream?link={hash}&index=2&play HTTP/1.1\r\nRange: bytes=0-7\r\n\r\n"
            );
            client.send(play).await;
            sleep(Duration::from_millis(50)).await;
            let file = server.directory.0.join(&hash).with_extension("torrent");
            let saved = || Torrent::parse(&std::fs::read(&file).unwrap()).is_ok();
            assert!(!saved(), "nobody has given the files");
            server.meet_peer(&info).await;
            let head = client.head().await;
            assert!(head.starts_with("HTTP/1.1 206"), "{head}");
            assert_eq!(client.body(8).await, [0, 0, 0, 0, 0, 0, 0, 1]);
            while !saved() {
                sleep(Duration::from_millis(10)).await;
            }
            let saved = std::fs::read(&file).unwrap();
            let saved = Torrent::parse(&saved).unwrap();
            assert_eq!(
                (saved.info_hash, saved.trackers),
                (info, vec![vec![tracker.to_string()]])
            );
        });
    }

    #[test]
    fn the_length_of_a_link_is_told_to_our_page_too() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let add = async |hash: &str| {
                let add = format!(r#"{{"action":"add","save_to_db":true,"link":"{hash}"}}"#);
                command(&server, "/torrents", &add).await;
            };
            // Nobody has these, and no more are looked for at a time.
            for at in 0..4 {
                add(&format!("{at:040x}")).await;
            }
            let hash = info_hash(Torrent::parse(&show()).unwrap().info_bytes);
            add(&hex(&hash)).await;
            let get = format!(r#"{{"action":"get","brief":true,"hash":"{}"}}"#, hex(&hash));
            command(&server, "/torrents", &get).await;
            server.meet_peer(&hash).await;
            while number(&command(&server, "/torrents", &get).await, "torrent_size") == 0 {
                sleep(Duration::from_millis(10)).await;
            }
        });
    }

    #[test]
    fn a_torrent_file_tells_the_files_of_a_magnet_link() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let hash = hex(&info_hash(Torrent::parse(&show()).unwrap().info_bytes));
            let tracker = "http://127.0.0.1:1/a";
            let add = format!(
                r#"{{"action":"add","save_to_db":true,
                    "link":"magnet:?xt=urn:btih:{hash}&tr={tracker}"}}"#
            );
            let status = command(&server, "/torrents", &add).await;
            assert_eq!(status.get("file_stats"), None);
            let own = Torrent::parse(&show()).unwrap().trackers;
            let (head, body) = server.ask(form(&[("save", "")], &show())).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert!(json::parse(&body).unwrap().get("file_stats").is_some());
            let file = server.directory.0.join(&hash).with_extension("torrent");
            let saved = std::fs::read(&file).unwrap();
            let saved = Torrent::parse(&saved).unwrap();
            assert_eq!(hex(&saved.info_hash), hash);
            assert!(saved.trackers.contains(&vec![tracker.to_string()]));
            assert!(own.iter().all(|tier| saved.trackers.contains(tier)));
        });
    }

    #[test]
    fn what_was_watched_is_remembered() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let (_, body) = server.ask(form(&[("save", "")], &show())).await;
            let hash = field(&json::parse(&body).unwrap(), "hash").to_string();
            server.meet_peer(&parse_hash(&hash).unwrap()).await;
            let list = format!(r#"{{"action":"list","hash":"{hash}"}}"#);
            let play = |method: &str, number: u32| {
                format!(
                    "{method} /stream?link={hash}&index={number}&play HTTP/1.1\r\n\
                     Range: bytes=0-7\r\n\r\n"
                )
            };
            server.ask(play("HEAD", 1)).await;
            let look = play("GET", 1).replace("Range:", "X-TSR: 1\r\nRange:");
            assert_eq!(server.ask(look).await.1.len(), 8);
            let none = Value::Array(Vec::new());
            assert_eq!(command(&server, "/viewed", &list).await, none);
            for _ in 0..2 {
                server.ask(play("GET", 1)).await;
            }
            let set = |time| {
                format!(r#"{{"action":"set","hash":"{hash}","file_index":2,"timecode":{time}}}"#)
            };
            for time in ["-1", "1e9", "\"5\""] {
                let (head, _) = server.ask(post("/viewed", &set(time))).await;
                assert!(head.starts_with("HTTP/1.1 400"), "{head}");
            }
            command(&server, "/viewed", &set("754.25")).await;
            // Players read a file again and again, and know nothing of times.
            server.ask(play("GET", 2)).await;

            let again = Server::new(Directory(server.directory.0.clone()), None);
            let marks = command(&again, "/viewed", r#"{"action":"list"}"#).await;
            let wanted = [(1, "0"), (2, "754.25")].map(|(number, time)| {
                format!(r#"{{"hash":"{hash}","file_index":{number},"timecode":{time}}}"#)
            });
            let wanted = format!("[{}]", wanted.join(","));
            assert_eq!(marks, json::parse(wanted.as_bytes()).unwrap());
            for (query, links) in [("fromlast", 1), ("index=1&fromlast", 2), ("", 2)] {
                for path in [
                    format!("/playlist?hash={hash}&{query}"),
                    format!("/stream?link={hash}&m3u&{query}"),
                ] {
                    let ask = format!("GET {path} HTTP/1.1\r\n\r\n");
                    let (_, body) = again.ask(ask).await;
                    let text = String::from_utf8(body).unwrap();
                    assert_eq!(text.matches("#EXTINF").count(), links, "{path}");
                }
            }
            for index in ["-1", "1.5", "\"1\""] {
                let set = format!(r#"{{"action":"set","hash":"{hash}","file_index":{index}}}"#);
                let (head, _) = again.ask(post("/viewed", &set)).await;
                assert!(head.starts_with("HTTP/1.1 400"), "{head}");
            }

            command(&again, "/torrents", r#"{"action":"wipe"}"#).await;
            let list = r#"{"action":"list"}"#;
            for path in ["/viewed", "/torrents"] {
                assert_eq!(command(&again, path, list).await, none);
            }
            let left = std::fs::read(again.directory.0.join("viewed.json")).unwrap();
            assert_eq!(left, b"{}");
            // The other is that of the settings.
            assert_eq!(std::fs::read_dir(&again.directory.0).unwrap().count(), 2);
        });
    }

    #[test]
    fn descriptions_have_a_limit() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let long = "x".repeat(300 << 10);
            let (head, body) = server.ask(form(&[("data", &long)], &show())).await;
            assert!(head.starts_with("HTTP/1.1 400"), "{head}");
            assert!(json::parse(&body).unwrap().get("error").is_some());
            let hash = "ab".repeat(20);
            let add = |data: &str| {
                let link = format!("magnet:?xt=urn:btih:{hash}");
                let body = format!(r#"{{"action":"add","link":"{link}","data":"{data}"}}"#);
                post("/torrents", &body)
            };
            let (head, _) = server.ask(add(&long)).await;
            assert!(head.starts_with("HTTP/1.1 400"), "{head}");
            assert!(server.engine.list().is_empty());
            let (head, _) = server.ask(add("short")).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let set = format!(r#"{{"action":"set","hash":"{hash}","data":"{long}"}}"#);
            let (head, _) = server.ask(post("/torrents", &set)).await;
            assert!(head.starts_with("HTTP/1.1 500"), "{head}");
            let list = command(&server, "/torrents", r#"{"action":"list"}"#).await;
            let Value::Array(list) = list else { panic!() };
            assert_eq!(field(&list[0], "data"), "short");
        });
    }

    /// Waits until all of a torrent is stored and gives what is told of it.
    async fn stored(server: &Server) -> Value {
        loop {
            let (_, list) = server.ask(post("/torrents", r#"{"action":"list"}"#)).await;
            let Ok(Value::Array(list)) = json::parse(&list) else {
                panic!("not a list");
            };
            let all = Value::from(LENGTH as u64);
            if list.first().and_then(|first| first.get("stored_size")) == Some(&all) {
                return list[0].clone();
            }
            sleep(Duration::from_millis(10)).await;
        }
    }

    #[test]
    fn a_torrent_is_stored_in_a_folder_and_played_from_there() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let downloads = server.directory.0.join("downloads");
            std::fs::create_dir_all(downloads.join("Show")).unwrap();
            let bad = server.ask(form(&[("storage", "s3")], &show())).await;
            assert!(bad.0.starts_with("HTTP/1.1 400"), "{}", bad.0);
            for body in [
                r#"{"action":"add","link":"magnet:","storage":"folder"}"#,
                r#"{"action":"rem","hash":"1","delete_files":true}"#,
            ] {
                let request = post("/torrents", body);
                let request = request.replacen("\r\n", "\r\nHost: a\r\nOrigin: http://b\r\n", 1);
                let bad = server.ask(request).await;
                assert!(bad.0.starts_with("HTTP/1.1 403"), "{}", bad.0);
            }
            server.ask(form(&[("storage", "folder")], &show())).await;
            let hash = info_hash(Torrent::parse(&show()).unwrap().info_bytes);
            server.meet_peer(&hash).await;
            let about = stored(&server).await;
            let folder = downloads.join(format!("Show [{}]", &hex(&hash)[..8]));
            assert_eq!(text(&about, "storage"), "folder");
            assert_eq!(text(&about, "storage_path"), folder.to_str().unwrap());
            let film = film();
            let read = |name: &str| std::fs::read(folder.join(name)).unwrap();
            assert!(read("e10.mkv") == film[..100_000] && read("e9.mp4") == film[100_000..]);

            // Another server has no peers, and the folder is enough for it.
            let library = &server.app.library;
            let is_whole = |entry: &mut crate::library::Entry| {
                entry.storage.as_ref().is_some_and(|it| it.is_whole())
            };
            while library.with(&hash, is_whole) != Some(true) {
                sleep(Duration::from_millis(10)).await;
            }
            server.engine.remove(&hash);
            let engine = library.engine.clone();
            let again = Library::open(engine, &server.directory.0, library_rules()).unwrap();
            let again = Rc::new(again);
            let play = async || {
                assert_eq!(again.wake(&hash).await, Ok(true));
                let mut reader = again.engine.open(&hash, 1, 50_000..200_000).await.unwrap();
                let mut got = Vec::new();
                while reader.left() > 0 {
                    reader.ready().await.unwrap();
                    let give = reader.give(|parts| {
                        parts.iter().for_each(|part| got.extend_from_slice(part));
                        Ok(parts.iter().map(|part| part.len()).sum())
                    });
                    give.unwrap();
                }
                assert!(got == film[150_000..]);
            };
            play().await;
            assert_eq!(again.engine.cache(&hash).unwrap().filled, 0);

            // Somebody has cut a file: the rest comes from peers, and is stored anew.
            std::fs::write(folder.join("e9.mp4"), &film[100_000..100_010]).unwrap();
            server.meet_peer(&hash).await;
            play().await;
            while read("e9.mp4") != film[100_000..] {
                sleep(Duration::from_millis(10)).await;
            }

            std::fs::write(folder.join("mine"), "").unwrap();
            again.remove(&[hash], Some(Delete::All)).await.unwrap();
            let left: Vec<_> = std::fs::read_dir(&folder).unwrap().collect();
            assert_eq!(left.len(), 1);
            assert!(!library_file(&server, &hash, "pieces").exists());
        });
    }

    #[test]
    fn files_are_deleted_only_when_that_is_asked_for() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let film = server.directory.0.join("downloads/Show/e9.mp4");
            let info = info_hash(Torrent::parse(&show()).unwrap().info_bytes);
            let hash = hex(&info);
            for (command, stays) in [
                (r#"{"action":"rem","hash":"HASH"}"#, true),
                (
                    r#"{"action":"rem","hash":"HASH","delete_files":false}"#,
                    true,
                ),
                (
                    r#"{"action":"rem","hash":"HASH","delete_files":true}"#,
                    false,
                ),
                (r#"{"action":"wipe"}"#, true),
            ] {
                server.ask(form(&[("storage", "folder")], &show())).await;
                server.meet_peer(&info).await;
                stored(&server).await;
                assert!(film.exists());
                self::command(&server, "/torrents", &command.replace("HASH", &hash)).await;
                assert!(!server.app.library.knows(&info), "{command}");
                assert_eq!(film.exists(), stays, "{command}");
                let _ = std::fs::remove_dir_all(film.parent().unwrap());
            }
        });
    }

    fn library_rules() -> tsr_engine::Rules {
        tsr_engine::Rules {
            private: false,
            loopback: true,
            v4_only: false,
        }
    }

    fn library_file(server: &Server, hash: &InfoHash, extension: &str) -> std::path::PathBuf {
        server.directory.0.join(hex(hash)).with_extension(extension)
    }
}
