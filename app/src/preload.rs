//! Fetches the start of a file and its end, where containers have their index, before a player
//! asks for them. Nobody has to wait for it: clients hang up and ask how far it has come.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tokio::task::{JoinHandle, spawn_local, yield_now};
use tokio::time::timeout;
use tsr_engine::InfoHash;
use tsr_engine::log::{Short, Size, Took};
use tsr_wire::torrent::{BLOCK, File, Info};

use crate::files::Files;
use crate::library::Library;
use crate::settings::Settings;

/// The cache keeps no more of the end of a file than this, nor than a sixteenth of itself.
/// The start of a file comes first: the end has at most half of what is fetched.
const INDEX: u64 = 4 << 20;
/// A preload that gets nothing for so long ends: its readers take room that others need.
const PATIENCE: Duration = Duration::from_secs(90);

pub struct Preload {
    pub planned: u64,
    pub given: Cell<u64>,
    pub running: Cell<bool>,
}

/// The parts of a file to fetch: `wanted` bytes together, or less if the cache cannot hold all of
/// the pieces they lie in. Otherwise the last ones would push out the first.
fn parts(info: &Info, file: &File, cache: u64, wanted: u64) -> [Range<u64>; 2] {
    let (piece, block) = (u64::from(info.piece_length), u64::from(BLOCK));
    let (length, end) = (file.length, file.offset + file.length);
    let all = length.min(wanted);
    let index = match all < length {
        true => INDEX.min(cache / 16).min(all / 2),
        false => 0,
    };
    let start = |index: u64| {
        let taken = match index {
            0 => 0,
            _ => end.next_multiple_of(piece).min(info.length) - (end - index) / piece * piece,
        };
        let whole = piece.next_multiple_of(block);
        let taken = taken / piece * whole + (taken % piece).next_multiple_of(block);
        let fitting = cache.saturating_sub(taken) / whole * piece;
        fitting.saturating_sub(file.offset % piece).min(all - index)
    };
    match start(index) {
        start if start >= index => [0..start, length - index..length],
        _ => [0..start(0), length..length],
    }
}

/// Starts to preload a file, at this position in the torrent. `None` if the torrent is at it.
pub fn start(
    library: &Rc<Library>,
    hash: InfoHash,
    files: &Files,
    file: usize,
    settings: &Settings,
) -> Option<JoinHandle<()>> {
    let info = &files.info;
    let parts = parts(
        info,
        &info.files[file],
        settings.limits.cache as u64,
        settings.preload,
    );
    let preload = library.with(&hash, |entry| {
        if entry
            .preload
            .as_ref()
            .is_some_and(|other| other.running.get())
        {
            return None;
        }
        Some(Rc::clone(entry.preload.insert(Rc::new(Preload {
            planned: parts.iter().map(|part| part.end - part.start).sum(),
            given: Cell::new(0),
            running: Cell::new(true),
        }))))
    })??;
    let library = Rc::clone(library);
    let begun = Instant::now();
    let (path, size) = (&info.files[file].path, Size(preload.planned));
    tsr_engine::debug!("preload {}: {size} of {path:?}", Short(&hash));
    Some(spawn_local(async move {
        let [start, end] = parts.map(|part| read(&library, &hash, file, part, &preload.given));
        tokio::join!(start, end);
        let (size, took) = (Size(preload.given.get()), Took(begun.elapsed()));
        tsr_engine::debug!("preload {}: {size} came in {took}", Short(&hash));
        preload.running.set(false);
    }))
}

/// Reads a part to its end, or until the torrent is closed or gives nothing.
async fn read(
    library: &Library,
    hash: &InfoHash,
    file: usize,
    part: Range<u64>,
    given: &Cell<u64>,
) {
    let Ok(mut reader) = library.engine.open(hash, file, part).await else {
        return;
    };
    while reader.left() > 0 && matches!(timeout(PATIENCE, reader.ready()).await, Ok(Ok(()))) {
        let all = reader.give(|parts| Ok(parts.iter().map(|part| part.len()).sum()));
        given.set(given.get() + all.unwrap_or(0) as u64);
        yield_now().await;
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::{pause, sleep};
    use tsr_wire::torrent::{Torrent, info_hash};

    use super::*;
    use crate::stand::{Directory, Server, form, show};

    #[test]
    fn a_preload_nobody_feeds_ends() {
        // Not `run`: its clock ends a test long before.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build_local(tokio::runtime::LocalOptions::default());
        runtime.unwrap().block_on(async {
            let server = Server::new(Directory::new(), None);
            let file = show();
            server.ask(form(&[], &file)).await;
            let hash = info_hash(Torrent::parse(&file).unwrap().info_bytes);
            let library = &server.app.library;
            let status = library.engine.status(&hash).unwrap();
            let files = library.files(&hash, &status.info.unwrap()).unwrap();
            let settings = server.app.config.settings();
            pause();
            let preload = start(library, hash, &files, 0, &settings).unwrap();
            let readers = || {
                library
                    .engine
                    .cache(&hash)
                    .map_or(0, |cache| cache.readers.len())
            };
            sleep(PATIENCE - Duration::from_secs(1)).await;
            assert!(!preload.is_finished() && readers() > 0);
            sleep(Duration::from_secs(2)).await;
            assert!(preload.is_finished() && readers() == 0);
        });
    }

    #[test]
    fn what_is_planned_fits_the_cache() {
        const MIB: u64 = 1 << 20;
        let cache = 64 * MIB;
        // In MiB: the torrent, where the file lies in it, a piece, what is wanted, what comes.
        for (torrent, file, piece, wanted, start, end) in [
            (0, 0..0, 1, 32, 0, 0),
            (10, 0..10, 1, 32, 10, 0),
            (32, 0..32, 1, 32, 32, 0),
            (100, 0..100, 1, 32, 28, 4),
            (100, 0..100, 64, 32, 32, 0),
            (100, 0..100, 1, 4, 2, 2),
            (100, 0..100, 1, 0, 0, 0),
            (100, 0..100, 4, 64, 60, 4),
            (64, 0..64, 16, 64, 64, 0),
            (160, 0..160, 16, 64, 48, 4),
            // The end lies in two pieces, the second of them short, and then in two whole ones.
            (161, 0..161, 16, 64, 32, 4),
            (320, 0..161, 16, 64, 32, 4),
            (320, 0..161, 32, 64, 64, 0),
            // The first piece has the end of another file.
            (200, 10..200, 16, 64, 38, 4),
            (200, 10..80, 16, 64, 38, 4),
            (200, 63..200, 64, 64, 1, 0),
        ] {
            let file = File {
                path: String::new(),
                offset: file.start * MIB,
                length: (file.end - file.start) * MIB,
            };
            let info = Info {
                name: String::new(),
                length: torrent * MIB,
                piece_length: (piece * MIB) as u32,
                pieces: Box::default(),
                files: Vec::new(),
                private: false,
            };
            let actual = parts(&info, &file, cache, wanted * MIB);
            let expected = [0..start * MIB, file.length - end * MIB..file.length];
            assert_eq!(actual, expected, "{torrent} {piece} {wanted}");
        }
    }
}
