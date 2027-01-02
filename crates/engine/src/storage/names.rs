//! The names under which the files of a torrent are stored. Those in the torrent are a stranger's:
//! they may be such as Windows has no files by, differ in nothing but case, or be too long. The
//! rules are the same everywhere, as folders are shared and moved.

use std::collections::{BTreeMap, BTreeSet};

use tsr_wire::link::hex;
use tsr_wire::torrent::Info;

/// The most bytes of a name most file systems have, less what is added to one that is taken.
const MAX_NAME: usize = 255 - 16;
/// An ending longer than this is part of the name.
const MAX_ENDING: usize = 16;

/// `name` as one that every system takes.
fn safe(name: &str) -> String {
    let name = clean(name);
    if name.len() <= MAX_NAME {
        return name;
    }
    let (stem, ending) = split(&name);
    let most = stem.floor_char_boundary(MAX_NAME - ending.len());
    let cut = format!("{}{ending}", stem[..most].trim_end());
    // What is left may be a name that is not to be: of dots and spaces alone it would be two dots,
    // which lead out of the folder. Only a dot at its end stays: files were stored so.
    let cleaned = clean(&cut);
    match cut.starts_with(&cleaned) {
        true => cut,
        false => cleaned,
    }
}

/// `name` without what no system lets a file be called, whatever its length.
fn clean(name: &str) -> String {
    let forbidden = |c: char| c.is_control() || "<>:\"/\\|?*".contains(c);
    let name = name.replace(forbidden, "_");
    let mut name = name.trim_end_matches(['.', ' ']).to_string();
    let device = name.split('.').next().unwrap_or_default().trim_end();
    let device = device.to_ascii_uppercase();
    let number = device
        .strip_prefix("COM")
        .or_else(|| device.strip_prefix("LPT"));
    let numbered = number.is_some_and(|number| {
        let mut number = number.chars();
        number.next().is_some_and(|c| "0123456789¹²³".contains(c)) && number.next().is_none()
    });
    let devices = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    if name.is_empty() || numbered || devices.contains(&device.as_str()) {
        name.insert(0, '_');
    }
    name
}

/// A name and its ending, with the dot.
fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && name.len() - dot <= MAX_ENDING => name.split_at(dot),
        _ => (name, ""),
    }
}

/// Whether `name` is one that [`tops`] gives: a single name, which leads neither up nor down.
pub fn is_top(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\\'])
}

fn last(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

/// The name for the only file of a torrent, or for the folder of its files: the first that is
/// free. The second is nobody else's.
pub fn tops(info: &Info, hash: &[u8; 20]) -> [String; 2] {
    let short = hex(&hash[..4]);
    let (name, second) = match info.files.as_slice() {
        [file] => {
            let name = safe(last(&file.path));
            let (stem, ending) = split(&name);
            let second = format!("{stem} [{short}]{ending}");
            (name, second)
        }
        _ => {
            let name = safe(&info.name);
            let second = format!("{name} [{short}]");
            (name, second)
        }
    };
    [name, second]
}

/// Where each file goes, below `top`, and how many folders there are by then. No two are the same
/// even where case is not told apart, and none is in the place of a folder of another.
pub fn paths(info: &Info, top: &str) -> impl Iterator<Item = (String, usize)> {
    // What is taken is known by the folder it is in and its name there. By whole paths a deep
    // one would be kept again for each of its folders, which is megabytes for a single file.
    let (mut files, mut folders) = (BTreeSet::new(), BTreeMap::new());
    let single = info.files.len() == 1;
    info.files.iter().enumerate().map(move |(at, file)| {
        let mut path = top.to_string();
        if single {
            return (path, 0);
        }
        let mut folder = 0;
        let mut parts = file.path.split('/').peekable();
        while let Some(part) = parts.next() {
            let mut name = safe(part);
            let is_file = parts.peek().is_none();
            let taken = |name: &str| {
                let key = (folder, name.to_lowercase());
                files.contains(&key) || is_file && folders.contains_key(&key)
            };
            if taken(&name) {
                name = safe(&format!("{at} {name}"));
            }
            while taken(&name) {
                name.insert(0, '_');
            }
            path.push('/');
            path.push_str(&name);
            let key = (folder, name.to_lowercase());
            if is_file {
                files.insert(key);
            } else {
                let next = folders.len() + 1;
                folder = *folders.entry(key).or_insert(next);
            }
        }
        (path, folders.len())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsr_wire::torrent::File;

    fn info(name: &str, files: &[&str]) -> Info {
        let file = |path: &&str| File {
            path: path.to_string(),
            offset: 0,
            length: 1,
        };
        Info {
            name: name.to_string(),
            length: 1,
            piece_length: 1,
            pieces: Box::default(),
            files: files.iter().map(file).collect(),
            private: false,
        }
    }

    fn laid(files: &[&str]) -> Vec<String> {
        let info = info("Top", files);
        paths(&info, "Top").map(|(path, _)| path).collect()
    }

    #[test]
    fn names_are_such_as_every_system_takes() {
        for (name, expected) in [
            ("Film (2026).mkv", "Film (2026).mkv"),
            ("Кто? Где: когда.mkv", "Кто_ Где_ когда.mkv"),
            ("..", "_"),
            ("", "_"),
            ("a/../b", "a_.._b"),
            ("C:\\x", "C__x"),
            ("CON", "_CON"),
            ("nul.tar.gz", "_nul.tar.gz"),
            ("com1 .txt", "_com1 .txt"),
            ("COM¹", "_COM¹"),
            ("console", "console"),
            ("com10", "com10"),
            ("ends. . ", "ends"),
            (".hidden", ".hidden"),
        ] {
            assert_eq!(safe(name), expected, "{name:?}");
        }
        let long = safe(&format!("{}.mkv", "я".repeat(300)));
        assert!(long.len() <= MAX_NAME && long.ends_with("я.mkv"), "{long}");
    }

    #[test]
    fn a_name_cut_short_leads_nowhere() {
        // Dots, then what is trimmed, then a letter past the limit: cut there, it was dots alone.
        for filler in [' ', '.', '\u{a0}', '\u{3000}'] {
            for dots in 0..4 {
                for length in MAX_NAME - 8..MAX_NAME + 24 {
                    let fill = (length - dots - 1) / filler.len_utf8();
                    let fill = filler.to_string().repeat(fill);
                    let name = format!("{}{fill}x", ".".repeat(dots));
                    let safe = safe(&name);
                    assert!(!matches!(safe.as_str(), "" | "." | ".."), "{name:?}");
                    assert!(!safe.ends_with(['.', ' ']), "{name:?}");
                    assert!(safe.len() <= MAX_NAME, "{name:?}");
                    assert_eq!(self::safe(&safe), safe, "{name:?}");
                }
            }
        }
        assert_eq!(safe(&format!("COM1{}x", " ".repeat(MAX_NAME))), "_COM1");
        // Another name than before would have what is stored downloaded again.
        let stored = format!("{}.", "я".repeat(119));
        assert_eq!(safe(&format!("{stored} {}", "ж".repeat(40))), stored);

        let up = format!("..{}x", " ".repeat(MAX_NAME - 2));
        let first = format!("{up}/{up}/config.json");
        let paths = paths(&info("Top", &[&first, "a"]), "Top");
        assert_eq!(paths, ["Top/_/_/config.json", "Top/a"]);
    }

    #[test]
    fn a_torrent_has_a_second_name() {
        let hash = [0xab; 20];
        let one = tops(&info("Folder", &["Film.mkv"]), &hash);
        assert_eq!(one, ["Film.mkv", "Film [abababab].mkv"]);
        let more = tops(&info("Show 1.5", &["a", "b"]), &hash);
        assert_eq!(more, ["Show 1.5", "Show 1.5 [abababab]"]);
    }

    #[test]
    fn no_two_files_share_a_place() {
        let files = ["a", "A", "a/b", "c/d", "c", "e?", "e*", "5 c"];
        let paths = laid(&files);
        let expected = [
            "Top/a",
            "Top/1 A",
            "Top/2 a/b",
            "Top/c/d",
            "Top/4 c",
            "Top/e_",
            "Top/6 e_",
            "Top/5 c",
        ];
        assert_eq!(paths, expected);
    }

    #[test]
    fn folders_of_one_name_in_different_places_are_different() {
        let files = ["a/x/f", "b/x/f", "B/X/F", "b/x", "a/x/g/f", "x", "x/f"];
        let paths = laid(&files);
        let expected = [
            "Top/a/x/f",
            "Top/b/x/f",
            "Top/B/X/2 F",
            "Top/b/3 x",
            "Top/a/x/g/f",
            "Top/x",
            "Top/6 x/f",
        ];
        assert_eq!(paths, expected);
    }
}
