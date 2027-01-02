//! Whatever the list of watched files says, what is read of it is written and read as the same.

#![no_main]

use std::fs;
use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use tokio::runtime::{Builder, Runtime};

#[path = "../../src/file.rs"]
mod file;
#[path = "../../src/viewed.rs"]
mod viewed;
use viewed::Viewed;

static RUNTIME: LazyLock<Runtime> =
    LazyLock::new(|| Builder::new_current_thread().build().unwrap());

fuzz_target!(|data: &[u8]| {
    let path = std::env::temp_dir().join(format!("tsr-fuzz-viewed-{}", std::process::id()));
    fs::write(&path, data).unwrap();
    let viewed = Viewed::open(path.clone()).unwrap();
    // Without a change nothing is written.
    let is_news = viewed.set(&[0xab; 20], 1, Some(0.5)).unwrap();
    RUNTIME.block_on(viewed.save()).unwrap();
    let again = Viewed::open(path.clone()).unwrap();
    assert_eq!(again.list(None), viewed.list(None));
    assert!(is_news || fs::read(&path).unwrap() == data);
    fs::remove_file(&path).unwrap();
    let _ = fs::remove_file(path.with_extension("broken"));
});
