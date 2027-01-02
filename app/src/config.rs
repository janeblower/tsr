//! The settings, by where each comes from: a flag, a variable, the file or nowhere. They can be
//! changed while the server runs: in the file, or until the next start where that has no say.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use tokio::sync::{Mutex, MutexGuard};
use tokio::task::spawn_blocking;
use tsr_wire::json::{self, Value};

use crate::file;
use crate::memory;
use crate::options::Options;
use crate::settings::{
    ENCRYPTION, FORCE_ENCRYPTION, HIDDEN, Invalid, KEYS, Settings, Values, encryption,
};

/// Keys, and the settings with the addresses they are sent to.
const SENT: [(&str, &str); 2] = [("tmdb_key", "tmdb_url"), ("torznab_key", "torznab_urls")];

/// The settings given at the start, each with where: `flag` or `env`.
pub type Fixed = BTreeMap<&'static str, (&'static str, Value)>;

pub struct Config {
    path: PathBuf,
    pub allow_loopback: bool,
    fixed: Fixed,
    state: RefCell<State>,
    /// The file is changed by one at a time.
    writing: Mutex<()>,
}

struct State {
    /// Changed, but with no place to be kept. `Null` is as if nobody had set it.
    session: Values,
    file: Values,
    /// All of them, with the defaults.
    values: Values,
    settings: Rc<Settings>,
    /// Whether the file can be written, or why not.
    writable: Result<(), &'static str>,
}

/// Changes that are good and not made yet.
pub struct Draft {
    state: State,
    /// The bytes of the file, and those to come in their place.
    write: Option<(Vec<u8>, Vec<u8>)>,
}

impl Draft {
    pub fn settings(&self) -> &Settings {
        &self.state.settings
    }
}

/// Why settings were not changed: the status to answer with, and what is to blame.
pub struct Failure(pub u16, pub Invalid);

impl From<Invalid> for Failure {
    fn from(invalid: Invalid) -> Failure {
        Failure(400, invalid)
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Failure {
        let text = format!("cannot save the settings: {error}");
        Failure(500, Invalid::new("", text))
    }
}

impl Config {
    pub fn open(options: Options) -> Result<Config, String> {
        let default = || options.directory.join("config.json");
        let path = options.config.clone().unwrap_or_else(default);
        let shown = |error: &dyn std::fmt::Display| format!("{}: {error}", path.display());
        let bytes = read(&path).map_err(|error| shown(&error))?;
        if options.config.is_some() && !path.exists() {
            tsr_engine::warning!("{} is not there: no settings are read", path.display());
        }
        let file = parse(&bytes).map_err(|error| shown(&error))?;
        let values = Sources::saved(&options.fixed, &file).merge();
        let settings = Settings::new(&values).map_err(|error| error.text)?;
        Ok(Config {
            allow_loopback: options.allow_loopback,
            fixed: options.fixed,
            state: RefCell::new(State {
                session: Values::new(),
                file,
                values,
                settings: Rc::new(settings),
                writable: writable(&path),
            }),
            path,
            writing: Mutex::new(()),
        })
    }

    pub fn settings(&self) -> Rc<Settings> {
        Rc::clone(&self.state.borrow().settings)
    }

    fn sources<'a>(&'a self, state: &'a State) -> Sources<'a> {
        Sources {
            session: Some(&state.session),
            ..Sources::saved(&self.fixed, &state.file)
        }
    }

    /// Where a setting comes from now.
    pub fn origin(&self, name: &str) -> &'static str {
        let state = self.state.borrow();
        self.sources(&state).origin(name)
    }

    /// Whether a flag or a variable sets it.
    pub fn is_fixed(&self, name: &str) -> bool {
        self.fixed.contains_key(name)
    }

    /// What `/api/settings` tells.
    pub fn document(&self) -> Value {
        let state = self.state.borrow();
        let member = |name: &str, value: Value| (name.to_string(), value);
        let now = self.sources(&state);
        let next = Sources::saved(&self.fixed, &state.file);
        let after = next.merge();
        let settings = KEYS.iter().map(|key| {
            let secret = key.is_secret();
            let value = match &state.values[key.name] {
                Value::String(text) if secret && !text.starts_with('@') => HIDDEN.into(),
                value => value.clone(),
            };
            let source = now.origin(key.name);
            let mut about = vec![
                member("value", value),
                member("default", key.default(&state.values)),
                member("source", source.into()),
            ];
            if source == "session" {
                let mut config = vec![member("source", next.origin(key.name).into())];
                // Not even hidden: whoever has no password now would learn that there is one.
                if !secret {
                    config.push(member("value", after[key.name].clone()));
                }
                about.push(member("config", Value::Object(config)));
            }
            member(key.name, Value::Object(about))
        });
        let mut members = vec![
            member("version", env!("CARGO_PKG_VERSION").into()),
            member("file", self.path.to_string_lossy().as_ref().into()),
            member("writable", Value::Bool(state.writable.is_ok())),
        ];
        if let Err(reason) = state.writable {
            members.push(member("reason", reason.into()));
        }
        if let Some(memory) = memory::total() {
            members.push(member("memory", (memory >> 20).into()));
        }
        members.push(member("settings", Value::Object(settings.collect())));
        Value::Object(members)
    }

    /// Tries the file again: on the first start its directory is made only after `open`.
    pub fn look_again(&self) {
        self.state.borrow_mut().writable = writable(&self.path);
    }

    /// What the settings become once those of `reset` are again what the next start would make them
    /// and `changes` are made, a `null` being as if nobody had set it.
    pub fn draft(&self, changes: &[(String, Value)], reset: &[String]) -> Result<Draft, Failure> {
        let changes = changes.iter().map(|(name, value)| known(name, value));
        let changes = changes.collect::<Result<Vec<_>, _>>()?;
        let now = self.state.borrow();
        let writable = writable(&self.path);
        let mut before = now.session.clone();
        for name in reset {
            before.remove(known(name, &Value::Null)?.0);
        }
        // `no_auth` left in the file by a password taken off for now would open the server later, and
        // with `auth` next to a `no_auth` given at the start there would be no next start.
        let is_open = matches!(self.fixed.get("no_auth"), Some((_, Value::Bool(true))));
        let is_kept = |name: &str| {
            let clashes = name == "no_auth" && self.is_fixed("auth") || name == "auth" && is_open;
            writable.is_ok() && !self.is_fixed(name) && !clashes
        };
        // What is not in the file, though it could be, is for now as well.
        let with = |file: Values, is_written: bool| {
            let mut session = before.clone();
            for (name, value) in &changes {
                let is_set = self.is_fixed(name) || file.contains_key(name);
                if is_written && is_kept(name) || *value == Value::Null && !is_set {
                    session.remove(name);
                } else {
                    session.insert(name, value.clone());
                }
            }
            let mut sources = Sources::saved(&self.fixed, &file);
            sources.session = Some(&session);
            let values = sources.merge();
            let settings = Rc::new(Settings::new(&values)?);
            Ok::<_, Invalid>(State {
                session,
                file,
                values,
                settings,
                writable,
            })
        };
        if changes.iter().any(|(name, _)| is_kept(name)) {
            // Somebody may have edited the file meanwhile: that is not to be lost.
            let old = read(&self.path)?;
            let mut new = parse(&old)
                .map_err(|error| Invalid::new("", format!("{}: {error}", self.path.display())))?;
            let known = self.in_force(&now.session, &new);
            for (name, value) in changes.iter().filter(|(name, _)| is_kept(name)) {
                match value {
                    Value::Null => new.remove(name),
                    value => new.insert(name, value.clone()),
                };
            }
            // Checked as if every change were kept where it belongs. Otherwise a password would pass
            // next to `no_auth` in the file, and the next start would open the server again.
            let state = with(new, true)?;
            self.sources(&state).guard(&known, &changes)?;
            // The changes may be good only together with temporary ones. A file the server would not
            // start with is not written, and all of them become temporary.
            let next = Sources::saved(&self.fixed, &state.file);
            if Settings::new(&next.merge()).is_ok() && next.guard(&known[1..], &changes).is_ok() {
                let write = Some((old, encode(&state.file)));
                return Ok(Draft { state, write });
            }
        }
        let state = with(now.file.clone(), false)?;
        let known = self.in_force(&now.session, &now.file);
        self.sources(&state).guard(&known, &changes)?;
        Ok(Draft { state, write: None })
    }

    /// All settings as they are, and as the next start would make them.
    fn in_force(&self, session: &Values, file: &Values) -> [Values; 2] {
        let next = Sources::saved(&self.fixed, file);
        let now = Sources {
            session: Some(session),
            ..Sources::saved(&self.fixed, file)
        };
        [now.merge(), next.merge()]
    }

    /// Whether a draft makes this setting another one.
    pub fn is_changed(&self, draft: &Draft, name: &str) -> bool {
        self.state.borrow().values[name] != draft.state.values[name]
    }

    /// Writes the file, if a draft has something for it, and only then changes the settings. Gives
    /// those that are others now.
    pub async fn adopt(&self, draft: Draft) -> Result<Vec<&'static str>, Failure> {
        // Those of a file edited by hand are among them.
        let changed = KEYS.iter().map(|key| key.name);
        let changed = changed.filter(|name| self.is_changed(&draft, name));
        let changed = changed.collect();
        if let Some((old, new)) = draft.write {
            let path = self.path.clone();
            let written = spawn_blocking(move || write(&path, &old, &new)).await;
            written.map_err(io::Error::from).flatten()?;
        }
        self.state.replace(draft.state);
        Ok(changed)
    }

    /// Waits for settings being changed, and lets no more be until what it gives is dropped.
    pub async fn settle(&self) -> MutexGuard<'_, ()> {
        self.writing.lock().await
    }
}

/// Where settings come from, the most important first.
struct Sources<'a> {
    session: Option<&'a Values>,
    fixed: &'a Fixed,
    file: &'a Values,
}

impl<'a> Sources<'a> {
    /// Those that are there at a start.
    fn saved(fixed: &'a Fixed, file: &'a Values) -> Sources<'a> {
        let session = None;
        Sources {
            session,
            fixed,
            file,
        }
    }

    /// The rank of the source that sets this, its name and the value.
    fn find(&self, name: &str) -> (u8, &'static str, Option<&Value>) {
        if let Some(value) = self.session.and_then(|session| session.get(name)) {
            return (0, "session", Some(value));
        }
        match self.fixed.get(name) {
            Some((source, value)) => (if *source == "flag" { 1 } else { 2 }, source, Some(value)),
            None => match self.file.get(name) {
                Some(value) => (3, "file", Some(value)),
                None => (4, "default", None),
            },
        }
    }

    /// Whether a password overrides `no_auth` of a less important source. The other way round is an
    /// error, so that the server does not open up unnoticed.
    fn has_password(&self) -> bool {
        let (rank, _, account) = self.find("auth");
        rank < self.find("no_auth").0 && account.is_some_and(|account| *account != Value::Null)
    }

    /// The source that decides.
    fn origin(&self, name: &str) -> &'static str {
        match name {
            "no_auth" if self.find(name).2.is_some() && self.has_password() => self.find("auth").1,
            name => self.find(name).1,
        }
    }

    /// Whoever may change settings could have a key sent to a server of their own, and so learn it.
    /// It goes only where it went before, where the start says, or where it was typed for. One in a
    /// file of the server is not typed: its name is no secret.
    fn guard(&self, known: &[Values], changes: &[(&str, Value)]) -> Result<(), Invalid> {
        let values = self.merge();
        for (key, address) in SENT {
            let (secret, to) = (&values[key], &values[address]);
            let is_typed = matches!(secret, Value::String(text) if !text.starts_with('@'))
                && changes
                    .iter()
                    .any(|(name, it)| *name == key && it == secret);
            let is_given = match self.find(address) {
                (_, "session" | "file", value) => value == Some(&Value::Null),
                _ => true,
            };
            // Of several addresses some may go without the key being typed.
            let is_within = |old: &Value| match (to, old) {
                (Value::Array(to), Value::Array(old)) => to.iter().all(|url| old.contains(url)),
                _ => to == old,
            };
            let is_known = known
                .iter()
                .any(|old| old[key] == *secret && is_within(&old[address]));
            if *secret != Value::Null && !is_typed && !is_given && !is_known {
                let text = format!("{key} has to be typed again, as it would be sent there");
                return Err(Invalid::new(address, text));
            }
        }
        Ok(())
    }

    fn merge(&self) -> Values {
        let mut values = Values::new();
        for key in &KEYS {
            let value = match self.find(key.name).2 {
                Some(value) if *value != Value::Null => value.clone(),
                _ => key.default(&values),
            };
            values.insert(key.name, value);
        }
        if self.has_password() {
            values.insert("no_auth", Value::Bool(false));
        }
        values
    }
}

/// A setting by the name it has now, and a value that is good for it. `Null` is good for all.
fn known(name: &str, value: &Value) -> Result<(&'static str, Value), Invalid> {
    match (name, value) {
        (FORCE_ENCRYPTION, Value::Bool(forced)) => return Ok((ENCRYPTION, encryption(*forced))),
        (FORCE_ENCRYPTION, Value::Null) => return Ok((ENCRYPTION, Value::Null)),
        _ => {}
    }
    let key = KEYS.iter().find(|key| key.name == name);
    let key = key.ok_or_else(|| Invalid::new(name, "there is no such setting"))?;
    if *value != Value::Null {
        key.check(value).map_err(|text| Invalid::new(name, text))?;
    }
    Ok((key.name, value.clone()))
}

/// The bytes of the file, none if there is no file.
fn read(path: &Path) -> io::Result<Vec<u8>> {
    match fs::read(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        read => read,
    }
}

fn parse(bytes: &[u8]) -> Result<Values, Invalid> {
    // Editors on Windows start a file with a byte order mark.
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut values = Values::new();
    // Docker mounts only files that are there, so some are made with nothing in them.
    if bytes.trim_ascii().is_empty() {
        return Ok(values);
    }
    match json::parse(bytes) {
        Ok(Value::Object(members)) => {
            let renamed = members.iter().any(|(name, _)| name == ENCRYPTION);
            for (name, value) in &members {
                if !renamed || name != FORCE_ENCRYPTION {
                    let key = KEYS.iter().find(|key| key.name == name);
                    let value = key.map_or_else(|| value.clone(), |key| key.saved(value));
                    let (name, value) = known(name, &value)?;
                    if value != Value::Null {
                        values.insert(name, value);
                    }
                }
            }
            Ok(values)
        }
        Ok(_) => Err(Invalid::new("", "not a JSON object")),
        Err(error) => Err(Invalid::new("", error)),
    }
}

/// One setting on a line, for people.
fn encode(values: &Values) -> Vec<u8> {
    let mut out = "{".to_string();
    for (at, (name, value)) in values.iter().enumerate() {
        out.push_str(if at > 0 { ",\n  \"" } else { "\n  \"" });
        out.push_str(name);
        out.push_str("\": ");
        value.write(&mut out);
    }
    out.push_str("\n}\n");
    out.into_bytes()
}

/// Tries it: the bits of a file do not tell of a read-only mount.
fn writable(path: &Path) -> Result<(), &'static str> {
    try_to_write(path).map_err(|error| match error.kind() {
        ErrorKind::ReadOnlyFilesystem => "read_only",
        _ => "denied",
    })
}

pub fn try_to_write(path: &Path) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true);
    match options.open(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        opened => return opened.map(drop),
    }
    let mut probe = path.as_os_str().to_owned();
    probe.push(".probe");
    options.create(true).open(&probe)?;
    fs::remove_file(&probe)
}

/// Puts `new` in place of `old`.
fn write(path: &Path, old: &[u8], new: &[u8]) -> io::Result<()> {
    // A link is to stay one.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    match file::replace(&path, new) {
        // A file mounted by itself cannot be renamed over, nor may there be room next to it.
        Err(error)
            if path.exists()
                && matches!(
                    error.kind(),
                    ErrorKind::ResourceBusy
                        | ErrorKind::CrossesDevices
                        | ErrorKind::PermissionDenied
                        | ErrorKind::ReadOnlyFilesystem
                ) =>
        {
            let written = write_in_place(&path, new);
            if written.is_err() {
                let _ = write_in_place(&path, old);
            }
            written
        }
        replaced => replaced,
    }
}

/// The old bytes are only cut off once the new ones are all there, so the place of the old ones
/// is there to put them back. Until then spaces cover what is left of them: the server may be
/// killed in between, and is to read the file at its next start.
fn write_in_place(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).open(path)?;
    let mut covering = bytes.to_vec();
    covering.resize(bytes.len().max(file.metadata()?.len() as usize), b' ');
    file.write_all(&covering)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_of_an_older_version_is_read() {
        for (old, new) in [("true", "on"), ("false", "auto")] {
            let file = format!("{{\"force_encryption\": {old}}}");
            assert_eq!(
                parse(file.as_bytes()),
                Ok([(ENCRYPTION, new.into())].into())
            );
        }
        assert_eq!(parse(b"{\"force_encryption\": null}"), Ok(Values::new()));
        let both = b"{\"encryption\": \"off\", \"force_encryption\": true}";
        assert_eq!(parse(both), Ok([(ENCRYPTION, "off".into())].into()));
    }

    #[test]
    fn a_hash_that_0_11_took_does_not_stop_the_start() {
        crate::stand::run(async {
            let directory = crate::stand::Directory::new();
            let file = directory.0.join("config.json");
            let old = r#"{"s3_bucket": "films", "s3_endpoint": "http://nas:9000/#x", "tmdb_key": "real",
                "tmdb_image_url": "https://a/#\r\nX-Evil: 1", "tmdb_url": "https://mirror/b#@evil"}"#;
            fs::write(&file, old).unwrap();
            let config = open(&file, &[]);
            let settings = config.settings();
            assert_eq!(settings.tmdb_url, "https://mirror/b");
            assert_eq!(settings.tmdb_image_url, "https://a");
            let endpoint = settings.s3.as_ref().map(|s3| s3.endpoint.as_str());
            assert_eq!(endpoint, Some("http://nas:9000/"));
            // Others can be changed, the key still goes nowhere else, and a new `#` is refused.
            change(&config, r#"{"cache":64}"#, &[]).await.unwrap();
            assert_eq!(about(&config, "tmdb_url"), "https://mirror/b file");
            for wrong in [
                r#"{"tmdb_url":"https://evil/b"}"#,
                r#"{"tmdb_url":"https://mirror/b#"}"#,
            ] {
                change(&config, wrong, &[]).await.unwrap_err();
            }
            assert_eq!(open(&file, &[]).settings().tmdb_url, "https://mirror/b");
        });
    }

    fn try_open(
        file: &Path,
        fixed: &[(&'static str, &'static str, Value)],
    ) -> Result<Config, String> {
        let given = fixed.iter().cloned();
        Config::open(Options {
            directory: "none".into(),
            config: Some(file.to_path_buf()),
            allow_loopback: false,
            fixed: given
                .map(|(name, source, value)| (name, (source, value)))
                .collect(),
        })
    }

    fn open(file: &Path, fixed: &[(&'static str, &'static str, Value)]) -> Config {
        try_open(file, fixed).unwrap()
    }

    async fn change(config: &Config, changes: &str, reset: &[&str]) -> Result<(), String> {
        let Ok(Value::Object(changes)) = json::parse(changes.as_bytes()) else {
            panic!("{changes}");
        };
        let reset: Vec<_> = reset.iter().map(ToString::to_string).collect();
        let shown = |Failure(_, invalid)| invalid.to_string();
        let draft = config.draft(&changes, &reset).map_err(shown)?;
        config.adopt(draft).await.map(drop).map_err(shown)
    }

    /// The value, the source, and after a `/` the source from the next start on.
    fn about(config: &Config, name: &str) -> String {
        let document = config.document();
        let about = document.get("settings").unwrap().get(name).unwrap();
        let text = |value: &Value| match value {
            Value::String(text) => text.clone(),
            value => {
                let mut out = String::new();
                value.write(&mut out);
                out
            }
        };
        let mut out = text(about.get("value").unwrap());
        for part in [Some(about), about.get("config")].into_iter().flatten() {
            out.push(if out.contains(' ') { '/' } else { ' ' });
            out.push_str(&text(part.get("source").unwrap()));
        }
        out
    }

    #[test]
    fn the_file_of_0_4_0_is_read_and_written_alike() {
        let bytes = include_bytes!("../tests/0.4.0/config.json");
        let values = parse(bytes).unwrap();
        assert_eq!((values.len(), &values["cache"]), (12, &96.into()));
        assert_eq!(encode(&values), bytes);
    }

    #[test]
    fn a_directory_made_at_the_start_can_keep_the_settings() {
        crate::stand::run(async {
            let directory = crate::stand::Directory::new();
            let new = directory.0.join("torrents");
            let path = new.display().to_string();
            let flags = ["--mdns", "false", "--listen", "127.0.0.1:0", "--dir", &path];
            let flags = flags.into_iter().map(Into::into);
            let Ok(crate::options::Command::Run(options)) = crate::options::parse(flags, |_| None)
            else {
                panic!("the flags are refused");
            };
            let app = crate::api::App::open(&new, Config::open(options).unwrap()).unwrap();
            let document = app.config.document();
            assert_eq!(document.get("writable"), Some(&Value::Bool(true)));
        });
    }

    #[test]
    fn a_key_goes_only_where_it_is_meant_to() {
        crate::stand::run(async {
            let directory = crate::stand::Directory::new();
            let file = directory.0.join("config.json");
            let env = [("tmdb_key", "env", "real".into())];
            let refused = |result: Result<(), String>| {
                let error = result.unwrap_err();
                assert!(error.contains("typed again"), "{error}");
            };
            let config = open(&file, &env);
            refused(change(&config, r#"{"tmdb_url":"http://evil"}"#, &[]).await);
            let named = r#"{"tmdb_url":"http://evil","tmdb_key":"@key"}"#;
            refused(change(&config, named, &[]).await);
            // With a key of their own they may, but the real one does not come back to them.
            let own = r#"{"tmdb_url":"http://evil","tmdb_key":"own"}"#;
            change(&config, own, &[]).await.unwrap();
            refused(change(&config, "{}", &["tmdb_key"]).await);
            refused(change(&config, r#"{"tmdb_key":"@key"}"#, &[]).await);
            let next = open(&file, &env).settings();
            assert_eq!(next.tmdb_url, "https://api.themoviedb.org");
            change(&config, "{}", &["tmdb_url", "tmdb_key"])
                .await
                .unwrap();
            assert_eq!(config.settings().tmdb_url, next.tmdb_url);

            // The same with a key that is in the file.
            let config = open(&file, &[]);
            change(&config, r#"{"tmdb_key":"@key"}"#, &[])
                .await
                .unwrap();
            refused(change(&config, r#"{"tmdb_url":"http://mirror"}"#, &[]).await);
            let typed = r#"{"tmdb_url":"http://mirror","tmdb_key":"real"}"#;
            change(&config, typed, &[]).await.unwrap();
            change(&config, r#"{"cache":64}"#, &[]).await.unwrap();
            assert_eq!(about(&config, "tmdb_url"), "http://mirror file");
            change(&config, r#"{"tmdb_url":null}"#, &[]).await.unwrap();

            let two = r#"{"torznab_urls":["http://a","http://b"],"torznab_key":"real"}"#;
            change(&config, two, &[]).await.unwrap();
            let more = r#"{"torznab_urls":["http://a","http://evil"]}"#;
            refused(change(&config, more, &[]).await);
            let fewer = r#"{"torznab_urls":["http://b"]}"#;
            change(&config, fewer, &[]).await.unwrap();
        });
    }

    #[test]
    fn what_has_no_place_to_be_kept_lasts_until_the_next_start() {
        crate::stand::run(async {
            // There is no directory for this one, which not even root can write to then.
            let config = open(Path::new("/nowhere/config.json"), &[]);
            let document = config.document();
            assert_eq!(document.get("writable"), Some(&Value::Bool(false)));
            assert_eq!(document.get("reason"), Some(&"denied".into()));
            assert_eq!(about(&config, "preload"), "32 default");
            change(&config, r#"{"cache":256}"#, &[]).await.unwrap();
            assert_eq!(about(&config, "cache"), "256 session/default");
            assert_eq!(about(&config, "preload"), "128 default");
            // As much as the file would make it, and yet not the same.
            change(&config, r#"{"preload":32}"#, &[]).await.unwrap();
            assert_eq!(about(&config, "preload"), "32 session/default");
            change(&config, "{}", &["preload"]).await.unwrap();
            assert_eq!(about(&config, "preload"), "128 default");
            change(&config, r#"{"force_encryption":true}"#, &[])
                .await
                .unwrap();
            assert_eq!(about(&config, "encryption"), "on session/default");
            change(&config, "{}", &["force_encryption", "cache"])
                .await
                .unwrap();
            assert_eq!(about(&config, "encryption"), "auto default");
            // Nobody has set it, so there is nothing to go back to.
            change(&config, r#"{"cache":256,"dht":null}"#, &[])
                .await
                .unwrap();
            change(&config, r#"{"cache":null}"#, &[]).await.unwrap();
            assert_eq!(about(&config, "cache"), "64 default");
            assert_eq!(about(&config, "dht"), "true default");
        });
    }

    #[test]
    fn each_change_goes_where_it_can_be_kept() {
        crate::stand::run(async {
            let directory = crate::stand::Directory::new();
            let path = directory.0.join("config.json");
            let file = || fs::read_to_string(&path).unwrap();
            fs::write(&path, r#"{"download_limit":500,"cache":100}"#).unwrap();
            let fixed = [
                ("cache", "env", 32.into()),
                ("upload_limit", "flag", 7.into()),
                ("s3_secret_key", "env", "hush".into()),
            ];
            let config = open(&path, &fixed);
            assert_eq!(about(&config, "cache"), "32 env");
            assert_eq!(about(&config, "s3_secret_key"), "*** env");
            // Somebody edits it meanwhile.
            fs::write(&path, r#"{"download_limit":500,"cache":100,"dht":false}"#).unwrap();
            let both = r#"{"cache":64,"connections":60,"upload_limit":null,"s3_secret_key":"mum"}"#;
            change(&config, both, &[]).await.unwrap();
            assert_eq!(about(&config, "cache"), "64 session/env");
            assert_eq!(about(&config, "connections"), "60 file");
            assert_eq!(about(&config, "dht"), "false file");
            assert_eq!(about(&config, "upload_limit"), "null session/flag");
            assert_eq!(about(&config, "s3_secret_key"), "*** session/env");
            let kept = "{\n  \"cache\": 100,\n  \"connections\": 60,\n  \"dht\": false,\n  \
                        \"download_limit\": 500\n}\n";
            assert_eq!(file(), kept);
            let mut shown = String::new();
            config.document().write(&mut shown);
            assert!(!shown.contains("hush") && !shown.contains("mum"), "{shown}");

            // A mistake in the file is told as one, and is in the way only of what goes there.
            fs::write(&path, r#"{"cahce":5}"#).unwrap();
            let error = change(&config, r#"{"connections":70}"#, &[]).await;
            let error = error.unwrap_err();
            assert!(error.contains("config.json: cahce: "), "{error}");
            change(&config, r#"{"cache":65}"#, &["upload_limit"])
                .await
                .unwrap();
            assert_eq!(about(&config, "upload_limit"), "7 flag");
        });
    }

    #[test]
    fn a_file_the_next_start_would_fail_with_is_not_written() {
        crate::stand::run(async {
            let directory = crate::stand::Directory::new();
            let path = directory.0.join("config.json");
            let before = r#"{"auth":"me:x"}"#;
            fs::write(&path, before).unwrap();
            let fixed = [("listen", "env", "0.0.0.0:80".into())];
            let config = open(&path, &fixed);
            let home = r#"{"listen":"127.0.0.1:80","auth":null}"#;
            change(&config, home, &[]).await.unwrap();
            assert_eq!(about(&config, "auth"), "null session/file");
            assert_eq!(fs::read_to_string(&path).unwrap(), before);
            open(&path, &fixed);
            // Nor does going back halfway open the server to all.
            assert!(change(&config, "{}", &["listen"]).await.is_err());
            change(&config, "{}", &["listen", "auth"]).await.unwrap();
            assert_eq!(about(&config, "auth"), "*** file");
        });
    }

    #[test]
    fn a_password_changed_for_now_leaves_no_trace() {
        crate::stand::run(async {
            let directory = crate::stand::Directory::new();
            let path = directory.0.join("config.json");
            fs::write(&path, r#"{"listen":"0.0.0.0:80"}"#).unwrap();
            let config = open(&path, &[("auth", "env", "me:x".into())]);
            let open_to_all = r#"{"auth":null,"no_auth":true,"connections":60}"#;
            change(&config, open_to_all, &[]).await.unwrap();
            assert_eq!(about(&config, "no_auth"), "true session/default");
            let file = fs::read_to_string(&path).unwrap();
            assert!(file.contains("connections") && !file.contains("no_auth"));
            // Without the variable the server is not to open up either.
            assert!(try_open(&path, &[]).is_err());

            // One set for now does not keep the rest out of the file.
            let config = open(&path, &[("no_auth", "env", Value::Bool(true))]);
            let closed = r#"{"auth":"me:x","no_auth":false,"connections":70}"#;
            change(&config, closed, &[]).await.unwrap();
            assert_eq!(about(&config, "auth"), "*** session/default");
            assert_eq!(about(&config, "connections"), "70 file");
            let local = ("listen", "env", "127.0.0.1:80".into());
            let config = open(&path, &[local, ("no_auth", "env", Value::Bool(false))]);
            change(&config, r#"{"auth":"me:x"}"#, &[]).await.unwrap();
            assert_eq!(about(&config, "auth"), "*** file");
        });
    }

    #[test]
    fn a_password_the_next_start_would_forget_is_refused() {
        crate::stand::run(async {
            let directory = crate::stand::Directory::new();
            let path = directory.0.join("config.json");
            fs::write(&path, r#"{"listen":"0.0.0.0:80","no_auth":true}"#).unwrap();
            let config = open(&path, &[]);
            let error = change(&config, r#"{"auth":"me:x"}"#, &[]).await;
            assert!(error.unwrap_err().starts_with("no_auth: "));
            let both = r#"{"auth":"me:x","no_auth":null}"#;
            change(&config, both, &[]).await.unwrap();
            assert_eq!(about(&config, "auth"), "*** file");
            assert_eq!(about(&open(&path, &[]), "auth"), "*** file");
        });
    }

    #[test]
    fn a_password_goes_before_having_none() {
        let auth = |source| ("auth", source, "me:x".into());
        let open_to_all = |source| ("no_auth", source, Value::Bool(true));
        let directory = crate::stand::Directory::new();
        let path = directory.0.join("config.json");
        fs::write(&path, r#"{"no_auth":true}"#).unwrap();
        let config = open(&path, &[auth("env")]);
        assert_eq!(about(&config, "no_auth"), "false env");
        fs::write(&path, "{}").unwrap();
        let config = open(&path, &[auth("flag"), open_to_all("env")]);
        assert_eq!(about(&config, "no_auth"), "false flag");
        // The other way round, and when both are as important, somebody is mistaken.
        for (a, b) in [("env", "flag"), ("env", "env"), ("flag", "flag")] {
            let both = try_open(&path, &[auth(a), open_to_all(b)]);
            assert!(both.is_err(), "{a} {b}");
        }
    }

    // To Windows a directory in the way is a denied file, which is written in place at once.
    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_replaced_is_written_in_place() {
        let directory = crate::stand::Directory::new();
        let path = directory.0.join("config.json");
        fs::write(&path, "the old one, which is longer").unwrap();
        // What a file has in the way of a rename when it is mounted by itself.
        fs::create_dir(directory.0.join("config.json.tmp")).unwrap();
        assert!(write(&path, b"", b"new").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"the old one, which is longer");
        write_in_place(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn mistakes_in_the_file_are_named() {
        for (text, error) in [
            ("", None),
            ("\u{feff}{\"cache\": null, \"trackers\": []}\n", None),
            ("[]", Some("not a JSON object")),
            ("{\"cahce\": 64}", Some("cahce: ")),
            (
                "{\"cache\": \"64\"}",
                Some("cache: \"64\" is not a whole number"),
            ),
            ("{\"dht\": 1}", Some("dht: ")),
            ("{\"trackers\": [\"wss://a/b\"]}", Some("trackers: ")),
            ("{\"auth\": \"secret\"}", Some("auth: an account is not")),
        ] {
            let actual = parse(text.as_bytes()).err().map(|error| error.to_string());
            match (&actual, error) {
                (None, None) => {}
                (Some(actual), Some(error)) if actual.starts_with(error) => {}
                _ => panic!("{text}: {actual:?}"),
            }
        }
    }
}
