//! The settings as TorrServer has them, there and back.

use tsr_engine::Mode;
use tsr_wire::json::Value;

use crate::settings::{
    AHEAD, CONNECTIONS, DISCONNECT, ENCRYPTION, Invalid, MAX_CACHE, MAX_KIB, MIN_CACHE, PORT,
    Settings, encryption,
};
use crate::status::member;

/// What TorrServer's settings would be. Lampa takes a server without `CacheSize` for another
/// program; TorrServe reads them all.
pub fn settings(settings: &Settings) -> Value {
    let limits = &settings.limits;
    let cache = limits.cache as u64;
    let kib = |limit: Option<u64>| limit.unwrap_or(0) >> 10;
    let mut members = vec![
        member("CacheSize", cache),
        member("ReaderReadAHead", u64::from(limits.ahead)),
        member("PreloadCache", settings.preload * 100 / cache),
        member("RetrackersMode", 0),
        member("TorrentDisconnectTimeout", limits.idle.as_secs()),
        member("ConnectionsLimit", limits.connections as u64),
        member("DownloadRateLimit", kib(limits.download)),
        member("UploadRateLimit", kib(limits.upload)),
        member("PeersListenPort", u64::from(limits.port)),
        member("TorrentsSavePath", ""),
        member("FriendlyName", settings.mdns_name.as_str()),
    ];
    for (name, value) in [
        ("ResponsiveMode", true),
        ("DisableUPNP", true),
        ("DisableUpload", limits.upload == Some(0)),
        ("UseDisk", false),
        ("RemoveCacheOnDrop", false),
        ("ForceEncrypt", limits.encryption == Mode::Always),
        ("EnableDebug", false),
        ("EnableDLNA", false),
        ("EnableBonjour", settings.mdns),
        ("EnableRutorSearch", false),
        ("EnableTorznabSearch", false),
        ("EnableIPv6", limits.ipv6 != Mode::Never),
        ("DisableTCP", false),
        ("DisableUTP", !limits.utp),
        ("DisableDHT", !limits.dht),
        ("DisablePEX", !limits.pex),
        ("EnableLPD", false),
        ("LPDIPv6", false),
        ("ShowFSActiveTorr", false),
        ("TrackTimecode", true),
    ] {
        members.push((name.to_string(), Value::Bool(value)));
    }
    Value::Object(members)
}

/// The settings TorrServer has too, but for its lists of trackers.
pub const SETTINGS: [&str; 15] = [
    "cache",
    "read_ahead",
    "preload",
    "connections",
    "peer_port",
    "disconnect_timeout",
    "download_limit",
    "upload_limit",
    "dht",
    "pex",
    "utp",
    "encryption",
    "ipv6",
    "mdns",
    "mdns_name",
];

/// What to change for the settings of TorrServer to become `sets`, `now` being what they are.
/// Clients send all of them back: one that is the same was not touched. Like there, numbers out
/// of bounds become the nearest good ones, `most` MiB being that of the cache. The preload is a
/// share of the cache there: a `chosen` one stays the same share when only the cache changes.
pub fn changes(
    sets: &Value,
    now: &Value,
    chosen: bool,
    most: u64,
) -> Result<Vec<(String, Value)>, Invalid> {
    let given = |name: &str| sets.get(name).filter(|value| **value != Value::Null);
    let changed = |name: &str| given(name).is_some_and(|value| Some(value) != now.get(name));
    let either = |name: &str| given(name).or_else(|| now.get(name));
    let number = |name: &str| match either(name) {
        Some(Value::Number(number)) => {
            let number = number.parse::<u64>();
            number.map_err(|_| Invalid::new(name, "not a whole number"))
        }
        _ => Err(Invalid::new(name, "not a whole number")),
    };
    let switch = |name: &str| match either(name) {
        Some(Value::Bool(value)) => Ok(*value),
        _ => Err(Invalid::new(name, "not true or false")),
    };
    let limit = |kib: u64| match kib {
        0 => Value::Null,
        kib => kib.min(MAX_KIB).into(),
    };
    let mut changes = Vec::new();
    let mut change = |name: &str, value: Value| changes.push((name.to_string(), value));
    let mut cache = number("CacheSize")? >> 20;
    if changed("CacheSize") {
        cache = cache.clamp(MIN_CACHE, most.clamp(MIN_CACHE, MAX_CACHE));
        change("cache", cache.into());
    }
    if changed("PreloadCache") || changed("CacheSize") && chosen {
        let percent = number("PreloadCache")?.min(100);
        change("preload", (cache.saturating_mul(percent) / 100).into());
    }
    for (name, theirs, (min, max)) in [
        ("read_ahead", "ReaderReadAHead", AHEAD),
        ("connections", "ConnectionsLimit", CONNECTIONS),
        ("disconnect_timeout", "TorrentDisconnectTimeout", DISCONNECT),
    ] {
        if changed(theirs) {
            change(name, number(theirs)?.clamp(min, max).into());
        }
    }
    if changed("PeersListenPort") {
        let port = match number("PeersListenPort")? {
            0 => 0,
            port => port.clamp(PORT.0, PORT.1),
        };
        change("peer_port", port.into());
    }
    if changed("DownloadRateLimit") {
        change("download_limit", limit(number("DownloadRateLimit")?));
    }
    if changed("UploadRateLimit") || changed("DisableUpload") {
        let value = match switch("DisableUpload")? {
            true => 0.into(),
            false => limit(number("UploadRateLimit")?),
        };
        change("upload_limit", value);
    }
    for (name, theirs) in [
        ("dht", "DisableDHT"),
        ("pex", "DisablePEX"),
        ("utp", "DisableUTP"),
    ] {
        if changed(theirs) {
            change(name, Value::Bool(!switch(theirs)?));
        }
    }
    if changed("ForceEncrypt") {
        change(ENCRYPTION, encryption(switch("ForceEncrypt")?));
    }
    if changed("EnableIPv6") {
        let value = if switch("EnableIPv6")? { "auto" } else { "off" };
        change("ipv6", value.into());
    }
    if changed("EnableBonjour") {
        change("mdns", Value::Bool(switch("EnableBonjour")?));
    }
    if changed("FriendlyName") {
        let name = match given("FriendlyName") {
            Some(Value::String(name)) if name.trim().is_empty() => Value::Null,
            name => name.cloned().unwrap_or(Value::Null),
        };
        change("mdns_name", name);
    }
    Ok(changes)
}
