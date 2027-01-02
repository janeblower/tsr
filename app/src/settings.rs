//! What can be set: names, bounds and defaults, and what all of it comes to.

use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;
use std::path::{self, Path, PathBuf};
use std::time::Duration;

use tsr_engine::log::Level;
use tsr_engine::{Bucket, Keys, Limits, Mode, Time};
use tsr_wire::authority;
use tsr_wire::json::Value;
use tsr_wire::tracker::parse_list;
use tsr_wire::url::Url;

use crate::access::{Accounts, Network};
use crate::file;
use crate::mdns;

/// Less would not hold a piece of most films.
pub const MIN_CACHE: u64 = 16;
pub const MAX_CACHE: u64 = (usize::MAX >> 20) as u64;
pub const MAX_KIB: u64 = u64::MAX >> 10;
/// As in TorrServer.
pub const AHEAD: (u64, u64) = (5, 100);
pub const CONNECTIONS: (u64, u64) = (5, 200);
pub const DISCONNECT: (u64, u64) = (5, 3600);
pub const PORT: (u64, u64) = (1024, 65535);

/// Asked about every torrent that is not private: the public trackers that answered at the end of
/// 2026, that of RuTracker, and the one some providers run for their own networks.
const TRACKERS: [&str; 11] = [
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://open.stealth.si:80/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://tracker.bittor.pw:1337/announce",
    "udp://tracker.theoks.net:6969/announce",
    "udp://tracker.dler.com:6969/announce",
    "http://tracker.internetwarriors.net:1337/announce",
    "http://tracker2.itzmx.com:6961/announce",
    "http://tracker.opentrackr.org:1337/announce",
    "http://bt4.t-ru.org/ann?magnet",
    "http://retracker.local/announce",
];

/// What is shown in place of a password.
pub const HIDDEN: &str = "***";

/// The settings somebody has set, by name.
pub type Values = BTreeMap<&'static str, Value>;

pub struct Key {
    pub name: &'static str,
    kind: Kind,
}

enum Kind {
    Address,
    File,
    Account,
    Switch,
    /// `off`, `auto` or `on`.
    Mode,
    /// `error`, `warn`, `info` or `debug`.
    Level,
    Folder,
    Url,
    /// A URL that a path is added to.
    Endpoint,
    Bucket,
    Text,
    /// A text that is never shown, or a file with it after a `@`.
    Secret,
    /// From, to.
    Number(u64, u64),
    /// One that needs no rights, or 0.
    Port,
    Names,
    Networks,
    Trackers,
    /// Of Torznab indexers.
    Indexers,
}

const fn key(name: &'static str, kind: Kind) -> Key {
    Key { name, kind }
}

pub const KEYS: [Key; 43] = [
    key("listen", Kind::Address),
    key("listen_tls", Kind::Address),
    key("cert", Kind::File),
    key("key", Kind::File),
    key("auth", Kind::Account),
    key("no_auth", Kind::Switch),
    key("hosts", Kind::Names),
    key("trusted_proxies", Kind::Networks),
    key("mdns", Kind::Switch),
    key("mdns_name", Kind::Text),
    key("cache", Kind::Number(MIN_CACHE, MAX_CACHE)),
    key("read_ahead", Kind::Number(AHEAD.0, AHEAD.1)),
    key("by_time", Kind::Switch),
    key("seconds_ahead", Kind::Number(1, 3600)),
    key("seconds_behind", Kind::Number(0, 3600)),
    key("preload", Kind::Number(0, MAX_CACHE)),
    key("connections", Kind::Number(CONNECTIONS.0, CONNECTIONS.1)),
    key("peer_port", Kind::Port),
    key(
        "disconnect_timeout",
        Kind::Number(DISCONNECT.0, DISCONNECT.1),
    ),
    key("download_limit", Kind::Number(1, MAX_KIB)),
    key("upload_limit", Kind::Number(0, MAX_KIB)),
    key("dht", Kind::Switch),
    key("pex", Kind::Switch),
    key("utp", Kind::Switch),
    key("encryption", Kind::Mode),
    key("encryption_thread", Kind::Switch),
    key("ipv6", Kind::Mode),
    key("trackers", Kind::Trackers),
    key("trackers_url", Kind::Url),
    key("own_trackers", Kind::Switch),
    key("downloads", Kind::Folder),
    key("s3_endpoint", Kind::Endpoint),
    key("s3_region", Kind::Text),
    key("s3_bucket", Kind::Bucket),
    key("s3_prefix", Kind::Text),
    key("s3_access_key", Kind::Text),
    key("s3_secret_key", Kind::Secret),
    key("tmdb_key", Kind::Secret),
    key("tmdb_url", Kind::Endpoint),
    key("tmdb_image_url", Kind::Endpoint),
    key("torznab_urls", Kind::Indexers),
    key("torznab_key", Kind::Secret),
    key("log", Kind::Level),
];

/// Where a program downloads to when nobody has said.
fn downloads_of(program: &Path) -> PathBuf {
    let folder = program.with_file_name("downloads");
    // The image has the program in its root, which is read-only, and works in /data.
    if folder == Path::new("/downloads") {
        return path::absolute("downloads").unwrap_or(folder);
    }
    folder
}

/// Why a setting cannot be what it was to be. The name is empty when it is not about one.
#[derive(Debug, PartialEq, Eq)]
pub struct Invalid {
    pub key: String,
    pub text: String,
}

impl Invalid {
    pub fn new(key: &str, text: impl Into<String>) -> Invalid {
        let (key, text) = (key.to_string(), text.into());
        Invalid { key, text }
    }
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.key.as_str() {
            "" => f.write_str(&self.text),
            key => write!(f, "{key}: {}", self.text),
        }
    }
}

impl Key {
    /// Whether it is never shown.
    pub fn is_secret(&self) -> bool {
        matches!(self.kind, Kind::Account | Kind::Secret)
    }

    /// Its flag, without the dashes before it.
    pub fn flag(&self) -> String {
        self.name.replace('_', "-")
    }

    /// What it is when nobody has set it, next to the settings before it.
    pub fn default(&self, values: &Values) -> Value {
        match self.name {
            "listen" => "127.0.0.1:8090".into(),
            "hosts" | "trusted_proxies" | "torznab_urls" => Value::Array(Vec::new()),
            "cache" => 64.into(),
            "read_ahead" => 75.into(),
            "seconds_ahead" => 45.into(),
            "seconds_behind" => 15.into(),
            // As TorrServer does.
            "preload" => (number(values, "cache").unwrap_or(0) / 2).into(),
            "connections" => 50.into(),
            "peer_port" => 0.into(),
            "disconnect_timeout" => 30.into(),
            "no_auth" | "by_time" | "encryption_thread" => Value::Bool(false),
            "encryption" | "ipv6" => "auto".into(),
            "log" => "info".into(),
            "dht" | "pex" | "utp" | "mdns" | "own_trackers" => Value::Bool(true),
            "tmdb_url" => "https://api.themoviedb.org".into(),
            "tmdb_image_url" => "https://image.tmdb.org".into(),
            "mdns_name" => mdns::usual_name().as_str().into(),
            "downloads" => {
                let program = std::env::current_exe().unwrap_or_default();
                downloads_of(&program).to_string_lossy().as_ref().into()
            }
            _ => Value::Null,
        }
    }

    /// Reads what a flag or a variable says.
    pub fn read(&self, text: &str) -> Result<Value, String> {
        // `default` may be their real name.
        let is_name = matches!(
            self.kind,
            Kind::Folder | Kind::Text | Kind::Bucket | Kind::Secret
        );
        if text == "default" && !is_name {
            return Ok(Value::Null);
        }
        let value = match self.kind {
            Kind::Switch => Value::Bool(switch(text)?),
            Kind::Number(..) | Kind::Port => match text.parse::<u64>() {
                Ok(number) => number.into(),
                Err(_) => text.into(),
            },
            Kind::Names | Kind::Networks => {
                let names = text.split(',').map(str::trim);
                let names = names.filter(|name| !name.is_empty());
                Value::Array(names.map(Value::from).collect())
            }
            Kind::Trackers if !text.contains("://") => {
                let list = std::fs::read_to_string(text);
                let list = list.map_err(|error| format!("{text}: {error}"))?;
                let list = parse_list(&list);
                Value::Array(list.iter().map(|url| url.as_str().into()).collect())
            }
            Kind::Trackers | Kind::Indexers => {
                let urls = text.split(|c: char| c == ',' || c.is_whitespace());
                let urls = urls.filter(|url| !url.is_empty());
                Value::Array(urls.map(Value::from).collect())
            }
            _ => self.saved(&text.into()),
        };
        self.check(&value)?;
        Ok(value)
    }

    /// What a value given before the start means. 0.11 took a `#` in an endpoint, though what comes
    /// after it was never sent: such a server has to start.
    pub fn saved(&self, value: &Value) -> Value {
        match (&self.kind, value) {
            (Kind::Endpoint, Value::String(text)) => {
                text.split('#').next().unwrap_or_default().into()
            }
            _ => value.clone(),
        }
    }

    /// Whether it may be this.
    pub fn check(&self, value: &Value) -> Result<(), String> {
        let expected = match (&self.kind, value) {
            // The value is not shown, it may be a password.
            (Kind::Account, Value::String(text)) => {
                return match text.strip_prefix('@') {
                    Some("") => Err("no file is named after the @".to_string()),
                    Some(_) => Ok(()),
                    None => Accounts::parse(text).map(drop),
                };
            }
            (Kind::Account, _) => return Err("not USER:PASSWORD or @FILE".to_string()),
            (Kind::Secret, Value::String(text)) => {
                return match text.as_str() {
                    "" | "@" => Err("it is empty".to_string()),
                    HIDDEN => Err("this only stands for the key, which is not shown".to_string()),
                    _ => Ok(()),
                };
            }
            (Kind::Secret, _) => return Err("not a text or @FILE".to_string()),
            (Kind::Folder | Kind::Text, Value::String(text)) if is_plain(text) => return Ok(()),
            (Kind::Folder, _) => "the name of a folder".to_string(),
            (Kind::Text, _) => "a text of one line".to_string(),
            (Kind::Bucket, Value::String(text)) if is_plain(text) && !text.contains('/') => {
                return Ok(());
            }
            (Kind::Bucket, _) => "the name of a bucket".to_string(),
            (Kind::Url, Value::String(text)) => {
                let url = Url::parse(text).map(drop);
                return url.map_err(|error| format!("{text:?}: {error}"));
            }
            (Kind::Endpoint, Value::String(text)) => {
                return Bucket::check(text).map_err(|error| format!("{text:?}: {error}"));
            }
            (Kind::Url | Kind::Endpoint, _) => "a URL".to_string(),
            (Kind::Address, Value::String(text)) if text.parse::<SocketAddr>().is_ok() => {
                return Ok(());
            }
            (Kind::Address, _) => "ADDRESS:PORT".to_string(),
            (Kind::File, Value::String(text)) if !text.is_empty() => return Ok(()),
            (Kind::File, _) => "the name of a file".to_string(),
            (Kind::Switch, Value::Bool(_)) => return Ok(()),
            (Kind::Switch, _) => "true or false".to_string(),
            (Kind::Mode, Value::String(text)) if mode(text).is_some() => return Ok(()),
            (Kind::Mode, _) => "off, auto or on".to_string(),
            (Kind::Level, Value::String(text)) if level(text).is_some() => return Ok(()),
            (Kind::Level, _) => "error, warn, info or debug".to_string(),
            (Kind::Port, Value::Number(text))
                if text
                    .parse::<u64>()
                    .is_ok_and(|port| port == 0 || (PORT.0..=PORT.1).contains(&port)) =>
            {
                return Ok(());
            }
            (Kind::Port, _) => format!("a port from {} to {}, or 0 for any", PORT.0, PORT.1),
            (Kind::Number(min, max), Value::Number(text))
                if text
                    .parse::<u64>()
                    .is_ok_and(|number| (*min..=*max).contains(&number)) =>
            {
                return Ok(());
            }
            (Kind::Number(min, max), _) => format!("a whole number from {min} to {max}"),
            (Kind::Names, Value::Array(names)) => match names.iter().find(|name| !is_host(name)) {
                Some(name) => return Err(format!("{} is not the name of a host", shown(name))),
                None => return Ok(()),
            },
            (Kind::Names, _) => "a list of names".to_string(),
            (Kind::Networks, Value::Array(all)) => match all.iter().find(|it| !is_network(it)) {
                Some(it) => return Err(format!("{} is not ADDRESS or ADDRESS/LENGTH", shown(it))),
                None => return Ok(()),
            },
            (Kind::Networks, _) => "a list of addresses".to_string(),
            (Kind::Trackers, Value::Array(urls)) => {
                return match urls.iter().find(|url| !is_tracker(url)) {
                    Some(url) => Err(format!("{} is not the URL of a tracker", shown(url))),
                    None => Ok(()),
                };
            }
            (Kind::Trackers, _) => "a list of URLs".to_string(),
            (Kind::Indexers, Value::Array(urls)) => {
                return match urls.iter().find(|url| !is_indexer(url)) {
                    // Not shown: a key may have been pasted with it.
                    Some(_) => Err("not the http URL of an indexer, without ? and #".to_string()),
                    None => Ok(()),
                };
            }
            (Kind::Indexers, _) => "a list of URLs".to_string(),
        };
        Err(format!("{} is not {expected}", shown(value)))
    }
}

fn mode(text: &str) -> Option<Mode> {
    match text {
        "off" => Some(Mode::Never),
        "auto" => Some(Mode::Auto),
        "on" => Some(Mode::Always),
        _ => None,
    }
}

fn level(text: &str) -> Option<Level> {
    match text {
        "error" => Some(Level::Error),
        "warn" | "warning" => Some(Level::Warn),
        "info" => Some(Level::Info),
        "debug" => Some(Level::Debug),
        _ => None,
    }
}

/// The setting that took the place of the one 0.2 had, and what that one means for it.
pub const ENCRYPTION: &str = "encryption";
pub const FORCE_ENCRYPTION: &str = "force_encryption";

pub fn encryption(forced: bool) -> Value {
    if forced { "on" } else { "auto" }.into()
}

/// Reads what a variable says of a flag that has no value.
pub fn switch(text: &str) -> Result<bool, String> {
    match text {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(format!("{text:?} is not true or false")),
    }
}

fn shown(value: &Value) -> String {
    let mut out = String::new();
    value.write(&mut out);
    out
}

fn is_plain(text: &str) -> bool {
    !text.is_empty() && !text.contains(char::is_control)
}

fn is_host(name: &Value) -> bool {
    matches!(name, Value::String(name) if !name.is_empty() && authority::split(name) == Ok((name, None)))
}

fn is_network(text: &Value) -> bool {
    matches!(text, Value::String(text) if Network::parse(text).is_some())
}

fn is_tracker(url: &Value) -> bool {
    matches!(url, Value::String(url) if parse_list(url) == [url.as_str()])
}

fn is_indexer(url: &Value) -> bool {
    let unwanted = |c: char| c == '?' || c == '#' || c.is_whitespace() || c.is_control();
    matches!(url, Value::String(url) if Url::parse(url).is_ok() && !url.contains(unwanted))
}

fn number(values: &Values, name: &str) -> Option<u64> {
    match values.get(name) {
        Some(Value::Number(number)) => number.parse().ok(),
        _ => None,
    }
}

/// What all settings come to.
pub struct Settings {
    pub listen: SocketAddr,
    pub tls: Option<Tls>,
    /// An account, or a file of them after a `@`.
    pub auth: Option<String>,
    /// Names to answer to without a password, besides those only a local network gives out.
    pub hosts: Vec<String>,
    /// Believed when they say for whom they ask.
    pub trusted_proxies: Vec<Network>,
    /// Whether the home network is told of the server.
    pub mdns: bool,
    /// What the server is called there.
    pub mdns_name: String,
    pub limits: Limits,
    /// In bytes.
    pub preload: u64,
    /// None: those built in.
    pub trackers: Option<Vec<String>>,
    /// A list of more of them, fetched from time to time.
    pub trackers_url: Option<String>,
    /// Where torrents are stored, from the root on.
    pub downloads: PathBuf,
    /// None: they cannot be stored in S3.
    pub s3: Option<Bucket>,
    s3_access_key: String,
    s3_secret_key: String,
    tmdb_key: String,
    /// Of TMDB or a mirror of it, without a slash at the end.
    pub tmdb_url: String,
    pub tmdb_image_url: String,
    /// Asked when the interface searches for torrents.
    pub torznab_urls: Vec<String>,
    torznab_key: String,
    pub log: Level,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Tls {
    pub listen: SocketAddr,
    pub certificate: PathBuf,
    pub key: PathBuf,
}

impl Settings {
    /// Reads values that are good each, all of them there, and sees whether they go together.
    pub fn new(values: &Values) -> Result<Settings, Invalid> {
        let text = |name| match values.get(name) {
            Some(Value::String(text)) => Some(text.as_str()),
            _ => None,
        };
        let list = |name| match values.get(name) {
            Some(Value::Array(items)) => {
                let texts = items.iter().filter_map(|item| match item {
                    Value::String(text) => Some(text.clone()),
                    _ => None,
                });
                Some(texts.collect::<Vec<_>>())
            }
            _ => None,
        };
        let is = |name| values.get(name) == Some(&Value::Bool(true));
        let mode = |name| text(name).and_then(mode).unwrap_or_default();
        let address = |name| text(name).and_then(|text| text.parse::<SocketAddr>().ok());
        let limit = |name| number(values, name).map(|kib| kib << 10);
        let count = |name| number(values, name).unwrap_or(0);

        let listen = address("listen").ok_or_else(|| Invalid::new("listen", "is missing"))?;
        let tls = match (address("listen_tls"), text("cert"), text("key")) {
            (None, None, None) => None,
            (Some(listen), Some(certificate), Some(key)) => Some(Tls {
                listen,
                certificate: certificate.into(),
                key: key.into(),
            }),
            _ => {
                let text = "listen_tls, cert and key go together";
                return Err(Invalid::new("listen_tls", text));
            }
        };
        if let Some(tls) = &tls
            && tls.listen.port() == listen.port()
            && listen.port() != 0
            && (tls.listen.ip() == listen.ip()
                || tls.listen.ip().is_unspecified()
                || listen.ip().is_unspecified())
        {
            let text = format!("listen_tls takes the port of listen, {listen}");
            return Err(Invalid::new("listen_tls", text));
        }
        let auth = text("auth").map(str::to_string);
        if is("no_auth") && auth.is_some() {
            let text = "auth and no_auth contradict each other";
            return Err(Invalid::new("no_auth", text));
        }
        let listens = [Some(listen), tls.as_ref().map(|tls| tls.listen)];
        let open = listens
            .into_iter()
            .flatten()
            .find(|address| !address.ip().is_loopback());
        if let Some(open) = open
            && !is("no_auth")
            && auth.is_none()
        {
            let text = format!(
                "at {open} anyone who can reach it may change torrents and settings: \
                 set a password with --auth or TSR_AUTH, or confirm with --no-auth or \
                 TSR_NO_AUTH=true"
            );
            return Err(Invalid::new("auth", text));
        }
        let downloads = path::absolute(text("downloads").unwrap_or_default());
        let downloads = downloads.map_err(|error| Invalid::new("downloads", error.to_string()))?;
        let owned = |name| text(name).unwrap_or_default().to_string();
        let s3 = text("s3_endpoint").zip(text("s3_bucket"));
        let s3 = s3.map(|(endpoint, name)| Bucket {
            endpoint: endpoint.to_string(),
            name: name.to_string(),
            // What servers other than those of Amazon take too.
            region: text("s3_region").unwrap_or("us-east-1").to_string(),
            prefix: owned("s3_prefix").trim_matches('/').to_string(),
        });
        let cache = count("cache") << 20;
        Ok(Settings {
            listen,
            tls,
            auth,
            hosts: list("hosts").unwrap_or_default(),
            trusted_proxies: list("trusted_proxies")
                .unwrap_or_default()
                .iter()
                .filter_map(|text| Network::parse(text))
                .collect(),
            mdns: is("mdns"),
            mdns_name: owned("mdns_name"),
            limits: Limits {
                cache: cache as usize,
                ahead: count("read_ahead") as u8,
                time: is("by_time").then(|| Time {
                    ahead: count("seconds_ahead") as u16,
                    behind: count("seconds_behind") as u16,
                }),
                connections: count("connections") as usize,
                idle: Duration::from_secs(count("disconnect_timeout")),
                download: limit("download_limit"),
                upload: limit("upload_limit"),
                dht: is("dht"),
                pex: is("pex"),
                utp: is("utp"),
                encryption: mode("encryption"),
                encryption_thread: is("encryption_thread"),
                ipv6: mode("ipv6"),
                port: count("peer_port") as u16,
                own_trackers: is("own_trackers"),
            },
            // More would push out what was fetched first.
            preload: (count("preload") << 20).min(cache),
            trackers: list("trackers"),
            trackers_url: text("trackers_url").map(str::to_string),
            downloads,
            s3,
            s3_access_key: owned("s3_access_key"),
            s3_secret_key: owned("s3_secret_key"),
            tmdb_key: owned("tmdb_key"),
            tmdb_url: owned("tmdb_url").trim_end_matches('/').to_string(),
            tmdb_image_url: owned("tmdb_image_url").trim_end_matches('/').to_string(),
            torznab_urls: list("torznab_urls").unwrap_or_default(),
            torznab_key: owned("torznab_key"),
            log: text("log").and_then(level).unwrap_or(Level::Info),
        })
    }

    /// The trackers asked about every torrent that is not private.
    pub fn trackers(&self, allow_loopback: bool) -> Vec<String> {
        match &self.trackers {
            Some(trackers) => trackers.clone(),
            // A test stand asks nobody outside.
            None if allow_loopback => Vec::new(),
            None => TRACKERS.map(str::to_string).into(),
        }
    }

    /// The keys for S3.
    pub fn keys(&self) -> Result<Keys, Invalid> {
        let secret = read_secret("s3_secret_key", &self.s3_secret_key)?;
        let access = self.s3_access_key.clone();
        Ok(Keys { access, secret })
    }

    /// The key posters are looked for with; empty if nobody has given one.
    pub fn tmdb_key(&self) -> Result<String, Invalid> {
        read_secret("tmdb_key", &self.tmdb_key)
    }

    /// The key the indexers are asked with; empty if they want none.
    pub fn torznab_key(&self) -> Result<String, Invalid> {
        read_secret("torznab_key", &self.torznab_key)
    }

    pub fn accounts(&self) -> Result<Accounts, Invalid> {
        let accounts = match self.auth.as_deref() {
            None => Ok(Accounts::default()),
            Some(account) => match account.strip_prefix('@') {
                None => Accounts::parse(account),
                Some(path) => file::read(path.as_ref())
                    .map_err(|error| error.to_string())
                    .and_then(|bytes| String::from_utf8(bytes).map_err(|error| error.to_string()))
                    .and_then(|text| Accounts::parse(&text))
                    .map_err(|error| format!("{path}: {error}")),
            },
        };
        accounts.map_err(|text| Invalid::new("auth", text))
    }
}

/// A secret as it is, or what the file after its `@` holds.
fn read_secret(name: &str, text: &str) -> Result<String, Invalid> {
    let Some(path) = text.strip_prefix('@') else {
        return Ok(text.to_string());
    };
    let invalid = |error: &dyn fmt::Display| Invalid::new(name, format!("{path}: {error}"));
    let bytes = file::read(path.as_ref()).map_err(|error| invalid(&error))?;
    let text = String::from_utf8(bytes).map_err(|error| invalid(&error))?;
    Ok(text.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, text: &str) -> Result<(), String> {
        let key = KEYS.iter().find(|key| key.name == name).unwrap();
        key.check(&text.into())
    }

    #[test]
    fn a_path_can_be_added_to_an_endpoint() {
        for name in ["tmdb_url", "tmdb_image_url", "s3_endpoint"] {
            assert_eq!(check(name, "https://a.example/b"), Ok(()));
            for wrong in ["https://a?b", "https://a#b", "https://a#\r\nX-Evil: 1"] {
                assert!(check(name, wrong).is_err(), "{name} {wrong:?}");
            }
        }
        // None is added to this one.
        assert_eq!(check("trackers_url", "https://a.example/b?c=1"), Ok(()));
        assert!(check("trackers_url", "a.example/b").is_err());
    }

    #[test]
    fn the_image_does_not_download_into_its_root() {
        let here = std::env::current_dir().unwrap().join("downloads");
        assert_eq!(downloads_of(Path::new("/tsr")), here);
        let there = Path::new("/opt/downloads");
        assert_eq!(downloads_of(Path::new("/opt/tsr")), there);
    }
}
