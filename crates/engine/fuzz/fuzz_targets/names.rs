//! Whatever a torrent calls its files, none of their paths leads out of the folder, and no two
//! files share one.

#![no_main]

use std::collections::BTreeSet;
use std::path::{Component, Path};

use libfuzzer_sys::fuzz_target;
use tsr_wire::torrent::{File, Info};

#[path = "../../src/storage/names.rs"]
mod names;

fn check(name: &str) {
    assert!(names::is_top(name), "{name:?}");
    let mut parts = Path::new(name).components();
    assert!(matches!(parts.next(), Some(Component::Normal(part)) if part == name));
    assert!(name.len() <= 255 && !name.ends_with(' '), "{name:?}");
    let forbidden = |c: char| c.is_control() || "<>:\"/\\|?*".contains(c);
    assert!(!name.contains(forbidden), "{name:?}");
}

// The name of the torrent, then a path on each line.
fuzz_target!(|text: &str| {
    let mut lines = text.split('\n').map(str::to_string);
    let name = lines.next().unwrap_or_default();
    let files = lines.map(|path| File {
        path,
        offset: 0,
        length: 1,
    });
    let info = Info {
        name,
        length: 1,
        piece_length: 1,
        pieces: Box::default(),
        files: files.collect(),
        private: false,
    };
    let tops = names::tops(&info, &[0xab; 20]);
    tops.iter().for_each(|top| check(top));
    assert_ne!(tops[0].to_lowercase(), tops[1].to_lowercase());

    let (mut files, mut folders) = (BTreeSet::new(), BTreeSet::new());
    for (path, count) in names::paths(&info, "Top") {
        let inside = path.strip_prefix("Top").unwrap();
        if info.files.len() == 1 {
            assert_eq!(inside, "");
            continue;
        }
        inside.split('/').skip(1).for_each(check);
        let path = path.to_lowercase();
        let above = path
            .match_indices('/')
            .map(|(at, _)| path[..at].to_string());
        folders.extend(above);
        // `Top` is among them.
        assert_eq!(count + 1, folders.len());
        assert!(files.insert(path), "{inside:?} is there twice");
    }
    assert!(files.is_disjoint(&folders));
});
