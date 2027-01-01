//! Files of a torrent in a folder. All of this blocks. What is in the folder may be a stranger's:
//! nothing is followed out of it by a link, and no file is written that was not made here.

use std::ffi::OsStr;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::named;

/// The length of a file and when it was last changed: other than they were after our last write,
/// somebody else has changed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub length: u64,
    /// Nanoseconds since 1970.
    pub changed: u64,
}

impl Stamp {
    fn new(about: &Metadata) -> Stamp {
        let since = about.modified().ok();
        let since = since.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Stamp {
            length: about.len(),
            changed: since.map_or(0, |since| since.as_nanos() as u64),
        }
    }
}

/// Whether `part` names one thing in a folder. What leads up, nowhere or to another disk does not.
fn is_name(part: &str) -> bool {
    let mut parts = Path::new(part).components();
    let first = parts.next();
    parts.next().is_none()
        && matches!(first, Some(Component::Normal(name)) if name == OsStr::new(part))
}

/// Where a file is, if only folders lead to it. `make` those that are missing, but for the first:
/// that was claimed, so if it is gone, its disk is.
fn find(root: &Path, relative: &str, make: bool) -> io::Result<PathBuf> {
    let mut path = root.to_path_buf();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        // The path is made of what a stranger wrote, and the names here are the last to look at it.
        if !is_name(part) {
            let text = format!("{relative:?} does not stay in {}", root.display());
            return Err(io::Error::other(text));
        }
        path.push(part);
        if parts.peek().is_none() {
            break;
        }
        let about = match fs::symlink_metadata(&path) {
            Err(error)
                if error.kind() == ErrorKind::NotFound && make && path.parent() != Some(root) =>
            {
                fs::create_dir(&path).map_err(|error| named(&path, &error))?;
                continue;
            }
            about => about.map_err(|error| named(&path, &error))?,
        };
        if !about.is_dir() {
            let text = format!("{} is not a folder", path.display());
            return Err(io::Error::other(text));
        }
    }
    Ok(path)
}

/// Whether what was claimed is there. It is not made anew: what the notes tell of may come back with
/// its disk, and would have gaps for what was written meanwhile.
pub fn check(root: &Path, name: &str) -> io::Result<()> {
    let path = find(root, name, false)?;
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let text = format!(
                "{} is gone, is its disk mounted? To download it again, remove the torrent and \
                 add it anew",
                path.display()
            );
            Err(io::Error::other(text))
        }
        about => about.map(drop).map_err(|error| named(&path, &error)),
    }
}

/// Makes the file or the folder of a torrent by the first of these names that is free, and says
/// which that is.
pub fn claim(root: &Path, names: &[String; 2], single: bool) -> io::Result<String> {
    fs::create_dir_all(root).map_err(|error| named(root, &error))?;
    for name in names {
        let path = find(root, name, false)?;
        let made = match single {
            true => File::create_new(&path).map(drop),
            false => fs::create_dir(&path),
        };
        match made {
            Ok(()) => return Ok(name.clone()),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(named(&path, &error)),
        }
    }
    let path = root.join(&names[1]);
    let text = format!(
        "{} is taken: delete or move the copy that is there",
        path.display()
    );
    Err(io::Error::other(text))
}

/// What is known of a file made here. An error if something else is in its place.
pub fn stamp(root: &Path, relative: &str) -> io::Result<Stamp> {
    let path = find(root, relative, false)?;
    let about = fs::symlink_metadata(&path).map_err(|error| named(&path, &error))?;
    match about.is_file() {
        true => Ok(Stamp::new(&about)),
        false => {
            let text = format!("{} is not a file any more", path.display());
            Err(io::Error::other(text))
        }
    }
}

/// Makes a file.
pub fn create(root: &Path, relative: &str) -> io::Result<()> {
    let path = find(root, relative, true)?;
    match File::create_new(&path) {
        Ok(_) => Ok(()),
        // Made here right before a crash: nothing is lost with it in any case.
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            match fs::symlink_metadata(&path) {
                Ok(about) if about.is_file() && about.len() == 0 => Ok(()),
                _ => Err(io::Error::other(format!("{} is taken", path.display()))),
            }
        }
        Err(error) => Err(named(&path, &error)),
    }
}

/// Writes to a file made before.
pub fn write(root: &Path, relative: &str, at: u64, bytes: &[u8]) -> io::Result<()> {
    stamp(root, relative)?;
    let path = root.join(relative);
    let written = (|| {
        let mut file = OpenOptions::new().write(true).open(&path)?;
        file.seek(SeekFrom::Start(at))?;
        file.write_all(bytes)
    })();
    written.map_err(|error| named(&path, &error))
}

pub fn open(root: &Path, relative: &str) -> io::Result<File> {
    stamp(root, relative)?;
    let path = root.join(relative);
    File::open(&path).map_err(|error| named(&path, &error))
}

/// Reads all of `out`, if the file is still what it was.
pub fn read(file: &mut File, known: Option<Stamp>, at: u64, out: &mut [u8]) -> io::Result<()> {
    if known.is_some_and(|known| file.metadata().is_ok_and(|now| Stamp::new(&now) != known)) {
        return Err(ErrorKind::InvalidData.into());
    }
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(out)
}

/// Has the system write files to the disk, and the folders they are in.
pub fn sync(root: &Path, relative: &[&str]) -> io::Result<()> {
    for relative in relative {
        stamp(root, relative)?;
        let path = root.join(relative);
        let file = OpenOptions::new().write(true).open(&path);
        file.and_then(|file| file.sync_all())
            .map_err(|error| named(&path, &error))?;
        #[cfg(unix)]
        if let Some(folder) = path.parent() {
            File::open(folder)
                .and_then(|folder| folder.sync_all())
                .map_err(|error| named(folder, &error))?;
        }
    }
    Ok(())
}

/// Deletes files made here, then the folders left empty, but not `root`.
pub fn remove(root: &Path, relative: &[&str], folder: Option<&str>) -> io::Result<()> {
    let gone = |result: io::Result<()>| match result {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    };
    let mut inside = fs::read_dir(root).map_err(|error| named(root, &error))?;
    if !relative.is_empty() && inside.next().is_none() {
        let text = format!("{}: it is empty, is its disk mounted?", root.display());
        return Err(io::Error::other(text));
    }
    let mut folders: Vec<&str> = folder.into_iter().collect();
    for relative in relative {
        match find(root, relative, false) {
            // A link put in its place is removed, not what it leads to.
            Ok(path) => gone(fs::remove_file(&path)).map_err(|error| named(&path, &error))?,
            Err(error) => gone(Err(error))?,
        }
        let mut rest = *relative;
        while let Some((above, _)) = rest.rsplit_once('/') {
            folders.push(above);
            rest = above;
        }
    }
    folders.sort_unstable();
    folders.dedup();
    for folder in folders.iter().rev() {
        // Somebody else's files may be there.
        if find(root, folder, false).is_ok() {
            let _ = fs::remove_dir(root.join(folder));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    #[test]
    fn a_name_is_of_one_thing_in_a_folder() {
        for name in ["a", "a b.mkv", "..a", "a.", "_"] {
            assert!(is_name(name), "{name:?}");
        }
        for name in ["", ".", "..", "/", "/a", "a/", "a/b", "../a"] {
            assert!(!is_name(name), "{name:?}");
        }
        for name in ["C:", "C:x", "C:\\x", "a\\b", "\\a", "..\\a"] {
            assert_eq!(is_name(name), !cfg!(windows), "{name:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_written_through_a_link_nor_over_a_strangers_file() {
        let root = std::env::temp_dir().join(format!("tsr-folder-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (inside, outside) = (root.join("in"), root.join("out"));
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("film"), "theirs").unwrap();

        let names = ["Show".to_string(), "Show [1]".to_string()];
        assert_eq!(claim(&inside, &names, false).unwrap(), "Show");
        assert_eq!(claim(&inside, &names, false).unwrap(), "Show [1]");
        let taken = claim(&inside, &names, false).unwrap_err().to_string();
        assert!(taken.contains("Show [1] is taken: delete"), "{taken}");
        assert_eq!(fs::read_dir(&inside).unwrap().count(), 2);

        symlink(&outside, inside.join("Show/link")).unwrap();
        assert!(create(&inside, "Show/link/new").is_err());
        assert!(write(&inside, "Show/link/film", 0, b"ours").is_err());
        assert!(open(&inside, "Show/link/film").is_err());
        assert!(remove(&inside, &["Show/link/film"], None).is_err());
        symlink(outside.join("film"), inside.join("Show/film")).unwrap();
        assert!(create(&inside, "Show/film").is_err());
        assert!(write(&inside, "Show/film", 0, b"ours").is_err());
        fs::write(inside.join("Show/theirs"), "theirs").unwrap();
        assert!(create(&inside, "Show/theirs").is_err());

        create(&inside, "Show/s1/e1").unwrap();
        write(&inside, "Show/s1/e1", 2, b"ours").unwrap();
        assert_eq!(fs::read(inside.join("Show/s1/e1")).unwrap(), b"\0\0ours");
        remove(&inside, &["Show/s1/e1", "Show/film"], Some("Show")).unwrap();
        assert!(!inside.join("Show/s1").exists() && inside.join("Show/theirs").exists());
        assert_eq!(fs::read(outside.join("film")).unwrap(), b"theirs");
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_reached_by_a_path_that_leads_out() {
        let root = std::env::temp_dir().join(format!("tsr-folder-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (inside, outside) = (root.join("in"), root.join("out"));
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("film"), "theirs").unwrap();
        let names = ["Show".to_string(), "Show [1]".to_string()];
        assert_eq!(claim(&inside, &names, false).unwrap(), "Show");
        create(&inside, "Show/e1").unwrap();

        let film = outside.join("film");
        let film = film.to_str().unwrap();
        for path in [
            "Show/../../out/film",
            "../out/film",
            "Show/./../../out/film",
            film,
        ] {
            assert!(stamp(&inside, path).is_err(), "{path}");
            assert!(create(&inside, path).is_err(), "{path}");
            assert!(write(&inside, path, 0, b"ours").is_err(), "{path}");
            assert!(open(&inside, path).is_err(), "{path}");
            assert!(sync(&inside, &[path]).is_err(), "{path}");
            assert!(remove(&inside, &[path], None).is_err(), "{path}");
        }
        for path in [
            "Show/../../out/new",
            "Show/../../new/e1",
            "Show//e1",
            "Show/./e2",
            "",
        ] {
            assert!(create(&inside, path).is_err(), "{path}");
        }
        for name in ["..", "../out", ".", "", "Show/..", film] {
            assert!(check(&inside, name).is_err(), "{name}");
            let names = [name.to_string(), "../out/new".to_string()];
            assert!(claim(&inside, &names, true).is_err(), "{name}");
            assert!(remove(&inside, &[], Some(name)).is_ok(), "{name}");
        }
        assert_eq!(fs::read(outside.join("film")).unwrap(), b"theirs");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        assert_eq!(fs::read_dir(&inside).unwrap().count(), 1);
        assert_eq!(fs::read_dir(inside.join("Show")).unwrap().count(), 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
