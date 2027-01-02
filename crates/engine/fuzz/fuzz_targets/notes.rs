//! Whatever the notes of a torrent say, nothing out of its folder is touched; and once it is
//! stored, the next start finds all of it.

#![no_main]

use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use sha1::{Digest, Sha1};
use tokio::runtime::{Builder, Runtime};
use tsr_engine::{Delete, Place, Storage};
use tsr_wire::torrent::{File, Info};

const LENGTH: u64 = 100;
const PIECE: u32 = 16;
const HASH: [u8; 20] = [0xab; 20];

static RUNTIME: LazyLock<Runtime> =
    LazyLock::new(|| Builder::new_current_thread().enable_all().build().unwrap());

fn film() -> Vec<u8> {
    (0..LENGTH as u8).collect()
}

fn info(files: &[(&str, u64)]) -> Rc<Info> {
    let mut offset = 0;
    let files = files.iter().map(|&(path, length)| {
        let path = path.to_string();
        offset += length;
        File {
            path,
            offset: offset - length,
            length,
        }
    });
    let pieces = film();
    let pieces = pieces.chunks(PIECE as usize);
    Rc::new(Info {
        name: "Show".to_string(),
        length: LENGTH,
        piece_length: PIECE,
        files: files.collect(),
        pieces: pieces.map(|piece| Sha1::digest(piece).into()).collect(),
        private: false,
    })
}

async fn store(root: &Path, info: &Rc<Info>) {
    let open = || {
        let place = Place::Folder(root.join("downloads"));
        Storage::open(place, root.join("notes"), Rc::default()).unwrap()
    };
    let storage = open();
    let Ok((layout, saved, readable)) = storage.prepare(info, &HASH).await else {
        // What is there is not what the notes tell of.
        let _ = storage.delete(info, Delete::All).await;
        return;
    };
    assert_eq!(
        (saved.len(), readable.len()),
        (layout.units.len(), info.pieces.len())
    );
    for unit in (0..saved.len()).filter(|unit| !saved[*unit]) {
        let source = |bytes: std::ops::Range<u64>| {
            Some(film()[bytes.start as usize..bytes.end as usize].to_vec())
        };
        if storage.write(&layout, unit, source).await.is_err() {
            return;
        }
        storage.readable(&layout, unit);
    }
    if storage.finish(&layout).await.is_err() {
        return;
    }
    assert!(storage.is_whole() && storage.stored() == LENGTH);
    drop(storage);

    let storage = open();
    assert!(storage.is_whole() && storage.stored() == LENGTH);
    let (_, saved, readable) = storage.prepare(info, &HASH).await.unwrap();
    assert!(saved.iter().chain(&readable).all(|it| *it));
    storage.delete(info, Delete::All).await.unwrap();
}

fuzz_target!(|data: &[u8]| {
    let Some((first, notes)) = data.split_first() else {
        return;
    };
    let info = match first & 1 {
        0 => info(&[("Show", LENGTH)]),
        _ => info(&[("a", 20), ("b/c", 0), ("b/d", 70), ("e", 10)]),
    };
    let root = std::env::temp_dir().join(format!("tsr-fuzz-notes-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let downloads = root.join("downloads");
    fs::create_dir_all(&downloads).unwrap();
    fs::write(root.join("notes"), notes).unwrap();
    for path in [root.join("theirs"), downloads.join("theirs")] {
        fs::write(path, "theirs").unwrap();
    }
    // What the notes may tell of: nothing, all of it, or the start of a file.
    match (first & 1, first >> 1 & 3) {
        (_, 0) => {}
        (0, 1) => fs::write(downloads.join("Show"), film()).unwrap(),
        (0, _) => fs::write(downloads.join("Show"), &film()[..30]).unwrap(),
        (_, much) => {
            fs::create_dir(downloads.join("Show")).unwrap();
            fs::write(downloads.join("Show/a"), &film()[..20 / usize::from(much)]).unwrap();
        }
    }
    RUNTIME.block_on(store(&root, &info));
    assert_eq!(fs::read(root.join("theirs")).unwrap(), b"theirs");
    let mut inside = fs::read_dir(&root).unwrap();
    assert!(inside.all(|it| {
        ["theirs", "notes", "downloads"].contains(&it.unwrap().file_name().to_str().unwrap())
    }));
    fs::remove_dir_all(&root).unwrap();
});
