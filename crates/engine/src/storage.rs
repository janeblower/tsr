//! Where the files of a torrent are stored for good: a folder or S3. What is stored is noted in a
//! file next to the torrent, never before it is true.

mod folder;
mod names;
mod s3;
#[cfg(test)]
mod stand;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Arguments;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use ring::digest;
use sha1::{Digest, Sha1};
use tokio::io::AsyncReadExt;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::{spawn_blocking, yield_now};
use tokio::time::{Instant, sleep, timeout};
use tsr_wire::bencode::{self, put_bytes, put_int};
use tsr_wire::torrent::Info;

pub use s3::{Bucket, Keys};

use crate::InfoHash;
use crate::cache::pieces_of;
use crate::file::replace;
use crate::log::Size;
use crate::task::Task;
use folder::Stamp;

/// Operations on the files of one torrent at a time. Each takes a thread.
const OPERATIONS: u32 = 4;
/// What is written to a file at a time, and sent to S3.
const WRITE: u64 = 1 << 20;
const SEND: u64 = 256 << 10;
/// What is read at a time for a reader. There are up to three of these: one being given, one that
/// waits for that and one being read.
const READ: u64 = 256 << 10;
/// S3 takes no smaller parts of a file, but for the last, and no more of them.
const MIN_PART: u64 = 5 << 20;
const MAX_PARTS: u64 = 10_000;
/// The most folders of a torrent, as many as it may have files. A few megabytes can name millions.
const MAX_FOLDERS: usize = 100_000;
/// How long a reader waits for the next part from S3, and for how long it retries: a player waits.
const ANSWER: Duration = Duration::from_secs(15);
const GIVE_UP: Duration = Duration::from_secs(30);
/// Notes about files, not units, have this bit.
const FILE: u32 = 1 << 31;

/// Where to store a torrent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// Below this folder.
    Folder(PathBuf),
    S3(Bucket),
}

/// What all that is stored in S3 shares.
#[derive(Default)]
pub struct Account {
    keys: RefCell<Keys>,
    /// The settings were changed: what has failed may work now.
    changed: Notify,
    /// The names given out: an object is there only when all of it has come.
    names: RefCell<BTreeSet<String>>,
}

impl Account {
    pub fn set_keys(&self, keys: Keys) {
        self.keys.replace(keys);
        self.changed.notify_waiters();
    }
}

/// A torrent that is stored, or is to be.
pub struct Storage {
    pub place: Place,
    /// The file with the notes.
    notes: PathBuf,
    account: Rc<Account>,
    record: RefCell<Record>,
    layout: RefCell<Option<Rc<Layout>>>,
    error: RefCell<Option<String>>,
    operations: Arc<Semaphore>,
    /// Files that were not what they were to be when they were read.
    doubted: RefCell<BTreeSet<u32>>,
    /// Bytes stored, and whether that is all.
    stored: Cell<u64>,
    whole: Cell<bool>,
}

/// What is noted of a torrent.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
struct Record {
    /// The file or the folder of the torrent. It is made by us.
    name: Option<String>,
    /// The length of a part in S3.
    part: u64,
    /// The units stored.
    saved: Vec<bool>,
    /// Noted since then, and lost in a power cut maybe.
    fresh: BTreeSet<u32>,
    /// The files made; in S3 those that are complete.
    made: Vec<bool>,
    /// What the parts of files in S3 are to name.
    uploads: BTreeMap<u32, String>,
    /// How the files that are complete were left.
    stamps: BTreeMap<u32, Stamp>,
}

/// How a torrent lies in its files.
pub struct Layout {
    info: Rc<Info>,
    /// Below the place, with `/`.
    paths: Vec<String>,
    /// What is written at a time, as offsets in the torrent: a piece, or a part of an object.
    pub units: Rc<[Range<u64>]>,
}

fn pack(bits: &[bool]) -> Vec<u8> {
    let byte = |bits: &[bool]| {
        let ones = bits.iter().zip(0..).filter(|(bit, _)| **bit);
        ones.fold(0, |byte, (_, at)| byte | 0x80 >> at)
    };
    bits.chunks(8).map(byte).collect()
}

fn unpack(bytes: &[u8]) -> Vec<bool> {
    let bits = bytes
        .iter()
        .flat_map(|byte| (0..8).map(move |at| byte << at & 0x80 != 0));
    bits.collect()
}

impl Record {
    fn encode(&self, stored: u64, whole: bool) -> Vec<u8> {
        let mut out = b"d".to_vec();
        put_bytes(&mut out, b"made");
        put_bytes(&mut out, &pack(&self.made));
        put_bytes(&mut out, b"name");
        put_bytes(
            &mut out,
            self.name.as_deref().unwrap_or_default().as_bytes(),
        );
        put_bytes(&mut out, b"part");
        put_int(&mut out, self.part as i64);
        put_bytes(&mut out, b"saved");
        put_bytes(&mut out, &pack(&self.saved));
        put_bytes(&mut out, b"stamps");
        out.push(b'l');
        for (&file, stamp) in &self.stamps {
            put_int(&mut out, file.into());
            put_int(&mut out, stamp.length as i64);
            put_int(&mut out, stamp.changed as i64);
        }
        out.push(b'e');
        put_bytes(&mut out, b"stored");
        put_int(&mut out, stored as i64);
        put_bytes(&mut out, b"uploads");
        out.push(b'l');
        for (&file, id) in &self.uploads {
            put_int(&mut out, file.into());
            put_bytes(&mut out, id.as_bytes());
        }
        out.push(b'e');
        put_bytes(&mut out, b"whole");
        put_int(&mut out, whole.into());
        out.push(b'e');
        out
    }

    /// Reads what was encoded, and the notes added to it since: units and files by their numbers.
    fn parse(bytes: &[u8]) -> Result<(Record, u64, bool), &'static str> {
        let (value, notes) = bencode::parse_prefix(bytes)?;
        let value = value.dict().ok_or("not a dictionary")?;
        let bytes = |name| value.get(name).and_then(bencode::Value::bytes);
        let int = |name| value.get(name).and_then(bencode::Value::int);
        let list = |name| {
            let list = value.get(name).and_then(bencode::Value::list);
            list.map(|list| list.iter().collect::<Vec<_>>())
                .unwrap_or_default()
        };
        let number = |value: bencode::Value<'_>| u64::try_from(value.int()?).ok();
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let stamps = list("stamps");
        let stamps = stamps.as_chunks::<3>().0.iter().filter_map(|stamp| {
            let (length, changed) = (number(stamp[1])?, number(stamp[2])?);
            let file = number(stamp[0])?.try_into().ok()?;
            Some((file, Stamp { length, changed }))
        });
        let uploads = list("uploads");
        let uploads =
            uploads.as_chunks::<2>().0.iter().filter_map(|pair| {
                Some((number(pair[0])?.try_into().ok()?, text(pair[1].bytes()?)))
            });
        let name = bytes("name").filter(|name| !name.is_empty()).map(text);
        // It was given out here as one name. Any other is of a file put in the place of the
        // notes, and leads to what is not ours.
        if name.as_deref().is_some_and(|name| !names::is_top(name)) {
            return Err("a name that leads elsewhere");
        }
        let mut record = Record {
            name,
            part: int("part").unwrap_or(0) as u64,
            saved: unpack(bytes("saved").ok_or("no list of what is stored")?),
            made: unpack(bytes("made").ok_or("no list of files")?),
            fresh: BTreeSet::new(),
            uploads: uploads.collect(),
            stamps: stamps.collect(),
        };
        // The last one may be cut short.
        for note in notes.as_chunks::<4>().0 {
            let note = u32::from_be_bytes(*note);
            let (list, at) = match note & FILE {
                0 => (&mut record.saved, note),
                _ => (&mut record.made, note & !FILE),
            };
            if let Some(known) = list.get_mut(at as usize) {
                if note & FILE == 0 && !*known {
                    record.fresh.insert(at);
                }
                *known = true;
            }
        }
        let stored = int("stored").and_then(|stored| stored.try_into().ok());
        Ok((record, stored.unwrap_or(0), int("whole") == Some(1)))
    }
}

fn add_note(path: &Path, note: u32) -> io::Result<()> {
    let mut file = OpenOptions::new().append(true).open(path)?;
    file.write_all(&note.to_be_bytes())?;
    match note & FILE {
        0 => Ok(()),
        // Without it a power cut would leave a file that nobody knows to be ours.
        _ => file.sync_data(),
    }
}

impl Layout {
    fn new(info: &Rc<Info>, name: &str, part: u64) -> Layout {
        let units = match part {
            0 => cut(0..info.length, info.piece_length.into()).collect(),
            _ => {
                let files = info.files.iter();
                let files = files.map(|file| file.offset..file.offset + file.length);
                files
                    .flat_map(|file| cut(file.clone(), part_of(part, file.end - file.start)))
                    .collect()
            }
        };
        Layout {
            info: Rc::clone(info),
            paths: names::paths(info, name).map(|(path, _)| path).collect(),
            units,
        }
    }

    fn file(&self, file: u32) -> Range<u64> {
        let file = &self.info.files[file as usize];
        file.offset..file.offset + file.length
    }

    /// The files some of these bytes are in, and what of them.
    fn split(&self, bytes: Range<u64>) -> impl Iterator<Item = (u32, Range<u64>)> {
        let files = &self.info.files;
        let first = files.partition_point(|file| file.offset + file.length <= bytes.start);
        (first..files.len())
            .map(|file| (file as u32, self.file(file as u32)))
            .take_while(move |(_, file)| file.start < bytes.end)
            .filter(|(_, file)| file.start < file.end)
            .map(move |(file, whole)| {
                let part = whole.start.max(bytes.start)..whole.end.min(bytes.end);
                (file, part)
            })
    }

    /// The units some of these bytes are in.
    fn units_in(&self, bytes: &Range<u64>) -> Range<usize> {
        let first = self.units.partition_point(|unit| unit.end <= bytes.start);
        let count = self.units[first..].partition_point(|unit| unit.start < bytes.end);
        first..first + count
    }
}

fn cut(bytes: Range<u64>, length: u64) -> impl Iterator<Item = Range<u64>> {
    let count = (bytes.end - bytes.start).div_ceil(length);
    (0..count).map(move |at| {
        let start = bytes.start + at * length;
        start..start.saturating_add(length).min(bytes.end)
    })
}

/// The length of the parts of a file in S3: larger if there would be too many.
fn part_of(part: u64, file: u64) -> u64 {
    part.max(file.div_ceil(MAX_PARTS).next_multiple_of(1 << 20))
}

/// Offsets in a file for those in the torrent.
fn within(bytes: &Range<u64>, file: &Range<u64>) -> Range<u64> {
    bytes.start - file.start..bytes.end - file.start
}

impl Storage {
    /// A torrent to be stored at a place. What was stored of it before is in the file `notes`, if
    /// there is one.
    pub fn open(place: Place, notes: PathBuf, account: Rc<Account>) -> io::Result<Storage> {
        let read = match fs::read(&notes) {
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            read => Some(read?),
        };
        let read = read.map(|bytes| Record::parse(&bytes)).transpose();
        let (mut record, stored, whole) = match read {
            Ok(read) => read.unwrap_or_default(),
            Err(error) => {
                // Its files stay as they are: the torrent gets others.
                crate::warning!("storage: {}: {error}", notes.display());
                Default::default()
            }
        };
        // Only S3 has parts. In a folder a unit is a piece, whatever the notes say.
        if matches!(place, Place::Folder(_)) {
            record.part = 0;
        }
        let storage = Storage {
            place,
            notes,
            account,
            record: RefCell::new(record),
            layout: RefCell::default(),
            error: RefCell::default(),
            operations: Arc::new(Semaphore::new(OPERATIONS as usize)),
            doubted: RefCell::default(),
            stored: Cell::new(stored),
            whole: Cell::new(whole),
        };
        if let Some(name) = storage.object() {
            storage.account.names.borrow_mut().insert(name);
        }
        Ok(storage)
    }

    /// The name given out for it in S3.
    fn object(&self) -> Option<String> {
        match &self.place {
            Place::Folder(_) => None,
            Place::S3(bucket) => {
                let name = self.record.borrow().name.clone()?;
                Some(format!("{} {}", bucket.endpoint, bucket.shown(&name)))
            }
        }
    }

    /// How the log names its torrent: by the start of the name of the notes, which is its hash.
    fn torrent(&self) -> String {
        let name = self.notes.file_stem().unwrap_or_default();
        name.to_string_lossy().chars().take(8).collect()
    }

    /// Bytes stored.
    pub fn stored(&self) -> u64 {
        self.stored.get()
    }

    pub fn is_whole(&self) -> bool {
        self.whole.get()
    }

    /// Why it does not go on, while it does not.
    pub fn error(&self) -> Option<String> {
        self.error.borrow().clone()
    }

    /// Remembers why the storage does not work, and logs it if the reason is new.
    pub fn fail(&self, what: Arguments<'_>, error: String) {
        if self.error.borrow().as_ref() != Some(&error) {
            crate::error!("storage {}: {what}: {error}", self.torrent());
        }
        self.error.replace(Some(error));
    }

    /// Forgets the error, and logs that it is over.
    pub fn goes_on(&self, name: &str) {
        if self.error.take().is_some() {
            crate::info!("storage {}: {name:?} works again", self.torrent());
        }
    }

    /// Waits after an error. New settings end the wait early.
    pub async fn wait(&self, pause: Duration) {
        let _ = timeout(pause, self.account.changed.notified()).await;
    }

    /// The file or the folder of the torrent, or where it is going to be.
    pub fn location(&self) -> String {
        let record = self.record.borrow();
        match (&self.place, &record.name) {
            (Place::Folder(root), None) => root.display().to_string(),
            (Place::Folder(root), Some(name)) => root.join(name).display().to_string(),
            (Place::S3(bucket), name) => bucket.shown(name.as_deref().unwrap_or_default()),
        }
    }

    pub fn layout(&self) -> Option<Rc<Layout>> {
        self.layout.borrow().clone()
    }

    /// Forgets what is only of use while the torrent is open.
    pub fn rest(&self) {
        self.layout.take();
    }

    /// Whether something was stored since the last [`Storage::snapshot`].
    pub fn has_news(&self) -> bool {
        !self.record.borrow().fresh.is_empty()
    }

    /// Does something that blocks, as one of a few.
    async fn block<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        block(&self.operations, 1, work).await
    }

    /// Waits for what was begun by a task that was stopped or has failed since, and learns which
    /// files that has made: only the notes say so.
    async fn settle(&self) -> io::Result<()> {
        let notes = self.notes.clone();
        let read = move || match fs::read(&notes) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            read => read.map_err(|error| named(&notes, &error)),
        };
        let bytes = block(&self.operations, OPERATIONS, read).await?;
        if let (Place::Folder(_), Ok((noted, ..))) = (&self.place, Record::parse(&bytes)) {
            let mut record = self.record.borrow_mut();
            for (made, noted) in record.made.iter_mut().zip(noted.made) {
                *made |= noted;
            }
        }
        Ok(())
    }

    /// Finds out what of the torrent is stored, and makes a place for it if there is none. Says
    /// how it lies there, which units are stored and which pieces can be read.
    pub async fn prepare(
        &self,
        info: &Rc<Info>,
        hash: &InfoHash,
    ) -> io::Result<(Rc<Layout>, Vec<bool>, Vec<bool>)> {
        self.settle().await?;
        if self.record.borrow().name.is_none() {
            self.claim(info, hash).await?;
        }
        let layout = {
            let record = self.record.borrow();
            let name = record.name.as_deref().unwrap_or_default();
            Rc::new(Layout::new(info, name, record.part))
        };
        {
            let mut record = self.record.borrow_mut();
            let units = layout.units.len();
            record.saved.resize(units, false);
            record.fresh.retain(|unit| (*unit as usize) < units);
            record.made.resize(info.files.len(), false);
        }
        *self.layout.borrow_mut() = Some(Rc::clone(&layout));
        match &self.place {
            Place::Folder(root) => self.check_folder(root, &layout).await?,
            Place::S3(bucket) => self.check_bucket(bucket, &layout).await?,
        }
        self.doubted.borrow_mut().clear();
        let record = self.record.borrow();
        let pieces = 0..info.pieces.len() as u32;
        let readable = pieces.map(|piece| self.is_readable(&layout, &record, piece));
        let readable = readable.collect();
        let saved = record.saved.clone();
        drop(record);
        Ok((layout, saved, readable))
    }

    fn is_readable(&self, layout: &Layout, record: &Record, piece: u32) -> bool {
        match self.place {
            Place::Folder(_) => record.saved[piece as usize],
            Place::S3(_) => {
                let start = u64::from(piece) * u64::from(layout.info.piece_length);
                let end = start + u64::from(layout.info.piece_size(piece).unwrap_or(0));
                let mut files = layout.split(start..end);
                files.all(|(file, _)| record.made[file as usize])
            }
        }
    }

    /// Finds a name nobody has taken.
    async fn claim(&self, info: &Rc<Info>, hash: &InfoHash) -> io::Result<()> {
        // Only what is new is refused: what was stored before is to be found and deleted.
        if names::paths(info, "").any(|(_, folders)| folders > MAX_FOLDERS) {
            return Err(io::Error::other("the torrent has too many folders"));
        }
        let names = names::tops(info, hash);
        let single = info.files.len() == 1;
        let (name, part) = match &self.place {
            Place::Folder(root) => {
                let root = root.clone();
                let claim = move || folder::claim(&root, &names, single);
                (self.block(claim).await?, 0)
            }
            Place::S3(bucket) => {
                let mut free = None;
                for name in &names {
                    let given = format!("{} {}", bucket.endpoint, bucket.shown(name));
                    if self.account.names.borrow().contains(&given) {
                        continue;
                    }
                    let keys = self.account.keys.borrow().clone();
                    let slash = if single { "" } else { "/" };
                    let taken = bucket.is_taken(&keys, &format!("{name}{slash}")).await?;
                    // Another torrent may have taken it meanwhile.
                    if !taken && self.account.names.borrow_mut().insert(given) {
                        free = Some(name.clone());
                        break;
                    }
                }
                let free = free.ok_or_else(|| {
                    let name = bucket.shown(&names[1]);
                    let text = format!("{name} is taken: delete or move the copy that is there");
                    io::Error::other(text)
                })?;
                let piece = u64::from(info.piece_length);
                (free, MIN_PART.next_multiple_of(piece))
            }
        };
        let claimed = name.clone();
        {
            let mut record = self.record.borrow_mut();
            *record = Record {
                name: Some(name),
                part,
                saved: Vec::new(),
                // The only file is made with its name.
                made: vec![single && part == 0],
                ..Record::default()
            };
        }
        let saved = self.save_record(false).await;
        if saved.is_err() {
            if let Some(object) = self.object() {
                self.account.names.borrow_mut().remove(&object);
            }
            self.record.take();
            if let Place::Folder(root) = &self.place {
                // Without a note a restart would take it for a file of somebody else.
                let root = root.clone();
                let undo = move || match single {
                    true => folder::remove(&root, &[&claimed], None),
                    false => folder::remove(&root, &[], Some(&claimed)),
                };
                let _ = self.block(undo).await;
            }
        }
        saved
    }

    /// Writes down all that is known, and whether the torrent is `whole`: only then it is.
    async fn save_record(&self, whole: bool) -> io::Result<()> {
        // If it cannot be written down, what is missing is still to come.
        self.whole.set(whole && self.whole.get());
        let bytes = {
            let record = self.record.borrow();
            record.encode(self.stored.get(), whole)
        };
        let notes = self.notes.clone();
        self.block(move || {
            // A full or read-only disk must not keep a stored torrent from being played.
            if fs::read(&notes).is_ok_and(|old| old == bytes) {
                return Ok(());
            }
            let replaced = replace(&notes, &bytes);
            replaced.map_err(|error| named(&notes, &error))
        })
        .await?;
        self.whole.set(whole);
        Ok(())
    }

    async fn check_folder(&self, root: &Path, layout: &Rc<Layout>) -> io::Result<()> {
        let made = self.record.borrow().made.clone();
        let made = made.into_iter().zip(0..).filter(|(made, _)| *made);
        let made: Vec<u32> = made.map(|(_, file)| file).collect();
        let paths: Vec<String> = made
            .iter()
            .map(|&file| layout.paths[file as usize].clone())
            .collect();
        let name = self.record.borrow().name.clone().unwrap_or_default();
        let from = root.to_path_buf();
        let look = move || {
            folder::check(&from, &name)?;
            let stamps = paths.iter().map(|path| match folder::stamp(&from, path) {
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    // If it cannot be made, writing to it says so; the others can be read.
                    let _ = folder::create(&from, path);
                    Ok(None)
                }
                stamp => stamp.map(Some),
            });
            stamps.collect::<io::Result<Vec<_>>>()
        };
        let stamps = self.block(look).await?;
        {
            let mut record = self.record.borrow_mut();
            let record = &mut *record;
            for (&file, now) in made.iter().zip(&stamps) {
                let bytes = layout.file(file);
                let units = layout.units_in(&bytes);
                let length = now.map_or(0, |now| now.length);
                for unit in units.clone().filter(|_| bytes.start < bytes.end) {
                    let end = layout.units[unit].end.min(bytes.end) - bytes.start;
                    record.saved[unit] &= end <= length;
                }
                let known = record.stamps.remove(&file);
                let doubted = self.doubted.borrow().contains(&file);
                if doubted || known.is_some() && known != *now {
                    record.fresh.extend(units.map(|unit| unit as u32));
                }
            }
            for (file, made) in (0..).zip(&record.made) {
                let bytes = layout.file(file);
                if !made && bytes.start < bytes.end {
                    record.saved[layout.units_in(&bytes)].fill(false);
                }
            }
        }
        // `fresh` is cleared only at the end, so that a failed attempt is made again.
        let doubtful = self.record.borrow().fresh.clone();
        for unit in doubtful {
            if self.record.borrow().saved[unit as usize] {
                let right = self.is_right(root, layout, unit).await?;
                self.record.borrow_mut().saved[unit as usize] = right;
            }
        }
        for file in 0..layout.info.files.len() as u32 {
            self.stamp(root, layout, file).await?;
        }
        self.record.borrow_mut().fresh.clear();
        Ok(())
    }

    /// Whether a piece is stored as it is to be.
    async fn is_right(&self, root: &Path, layout: &Layout, piece: u32) -> io::Result<bool> {
        let mut sha1 = Sha1::new();
        for bytes in cut(layout.units[piece as usize].clone(), WRITE) {
            let parts = self.parts(layout, bytes);
            let root = root.to_path_buf();
            let read = move || {
                for (path, part) in parts {
                    let mut bytes = vec![0; (part.end - part.start) as usize];
                    let mut file = folder::open(&root, &path)?;
                    folder::read(&mut file, None, part.start, &mut bytes)?;
                    sha1.update(&bytes);
                }
                Ok(sha1)
            };
            sha1 = match self.block(read).await {
                Ok(sha1) => sha1,
                Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(false),
                Err(error) => return Err(error),
            };
        }
        let hash: [u8; 20] = sha1.finalize().into();
        Ok(hash == layout.info.pieces[piece as usize])
    }

    /// The paths of files and what of them these bytes are.
    fn parts(&self, layout: &Layout, bytes: Range<u64>) -> Vec<(String, Range<u64>)> {
        let split = layout.split(bytes).map(|(file, part)| {
            let path = layout.paths[file as usize].clone();
            (path, within(&part, &layout.file(file)))
        });
        split.collect()
    }

    /// Notes how a file was left, once all of it is there.
    async fn stamp(&self, root: &Path, layout: &Layout, file: u32) -> io::Result<()> {
        let done = {
            let record = self.record.borrow();
            let bytes = layout.file(file);
            record.made[file as usize]
                && !record.stamps.contains_key(&file)
                && bytes.start < bytes.end
                && record.saved[layout.units_in(&bytes)].iter().all(|it| *it)
        };
        if done {
            let (root, path) = (root.to_path_buf(), layout.paths[file as usize].clone());
            let stamp = self.block(move || folder::stamp(&root, &path)).await?;
            self.record.borrow_mut().stamps.insert(file, stamp);
        }
        Ok(())
    }

    async fn check_bucket(&self, bucket: &Bucket, layout: &Rc<Layout>) -> io::Result<()> {
        self.record.borrow_mut().fresh.clear();
        for file in 0..layout.info.files.len() as u32 {
            let bytes = layout.file(file);
            if bytes.start == bytes.end {
                continue;
            }
            let units = layout.units_in(&bytes);
            let name = &layout.paths[file as usize];
            let keys = self.account.keys.borrow().clone();
            let (made, upload) = {
                let record = self.record.borrow();
                let upload = record.uploads.get(&file).cloned();
                (record.made[file as usize], upload)
            };
            let is_there = async || {
                let length = bucket.length(&keys, name).await?;
                io::Result::Ok(length == Some(bytes.end - bytes.start))
            };
            if made {
                let gone = self.doubted.borrow().contains(&file) && !is_there().await?;
                let mut record = self.record.borrow_mut();
                record.made[file as usize] = !gone;
                record.saved[units].fill(!gone);
                continue;
            }
            self.record.borrow_mut().saved[units.clone()].fill(false);
            let Some(id) = upload else {
                continue;
            };
            match bucket.parts(&keys, name, &id).await {
                Ok(parts) => {
                    let mut record = self.record.borrow_mut();
                    for part in parts {
                        let unit = units.start + (part.number as usize).saturating_sub(1);
                        let unit = Some(unit).filter(|unit| units.contains(unit));
                        if let Some(unit) = unit {
                            let wanted = &layout.units[unit];
                            record.saved[unit] = part.size == wanted.end - wanted.start;
                        }
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    // It was completed right before a crash, or somebody has dropped the parts.
                    let is_there = is_there().await?;
                    let mut record = self.record.borrow_mut();
                    record.uploads.remove(&file);
                    record.made[file as usize] = is_there;
                    record.saved[units.clone()].fill(is_there);
                }
                Err(error) => return Err(error),
            }
            self.complete(bucket, layout, file).await?;
        }
        Ok(())
    }

    /// Puts a file in S3 together once all its parts are there.
    async fn complete(&self, bucket: &Bucket, layout: &Layout, file: u32) -> io::Result<()> {
        let units = layout.units_in(&layout.file(file));
        let id = {
            let record = self.record.borrow();
            let all = record.saved[units.clone()].iter().all(|it| *it);
            let id = record.uploads.get(&file).cloned();
            id.filter(|_| all && !record.made[file as usize])
        };
        let Some(id) = id else {
            return Ok(());
        };
        let name = &layout.paths[file as usize];
        let keys = self.account.keys.borrow().clone();
        let mut parts = bucket.parts(&keys, name, &id).await?;
        parts.retain(|part| (1..=units.len()).contains(&(part.number as usize)));
        parts.sort_by_key(|part| part.number);
        if parts.len() != units.len() {
            return Err(io::Error::other("S3: parts of a file are gone"));
        }
        bucket.complete(&keys, name, &id, &parts).await?;
        {
            let mut record = self.record.borrow_mut();
            record.made[file as usize] = true;
            record.uploads.remove(&file);
        }
        self.save_record(false).await
    }

    /// Stores a unit of a torrent, taking its bytes from `source` as long as that has them. Says
    /// whether it had all.
    pub async fn write(
        &self,
        layout: &Rc<Layout>,
        unit: usize,
        source: impl Fn(Range<u64>) -> Option<Vec<u8>>,
    ) -> io::Result<bool> {
        let bytes = layout.units[unit].clone();
        match &self.place {
            Place::Folder(root) => {
                for bytes in cut(bytes.clone(), WRITE) {
                    let Some(data) = source(bytes.clone()) else {
                        return Ok(false);
                    };
                    self.write_files(root, layout, bytes, data).await?;
                }
            }
            Place::S3(bucket) => {
                if !self.send(bucket, layout, unit, source).await? {
                    return Ok(false);
                }
            }
        }
        {
            let mut record = self.record.borrow_mut();
            record.saved[unit] = true;
            record.fresh.insert(unit as u32);
        }
        self.stored.set(self.stored.get() + bytes.end - bytes.start);
        let notes = self.notes.clone();
        self.block(move || add_note(&notes, unit as u32)).await?;
        let files: Vec<u32> = layout.split(bytes).map(|(file, _)| file).collect();
        for file in files {
            match &self.place {
                Place::Folder(root) => self.stamp(root, layout, file).await?,
                Place::S3(bucket) => self.complete(bucket, layout, file).await?,
            }
        }
        Ok(true)
    }

    async fn write_files(
        &self,
        root: &Path,
        layout: &Layout,
        bytes: Range<u64>,
        data: Vec<u8>,
    ) -> io::Result<()> {
        let files: Vec<u32> = layout.split(bytes.clone()).map(|(file, _)| file).collect();
        let parts: Vec<_> = {
            let record = self.record.borrow();
            let parts = self.parts(layout, bytes).into_iter().zip(&files);
            parts
                .map(|((path, part), &file)| (path, part, file, record.made[file as usize]))
                .collect()
        };
        let (root, notes) = (root.to_path_buf(), self.notes.clone());
        self.block(move || {
            let mut left = data.as_slice();
            for (path, part, file, made) in parts {
                if !made {
                    folder::create(&root, &path)?;
                    add_note(&notes, file | FILE)?;
                }
                let (now, rest) = left.split_at((part.end - part.start) as usize);
                folder::write(&root, &path, part.start, now)?;
                left = rest;
            }
            Ok(())
        })
        .await?;
        let mut record = self.record.borrow_mut();
        for file in files {
            record.made[file as usize] = true;
        }
        Ok(())
    }

    async fn send(
        &self,
        bucket: &Bucket,
        layout: &Layout,
        unit: usize,
        source: impl Fn(Range<u64>) -> Option<Vec<u8>>,
    ) -> io::Result<bool> {
        let bytes = layout.units[unit].clone();
        let Some((file, _)) = layout.split(bytes.clone()).next() else {
            return Ok(false);
        };
        let units = layout.units_in(&layout.file(file));
        let name = &layout.paths[file as usize];
        let keys = self.account.keys.borrow().clone();
        let mut part = None;
        if units.len() > 1 {
            let known = self.record.borrow().uploads.get(&file).cloned();
            let id = match known {
                Some(id) => id,
                None => {
                    let id = bucket.begin(&keys, name).await?;
                    let uploads = &mut self.record.borrow_mut().uploads;
                    uploads.insert(file, id.clone());
                    id
                }
            };
            // What the parts name is written down before the first of them is sent.
            let begun = self.record.borrow().saved[units.clone()].contains(&true);
            if !begun {
                self.save_record(false).await?;
            }
            part = Some(((unit - units.start + 1) as u32, id));
        }
        let mut hash = None;
        if bucket.wants_hash() {
            let mut sha256 = digest::Context::new(&digest::SHA256);
            for bytes in cut(bytes.clone(), SEND) {
                let Some(data) = source(bytes) else {
                    return Ok(false);
                };
                sha256.update(&data);
                yield_now().await;
            }
            hash = Some(sha256.finish());
        }
        let length = bytes.end - bytes.start;
        let named = part.as_ref().map(|(number, id)| (*number, id.as_str()));
        let mut upload = bucket.put(&keys, name, named, length, hash).await?;
        for bytes in cut(bytes, SEND) {
            let Some(data) = source(bytes) else {
                return Ok(false);
            };
            if let Err(error) = upload.write(&data).await {
                // A server that hangs up may have sent the reason before.
                let said = match error.kind() {
                    ErrorKind::TimedOut => None,
                    _ => upload.finish().await.err(),
                };
                return Err(said.unwrap_or(error));
            }
        }
        upload.finish().await?;
        if units.len() == 1 {
            self.record.borrow_mut().made[file as usize] = true;
            let notes = self.notes.clone();
            self.block(move || add_note(&notes, file | FILE)).await?;
        }
        Ok(true)
    }

    /// Makes the files with nothing in them, once the others are there.
    pub async fn finish(&self, layout: &Rc<Layout>) -> io::Result<()> {
        for (file, path) in (0..).zip(&layout.paths) {
            let bytes = layout.file(file);
            if bytes.start < bytes.end || self.record.borrow().made[file as usize] {
                continue;
            }
            match &self.place {
                Place::Folder(root) => {
                    let (root, path) = (root.clone(), path.clone());
                    self.block(move || folder::create(&root, &path)).await?;
                }
                Place::S3(bucket) => {
                    let keys = self.account.keys.borrow().clone();
                    let hash = digest::digest(&digest::SHA256, b"");
                    let upload = bucket.put(&keys, path, None, 0, Some(hash)).await?;
                    upload.finish().await?;
                }
            }
            self.record.borrow_mut().made[file as usize] = true;
        }
        self.snapshot().await
    }

    /// Has all that is stored survive a power cut, and writes that down.
    pub async fn snapshot(&self) -> io::Result<()> {
        let Some(layout) = self.layout() else {
            return Ok(());
        };
        if let Place::Folder(root) = &self.place {
            let fresh = self.record.borrow().fresh.clone();
            let files: BTreeSet<u32> = fresh
                .iter()
                .flat_map(|&unit| layout.split(layout.units[unit as usize].clone()))
                .map(|(file, _)| file)
                .collect();
            for file in files {
                let (root, path) = (root.clone(), layout.paths[file as usize].clone());
                self.block(move || folder::sync(&root, &[&path])).await?;
            }
        }
        let whole = {
            let mut record = self.record.borrow_mut();
            record.fresh.clear();
            let saved = layout.units.iter().zip(&record.saved);
            let saved = saved.filter(|(_, saved)| **saved);
            self.stored
                .set(saved.map(|(unit, _)| unit.end - unit.start).sum());
            record.saved.iter().all(|it| *it) && record.made.iter().all(|it| *it)
        };
        self.save_record(whole).await
    }

    /// The pieces that can be read now that a unit is stored.
    pub fn readable(&self, layout: &Layout, unit: usize) -> Vec<u32> {
        let record = self.record.borrow();
        let bytes = match self.place {
            Place::Folder(_) => layout.units[unit].clone(),
            // All of a file at once.
            Place::S3(_) => match layout.split(layout.units[unit].clone()).next() {
                Some((file, _)) if record.made[file as usize] => layout.file(file),
                _ => return Vec::new(),
            },
        };
        let pieces = pieces_of(&bytes, layout.info.piece_length.into());
        pieces
            .filter(|&piece| self.is_readable(layout, &record, piece))
            .collect()
    }

    /// The file with this place in the torrent is not what was stored. Says which pieces that
    /// makes unreadable until it was looked at.
    pub fn doubt(&self, at: u64) -> Range<u32> {
        let Some(layout) = self.layout() else {
            return 0..0;
        };
        let Some((file, _)) = layout.split(at..at + 1).next() else {
            return 0..0;
        };
        self.doubted.borrow_mut().insert(file);
        self.whole.set(false);
        pieces_of(&layout.file(file), layout.info.piece_length.into())
    }

    /// Reads a part of the torrent that is stored, a little ahead of who takes it.
    pub fn read(self: &Rc<Self>, layout: Rc<Layout>, bytes: Range<u64>) -> Reading {
        let (to, from) = mpsc::channel(1);
        let storage = Rc::clone(self);
        // Who takes less at a time does so all the time.
        if bytes.end - bytes.start > READ {
            crate::debug!(
                "storage {}: {} are read from place {}",
                self.torrent(),
                Size(bytes.end - bytes.start),
                bytes.start
            );
        }
        let spare = Rc::<Cell<Vec<u8>>>::default();
        let used = Rc::clone(&spare);
        let task = Task::spawn(async move {
            if let Err(error) = storage.pump(&layout, bytes, &to, &used).await {
                let _ = to.send(Err(error)).await;
            }
        });
        Reading {
            from,
            spare,
            _task: task,
        }
    }

    async fn pump(
        &self,
        layout: &Layout,
        bytes: Range<u64>,
        to: &mpsc::Sender<io::Result<Vec<u8>>>,
        spare: &Cell<Vec<u8>>,
    ) -> io::Result<()> {
        for (file, part) in layout.split(bytes) {
            let whole = layout.file(file);
            let part = within(&part, &whole);
            let path = &layout.paths[file as usize];
            match &self.place {
                Place::Folder(root) => {
                    let known = self.record.borrow().stamps.get(&file).copied();
                    self.pump_file(root, path, known, part, to, spare).await?;
                }
                Place::S3(bucket) => {
                    let length = whole.end - whole.start;
                    self.pump_object(bucket, path, length, part, to, spare)
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn pump_file(
        &self,
        root: &Path,
        path: &str,
        known: Option<Stamp>,
        part: Range<u64>,
        to: &mpsc::Sender<io::Result<Vec<u8>>>,
        spare: &Cell<Vec<u8>>,
    ) -> io::Result<()> {
        let (root, path) = (root.to_path_buf(), path.to_string());
        let mut file = self.block(move || folder::open(&root, &path)).await?;
        for bytes in cut(part, READ) {
            let mut out = spare.take();
            let read = move || {
                out.resize((bytes.end - bytes.start) as usize, 0);
                folder::read(&mut file, known, bytes.start, &mut out)?;
                Ok((file, out))
            };
            let out;
            (file, out) = self.block(read).await?;
            to.send(Ok(out)).await.map_err(io::Error::other)?;
        }
        Ok(())
    }

    async fn pump_object(
        &self,
        bucket: &Bucket,
        name: &str,
        length: u64,
        part: Range<u64>,
        to: &mpsc::Sender<io::Result<Vec<u8>>>,
        spare: &Cell<Vec<u8>>,
    ) -> io::Result<()> {
        let mut body = None;
        let mut failed = 0;
        for bytes in cut(part, READ) {
            let mut out = spare.take();
            out.resize((bytes.end - bytes.start) as usize, 0);
            let since = Instant::now();
            loop {
                let read = async {
                    let mut open = match body.take() {
                        Some(open) => open,
                        None => {
                            let keys = self.account.keys.borrow().clone();
                            bucket.get(&keys, name, bytes.start, length).await?
                        }
                    };
                    let read = open.read_exact(&mut out).await;
                    read.map_err(|error| bucket.at(&error))?;
                    io::Result::Ok(open)
                };
                let read = async { Ok(read.await) };
                match bucket.within(ANSWER, read).await.flatten() {
                    Ok(open) => {
                        (body, failed) = (Some(open), 0);
                        break;
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            ErrorKind::NotFound | ErrorKind::PermissionDenied
                        ) || since.elapsed() >= GIVE_UP =>
                    {
                        return Err(error);
                    }
                    Err(error) => {
                        crate::debug!("storage {}: asked again: {error}", self.torrent());
                        sleep(Duration::from_millis(250 << failed)).await;
                        failed = (failed + 1).min(4);
                    }
                }
            }
            to.send(Ok(out)).await.map_err(io::Error::other)?;
        }
        Ok(())
    }

    /// Whether an error of reading means that the files are not what they were, so that they are
    /// to be looked at. Else it is the way to them that fails.
    pub fn is_lost(&self, error: &io::Error) -> bool {
        matches!(self.place, Place::Folder(_)) || error.kind() == ErrorKind::NotFound
    }

    /// Deletes what was stored, as far as it was stored by us. Nothing may use the storage by
    /// then.
    pub async fn delete(&self, info: &Rc<Info>, what: Delete) -> Result<(), String> {
        self.settle().await.map_err(|error| error.to_string())?;
        let record = self.record.borrow().clone();
        let Some(name) = &record.name else {
            return Ok(());
        };
        let layout = Layout::new(info, name, record.part);
        let made = |file: usize| record.made.get(file) == Some(&true);
        let deleted = match &self.place {
            Place::Folder(_) if what == Delete::Uploads => Ok(()),
            Place::Folder(root) => {
                let files = (0..layout.paths.len()).filter(|&file| made(file));
                let paths: Vec<_> = files.map(|file| layout.paths[file].clone()).collect();
                let folder = (info.files.len() > 1).then(|| name.clone());
                let (root, sign) = (root.clone(), self.sign());
                let work = move || {
                    let paths: Vec<_> = paths.iter().map(String::as_str).collect();
                    // Until the notes are gone, or the next try would take an empty folder for that
                    // of a disk that is away. A full disk is no reason to keep what fills it.
                    if fs::read_dir(&root).is_ok_and(|mut inside| inside.next().is_some()) {
                        let _ = fs::File::create_new(root.join(&sign));
                    }
                    folder::remove(&root, &paths, folder.as_deref())
                };
                block(&self.operations, OPERATIONS, work).await
            }
            Place::S3(bucket) => {
                let keys = self.account.keys.borrow().clone();
                let delete = async {
                    for (file, path) in layout.paths.iter().enumerate() {
                        let id = record.uploads.get(&(file as u32));
                        // One with no parts any more was completed right before.
                        let completed = match id {
                            Some(id) => !bucket.abort(&keys, path, id).await?,
                            None => made(file),
                        };
                        if completed && what == Delete::All {
                            bucket.delete(&keys, path).await?;
                        }
                    }
                    Ok(())
                };
                delete.await
            }
        };
        deleted.map_err(|error| error.to_string())
    }

    /// Forgets what was stored; the files stay. The torrent is gone.
    pub async fn forget(&self) {
        let notes = self.notes.clone();
        let sign = match &self.place {
            Place::Folder(root) => Some(root.join(self.sign())),
            Place::S3(_) => None,
        };
        let work = move || {
            fs::remove_file(notes)?;
            sign.map_or(Ok(()), fs::remove_file)
        };
        let _ = block(&self.operations, OPERATIONS, work).await;
    }

    /// The file that tells, while the torrent is being deleted, that its disk is there.
    fn sign(&self) -> String {
        format!(".tsr-{}", self.torrent())
    }
}

/// What of a torrent is not to stay stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delete {
    /// Parts of files in S3 that are not whole: nobody sees them there or can use them, but they
    /// are paid for.
    Uploads,
    All,
}

impl Drop for Storage {
    fn drop(&mut self) {
        if let Some(name) = self.object() {
            self.account.names.borrow_mut().remove(&name);
        }
    }
}

async fn block<T: Send + 'static>(
    operations: &Arc<Semaphore>,
    count: u32,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let turn = Arc::clone(operations).acquire_many_owned(count).await;
    let turn: OwnedSemaphorePermit = turn.map_err(io::Error::other)?;
    let work = move || {
        // It goes on when nobody waits for it any more.
        let _turn = turn;
        work()
    };
    spawn_blocking(work).await?
}

fn named(path: &Path, error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

/// What a reader gets of what is stored.
pub struct Reading {
    pub from: mpsc::Receiver<io::Result<Vec<u8>>>,
    /// The memory of what was given, for what is read next.
    pub spare: Rc<Cell<Vec<u8>>>,
    _task: Task,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_add_to_what_is_written_down() {
        let mut record = Record {
            name: Some("Фильм".to_string()),
            part: 5 << 20,
            saved: vec![true, false, false, false, false, false, false, false],
            made: vec![false, true, false, false, false, false, false, false],
            uploads: BTreeMap::from([(3, "id".to_string())]),
            stamps: BTreeMap::from([(
                1,
                Stamp {
                    length: 7,
                    changed: 1 << 60,
                },
            )]),
            ..Record::default()
        };
        let mut bytes = record.encode(9, false);
        assert_eq!(Record::parse(&bytes), Ok((record.clone(), 9, false)));
        for note in [5, FILE, 0, 1000] {
            bytes.extend(note.to_be_bytes());
        }
        // Cut short by a crash.
        bytes.extend([0, 0, 0]);
        record.saved[5] = true;
        record.fresh.insert(5);
        record.made[0] = true;
        assert_eq!(Record::parse(&bytes), Ok((record, 9, false)));
        assert!(Record::parse(b"").is_err() && Record::parse(b"de").is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn notes_that_lead_out_of_the_folder_are_not_ours() {
        let root = std::env::temp_dir().join(format!("tsr-notes-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let downloads = root.join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        fs::write(root.join("theirs"), [1; 10]).unwrap();
        // As if the torrent were stored whole in a file above the folder.
        let mut record = Record {
            saved: vec![true; 2],
            made: vec![true],
            ..Record::default()
        };
        for name in ["..", ".", "Show/..", "a/b", "a\\b", "../theirs"] {
            record.name = Some(name.to_string());
            assert!(Record::parse(&record.encode(10, true)).is_err(), "{name}");
        }
        fs::write(root.join("notes"), record.encode(10, true)).unwrap();

        let info = show(&[("theirs", 10)]);
        let place = Place::Folder(downloads.clone());
        let storage = Storage::open(place, root.join("notes"), Rc::default()).unwrap();
        let (_, saved, readable) = storage.prepare(&info, &[0; 20]).await.unwrap();
        assert_eq!((saved, readable), (vec![false; 2], vec![false; 2]));
        assert!(downloads.join("theirs").exists());
        assert_eq!(fs::read(root.join("theirs")).unwrap(), [1; 10]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn notes_that_are_damaged_do_not_stop_a_torrent() {
        let root = std::env::temp_dir().join(format!("tsr-notes-bad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("Show")).unwrap();
        let info = show(&[("a", 15), ("b", 15)]);
        let record = Record {
            name: Some("Show".to_string()),
            part: MIN_PART,
            saved: vec![false; 8],
            made: vec![false; 2],
            ..Record::default()
        };
        let mut notes = record.encode(0, false);
        // Of a seventh piece of six.
        notes.extend(6_u32.to_be_bytes());
        fs::write(root.join("notes"), notes).unwrap();
        let place = Place::Folder(root.clone());
        let storage = Storage::open(place, root.join("notes"), Rc::default()).unwrap();
        let (_, saved, readable) = storage.prepare(&info, &[0; 20]).await.unwrap();
        assert_eq!((saved, readable), (vec![false; 6], vec![false; 6]));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn notes_of_0_4_0_are_read_and_written_alike() {
        let whole = include_bytes!(
            "../../../app/tests/0.4.0/1f963cc893fa2d0a423e9e7bef31d997035c14ac.pieces"
        );
        let (record, stored, is_whole) = Record::parse(whole).unwrap();
        assert_eq!((stored, is_whole, record.stamps.len()), (300_000, true, 2));
        assert!(record.encode(stored, is_whole) == whole);

        let folder = include_bytes!(
            "../../../app/tests/0.4.0/ed5fec30775ae77b66108a2e777d824be69a1b12.pieces"
        );
        let (record, _, is_whole) = Record::parse(folder).unwrap();
        assert_eq!((record.name.as_deref(), is_whole), (Some("Часть"), false));
        assert_eq!((pack(&record.saved), record.made[0]), (vec![0xf0, 0], true));

        let bucket = include_bytes!(
            "../../../app/tests/0.4.0/1bd6369b772ad958da8372217d3ae64682b38325.pieces"
        );
        let (record, ..) = Record::parse(bucket).unwrap();
        assert_eq!((record.part, record.uploads[&0].as_str()), (5 << 20, "up0"));
        assert_eq!(pack(&record.saved), [0x80]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_file_made_before_an_error_stays_ours() {
        let root = std::env::temp_dir().join(format!("tsr-storage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let downloads = root.join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        let file = |path: &str, offset| tsr_wire::torrent::File {
            path: path.to_string(),
            offset,
            length: 5,
        };
        let info = Rc::new(Info {
            name: "Show".to_string(),
            length: 10,
            piece_length: 10,
            pieces: vec![[0; 20]].into(),
            files: vec![file("a", 0), file("b", 5)],
            private: false,
        });
        let place = Place::Folder(downloads.clone());
        let storage = Storage::open(place, root.join("notes"), Rc::default()).unwrap();
        let source = |bytes: Range<u64>| Some(vec![1; (bytes.end - bytes.start) as usize]);
        let (layout, ..) = storage.prepare(&info, &[0; 20]).await.unwrap();
        fs::write(downloads.join("Show/b"), "theirs").unwrap();
        assert!(storage.write(&layout, 0, source).await.is_err());

        fs::remove_file(downloads.join("Show/b")).unwrap();
        let (layout, ..) = storage.prepare(&info, &[0; 20]).await.unwrap();
        assert!(storage.write(&layout, 0, source).await.unwrap());

        // Its task was stopped before it heard that they were made.
        storage.record.borrow_mut().made.fill(false);
        storage.delete(&info, Delete::Uploads).await.unwrap();
        assert!(downloads.join("Show/a").exists());
        storage.delete(&info, Delete::All).await.unwrap();
        assert!(!downloads.join("Show").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    fn show(files: &[(&str, u64)]) -> Rc<Info> {
        let mut offset = 0;
        let files: Vec<_> = files
            .iter()
            .map(|&(path, length)| {
                offset += length;
                tsr_wire::torrent::File {
                    path: path.to_string(),
                    offset: offset - length,
                    length,
                }
            })
            .collect();
        Rc::new(Info {
            name: "Show".to_string(),
            length: offset,
            piece_length: 5,
            pieces: vec![Sha1::digest([1; 5]).into(); offset as usize / 5].into(),
            files,
            private: false,
        })
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "it is a source of bytes, which may have none"
    )]
    fn ones(bytes: Range<u64>) -> Option<Vec<u8>> {
        Some(vec![1; (bytes.end - bytes.start) as usize])
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_disk_that_is_away_keeps_its_files() {
        let root = std::env::temp_dir().join(format!("tsr-disk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (disk, away) = (root.join("downloads"), root.join("away"));
        fs::create_dir_all(&disk).unwrap();
        let info = show(&[("a", 5), ("b", 5)]);
        let open = || {
            Storage::open(
                Place::Folder(disk.clone()),
                root.join("notes"),
                Rc::default(),
            )
        };
        let storage = open().unwrap();
        let (layout, ..) = storage.prepare(&info, &[0; 20]).await.unwrap();
        storage.snapshot().await.unwrap();
        assert!(!storage.is_whole());
        for unit in 0..2 {
            assert!(storage.write(&layout, unit, ones).await.unwrap());
        }
        storage.finish(&layout).await.unwrap();
        assert!(storage.is_whole());
        let noted = fs::metadata(root.join("notes")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(noted.permissions().mode() & 0o777, 0o600);
        }

        // What is left is the folder it was mounted at.
        fs::rename(&disk, &away).unwrap();
        fs::create_dir(&disk).unwrap();
        let storage = open().unwrap();
        assert!(storage.prepare(&info, &[0; 20]).await.is_err());
        assert!(storage.delete(&info, Delete::All).await.is_err());
        fs::write(disk.join("other"), "").unwrap();
        assert!(storage.prepare(&info, &[0; 20]).await.is_err());

        fs::remove_dir_all(&disk).unwrap();
        fs::rename(&away, &disk).unwrap();
        let (layout, saved, _) = open().unwrap().prepare(&info, &[0; 20]).await.unwrap();
        assert_eq!(saved, [true, true]);
        // Nothing has changed, so nothing need be written: there may be no room.
        let storage = open().unwrap();
        storage.prepare(&info, &[0; 20]).await.unwrap();
        storage.snapshot().await.unwrap();
        let now = fs::metadata(root.join("notes")).unwrap().modified();
        assert_eq!(noted.modified().unwrap(), now.unwrap());

        fs::remove_file(disk.join("Show/b")).unwrap();
        // That it is not whole any more holds though it cannot be noted.
        let (notes, aside) = (root.join("notes"), root.join("aside"));
        let short = open().unwrap();
        assert!(short.is_whole());
        let (_, saved, _) = short.prepare(&info, &[0; 20]).await.unwrap();
        assert_eq!(saved, [true, false]);
        fs::rename(&notes, &aside).unwrap();
        fs::create_dir(&notes).unwrap();
        assert!(short.snapshot().await.is_err());
        assert!(!root.join("notes.tmp").exists());
        assert!(!short.is_whole());
        fs::remove_dir(&notes).unwrap();
        fs::rename(&aside, &notes).unwrap();

        assert!(storage.write(&layout, 1, ones).await.unwrap());
        assert_eq!(fs::read(disk.join("Show/b")).unwrap(), [1; 5]);
        storage.delete(&info, Delete::All).await.unwrap();
        assert!(!disk.join("Show").exists());

        // The server was stopped before that was noted.
        fs::rename(&disk, &away).unwrap();
        fs::create_dir(&disk).unwrap();
        let storage = open().unwrap();
        assert!(storage.delete(&info, Delete::All).await.is_err());
        fs::remove_dir(&disk).unwrap();
        fs::rename(&away, &disk).unwrap();
        storage.delete(&info, Delete::All).await.unwrap();
        storage.forget().await;
        assert_eq!(fs::read_dir(&disk).unwrap().count(), 0);
        assert!(!notes.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn what_is_in_doubt_stays_so_until_it_is_checked() {
        let root = std::env::temp_dir().join(format!("tsr-doubt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (disk, away) = (root.join("downloads"), root.join("away"));
        fs::create_dir_all(&disk).unwrap();
        let info = show(&[("a", 5), ("b", 5)]);
        let place = || Place::Folder(disk.clone());
        let open = || Storage::open(place(), root.join("notes"), Rc::default()).unwrap();
        let storage = open();
        let (layout, ..) = storage.prepare(&info, &[0; 20]).await.unwrap();
        storage.snapshot().await.unwrap();
        assert!(storage.write(&layout, 0, ones).await.unwrap());

        // The power is cut before it is on the disk, and the disk is mounted late.
        fs::write(disk.join("Show/a"), [0; 5]).unwrap();
        fs::rename(&disk, &away).unwrap();
        fs::create_dir(&disk).unwrap();
        let storage = open();
        assert!(storage.prepare(&info, &[0; 20]).await.is_err());
        fs::remove_dir(&disk).unwrap();
        fs::rename(&away, &disk).unwrap();
        let (_, saved, _) = storage.prepare(&info, &[0; 20]).await.unwrap();
        assert_eq!(saved, [false, false]);

        // Somebody changes a file, and it cannot be read at first.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for unit in 0..2 {
                assert!(storage.write(&layout, unit, ones).await.unwrap());
            }
            let file = disk.join("Show/a");
            fs::write(&file, [0; 6]).unwrap();
            let allow = |mode| fs::set_permissions(&file, fs::Permissions::from_mode(mode));
            allow(0).unwrap();
            // Root reads it all the same.
            let _ = storage.prepare(&info, &[0; 20]).await;
            allow(0o600).unwrap();
            let (_, saved, _) = storage.prepare(&info, &[0; 20]).await.unwrap();
            assert_eq!(saved, [false, true]);
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_name_is_free_again_if_it_cannot_be_noted() {
        let root = std::env::temp_dir().join(format!("tsr-claim-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let disk = root.join("downloads");
        fs::create_dir_all(&disk).unwrap();
        for info in [show(&[("Show", 5)]), show(&[("a", 5), ("b", 5)])] {
            let place = Place::Folder(disk.clone());
            let storage = Storage::open(place, root.join("no/notes"), Rc::default()).unwrap();
            assert!(storage.prepare(&info, &[0; 20]).await.is_err());
            assert!(!disk.join("Show").exists());
        }
        fs::remove_dir_all(&root).unwrap();
    }

    /// A file is called as the first of the folders, so each of the others gets folders of its own.
    #[tokio::test(flavor = "current_thread")]
    async fn a_torrent_of_too_many_folders_is_not_stored() {
        let root = std::env::temp_dir().join(format!("tsr-folders-{}", std::process::id()));
        let deep = format!("{}f", "a/".repeat(1000));
        let mut files = vec![("a", 5)];
        files.resize(MAX_FOLDERS / 1000 + 2, (deep.as_str(), 0));
        let prepare = async |files: &[_]| {
            let place = Place::Folder(root.join("downloads"));
            let storage = Storage::open(place, root.join("notes"), Rc::default()).unwrap();
            storage.prepare(&show(files), &[0; 20]).await.map(drop)
        };
        let error = prepare(&files).await.unwrap_err().to_string();
        assert!(error.contains("too many folders"), "{error}");
        assert!(!root.exists());
        fs::create_dir_all(&root).unwrap();
        prepare(&files[..files.len() - 1]).await.unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_torrent_is_cut_into_parts_of_its_files() {
        let file = |offset: u64, length| tsr_wire::torrent::File {
            path: offset.to_string(),
            offset,
            length,
        };
        let info = Rc::new(Info {
            name: "a".to_string(),
            length: 25,
            piece_length: 10,
            pieces: vec![[0; 20]; 3].into(),
            files: vec![
                file(0, 0),
                file(0, 12),
                file(12, 3),
                file(15, 0),
                file(15, 10),
            ],
            private: false,
        });
        let folder = Layout::new(&info, "a", 0);
        assert_eq!(*folder.units, [0..10, 10..20, 20..25]);
        let split: Vec<_> = folder.split(10..20).collect();
        assert_eq!(split, [(1, 10..12), (2, 12..15), (4, 15..20)]);
        assert_eq!(folder.units_in(&(12..15)), 1..2);
        let s3 = Layout::new(&info, "a", MIN_PART);
        assert_eq!(*s3.units, [0..12, 12..15, 15..25]);
        // As notes may have it that are damaged.
        let endless = Layout::new(&info, "a", u64::MAX);
        assert_eq!(endless.units, s3.units);
        assert_eq!(part_of(MIN_PART, MIN_PART * MAX_PARTS), MIN_PART);
        assert_eq!(part_of(MIN_PART, MIN_PART * MAX_PARTS + 1), 6 << 20);
    }

    /// The files are gone while they are written, and somebody else's file is where they were.
    #[tokio::test(flavor = "current_thread")]
    async fn a_file_that_is_gone_leaves_no_gap() {
        let root = std::env::temp_dir().join(format!("tsr-gap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (disk, away) = (root.join("downloads"), root.join("away"));
        for (at, files) in [&[("Show", 10)][..], &[("a", 5), ("b", 5)]]
            .iter()
            .enumerate()
        {
            fs::create_dir_all(&disk).unwrap();
            let place = Place::Folder(disk.clone());
            let notes = root.join(format!("notes{at}"));
            let storage = Storage::open(place, notes, Rc::default()).unwrap();
            let info = show(files);
            let (layout, ..) = storage.prepare(&info, &[0; 20]).await.unwrap();
            assert!(storage.write(&layout, 0, ones).await.unwrap());

            fs::rename(&disk, &away).unwrap();
            fs::create_dir(&disk).unwrap();
            fs::write(disk.join("other"), "").unwrap();
            assert!(storage.write(&layout, 1, ones).await.is_err());
            assert!(storage.prepare(&info, &[0; 20]).await.is_err());
            assert_eq!(fs::read_dir(&disk).unwrap().count(), 1);

            fs::remove_dir_all(&disk).unwrap();
            fs::rename(&away, &disk).unwrap();
            let (layout, saved, _) = storage.prepare(&info, &[0; 20]).await.unwrap();
            assert_eq!(saved, [true, false]);
            assert!(storage.write(&layout, 1, ones).await.unwrap());
            storage.finish(&layout).await.unwrap();
            assert!(storage.is_whole());
            fs::remove_dir_all(&disk).unwrap();
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
