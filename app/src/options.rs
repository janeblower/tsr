//! The command line and the variables that stand for its flags.

use std::ffi::OsString;
use std::path::PathBuf;

use tsr_wire::json::Value;

use crate::config::Fixed;
use crate::settings::{ENCRYPTION, FORCE_ENCRYPTION, KEYS, encryption, switch};

pub const USAGE: &str = "\
Streams video from torrents over HTTP.

Usage: tsr [OPTIONS]

  --listen ADDRESS:PORT      serve HTTP here; 127.0.0.1:8090 by default
  --listen-tls ADDRESS:PORT  serve HTTPS here; needs --cert and --key
  --cert FILE                the certificate and the intermediate ones, in PEM
  --key FILE                 the key of the certificate, in PEM
  --auth USER:PASSWORD       ask for a password; @FILE reads accounts from a file, one per line,
                             and keeps them out of the list of processes
  --no-auth                  serve other machines without a password: anyone who can reach the
                             server may change torrents and settings
  --hosts NAME,NAME          names to answer to without a password, besides local ones
  --trusted-proxies ADDRESS,ADDRESS
                             reverse proxies, or networks of them as 10.0.0.0/8, to believe when
                             they say in X-Forwarded-For who asks; none by default
  --mdns true|false          tell the home network of the server over mDNS (Bonjour), unless only
                             this machine can reach it; true by default
  --mdns-name TEXT           what the server is called there; TSR and the name of this machine by
                             default
  --cache MIB                memory for video, for all torrents together; from 16, 64 by default
  --read-ahead PERCENT       the share of --cache for what comes next, from 5 to 100; the rest
                             keeps what was watched; 75 by default
  --by-time true|false       instead of filling --cache, keep the seconds of a film set by
                             --seconds-ahead and --seconds-behind; false by default
  --seconds-ahead SECONDS    seconds to keep ahead of the player, from 1 to 3600; 45 by default
  --seconds-behind SECONDS   seconds to keep behind it, up to 3600; 15 by default
  --preload MIB              how much to load before the start when a client asks to preload;
                             half of --cache by default, all of it at most
  --connections NUMBER       peers per torrent, from 5 to 200; 50 by default
  --peer-port PORT           take peers at this port, over TCP and uTP, for a router to let them in;
                             from 1024 to 65535; any port and only uTP with 0, the default
  --disconnect-timeout SECONDS
                             close a torrent after so long without viewers, from 5 to 3600;
                             30 by default
  --download-limit KIB       KiB per second to download, for all torrents together; no limit by
                             default
  --upload-limit KIB         the same for upload; 0 uploads nothing
  --dht true|false           look for peers in the DHT; true by default
  --pex true|false           ask peers for other peers; true by default
  --utp true|false           connect to peers over uTP too; true by default
  --encryption off|auto|on   auto encrypts if the peer can, on refuses peers that cannot; auto by
                             default
  --encryption-thread true|false
                             encrypt in a thread of its own: faster on a slow processor with
                             several cores, for a little more memory; false by default
  --ipv6 off|auto|on         IPv6 for peers, the DHT and trackers; auto uses it if this machine
                             has it; auto by default
  --trackers URL,URL         ask these trackers instead of the built-in ones about every torrent
                             that is not private; or a file with one URL per line
  --trackers-url URL         a list of trackers to ask too, one per line; fetched twice a day
  --own-trackers true|false  ask the trackers a torrent names; a private one always; true by default
  --downloads PATH           folder for downloaded torrents; downloads next to this program by
                             default
  --s3-endpoint URL          S3 server to download torrents to
  --s3-bucket NAME           bucket in it; S3 is off without both
  --s3-region NAME           us-east-1 by default
  --s3-prefix TEXT           start of the names of all objects
  --s3-access-key TEXT       access key
  --s3-secret-key TEXT       secret key; @FILE reads it from a file and keeps it out of the list of
                             processes
  --tmdb-key TEXT            API key of themoviedb.org, for the interface to find posters with;
                             @FILE reads it from a file
  --tmdb-url URL             TMDB or a mirror of it, which gets the key; https://api.themoviedb.org
                             by default
  --tmdb-image-url URL       where posters are taken from; https://image.tmdb.org by default
  --torznab-urls URL,URL     Torznab indexers, as of Jackett or Prowlarr, for the interface to
                             search for torrents at
  --torznab-key TEXT         the API key they are asked with, or @FILE
  --dir PATH                 folder for the list of torrents; ./torrents by default
  --config FILE              file with settings; config.json in --dir by default
  --log error|warn|info|debug
                             error logs only what does not work until you act, warn also other
                             problems, info also what the server does, debug almost everything, to
                             find the reason of a trouble; info by default
  --allow-loopback           let peers and trackers be on this machine, for tests
  --version                  print the version
  --help                     print this help

Every setting has a variable too: TSR_UPLOAD_LIMIT for --upload-limit, TSR_NO_AUTH=true for
--no-auth. A flag overrides the variable, the variable overrides the file. The value \"default\"
ignores the file: TSR_UPLOAD_LIMIT=default is no limit. For --mdns-name, --downloads and the S3 texts
it is an ordinary name.
";

#[derive(Debug, PartialEq)]
pub enum Command {
    Run(Options),
    Help,
    Version,
}

#[derive(Debug, PartialEq)]
pub struct Options {
    pub directory: PathBuf,
    pub config: Option<PathBuf>,
    pub allow_loopback: bool,
    pub fixed: Fixed,
}

pub fn parse(
    arguments: impl Iterator<Item = OsString>,
    variable: impl Fn(&str) -> Option<OsString>,
) -> Result<Command, String> {
    let mut fixed = Fixed::new();
    let (mut directory, mut config, mut allow_loopback) = (None, None, None);
    let mut arguments = arguments.map(|argument| {
        let shown = |argument: OsString| format!("argument {argument:?} is not UTF-8");
        argument.into_string().map_err(shown)
    });
    while let Some(argument) = arguments.next().transpose()? {
        let (name, mut inline) = match argument.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (argument.as_str(), None),
        };
        let mut value = || match inline.take() {
            Some(value) => Ok(value),
            None => arguments
                .next()
                .transpose()?
                .ok_or(format!("{name} needs a value")),
        };
        let flag = name.strip_prefix("--").unwrap_or_default();
        let key = KEYS.iter().find(|key| key.flag() == flag);
        match (name, key) {
            ("--dir", _) => directory = Some(PathBuf::from(value()?)),
            ("--config", _) => config = Some(PathBuf::from(value()?)),
            ("--allow-loopback", _) => allow_loopback = Some(true),
            ("--help" | "-h", _) => return Ok(Command::Help),
            ("--version" | "-V", _) => return Ok(Command::Version),
            ("--no-auth", Some(key)) => {
                fixed.insert(key.name, ("flag", Value::Bool(true)));
            }
            // As it was called in 0.2.
            ("--force-encryption", _) => {
                let forced = switch(&value()?).map_err(|error| format!("{name}: {error}"))?;
                fixed.insert(ENCRYPTION, ("flag", encryption(forced)));
            }
            (_, Some(key)) => {
                let value = key.read(&value()?);
                let value = value.map_err(|error| format!("{name}: {error}"))?;
                fixed.insert(key.name, ("flag", value));
            }
            (_, None) => return Err(format!("unknown argument {name:?}")),
        }
        if inline.is_some() {
            return Err(format!("{name} takes no value"));
        }
    }
    let variable = |name: &str| {
        let name = format!("TSR_{}", name.to_ascii_uppercase());
        let Some(value) = variable(&name) else {
            return Ok(None);
        };
        let Ok(value) = value.into_string() else {
            return Err(format!("{name} is not UTF-8"));
        };
        // Compose files leave variables empty that nobody has set.
        let value = bare(&value);
        Ok((!value.is_empty()).then(|| (name, value.to_string())))
    };
    for key in &KEYS {
        if !fixed.contains_key(key.name)
            && let Some((name, value)) = variable(key.name)?
        {
            let value = key.read(&value);
            let value = value.map_err(|error| format!("{name}: {error}"))?;
            fixed.insert(key.name, ("env", value));
        }
    }
    if !fixed.contains_key(ENCRYPTION)
        && let Some((name, value)) = variable(FORCE_ENCRYPTION)?
    {
        let forced = switch(&value).map_err(|error| format!("{name}: {error}"))?;
        fixed.insert(ENCRYPTION, ("env", encryption(forced)));
    }
    let path = |given: Option<PathBuf>, name| match given {
        Some(path) => Ok(Some(path)),
        None => variable(name).map(|value| value.map(|(_, value)| PathBuf::from(value))),
    };
    let allow_loopback = match (allow_loopback, variable("allow_loopback")?) {
        (Some(allow), _) => allow,
        (None, Some((name, value))) => {
            switch(&value).map_err(|error| format!("{name}: {error}"))?
        }
        (None, None) => false,
    };
    Ok(Command::Run(Options {
        directory: path(directory, "dir")?.unwrap_or_else(|| PathBuf::from("torrents")),
        config: path(config, "config")?,
        allow_loopback,
        fixed,
    }))
}

/// Without the space around it and without the quotes that `docker run --env-file` and the lists in
/// Compose files leave on.
fn bare(text: &str) -> &str {
    let text = text.trim();
    let within = |quote| text.strip_prefix(quote)?.strip_suffix(quote);
    within('"').or_else(|| within('\'')).unwrap_or(text)
}

/// Those of the variables that look like settings and are none, for they may be misspelt.
pub fn unknown(variables: impl Iterator<Item = OsString>) -> impl Iterator<Item = String> {
    let others = ["dir", "config", "allow_loopback", FORCE_ENCRYPTION];
    variables
        .filter_map(|name| name.into_string().ok())
        .filter(move |name| {
            // Only Windows finds a variable whatever its case.
            let found = cfg!(windows) || !name.contains(|c: char| c.is_ascii_lowercase());
            let setting = name.strip_prefix("TSR_").map(str::to_ascii_lowercase);
            setting.is_some_and(|setting| {
                let known = others.contains(&setting.as_str())
                    || KEYS.iter().any(|key| key.name == setting);
                // Kubernetes has these for services called `tsr` or `tsr-...`.
                !name.contains("_SERVICE_") && !name.contains("_PORT") && !(found && known)
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::settings::Tls;
    use tsr_engine::{Mode, Time};

    const NOTHING: &[(&str, &str)] = &[];

    fn read(line: &str, variables: &[(&str, &str)]) -> Result<Command, String> {
        let arguments = line.split_whitespace().map(OsString::from);
        let variable = |name: &str| {
            let mut variables = variables.iter();
            variables.find_map(|(known, value)| (*known == name).then(|| value.into()))
        };
        parse(arguments, variable)
    }

    fn try_open(line: &str, variables: &[(&str, &str)]) -> Result<Config, String> {
        match read(line, variables)? {
            Command::Run(options) => Config::open(options),
            other => panic!("{line}: {other:?}"),
        }
    }

    fn open(line: &str, variables: &[(&str, &str)]) -> Config {
        try_open(line, variables).unwrap_or_else(|error| panic!("{line}: {error}"))
    }

    #[test]
    fn options_have_defaults_and_two_spellings() {
        let config = open("", NOTHING);
        let settings = config.settings();
        assert_eq!(settings.listen.to_string(), "127.0.0.1:8090");
        assert_eq!(
            (settings.limits.cache, settings.preload),
            (64 << 20, 32 << 20)
        );
        assert_eq!(settings.limits, tsr_engine::Limits::default());
        assert!(settings.trackers.is_none() && !config.allow_loopback);
        for line in [
            "--listen 0.0.0.0:80 --no-auth --cache 128 --allow-loopback --upload-limit 300 \
             --listen-tls [::]:443 --cert c --key k --dht false",
            "--upload-limit=300 --no-auth --cache=128 --listen=0.0.0.0:80 --allow-loopback \
             --key=k --cert=c --listen-tls=[::]:443 --dht=false",
        ] {
            let config = open(line, NOTHING);
            let settings = config.settings();
            assert_eq!(settings.listen.to_string(), "0.0.0.0:80");
            let tls = Tls {
                listen: "[::]:443".parse().unwrap(),
                certificate: "c".into(),
                key: "k".into(),
            };
            assert_eq!(settings.tls, Some(tls));
            assert_eq!(settings.limits.cache, 128 << 20);
            assert_eq!(settings.limits.upload, Some(300 << 10));
            assert!(config.allow_loopback && !settings.limits.dht && settings.limits.pex);
        }
        let limits = open("--encryption off --ipv6=on", NOTHING)
            .settings()
            .limits;
        assert_eq!(
            (limits.encryption, limits.ipv6),
            (Mode::Never, Mode::Always)
        );
        let time = |line| open(line, NOTHING).settings().limits.time;
        let (ahead, behind) = (60, 15);
        assert_eq!(time("--seconds-ahead 60"), None);
        assert_eq!(
            time("--by-time true --seconds-ahead 60"),
            Some(Time { ahead, behind })
        );
        let config = open("--listen 0.0.0.0:80 --auth a:b=c", NOTHING);
        assert_eq!(config.settings().auth.as_deref(), Some("a:b=c"));
        assert_eq!(read("--cache 64 --help", NOTHING), Ok(Command::Help));
        assert_eq!(read("--version", NOTHING), Ok(Command::Version));
    }

    #[test]
    fn variables_stand_for_flags() {
        let variables = [
            ("TSR_LISTEN", "0.0.0.0:80"),
            ("TSR_NO_AUTH", "1"),
            ("TSR_CACHE", "32"),
            ("TSR_HOSTS", "tv.example, b.example"),
            ("TSR_AUTH", ""),
            ("TSR_PORT", "tcp://10.0.0.1:80"),
        ];
        let settings = open("--cache 128", &variables).settings();
        assert_eq!(settings.listen.to_string(), "0.0.0.0:80");
        assert_eq!(settings.hosts, ["tv.example", "b.example"]);
        assert_eq!(settings.limits.cache, 128 << 20);
        for (line, variables, encryption) in [
            ("--force-encryption true", NOTHING, Mode::Always),
            ("", &[("TSR_FORCE_ENCRYPTION", "false")], Mode::Auto),
            (
                "--encryption off",
                &[("TSR_FORCE_ENCRYPTION", "true")],
                Mode::Never,
            ),
        ] {
            assert_eq!(
                open(line, variables).settings().limits.encryption,
                encryption
            );
        }
        // 0.11 took a `#`.
        let variables = [("TSR_TMDB_IMAGE_URL", "https://a/b#c")];
        let settings = open("--tmdb-url https://a#b", &variables).settings();
        assert_eq!(settings.tmdb_url, "https://a");
        assert_eq!(settings.tmdb_image_url, "https://a/b");
        let error = try_open("", &[("TSR_DHT", "maybe")]).err().unwrap();
        assert!(error.contains("TSR_DHT"), "{error}");
        let variables = [
            ("TSR_AUTH", "\"a:b\""),
            ("TSR_CACHE", " 32\r\n"),
            ("TSR_S3_PREFIX", "'films'"),
            ("TSR_DHT", "''"),
        ];
        let Ok(Command::Run(options)) = read("", &variables) else {
            panic!("the variables are refused");
        };
        let given = options.fixed.values().map(|(_, value)| value.clone());
        assert_eq!(
            given.collect::<Vec<_>>(),
            ["a:b".into(), 32.into(), "films".into()]
        );
    }

    #[test]
    fn trackers_are_named_or_in_a_file() {
        let directory = crate::stand::Directory::new();
        let file = directory.0.join("trackers");
        std::fs::write(&file, "# mine\nudp://a.example:1/x\nwss://b.example\n").unwrap();
        let trackers = |text: &str| {
            let config = try_open("", &[("TSR_TRACKERS", text)])?;
            Ok::<_, String>(config.settings().trackers.clone().unwrap())
        };
        let (a, b) = ("udp://a.example:1/x", "http://b.example/y?k=1");
        assert_eq!(trackers(file.to_str().unwrap()).unwrap(), [a]);
        for text in [
            format!("{a},{b}"),
            format!("{a}, {b},"),
            format!("\n  {a}\r\n  {b}\n"),
        ] {
            assert_eq!(trackers(&text).unwrap(), [a, b], "{text:?}");
        }
        for wrong in ["b.example/y", "wss://b.example", "udp:/b.example:1"] {
            let error = trackers(&format!("{a}, {wrong}")).unwrap_err();
            let named = format!("TSR_TRACKERS: \"{wrong}\" is not");
            assert!(error.starts_with(&named), "{error}");
        }
        assert!(trackers("/no/such/file").is_err());
    }

    #[test]
    fn the_file_can_be_undone() {
        let directory = crate::stand::Directory::new();
        let file = r#"{"auth": "a:b", "download_limit": 5, "trackers": [], "hosts": ["a"],
            "trusted_proxies": ["10.0.0.1"],
            "s3_endpoint": "https://a", "s3_bucket": "default", "cache": 20}"#;
        std::fs::write(directory.0.join("config.json"), file).unwrap();
        let variables = [
            ("TSR_DIR", directory.0.to_str().unwrap()),
            ("TSR_AUTH", "default"),
            ("TSR_NO_AUTH", "true"),
            ("TSR_DOWNLOAD_LIMIT", "default"),
            ("TSR_TRACKERS", "default"),
            ("TSR_HOSTS", "default"),
            ("TSR_TRUSTED_PROXIES", "default"),
            ("TSR_CACHE", "default"),
            ("TSR_DOWNLOADS", "default"),
            ("TSR_S3_REGION", "default"),
        ];
        let settings = open("", &variables).settings();
        assert_eq!((&settings.auth, settings.limits.download), (&None, None));
        assert!(settings.trackers.is_none() && settings.hosts.is_empty());
        assert!(settings.trusted_proxies.is_empty());
        assert_eq!(
            (settings.limits.cache, settings.preload),
            (64 << 20, 32 << 20)
        );
        assert!(settings.downloads.ends_with("default"));
        let bucket = settings.s3.as_ref().unwrap();
        assert_eq!((&*bucket.name, &*bucket.region), ("default", "default"));
        let variables = [variables[0], ("TSR_S3_ENDPOINT", "default")];
        assert!(open("", &variables).settings().s3.is_none());
    }

    #[test]
    fn every_setting_is_told_of() {
        let settings = include_str!("../../docs/settings.md");
        let compose = include_str!("../../deploy/compose.yaml");
        // These need "ports" and "volumes" to go with them.
        let apart = ["listen", "listen_tls", "downloads", "cert", "key"];
        for key in &KEYS {
            let variable = format!("TSR_{}", key.name.to_ascii_uppercase());
            assert!(
                USAGE.contains(&format!("\n  --{} ", key.flag())),
                "{variable}"
            );
            assert!(settings.contains(&format!("`{variable}`")), "{variable}");
            let in_compose = compose.contains(&format!("\n      {variable}:"));
            assert_eq!(in_compose, !apart.contains(&key.name), "{variable}");
        }
    }

    #[test]
    fn misspelt_variables_are_noticed() {
        let names = [
            "TSR_CAHCE",
            "TSR_CACHE",
            "TSR_DIR",
            "TSR_FORCE_ENCRYPTION",
            "TSR_PORT_8090_TCP",
            "TSR_SERVICE_HOST",
            "TSR_MEDIA_PORT",
            "TSR_MEDIA_PORT_8090_TCP_ADDR",
            "TSR_MEDIA_SERVICE_PORT_HTTP",
            "HOME",
        ];
        let unknown: Vec<_> = unknown(names.into_iter().map(OsString::from)).collect();
        assert_eq!(unknown, ["TSR_CAHCE"]);
        let unknown = super::unknown([OsString::from("TSR_Cache")].into_iter());
        assert_eq!(unknown.count(), usize::from(!cfg!(windows)));
    }

    #[test]
    fn mistakes_are_named() {
        for (line, error) in [
            ("--listen 0.0.0.0:80", "--no-auth"),
            ("--listen [::]:80", "--no-auth"),
            ("--listen-tls 0.0.0.0:80 --cert a --key b", "--no-auth"),
            ("--listen-tls 127.0.0.1:80 --cert a", "go together"),
            ("--key b", "go together"),
            ("--auth a:b --no-auth", "contradict"),
            ("--auth secret", "--auth: an account is not"),
            ("--listen localhost", "--listen"),
            ("--listen", "--listen needs a value"),
            ("--listen_tls [::1]:1", "--listen_tls"),
            ("--cache 15", "--cache"),
            ("--cache -1", "--cache"),
            ("--cache 99999999999999999", "--cache"),
            ("--connections 201", "--connections"),
            (
                "--peer-port 1023",
                "--peer-port: 1023 is not a port from 1024",
            ),
            ("--peer-port 65536", "--peer-port"),
            ("--hosts http://a", "--hosts"),
            ("--trusted-proxies ::1,nginx", "\"nginx\" is not ADDRESS"),
            ("--upload-limit -1", "--upload-limit"),
            ("--ipv6 true", "--ipv6"),
            ("--upload-limit 99999999999999999", "--upload-limit"),
            ("--no-auth=1", "--no-auth takes no value"),
            ("film.torrent", "film.torrent"),
        ] {
            let actual = try_open(line, NOTHING).err().unwrap();
            assert!(actual.contains(error), "{line}: {actual}");
        }
    }
}
