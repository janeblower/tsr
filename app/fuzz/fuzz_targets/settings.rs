//! Whatever the file with the settings has and whatever is asked to be changed: what is taken is
//! there after the next start, and no password or key is shown.

#![no_main]

use std::fs;
use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use tokio::runtime::{Builder, Runtime};
use tsr_wire::json::{self, Value};

#[path = "../../src/access.rs"]
mod access;
#[path = "../../src/config.rs"]
mod config;
#[path = "../../src/file.rs"]
mod file;
#[path = "../../src/memory.rs"]
mod memory;
#[path = "../../src/options.rs"]
mod options;
#[path = "../../src/settings.rs"]
mod settings;
/// All that the settings take of it.
mod mdns {
    pub fn usual_name() -> String {
        "TSR".to_string()
    }
}
use config::{Config, Fixed};
use options::Options;
use settings::{HIDDEN, KEYS, Key};

static RUNTIME: LazyLock<Runtime> =
    LazyLock::new(|| Builder::new_current_thread().build().unwrap());

fn is_hidden(document: &Value, name: &str) -> bool {
    let setting = document.get("settings").unwrap().get(name).unwrap();
    match setting.get("value").unwrap() {
        Value::Null => true,
        Value::String(text) => text == HIDDEN || text.starts_with('@') || text.is_empty(),
        _ => false,
    }
}

// How the server is started, then the file and the changes, with a zero byte after each.
fuzz_target!(|data: &[u8]| {
    let Some((start, data)) = data.split_first() else {
        return;
    };
    let directory = std::env::temp_dir().join(format!("tsr-fuzz-{}", std::process::id()));
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();
    let mut parts = data.split(|byte| *byte == 0);
    let file = directory.join("config.json");
    fs::write(&file, parts.next().unwrap_or_default()).unwrap();
    let mut fixed = Fixed::new();
    match start & 3 {
        1 => drop(fixed.insert("no_auth", ("flag", Value::Bool(true)))),
        2 => drop(fixed.insert("auth", ("env", "user:password".into()))),
        3 => drop(fixed.insert("torznab_key", ("env", "hushhush".into()))),
        _ => {}
    }
    let open = || {
        Config::open(Options {
            directory: directory.clone(),
            config: None,
            allow_loopback: false,
            fixed: fixed.clone(),
        })
    };
    if let Ok(config) = open() {
        for part in parts {
            let Ok(Value::Object(changes)) = json::parse(part) else {
                continue;
            };
            let reset: Vec<_> = match start & 4 {
                0 => Vec::new(),
                _ => changes.iter().map(|(name, _)| name.clone()).collect(),
            };
            let Ok(draft) = config.draft(&changes, &reset) else {
                continue;
            };
            assert!(RUNTIME.block_on(config.adopt(draft)).is_ok());
            let next = open().unwrap_or_else(|error| panic!("the next start fails: {error}"));
            let (now, next) = (config.document(), next.document());
            for name in ["auth", "s3_secret_key", "tmdb_key", "torznab_key"] {
                assert!(
                    is_hidden(&now, name) && is_hidden(&next, name),
                    "{name} is shown"
                );
            }
            // What is for now alone may change what others come to.
            let is_kept = |key: &Key| config.origin(key.name) != "session";
            if KEYS.iter().all(is_kept) {
                assert_eq!(now, next);
            }
        }
    }
    fs::remove_dir_all(&directory).unwrap();
});
