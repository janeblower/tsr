//! Torrent files and their info dictionaries, version 1 (BEP 3, 12, 27).

use std::collections::BTreeMap;

use sha1::{Digest, Sha1};

use crate::bencode::{self, Dict, Value};

/// The largest torrent file or info dictionary read.
pub const MAX_SIZE: usize = 10 << 20;
/// Blocks are requested in this size; a piece holds at least one.
pub const BLOCK: u32 = 16 << 10;
const MAX_PIECE: u32 = 128 << 20;
const MAX_FILES: usize = 100_000;
/// The most folders its files are in. Each is made on the disk, even for a file of no bytes.
const MAX_FOLDERS: usize = MAX_FILES;
/// The most bytes the path of a file takes, and the name of the torrent.
const MAX_PATH: usize = 4096;
/// The most trackers taken from one source.
pub(crate) const MAX_TRACKERS: usize = 100;
const MAX_URL: usize = 2048;

/// A torrent file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Torrent<'a> {
    pub info_hash: [u8; 20],
    pub info: Info,
    /// The info dictionary as written, which `info_hash` is the hash of.
    pub info_bytes: &'a [u8],
    /// The tiers of trackers, as written: the URLs are not checked.
    pub trackers: Vec<Vec<String>>,
}

/// An info dictionary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    /// The name of the file, or of the directory around the files; safe as one path component.
    pub name: String,
    /// All files together.
    pub length: u64,
    pub piece_length: u32,
    /// The SHA-1 of every piece.
    pub pieces: Box<[[u8; 20]]>,
    /// In the order of their data, never empty.
    pub files: Vec<File>,
    /// Peers may come from the torrent's own trackers only.
    pub private: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// Components joined by `/`, the torrent's name not among them unless it has a single file.
    /// No component is empty, `.` or `..`, or has a separator or control character in it.
    pub path: String,
    /// Where the file starts in the torrent.
    pub offset: u64,
    pub length: u64,
}

/// The name of the torrent with this info dictionary.
pub fn info_hash(info: &[u8]) -> [u8; 20] {
    Sha1::digest(info).into()
}

impl<'a> Torrent<'a> {
    /// Reads a torrent file. Data after it is ignored: some trackers append a line ending.
    pub fn parse(input: &'a [u8]) -> Result<Torrent<'a>, &'static str> {
        if input.len() > MAX_SIZE {
            return Err("torrent file too large");
        }
        let not_one = "not a torrent file";
        let (value, _) = bencode::parse_prefix(input).map_err(|_| not_one)?;
        let file = value.dict().ok_or(not_one)?;
        let info = file
            .get("info")
            .and_then(Value::dict)
            .ok_or("torrent file without an info dictionary")?;
        Ok(Torrent {
            info_hash: info_hash(info.raw()),
            info: read_info(info)?,
            info_bytes: info.raw(),
            trackers: trackers(file),
        })
    }
}

impl Info {
    /// Reads an info dictionary on its own, as peers give it for a magnet link.
    pub fn parse(input: &[u8]) -> Result<Info, &'static str> {
        if input.len() > MAX_SIZE {
            return Err("info dictionary too large");
        }
        read_info(
            bencode::parse(input)?
                .dict()
                .ok_or("not an info dictionary")?,
        )
    }

    /// The length of a piece: the last may be shorter. `None` past the last.
    pub fn piece_size(&self, index: u32) -> Option<u32> {
        if index as usize >= self.pieces.len() {
            return None;
        }
        let start = u64::from(index) * u64::from(self.piece_length);
        let left = self.length - start;
        Some(u32::try_from(left).map_or(self.piece_length, |left| left.min(self.piece_length)))
    }
}

fn read_info(info: Dict<'_>) -> Result<Info, &'static str> {
    let name = text(info, "name.utf-8", "name").ok_or("torrent without a name")?;
    let name = component(name);
    if name.len() > MAX_PATH {
        return Err("torrent name too long");
    }
    let piece_length = info
        .get("piece length")
        .and_then(Value::int)
        .and_then(|length| u32::try_from(length).ok())
        .filter(|length| (BLOCK..=MAX_PIECE).contains(length))
        .ok_or("piece length missing or out of range")?;
    let hashes = info
        .get("pieces")
        .and_then(Value::bytes)
        .ok_or("torrent without version 1 piece hashes")?;
    let (pieces, []) = hashes.as_chunks::<20>() else {
        return Err("piece hashes cut short");
    };
    let mut files = Vec::new();
    let mut length = 0u64;
    match info.get("files") {
        None => {
            length = file_length(info)?;
            files.push(File {
                path: name.clone(),
                offset: 0,
                length,
            });
        }
        Some(list) => {
            let mut folders = BTreeMap::new();
            for file in list.list().ok_or("malformed file list")?.iter() {
                let file = file.dict().ok_or("malformed file list")?;
                if files.len() == MAX_FILES {
                    return Err("too many files");
                }
                let size = file_length(file)?;
                let path = path(file)?;
                enter(&mut folders, &path)?;
                files.push(File {
                    path,
                    offset: length,
                    length: size,
                });
                length = length.checked_add(size).ok_or("files too large")?;
            }
        }
    }
    if length == 0 {
        return Err("torrent without data");
    }
    if length.div_ceil(u64::from(piece_length)) != pieces.len() as u64 {
        return Err("piece hashes do not match the files");
    }
    Ok(Info {
        name,
        length,
        piece_length,
        pieces: pieces.into(),
        files,
        private: info.get("private") == Some(Value::Int(1)),
    })
}

fn file_length(file: Dict<'_>) -> Result<u64, &'static str> {
    file.get("length")
        .and_then(Value::int)
        .and_then(|length| u64::try_from(length).ok())
        .ok_or("file without a valid length")
}

/// The text at `utf8`, which old clients write beside one in another encoding, or at `plain`.
fn text<'a>(dict: Dict<'a>, utf8: &str, plain: &str) -> Option<&'a [u8]> {
    [utf8, plain]
        .into_iter()
        .filter_map(|key| dict.get(key)?.bytes())
        .find(|text| !text.is_empty())
}

fn path(file: Dict<'_>) -> Result<String, &'static str> {
    let parts = ["path.utf-8", "path"]
        .into_iter()
        .filter_map(|key| file.get(key)?.list())
        .find(|parts| parts.iter().next().is_some())
        .ok_or("file without a path")?;
    let mut path = String::new();
    for part in parts.iter() {
        if !path.is_empty() {
            path.push('/');
        }
        path.push_str(&component(part.bytes().ok_or("malformed file path")?));
        if path.len() > MAX_PATH {
            return Err("file path too long");
        }
    }
    Ok(path)
}

/// Counts the folders on the way to a file. Each is known by the one it is in and by its name: a
/// long path is not kept whole for every folder of it.
fn enter(folders: &mut BTreeMap<(usize, String), usize>, path: &str) -> Result<(), &'static str> {
    let mut parts = path.split('/').peekable();
    let mut folder = 0;
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            break;
        }
        let next = folders.len() + 1;
        folder = *folders.entry((folder, part.to_string())).or_insert(next);
    }
    match folders.len() > MAX_FOLDERS {
        true => Err("too many folders"),
        false => Ok(()),
    }
}

/// `name` as one component of a path. It ends up in HTTP headers, playlists and players that
/// save files, so what would leave the directory or start a line is replaced.
pub(crate) fn component(name: &[u8]) -> String {
    let name: String = String::from_utf8_lossy(&name[..name.len().min(MAX_PATH + 1)])
        .chars()
        .map(|c| match c {
            '/' | '\\' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    match name.as_str() {
        "" | "." | ".." => "_".to_string(),
        _ => name,
    }
}

/// `announce-list`, or `announce` when there is nothing in it (BEP 12).
fn trackers(file: Dict<'_>) -> Vec<Vec<String>> {
    let url = |value: Value<'_>| tracker_url(value.bytes()?);
    let mut left = MAX_TRACKERS;
    let mut tiers = Vec::new();
    if let Some(list) = file.get("announce-list").and_then(Value::list) {
        for tier in list.iter().filter_map(Value::list) {
            let tier: Vec<_> = tier.iter().filter_map(url).take(left).collect();
            left -= tier.len();
            if !tier.is_empty() {
                tiers.push(tier);
            }
            if left == 0 {
                break;
            }
        }
    }
    if tiers.is_empty() {
        tiers.extend(file.get("announce").and_then(url).map(|url| vec![url]));
    }
    tiers
}

/// The URL of a tracker, as far as it may be one.
pub(crate) fn tracker_url(url: &[u8]) -> Option<String> {
    let url = Some(url).filter(|url| url.len() <= MAX_URL)?;
    let url = std::str::from_utf8(url).ok()?.trim();
    (!url.is_empty()).then(|| url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(fields: &str, length: u64, piece: u64) -> Vec<u8> {
        let hashes = "h".repeat(20 * length.div_ceil(piece) as usize);
        format!(
            "d{fields}4:name4:film12:piece lengthi{piece}e6:pieces{}:{hashes}e",
            hashes.len()
        )
        .into_bytes()
    }

    fn files(files: &str) -> Vec<u8> {
        info(&format!("5:filesl{files}e"), 40_000, 16384)
    }

    #[test]
    fn a_single_file_is_read() {
        let info = info("6:lengthi40000e", 40_000, 16384);
        let file = [
            b"d8:announce8:http://a4:info",
            &info[..],
            b"5:otheri1ee\r\n",
        ]
        .concat();
        let torrent = Torrent::parse(&file).unwrap();
        assert_eq!(torrent.info_bytes, info);
        assert_eq!(torrent.info_hash, info_hash(&info));
        assert_eq!(torrent.info, Info::parse(&info).unwrap());
        assert_eq!(torrent.trackers, [["http://a"]]);
        let info = torrent.info;
        assert_eq!((info.name.as_str(), info.length), ("film", 40_000));
        assert_eq!(*info.pieces, [[b'h'; 20]; 3]);
        assert!(!info.private);
        assert_eq!(
            info.files,
            [File {
                path: "film".to_string(),
                offset: 0,
                length: 40_000
            }]
        );
        assert_eq!(
            [0, 1, 2, 3, u32::MAX].map(|index| info.piece_size(index)),
            [Some(16384), Some(16384), Some(7232), None, None]
        );
    }

    /// The hash is of the bytes as written, so the order of keys must not be mended.
    #[test]
    fn the_hash_is_of_the_original_bytes() {
        let info = info("7:privatei1e6:lengthi1e", 1, 16384);
        let file = [b"d4:info", &info[..], b"e"].concat();
        let torrent = Torrent::parse(&file).unwrap();
        assert_eq!(torrent.info_hash, info_hash(&info));
        assert!(torrent.info.private);
        assert_eq!(
            info_hash(b"de").map(|byte| format!("{byte:02x}")).concat(),
            "600ccd1b71569232d01d110bc63e906beab04d8c"
        );
    }

    #[test]
    fn files_follow_each_other() {
        let info = Info::parse(&files(
            "d6:lengthi0e4:pathl1:aeed6:lengthi30000e4:pathl1:d1:beed6:lengthi10000e4:pathl1:cee",
        ))
        .unwrap();
        let read: Vec<_> = info
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.offset, file.length))
            .collect();
        assert_eq!(
            read,
            [("a", 0, 0), ("d/b", 0, 30_000), ("c", 30_000, 10_000)]
        );
    }

    #[test]
    fn paths_stay_inside_and_on_one_line() {
        for (path, safe) in [
            (&["..", "..", "etc", "passwd"][..], "_/_/etc/passwd"),
            (&["/etc/passwd"], "_etc_passwd"),
            (&["a\\..\\b"], "a_.._b"),
            (&[".", "", "x"], "_/_/x"),
            (&["a\r\nSet-Cookie: x\0"], "a__Set-Cookie: x_"),
            (&["a\u{85}b"], "a_b"),
            (&["Фильм ...", "..mkv"], "Фильм .../..mkv"),
        ] {
            let parts: String = path
                .iter()
                .map(|part| format!("{}:{part}", part.len()))
                .collect();
            let info = Info::parse(&files(&format!("d6:lengthi40000e4:pathl{parts}ee"))).unwrap();
            assert_eq!(info.files[0].path, safe, "{path:?}");
        }
        let hashes = "h".repeat(20);
        for (name, safe) in [("..", "_"), ("a/b", "a_b"), ("a\nb", "a_b")] {
            let info = Info::parse(
                format!(
                    "d6:lengthi1e4:name{}:{name}12:piece lengthi16384e6:pieces20:{hashes}e",
                    name.len()
                )
                .as_bytes(),
            )
            .unwrap();
            assert_eq!((&*info.name, &*info.files[0].path), (safe, safe));
        }
    }

    #[test]
    fn utf8_names_win_over_the_legacy_encoding() {
        let bytes = [
            b"d5:filesld6:lengthi1e4:pathl2:\xe0\xe1e10:path.utf-8l4:\xd0\xb0\xd0\xb1eee",
            &b"4:name1:\xff10:name.utf-82:\xd1\x84"[..],
            b"12:piece lengthi16384e6:pieces20:hhhhhhhhhhhhhhhhhhhhe",
        ]
        .concat();
        let info = Info::parse(&bytes).unwrap();
        assert_eq!((&*info.name, &*info.files[0].path), ("ф", "аб"));
    }

    #[test]
    fn what_does_not_add_up_is_refused() {
        let good = "6:lengthi40000e";
        assert!(Info::parse(&info(good, 40_000, 16384)).is_ok());
        for (case, bytes) in [
            ("no length", info("", 40_000, 16384)),
            ("negative length", info("6:lengthi-1e", 40_000, 16384)),
            ("zero length", info("6:lengthi0e", 0, 16384)),
            ("too few hashes", info("6:lengthi50000e", 40_000, 16384)),
            ("too many hashes", info("6:lengthi30000e", 40_000, 16384)),
            ("small piece", info(good, 40_000, 16383)),
            ("large piece", info(good, 40_000, (128 << 20) + 1)),
            ("piece above u32", info(good, 40_000, (1 << 32) + 16384)),
            (
                "sum overflows",
                files(&"d6:lengthi9223372036854775807e4:pathl1:aee".repeat(3)),
            ),
            ("no path", files("d6:lengthi40000ee")),
            ("empty path", files("d6:lengthi40000e4:pathlee")),
            ("path of numbers", files("d6:lengthi40000e4:pathli1eee")),
            ("file is a number", files("i1e")),
            ("no files", files("")),
            (
                "endless path",
                files(&format!(
                    "d6:lengthi40000e4:pathl{}ee",
                    "1:a".repeat(MAX_PATH)
                )),
            ),
            (
                "too many files",
                files(&"d6:lengthi1e4:pathl1:aee".repeat(MAX_FILES + 1)),
            ),
        ] {
            assert!(Info::parse(&bytes).is_err(), "{case}");
        }
        // Two folders to a file, none of them shared.
        let apart = |count: usize| {
            let file = |at| {
                let (one, other) = (format!("a{at}"), format!("b{at}"));
                let length = if at == 0 { 40_000 } else { 0 };
                let (one, other) = (
                    format!("{}:{one}", one.len()),
                    format!("{}:{other}", other.len()),
                );
                format!("d6:lengthi{length}e4:pathl{one}{other}1:cee")
            };
            Info::parse(&files(&(0..count).map(file).collect::<String>()))
        };
        assert!(apart(MAX_FOLDERS / 2).is_ok());
        assert_eq!(apart(MAX_FOLDERS / 2 + 1).err(), Some("too many folders"));
        let good = info(good, 40_000, 16384);
        for end in 0..good.len() {
            assert!(Info::parse(&good[..end]).is_err(), "cut at {end}");
        }
        assert!(Torrent::parse(&good).is_err(), "no info dictionary inside");
        assert!(Info::parse(&vec![b'd'; MAX_SIZE + 1]).is_err());
    }

    #[test]
    fn trackers_come_in_tiers() {
        let trackers = |fields: &str| {
            let info = info("6:lengthi1e", 1, 16384);
            let file = [b"d", fields.as_bytes(), b"4:info", &info, b"e"].concat();
            Torrent::parse(&file).unwrap().trackers
        };
        assert!(trackers("").is_empty());
        assert_eq!(
            trackers("8:announce1:a13:announce-listll1:b1:cel1:deli5eee"),
            [vec!["b", "c"], vec!["d"]]
        );
        assert_eq!(trackers("8:announce1:a13:announce-listllee"), [["a"]]);
        assert_eq!(trackers("8:announce1:a13:announce-list1:b"), [["a"]]);
        let many = format!("13:announce-listl{}e", "l1:a1:be".repeat(MAX_TRACKERS));
        assert_eq!(trackers(&many).concat().len(), MAX_TRACKERS);
    }
}
