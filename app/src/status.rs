//! Torrents and the cache in the JSON of TorrServer. Like there, counters that are zero are left
//! out.

use tsr_engine::{InfoHash, PieceView, Place, Status, Trouble};
use tsr_wire::json::Value;
use tsr_wire::link::hex;

use crate::library::Library;

/// Clients ask for the cache every second. Of a torrent with more files than this they get
/// neither those nor what they keep with it, and of the pieces only those next to the readers.
const MAX_FILES: usize = 1000;
const MAX_PIECES: usize = 4096;

type Members = Vec<(String, Value)>;

pub fn member(name: &str, value: impl Into<Value>) -> (String, Value) {
    (name.to_string(), value.into())
}

fn count(members: &mut Members, name: &str, value: u64) {
    if value > 0 {
        members.push(member(name, value));
    }
}

/// What can be told of a torrent without counting its pieces. `None` if it is not known.
pub fn torrent(
    library: &Library,
    hash: &InfoHash,
    status: Option<&Status>,
    brief: bool,
) -> Option<Value> {
    describe(library, hash, status, 0, brief).map(Value::Object)
}

/// Everything about a torrent, or if `brief` all but its files. Keeps an open torrent open.
pub fn full(library: &Library, hash: &InfoHash, brief: bool) -> Option<Value> {
    let status = library.engine.status(hash);
    let filled = library.engine.cache(hash).map_or(0, |cache| cache.filled);
    describe(library, hash, status.as_ref(), filled, brief).map(Value::Object)
}

fn describe(
    library: &Library,
    hash: &InfoHash,
    status: Option<&Status>,
    filled: u64,
    brief: bool,
) -> Option<Members> {
    let open = status.filter(|status| status.open);
    // This is how the length of a magnet link becomes known, so it is not left out.
    let files = open
        .and_then(|status| status.info.as_ref())
        .and_then(|info| library.files(hash, info));
    library.with(hash, |entry| {
        let details = &entry.details;
        let mut members = vec![
            member("title", entry.title()),
            member("category", details.category.as_str()),
            member("poster", details.poster.as_str()),
        ];
        if !brief && !details.data.is_empty() {
            members.push(member("data", details.data.as_str()));
        }
        members.push(member("timestamp", entry.added));
        if let Some(status) = open {
            members.push(member("name", status.name.as_str()));
        }
        members.push(member("hash", hex(hash).as_str()));
        let preload = entry.preload.as_ref();
        let (stat, name) = match open {
            None => (5, "Torrent in db"),
            Some(status) if status.info.is_none() => (1, "Torrent getting info"),
            Some(_) if preload.is_some_and(|preload| preload.running.get()) => {
                (2, "Torrent preload")
            }
            Some(_) => (3, "Torrent working"),
        };
        members.push(member("stat", stat));
        members.push(member("stat_string", name));
        count(&mut members, "loaded_size", filled);
        count(&mut members, "torrent_size", entry.length);
        if let Some(status) = open {
            // Clients wait for the one number to come near the other. What else is in the cache
            // must not pass for the file they wait for.
            let ready = preload.map_or(filled, |preload| match preload.running.get() {
                true => preload.given.get(),
                false => filled.max(preload.given.get()),
            });
            count(&mut members, "preloaded_bytes", ready);
            let planned = preload.map_or(0, |preload| preload.planned);
            count(&mut members, "preload_size", planned);
            count(&mut members, "download_speed", status.download_rate);
            count(&mut members, "upload_speed", status.upload_rate);
            let peers = status.peers;
            let idle = peers
                .known
                .saturating_sub(peers.connected + peers.connecting);
            for (name, value) in [
                ("total_peers", peers.known),
                ("pending_peers", idle),
                ("active_peers", peers.connected),
                ("connected_seeders", peers.seeds),
                ("half_open_peers", peers.connecting),
            ] {
                count(&mut members, name, value as u64);
            }
            for name in ["bytes_written", "bytes_written_data"] {
                count(&mut members, name, status.uploaded);
            }
            for name in ["bytes_read", "bytes_read_data", "bytes_read_useful_data"] {
                count(&mut members, name, status.downloaded);
            }
        }
        // Clients of TorrServer know nothing of these.
        if let Some(trouble) = open.and_then(|status| status.trouble) {
            members.push(member("trouble", trouble_name(trouble)));
        }
        if let Some(storage) = &entry.storage {
            members.push(member("storage", place_name(&storage.place)));
            members.push(member("stored_size", storage.stored()));
            members.push(member("storage_path", storage.location().as_str()));
            if let Some(error) = storage.error() {
                members.push(member("storage_error", error.as_str()));
            }
        }
        if let Some(files) = files.filter(|_| !brief) {
            members.push(("file_stats".to_string(), files.list()));
        }
        members
    })
}

/// What of a torrent is in the cache. Nothing while it is closed or its files are not known.
pub fn cache(library: &Library, hash: &InfoHash, brief: bool) -> Value {
    let status = library.engine.status(hash).filter(|status| status.open);
    let Some(info) = status.as_ref().and_then(|status| status.info.clone()) else {
        return Value::Object(Vec::new());
    };
    let Some(cache) = library.engine.cache(hash) else {
        return Value::Object(Vec::new());
    };
    let length = u64::from(info.piece_length);
    let held = cache.pieces.into_iter().filter(|piece| piece.held > 0);
    let readers: Vec<_> = cache.readers.iter().map(|(at, _)| at / length).collect();
    let pieces = nearest(held.collect(), &readers, MAX_PIECES).into_iter();
    let pieces = pieces.map(|piece| {
        let held = u64::from(piece.held) * u64::from(tsr_wire::torrent::BLOCK);
        let whole = u64::from(info.piece_size(piece.index).unwrap_or(0));
        let value = Value::Object(vec![
            member("Id", u64::from(piece.index)),
            member("Length", length),
            member("Size", held.min(whole)),
            ("Completed".to_string(), Value::Bool(piece.done)),
            member("Priority", 0),
        ]);
        (piece.index.to_string(), value)
    });
    let readers = cache.readers.iter().map(|(at, window)| {
        Value::Object(vec![
            member("Start", window.start / length),
            member("End", window.end.div_ceil(length)),
            member("Reader", at / length),
        ])
    });
    let mut members = vec![
        member("Hash", hex(hash).as_str()),
        member("Capacity", cache.capacity),
        member("Filled", cache.filled),
        member("PiecesLength", length),
        member("PiecesCount", info.pieces.len() as u64),
        ("Pieces".to_string(), Value::Object(pieces.collect())),
        ("Readers".to_string(), Value::Array(readers.collect())),
    ];
    if !brief {
        let many = info.files.len() > MAX_FILES;
        let torrent = describe(library, hash, status.as_ref(), cache.filled, many);
        let torrent = torrent.map_or(Value::Null, Value::Object);
        members.insert(5, ("Torrent".to_string(), torrent));
    }
    Value::Object(members)
}

/// At most so many of the pieces, those closest to the readers.
fn nearest(mut pieces: Vec<PieceView>, readers: &[u64], most: usize) -> Vec<PieceView> {
    if pieces.len() > most {
        pieces.sort_by_key(|piece| {
            let at = u64::from(piece.index);
            readers.iter().map(|reader| reader.abs_diff(at)).min()
        });
        pieces.truncate(most);
        pieces.sort_by_key(|piece| piece.index);
    }
    pieces
}

/// How `place` is called in JSON.
pub fn place_name(place: &Place) -> &'static str {
    match place {
        Place::Folder(_) => "folder",
        Place::S3(_) => "s3",
    }
}

/// How `trouble` is called in JSON.
pub fn trouble_name(trouble: Trouble) -> &'static str {
    match trouble {
        Trouble::Trackers => "trackers",
        Trouble::Nobody => "nobody",
        Trouble::Unreachable => "unreachable",
        Trouble::Stalled => "stalled",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_next_to_readers_are_shown_first() {
        let pieces = |range: std::ops::Range<u32>| {
            range.map(|index| PieceView {
                index,
                held: 1,
                done: true,
            })
        };
        let shown = |readers: &[u64], most| {
            let shown = nearest(pieces(0..100).collect(), readers, most).into_iter();
            shown.map(|piece| piece.index).collect::<Vec<_>>()
        };
        assert_eq!(shown(&[50], 3), [49, 50, 51]);
        assert_eq!(shown(&[10, 90], 2), [10, 90]);
        assert_eq!(shown(&[], 2), [0, 1]);
        assert_eq!(shown(&[50], 100).len(), 100);
    }
}
