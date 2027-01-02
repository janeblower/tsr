//! What the server can be asked, by the paths of TorrServer.

mod commands;
mod metrics;
mod play;
mod posters;
mod probe;
mod search;
mod state;
mod stats;
mod torrserver;

use std::cell::{Cell, RefCell};
use std::io;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;
use tokio::time::sleep;
use tsr_engine::log::{self, Level};
use tsr_engine::{Engine, Place, Rules};
use tsr_wire::head::Request;
use tsr_wire::json::{self, Value};

use crate::access::{self, Accounts};
use crate::apply::{self, Doors};
use crate::config::{Config, Failure};
use crate::history::{self, History};
use crate::http::{Connection, Counters, Head};
use crate::library::Library;
use crate::listen::Connections;
use crate::mdns::Announcer;
use crate::memory;
use crate::page::Page;
use crate::settings::{Invalid, Settings};
use crate::trackers;

/// Lampa describes a whole film in `data`.
const MAX_JSON: u64 = 1 << 20;
/// How long the answer to a wrong password takes.
pub const WRONG: Duration = Duration::from_secs(1);
/// Clients look for `MatriX` and the number of the version whose API they may use.
pub const VERSION: &str = concat!("MatriX.153 TSR/", env!("CARGO_PKG_VERSION"));

const OWN: &str = "the folder for downloads is the one with the list of torrents";
const ALL: &str = "/playlistall/all.m3u";

pub struct App {
    started: Instant,
    pub library: Rc<Library>,
    pub accounts: RefCell<Accounts>,
    pub config: Config,
    page: Page,
    /// Forms are read into memory, so not many large ones at a time.
    uploads: Semaphore,
    /// FFprobe processes at once.
    pub probes: Semaphore,
    searches: Semaphore,
    pub connections: RefCell<Connections>,
    pub history: RefCell<History>,
    pub counters: Cell<Counters>,
    pub doors: RefCell<Doors>,
    /// None: the home network is told nothing.
    pub announcer: RefCell<Option<Announcer>>,
    /// The server is about to end.
    pub stopping: Cell<bool>,
    /// The list of trackers at `trackers_url`, and what keeps it fresh.
    pub listed: RefCell<trackers::Listed>,
    found: RefCell<search::Found>,
}

/// Why a request is not done: a status, and what is told with it.
struct Refusal(u16, String);

type Outcome<T> = Result<T, Refusal>;

fn refuse<T>(status: u16, text: impl Into<String>) -> Outcome<T> {
    Err(Refusal(status, text.into()))
}

impl App {
    pub fn open(directory: &Path, config: Config) -> Result<Rc<App>, String> {
        let settings = config.settings();
        let ready = apply::prepare(&settings, |_| true, &Doors::default());
        let ready = ready.map_err(|error| error.to_string())?;
        let engine = Engine::new(tsr_engine::Config {
            limits: settings.limits,
            allow_loopback: config.allow_loopback,
            trackers: settings.trackers(config.allow_loopback),
        });
        let rules = Rules {
            private: false,
            loopback: config.allow_loopback,
            v4_only: false,
        };
        let library = Library::open(engine, directory, rules).map_err(|error| {
            format!("cannot use the directory {}: {error}", directory.display())
        })?;
        config.look_again();
        let app = Rc::new(App {
            started: Instant::now(),
            library: Rc::new(library),
            accounts: RefCell::default(),
            config,
            page: Page::new(),
            uploads: Semaphore::new(2),
            probes: Semaphore::new(probe::SLOTS),
            searches: Semaphore::new(search::SLOTS),
            connections: RefCell::default(),
            history: RefCell::default(),
            counters: Cell::default(),
            doors: RefCell::default(),
            announcer: RefCell::default(),
            stopping: Cell::new(false),
            listed: RefCell::default(),
            found: RefCell::default(),
        });
        apply::apply(&app, &settings, ready);
        tokio::task::spawn_local(history::run(Rc::downgrade(&app)));
        Ok(app)
    }

    /// Whether the client may do what needs the password. One that guesses waits for the answer,
    /// and its place is not free before, though it may be gone: else it would guess on at once.
    async fn admits(&self, request: &Request) -> bool {
        let admitted = self.accounts.borrow().admit(request);
        if !admitted && request.header("authorization").is_some() {
            sleep(WRONG).await;
        }
        admitted
    }

    /// Asked once more after a pause: there may be another password since the request began, or its
    /// address may be closed.
    fn still_admits(&self, to: &Connection, request: &Request) -> bool {
        to.is_welcome() && self.accounts.borrow().admit(request)
    }

    /// Changes settings in what runs, and in the file where that has a say. `null` is as if nobody
    /// had set one; those of `reset` are again what the flags, the variables and the file say.
    async fn configure(
        self: &Rc<App>,
        to: &Connection,
        request: &Request,
        changes: &[(String, Value)],
        reset: &[String],
    ) -> Result<(), Failure> {
        // Held to the end, so that changes do not mix.
        let _turn = self.config.settle().await;
        if !self.still_admits(to, request) {
            return Err(Failure(401, Invalid::new("", "")));
        }
        let draft = self.config.draft(changes, reset)?;
        let asked = |names: &[&str]| {
            // With nothing to change it is the files that are to be read anew.
            changes.is_empty() && reset.is_empty()
                || names.iter().any(|name| {
                    changes.iter().any(|(changed, _)| changed == name)
                        || self.config.is_changed(&draft, name)
                })
        };
        self.check(changes, draft.settings())?;
        let ready = apply::prepare(draft.settings(), asked, &self.doors.borrow())?;
        let changed = self.config.adopt(draft).await;
        let changed = changed.inspect_err(|Failure(_, error)| tsr_engine::error!("{error}"));
        let changed = changed?.into_iter();
        let named = changed.map(|name| match self.config.origin(name) {
            "session" => format!("{name} until a restart"),
            _ => name.to_string(),
        });
        let named = named.collect::<Vec<_>>().join(", ");
        if !named.is_empty() {
            tsr_engine::info!("settings changed: {named}");
        }
        apply::apply(self, &self.config.settings(), ready);
        Ok(())
    }

    /// What a change may not do, though the server would start with it.
    fn check(&self, changes: &[(String, Value)], new: &Settings) -> Result<(), Invalid> {
        let set = changes.iter().filter(|(_, value)| *value != Value::Null);
        let is_changed = |name| set.clone().any(|(changed, _)| changed == name);
        let most = memory::most_cache();
        let (old, cache) = (self.config.settings().limits.cache, new.limits.cache);
        if is_changed("cache") && cache > old && cache as u64 > most {
            let text = format!("there is memory for {} MiB at most", most >> 20);
            return Err(Invalid::new("cache", text));
        }
        let port = new.limits.port;
        if is_changed("peer_port") && port != self.config.settings().limits.port && port != 0 {
            let taken = self.library.engine.try_port(port);
            taken.map_err(|error| {
                Invalid::new("peer_port", format!("port {port} cannot be taken: {error}"))
            })?;
        }
        if is_changed("downloads") && self.library.is_own(&new.downloads) {
            return Err(Invalid::new("downloads", OWN));
        }
        Ok(())
    }

    /// Where a client wants a torrent stored, if at all.
    fn place(&self, name: &str) -> Result<Option<Place>, String> {
        let settings = self.config.settings();
        match name {
            "" => Ok(None),
            "folder" if self.library.is_own(&settings.downloads) => Err(OWN.to_string()),
            "folder" => Ok(Some(Place::Folder(settings.downloads.clone()))),
            "s3" => match &settings.s3 {
                Some(bucket) => Ok(Some(Place::S3(bucket.clone()))),
                None => Err("S3 is not set up".to_string()),
            },
            other => Err(format!("unknown storage: {other:?}")),
        }
    }
}

/// The value of a parameter of a query; it may be there without one.
fn parameter<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (key == name).then_some(value)
    })
}

/// A value of `query` as `encodeURIComponent` leaves one, so that it adds nothing to an address.
fn value<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    let safe = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.!~*'()%".contains(&byte);
    parameter(query, name).filter(|text| !text.is_empty() && text.bytes().all(safe))
}

/// Answers one request.
pub async fn answer(app: &Rc<App>, to: &mut Connection, request: &Request) -> io::Result<()> {
    let (path, query) = request
        .target
        .split_once('?')
        .unwrap_or((&request.target, ""));
    // The numbers for Prometheus are no more for other sites than our own page is.
    let interface = path.starts_with("/api/") || path == "/metrics";
    to.open_to_sites = !interface;
    let asked_by_page = request.header("x-requested-with") == Some(b"tsr");
    to.has_form = path.starts_with("/api/") || asked_by_page;
    // Those that ask know neither the password nor a name of ours, and learn nothing.
    if matches!(path, "/healthz" | "/readyz") && matches!(request.method.as_str(), "GET" | "HEAD") {
        return to.text(200, "ok").await;
    }
    if !app.accounts.borrow().required() && !access::is_ours(request, &app.config.settings().hosts)
    {
        let text = "this name may be a stranger's: use the IP address of the server, \
                    or start it with --auth, or with this name in --hosts";
        return to.text(403, text).await;
    }
    if interface {
        return for_interface(app, to, request, path, query).await;
    }
    // Browsers ask for leave without the password, so before it is looked at.
    if request.method == "OPTIONS" {
        let head = Head::new(204)
            .header("Access-Control-Allow-Methods", "GET, HEAD, POST, OPTIONS")
            // Not `X-TSR`: only our page may send that.
            .header(
                "Access-Control-Allow-Headers",
                "Accept, Authorization, Content-Type, Origin, Range, X-Requested-With",
            )
            .header("Access-Control-Allow-Private-Network", "true")
            .header("Access-Control-Max-Age", "43200");
        return to.respond_head(&head).await;
    }
    let under = |place: &str| {
        let rest = path.strip_prefix(place)?;
        (rest.is_empty() || rest.starts_with('/')).then_some(rest)
    };
    let command = match path {
        "/torrents" | "/torrent/upload" | "/settings" | "/cache" | "/viewed" => true,
        _ if path == "/echo"
            || app.page.file(path).is_some()
            || under("/stream").is_some()
            || under("/play").is_some()
            || under("/playlist").is_some()
            || under("/ffp").is_some()
            || path == ALL
            || under("/download").is_some() =>
        {
            false
        }
        _ => return to.text(404, "not found").await,
    };
    let (allowed, wanted) = match command {
        true => ("POST", request.method == "POST"),
        false => (
            "GET, HEAD",
            matches!(request.method.as_str(), "GET" | "HEAD"),
        ),
    };
    if !wanted {
        let head = Head::new(405).header("Allow", allowed);
        return to.respond(head, b"").await;
    }
    let admitted = app.admits(request).await;
    if command && !admitted {
        return unauthorized(to).await;
    }
    if path == "/torrent/upload" {
        return commands::upload(app, to, request).await;
    }
    if command {
        let Some(body) = to.body(request, MAX_JSON).await? else {
            return Ok(());
        };
        if !app.still_admits(to, request) {
            return unauthorized(to).await;
        }
        // Lampa sends JSON without saying so: the type is not looked at.
        let body = json::parse(&body);
        if let Ok(body) = &body
            && log::is_on(Level::Debug)
        {
            let text = |name| commands::text(body, name);
            to.wish = format!(" {:?} {:?}", text("action"), text("hash"));
        }
        let outcome = match body {
            Ok(body) => match path {
                "/torrents" if commands::text(&body, "action") == "list" => {
                    let list = commands::list_torrents(&app.library, commands::is_brief(&body));
                    return raw(to, Head::new(200), &list).await;
                }
                "/torrents" => commands::torrents(app, request, &body).await,
                "/settings" => commands::settings(app, to, request, &body).await,
                "/cache" => commands::cache(app, &body),
                _ => commands::viewed(app, &body).await,
            },
            Err(text) => refuse(400, text),
        };
        return match outcome {
            Ok(Some(value)) => json(to, 200, &value).await,
            Ok(None) => to.respond(Head::new(200), b"").await,
            Err(refusal) => tell(to, refusal).await,
        };
    }
    if path == "/echo" {
        return to.text(200, VERSION).await;
    }
    // Lampa looks here to show in its settings whether there is a server.
    if let Some(file) = app.page.file(path) {
        return app.page.answer(to, request, file).await;
    }
    // Lampa and TorrServe measure the speed by it. The size is in MiB.
    if let Some(size) = under("/download") {
        if !admitted {
            return unauthorized(to).await;
        }
        let size = size.trim_start_matches('/').parse::<u64>().ok();
        return match size.and_then(|size| size.checked_mul(1 << 20)) {
            Some(size) => to.zeros(size).await,
            None => error(to, 400, "the size is not a number of MiB").await,
        };
    }
    // It names every torrent there is, and who can name one may play it.
    if path == ALL {
        if !admitted {
            return unauthorized(to).await;
        }
        return play::playlist_of_all(app, to, request, query).await;
    }
    if let Some(rest) = under("/playlist") {
        return play::playlist(app, to, request, rest, query).await;
    }
    if let Some(rest) = under("/play") {
        let (hash, number) = rest
            .trim_start_matches('/')
            .split_once('/')
            .unwrap_or_default();
        return play::play(app, to, request, hash, number, admitted).await;
    }
    if let Some(rest) = under("/ffp") {
        if !admitted {
            return unauthorized(to).await;
        }
        return probe::answer(app, to, rest).await;
    }
    let name = under("/stream").unwrap_or_default();
    play::stream(app, to, request, name, query, admitted).await
}

async fn json(to: &mut Connection, status: u16, value: &Value) -> io::Result<()> {
    let mut body = String::new();
    value.write(&mut body);
    raw(to, Head::new(status), &body).await
}

async fn raw(to: &mut Connection, head: Head, body: &str) -> io::Result<()> {
    let head = head.header("Content-Type", "application/json; charset=utf-8");
    to.respond(head, body.as_bytes()).await
}

pub async fn error(to: &mut Connection, status: u16, text: &str) -> io::Result<()> {
    fail(to, Head::new(status), text).await
}

async fn fail(to: &mut Connection, head: Head, text: &str) -> io::Result<()> {
    tsr_engine::debug!("http {}: is told: {text}", to.client());
    let mut body = String::new();
    Value::Object(vec![("error".to_string(), text.into())]).write(&mut body);
    raw(to, head, &body).await
}

async fn tell(to: &mut Connection, Refusal(status, text): Refusal) -> io::Result<()> {
    match status {
        401 => unauthorized(to).await,
        _ if text.is_empty() => to.respond(Head::new(status), b"").await,
        _ => error(to, status, &text).await,
    }
}

async fn unauthorized(to: &mut Connection) -> io::Result<()> {
    let mut head = Head::new(401);
    // With this the browser would open a form of its own.
    if !to.has_form {
        head = head.header(
            "WWW-Authenticate",
            "Basic realm=\"Authorization Required\", charset=\"UTF-8\"",
        );
    }
    to.respond(head, b"").await
}

/// What is under `/api/`, for our own page alone, and `/metrics`.
async fn for_interface(
    app: &Rc<App>,
    to: &mut Connection,
    request: &Request,
    path: &str,
    query: &str,
) -> io::Result<()> {
    let allowed = match path {
        "/api/settings" => "GET, PUT",
        "/api/status" | "/api/log" | "/api/sound" | "/api/stats" | "/api/stats/peers"
        | "/api/posters" | "/api/search" | "/metrics" => "GET",
        _ if path.starts_with("/api/stats/torrent/") => "GET",
        _ => return error(to, 404, "not found").await,
    };
    if !allowed.split(", ").any(|method| method == request.method) {
        let head = Head::new(405).header("Allow", allowed);
        return to.respond(head, b"").await;
    }
    if !app.admits(request).await {
        return unauthorized(to).await;
    }
    match path {
        "/api/status" => return json(to, 200, &state::describe(app)).await,
        "/api/log" => {
            // With the number of lines somebody has only those that came after them.
            let known = query.strip_prefix("after=").and_then(|it| it.parse().ok());
            let (lines, count) = log::since(known.unwrap_or(0));
            let head = Head::new(200)
                .header("Content-Type", "text/plain; charset=utf-8")
                .header("X-Log-Lines", count.to_string());
            return to.respond(head, lines.as_bytes()).await;
        }
        "/api/sound" => return play::sound(app, to, query).await,
        "/api/posters" => return posters::find(app, to, query).await,
        "/api/search" => return search::find(app, to, query).await,
        "/metrics" => {
            let kind = "text/plain; version=0.0.4; charset=utf-8";
            let head = Head::new(200).header("Content-Type", kind);
            return to.respond(head, metrics::describe(app).as_bytes()).await;
        }
        "/api/stats" => return json(to, 200, &stats::describe(app)).await,
        "/api/stats/peers" => return json(to, 200, &stats::peers(app)).await,
        _ => {
            if let Some(hash) = path.strip_prefix("/api/stats/torrent/") {
                return match stats::torrent(app, hash) {
                    Some(told) => json(to, 200, &told).await,
                    None => error(to, 404, "not found").await,
                };
            }
        }
    }
    if request.method == "PUT" {
        // Pages of other sites cannot send this type without asking first, and are not let.
        let kind = request.header("content-type").unwrap_or_default();
        let kind = kind.split(|&byte| byte == b';').next().unwrap_or_default();
        if !kind.trim_ascii().eq_ignore_ascii_case(b"application/json") {
            return error(to, 415, "Content-Type is not application/json").await;
        }
        let Some(body) = to.body(request, MAX_JSON).await? else {
            return Ok(());
        };
        let mut changes = match json::parse(&body) {
            Ok(Value::Object(changes)) => changes,
            Ok(_) => return error(to, 400, "not a JSON object").await,
            Err(text) => return error(to, 400, text).await,
        };
        let mut reset = Vec::new();
        if let Some(at) = changes.iter().position(|(name, _)| name == "reset") {
            let text = "reset is not a list of settings";
            let (_, Value::Array(names)) = changes.remove(at) else {
                return error(to, 400, text).await;
            };
            for name in names {
                let Value::String(name) = name else {
                    return error(to, 400, text).await;
                };
                reset.push(name);
            }
        }
        let done = app.configure(to, request, &changes, &reset).await;
        if let Err(Failure(status, Invalid { key, text })) = done {
            tsr_engine::debug!("settings are not changed: {key}: {text}");
            if status == 401 {
                return unauthorized(to).await;
            }
            let mut members = vec![("error".to_string(), text.as_str().into())];
            if !key.is_empty() {
                members.push(("key".to_string(), key.as_str().into()));
            }
            return json(to, status, &Value::Object(members)).await;
        }
    }
    json(to, 200, &app.config.document()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand::{
        Directory, Server, command, field, form, number, post, put, run, season, site,
    };
    use tsr_wire::link::hex;
    use tsr_wire::torrent::{Torrent, info_hash};

    /// Numbers that say how the stand does, not what the server is.
    const VARIES: [&str; 25] = [
        "timestamp",
        "stat",
        "stat_string",
        "loaded_size",
        "preloaded_bytes",
        "preload_size",
        "download_speed",
        "upload_speed",
        "total_peers",
        "pending_peers",
        "active_peers",
        "connected_seeders",
        "half_open_peers",
        "bytes_read",
        "bytes_read_data",
        "bytes_read_useful_data",
        "bytes_written",
        "bytes_written_data",
        "chunks_read",
        "chunks_read_useful",
        "pieces_dirtied_good",
        "Capacity",
        "Filled",
        "Size",
        "Priority",
    ];

    /// Whether ours says all that theirs says, in values of the same kinds, and adds no name that
    /// is not one of theirs.
    fn same(theirs: &Value, ours: &Value, at: &str) {
        match (theirs, ours) {
            (Value::Object(want), Value::Object(have)) => {
                for (name, value) in want {
                    let at = format!("{at}.{name}");
                    match ours.get(name) {
                        Some(ours) if VARIES.contains(&name.as_str()) => {
                            let kind = std::mem::discriminant::<Value>;
                            assert_eq!(kind(ours), kind(value), "{at}");
                        }
                        Some(ours) => same(value, ours, &at),
                        // Which pieces are there depends on what was read.
                        None => assert!(
                            VARIES.contains(&name.as_str()) || at.contains(".Pieces."),
                            "{at} is missing"
                        ),
                    }
                }
                for (name, _) in have {
                    let named = theirs.get(name).is_some() || VARIES.contains(&name.as_str());
                    assert!(named, "{at}.{name} is ours alone");
                }
            }
            (Value::Array(theirs), Value::Array(ours)) => {
                assert_eq!(theirs.len(), ours.len(), "{at}");
                for (theirs, ours) in theirs.iter().zip(ours) {
                    same(theirs, ours, at);
                }
            }
            _ => assert_eq!(theirs, ours, "{at}"),
        }
    }

    /// Asks what TorrServer was once asked and compares the answers with those it gave.
    async fn replay(recorded: &str, account: Option<&str>) {
        let Ok(Value::Array(exchanges)) = json::parse(recorded.as_bytes()) else {
            panic!("the record cannot be read");
        };
        let server = Server::new(Directory::new(), account);
        let file = season();
        let info = info_hash(Torrent::parse(&file).unwrap().info_bytes);
        let hash = hex(&info);
        let site = site(file.clone()).await;
        let tag = RefCell::new(String::new());
        for exchange in &exchanges {
            let Some(Value::Array(request)) = exchange.get("request") else {
                panic!("an exchange without a request");
            };
            let [
                Value::String(method),
                Value::String(target),
                Value::Array(headers),
                body,
            ] = &request[..]
            else {
                panic!("malformed request");
            };
            let fill = |text: &str| {
                text.replace("HASH", &hash)
                    .replace("SITE", &site)
                    .replace("ETAG", &tag.borrow())
                    .replace("HOST", &server.address.to_string())
            };
            let shown = format!("{method} {target} {headers:?} {body:?}");
            let wire = match body {
                Value::String(body) if body == "torrent" => {
                    let fields = [
                        ("save", "true"),
                        ("title", "My show"),
                        ("category", "tv"),
                        ("data", "{\"a\":\"<b>\"}"),
                    ];
                    form(&fields, &file)
                }
                _ => {
                    let mut wire = format!("{method} {} HTTP/1.1\r\n", fill(target));
                    wire += &format!("Host: {}\r\n", server.address);
                    let mut chunked = false;
                    for header in headers {
                        let Value::String(header) = header else {
                            panic!("malformed header");
                        };
                        chunked |= header.starts_with("Transfer");
                        wire += &format!("{}\r\n", fill(header));
                    }
                    let body = match body {
                        Value::String(body) => fill(body),
                        _ => String::new(),
                    };
                    if !chunked {
                        wire += &format!("Content-Length: {}\r\n", body.len());
                    }
                    format!("{wire}\r\n{body}").into_bytes()
                }
            };
            let (head, body) = server.ask(&wire).await;
            server.meet_peer(&info).await;
            let ours = exchange.get("ours");
            let status = ours.unwrap_or(exchange).get("status").unwrap();
            let Value::Number(status) = status else {
                panic!("malformed status");
            };
            assert!(
                head.starts_with(&format!("HTTP/1.1 {status} ")),
                "{shown}\n{head}"
            );
            let header = |name: &str| {
                head.lines().find_map(|line| {
                    let (key, value) = line.split_once(": ")?;
                    key.eq_ignore_ascii_case(name).then_some(value)
                })
            };
            if let Some(found) = header("etag") {
                tag.replace(found.to_string());
            }
            if ours.is_some() {
                continue;
            }
            let good = matches!(&**status, "200" | "206" | "204");
            let Some(Value::Object(headers)) = exchange.get("headers") else {
                panic!("an answer without headers");
            };
            for (name, value) in headers {
                let Value::String(value) = value else {
                    panic!("malformed header");
                };
                match name.as_str() {
                    "www-authenticate" => assert!(header(name).is_some(), "{shown}\n{head}"),
                    // What an error says is for people.
                    "content-type" | "content-length" if !good => {}
                    "content-type" if target == "/echo" => {}
                    "content-length" if target == "/echo" => {}
                    _ => assert_eq!(header(name), Some(value.as_str()), "{shown}\n{head}"),
                }
            }
            let text = || String::from_utf8(body.clone()).unwrap();
            match exchange.get("body").unwrap() {
                Value::String(theirs) => {
                    if let Some(sum) = theirs.strip_prefix("sha1 ") {
                        let ours = format!("{} {}", hex(&info_hash(&body)), body.len());
                        assert_eq!(sum, ours, "{shown}");
                    } else if target == "/echo" {
                        assert!(text().starts_with(theirs.as_str()), "{}", text());
                    } else if good {
                        assert_eq!(text(), fill(theirs), "{shown}");
                    }
                }
                theirs => {
                    let ours = json::parse(&body);
                    let ours = ours.unwrap_or_else(|_| panic!("{shown}\n{}", text()));
                    let mut wanted = String::new();
                    theirs.write(&mut wanted);
                    let theirs = json::parse(fill(&wanted).as_bytes()).unwrap();
                    if theirs.get("error").is_some() {
                        assert!(ours.get("error").is_some(), "{shown}\n{}", text());
                    } else if target == "/settings" {
                        let Value::Object(ours) = &ours else {
                            panic!("{}", text());
                        };
                        for (name, value) in ours {
                            let theirs = theirs.get(name).map(std::mem::discriminant);
                            let ours = std::mem::discriminant(value);
                            assert_eq!(theirs, Some(ours), "{name}");
                        }
                    } else {
                        same(&theirs, &ours, &shown);
                    }
                }
            }
        }
    }

    #[test]
    fn answers_are_those_of_torrserver() {
        run(replay(include_str!("../tests/torrserver.json"), None));
        let recorded = include_str!("../tests/torrserver-auth.json");
        run(replay(recorded, Some("me:se:cret")));
    }

    fn setting<'a>(document: &'a Value, name: &str) -> &'a Value {
        document.get("settings").unwrap().get(name).unwrap()
    }

    #[test]
    fn settings_are_changed_and_kept() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let get = "GET /api/settings HTTP/1.1\r\n\r\n";
            let (head, body) = server.ask(get).await;
            assert!(!head.contains("Access-Control"), "{head}");
            let document = json::parse(&body).unwrap();
            assert_eq!(document.get("writable"), Some(&Value::Bool(true)));
            assert_eq!(field(setting(&document, "cache"), "source"), "flag");
            assert_eq!(number(setting(&document, "preload"), "value"), 8);

            let change = r#"{"upload_limit":5,"hosts":["tv.example"],"dht":null}"#;
            let (head, body) = server.ask(put(change)).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let document = json::parse(&body).unwrap();
            assert_eq!(field(setting(&document, "upload_limit"), "source"), "file");
            assert_eq!(field(setting(&document, "dht"), "source"), "default");
            let file = server.directory.0.join("config.json");
            let saved = "{\n  \"hosts\": [\"tv.example\"],\n  \"listen\": \"127.0.0.1:0\",\n  \
                         \"upload_limit\": 5\n}\n";
            assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);

            let own = format!(r#"{{"downloads":{:?}}}"#, server.directory.0);
            for (change, key) in [
                (r#"{"connections":4}"#, "connections"),
                (r#"{"upload_limit":6,"cahce":1}"#, "cahce"),
                (r#"{"reset":["cahce"]}"#, "cahce"),
                (r#"{"listen":"0.0.0.0:1","auth":null}"#, "auth"),
                (
                    r#"{"listen_tls":"[::1]:1","cert":"/dev/zero","key":"no"}"#,
                    "cert",
                ),
                (
                    r#"{"listen":"127.0.0.1:4001","listen_tls":"0.0.0.0:4001","cert":"no","key":"no"}"#,
                    "listen_tls",
                ),
                (r#"{"auth":"@/dev/zero"}"#, "auth"),
                (r#"{"auth":"***"}"#, "auth"),
                (r#"{"s3_secret_key":"***"}"#, "s3_secret_key"),
                (r#"{"s3_secret_key":"@/dev/zero"}"#, "s3_secret_key"),
                (r#"{"listen":"192.0.2.1:4001","no_auth":true}"#, "listen"),
                (r#"{"download_limit":0}"#, "download_limit"),
                (r#"{"cache":1073741824}"#, "cache"),
                (&own, "downloads"),
            ] {
                let (head, body) = server.ask(put(change)).await;
                assert!(head.starts_with("HTTP/1.1 400 "), "{change}: {head}");
                assert_eq!(field(&json::parse(&body).unwrap(), "key"), key);
            }
            let plain = put("{}").replace("application/json", "text/plain");
            assert!(server.ask(plain).await.0.starts_with("HTTP/1.1 415"));
            assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);

            // Clients of TorrServer send back all they were given.
            let sets = |from: &str, to: &str| {
                let sets = torrserver::settings(&server.app.config.settings());
                let mut body = String::new();
                sets.write(&mut body);
                assert!(body.contains(from), "{body}");
                let body = format!(r#"{{"action":"set","sets":{}}}"#, body.replace(from, to));
                post("/settings", &body)
            };
            let limit = sets("\"UploadRateLimit\":5", "\"UploadRateLimit\":0");
            let stranger = limit.replace("\r\n\r\n", "\r\nHost: nas\r\nOrigin: http://a\r\n\r\n");
            assert!(server.ask(stranger).await.0.starts_with("HTTP/1.1 403"));
            assert!(server.ask(limit).await.0.starts_with("HTTP/1.1 200"));
            let settings = server.app.config.settings();
            assert_eq!(
                (settings.limits.upload, settings.limits.cache),
                (None, 16 << 20)
            );
            let sets = sets("\"DisableUTP\":false", "\"DisableUTP\":true");
            assert!(server.ask(sets).await.0.starts_with("HTTP/1.1 200"));
            assert!(!server.app.config.settings().limits.utp);
            let sets = |now| {
                let mut body = String::new();
                torrserver::settings(&server.app.config.settings()).write(&mut body);
                let body = body.replace("\"ForceEncrypt\":false", now);
                post("/settings", &format!(r#"{{"action":"set","sets":{body}}}"#))
            };
            let encrypt = sets("\"ForceEncrypt\":true");
            let encrypt = encrypt.replace("\"ReaderReadAHead\":75", "\"ReaderReadAHead\":3 ");
            assert!(server.ask(encrypt).await.0.starts_with("HTTP/1.1 200"));
            let limits = server.app.config.settings().limits;
            assert!(limits.encryption == tsr_engine::Mode::Always && !limits.utp);
            assert_eq!(limits.ahead, 5);
            assert_eq!(limits.ipv6, tsr_engine::Mode::Auto);
            let body = r#"{"action":"set","sets":{"EnableIPv6":false}}"#;
            command(&server, "/settings", body).await;
            let limits = server.app.config.settings().limits;
            assert_eq!(limits.ipv6, tsr_engine::Mode::Never);
            let body = r#"{"action":"set","sets":{"EnableBonjour":true,"FriendlyName":"Дом"}}"#;
            command(&server, "/settings", body).await;
            let settings = server.app.config.settings();
            assert!(settings.mdns && settings.mdns_name == "Дом");
            // Only this machine can reach it.
            assert!(server.app.announcer.borrow().is_none());
            let now = torrserver::settings(&settings);
            assert_eq!(field(&now, "FriendlyName"), "Дом");
            assert_eq!(now.get("EnableBonjour"), Some(&Value::Bool(true)));
            let body = r#"{"action":"set","sets":{"EnableBonjour":false,"FriendlyName":""}}"#;
            command(&server, "/settings", body).await;
            assert!(!server.app.config.settings().mdns);
            assert_eq!(server.app.config.origin("mdns_name"), "default");
            for (theirs, ours) in [(80, 1024), (70_000, 65535), (0, 0)] {
                let body = format!(r#"{{"action":"set","sets":{{"PeersListenPort":{theirs}}}}}"#);
                let (head, body) = server.ask(post("/settings", &body)).await;
                // Anyone may hold these ports: macOS gives 65535 out to any socket.
                if !head.starts_with("HTTP/1.1 200") {
                    let refusal = format!("port {ours} cannot be taken");
                    assert!(String::from_utf8_lossy(&body).contains(&refusal), "{head}");
                    continue;
                }
                let settings = server.app.config.settings();
                assert_eq!(settings.limits.port, ours);
                let now = torrserver::settings(&settings);
                assert_eq!(number(&now, "PeersListenPort"), ours.into());
            }
            let holder = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
            let port = holder.local_addr().unwrap().port();
            let (head, body) = server.ask(put(&format!(r#"{{"peer_port":{port}}}"#))).await;
            assert!(head.starts_with("HTTP/1.1 400 "), "{head}");
            assert_eq!(field(&json::parse(&body).unwrap(), "key"), "peer_port");
            assert_eq!(server.app.config.settings().limits.port, 0);
            let body = r#"{"action":"set","sets":{"PreloadCache":100}}"#;
            command(&server, "/settings", body).await;
            let settings = server.app.config.settings();
            assert_eq!(settings.preload, settings.limits.cache as u64);
            let now = torrserver::settings(&settings);
            assert_eq!(number(&now, "PreloadCache"), 100);
            // One that nobody chose goes on being half of it, whatever that is.
            command(&server, "/settings", r#"{"action":"def"}"#).await;
            let body = r#"{"action":"set","sets":{"CacheSize":67108864}}"#;
            command(&server, "/settings", body).await;
            assert_eq!(server.app.config.origin("preload"), "default");
            // The preload stays the same share of the cache, which the memory there is bounds.
            let half = put(r#"{"reset":["cache"],"preload":8}"#);
            assert!(server.ask(half).await.0.starts_with("HTTP/1.1 200"));
            let body = r#"{"action":"set","sets":{"CacheSize":67108864}}"#;
            command(&server, "/settings", body).await;
            let settings = server.app.config.settings();
            assert_eq!(
                (settings.limits.cache, settings.preload),
                (64 << 20, 32 << 20)
            );
            let body = r#"{"action":"set","sets":{"CacheSize":1125899906842624}}"#;
            command(&server, "/settings", body).await;
            let most = memory::most_cache() >> 20 << 20;
            assert_eq!(server.app.config.settings().limits.cache as u64, most);
            command(&server, "/settings", r#"{"action":"def"}"#).await;
            assert!(server.app.config.settings().limits.utp);
            let kept = std::fs::read_to_string(&file).unwrap();
            assert!(kept.contains("listen") && !kept.contains("limit"), "{kept}");
        });
    }

    #[test]
    fn our_page_asks_for_the_password_itself() {
        run(async {
            let server = Server::new(Directory::new(), Some("me:x"));
            let list = post("/torrents", r#"{"action":"list"}"#);
            let page = list.replace("\r\n\r\n", "\r\nX-Requested-With: tsr\r\n\r\n");
            for (request, status, browser) in [
                (list.as_str(), 401, true),
                (&page, 401, false),
                ("GET /api/settings HTTP/1.1\r\n\r\n", 401, false),
                ("GET /healthz HTTP/1.1\r\n\r\n", 200, false),
                ("GET /readyz HTTP/1.1\r\n\r\n", 200, false),
                ("GET / HTTP/1.1\r\n\r\n", 200, false),
            ] {
                let (head, _) = server.ask(request).await;
                assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{head}");
                assert_eq!(
                    head.contains("WWW-Authenticate"),
                    browser,
                    "{request}{head}"
                );
            }
            let known = "\r\nAuthorization: Basic bWU6eA==\r\nOrigin: http://a\r\n\r\n";
            let stranger = post("/settings", r#"{"action":"def"}"#).replace("\r\n\r\n", known);
            assert!(server.ask(stranger).await.0.starts_with("HTTP/1.1 403"));
        });
    }

    #[test]
    fn our_page_is_known_behind_a_proxy() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let hash = "0".repeat(40);
            let delete = format!(r#"{{"action":"rem","hash":"{hash}","delete_files":true}}"#);
            for (header, status) in [("A: b", 403), ("X-TSR: 1", 200)] {
                let headers = format!("\r\nHost: a\r\nOrigin: http://b\r\n{header}\r\n");
                let request = post("/torrents", &delete).replacen("\r\n", &headers, 1);
                let (head, _) = server.ask(request).await;
                assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{head}");
            }
            // Browsers let other sites send only these.
            let (head, _) = server.ask("OPTIONS /torrents HTTP/1.1\r\n\r\n").await;
            assert!(!head.to_lowercase().contains("x-tsr"), "{head}");
        });
    }
}
