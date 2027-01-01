//! The torrents known: those the engine works on, and those saved, each in a file of its own.
//! A saved torrent takes no memory but for its description until somebody wants its files.

mod saved;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{self, Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{Mutex, MutexGuard, Notify, Semaphore};
use tokio::task::{spawn_blocking, spawn_local};
use tokio::time::{sleep, timeout};
use tsr_engine::fetch::{self, Fetched};
use tsr_engine::log::{Short, Size};
use tsr_engine::{Account, Delete, Engine, InfoHash, Place, Rules, Source, Status, Storage};
use tsr_wire::json::Value;
use tsr_wire::link::{Link, hex};
use tsr_wire::magnet::Magnet;
use tsr_wire::torrent::{Info, MAX_SIZE, Torrent};
use tsr_wire::url::Url;

use crate::file;
use crate::files::Files;
use crate::preload::Preload;
use crate::viewed::Viewed;
use saved::{encode, load, read};

/// How long peers may take to give the files of a magnet link, as in TorrServer.
const METADATA: Duration = Duration::from_secs(90);
/// How long a site may take to give a torrent file.
const FETCH: Duration = Duration::from_secs(60);
/// Torrent files fetched at a time: each takes up to 10 MiB of memory.
const MAX_FETCHES: usize = 4;
/// What clients may say of one torrent, and of all: it stays in memory.
const MAX_DETAILS: usize = 256 << 10;
const MAX_ALL_DETAILS: usize = 64 << 20;
/// Magnet links whose files are looked for at a time. The engine keeps few torrents open.
const MAX_SEARCHES: usize = 4;
/// Torrents that are stored at a time: each has peers and takes a part of the memory for pieces.
const MAX_DOWNLOADS: usize = 3;
/// How often it is looked how far they are, how many times without a change until one makes way for
/// those that wait, and how long one waits that was closed or cannot be opened.
const LOOK: Duration = Duration::from_secs(2);
const STALLED: u32 = 150;
const RETRY: Duration = Duration::from_secs(30);
const EXTENSION: &str = "torrent";
const REMOVING: &str = "the torrent is being removed";
/// What of a torrent is stored is noted in a file with this.
const NOTES: &str = "pieces";

/// What clients say of a torrent. `data` is theirs alone and comes back as it was.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Details {
    pub title: String,
    pub category: String,
    pub poster: String,
    pub data: String,
}

impl Details {
    pub fn read(text: impl Fn(&str) -> String) -> Details {
        Details {
            title: text("title"),
            category: text("category"),
            poster: text("poster"),
            data: text("data"),
        }
    }

    fn len(&self) -> usize {
        let texts = [&self.title, &self.category, &self.poster, &self.data];
        texts.iter().map(|text| text.len()).sum()
    }
}

#[derive(Default)]
pub struct Entry {
    pub details: Details,
    /// Seconds since 1970.
    pub added: u64,
    /// From the info dictionary, once it is known.
    pub name: String,
    pub length: u64,
    pub saved: bool,
    /// The link it came from, until its files are known and, if it is saved, on the disk.
    magnet: Option<String>,
    /// Its files are looked for, or will be when others are done.
    searching: bool,
    /// The address of the torrent file it came from.
    address: Option<String>,
    files: Option<Rc<Files>>,
    pub preload: Option<Rc<Preload>>,
    /// Where it is stored or to be, if not only in memory.
    pub storage: Option<Rc<Storage>>,
    /// There is a task that sees to that.
    downloading: bool,
    /// Its files are being deleted, and then it goes.
    removing: bool,
}

impl Entry {
    pub fn title(&self) -> &str {
        match self.details.title.as_str() {
            "" => &self.name,
            title => title,
        }
    }

    /// Whether there is more of it to store.
    fn is_download(&self) -> bool {
        self.storage.as_ref().is_some_and(|it| !it.is_whole())
    }

    /// Forgets what is only of use while the engine has the torrent.
    fn rest(&mut self) {
        self.files = None;
        self.preload = None;
    }
}

pub struct Library {
    pub engine: Engine,
    /// For what is stored in S3.
    pub account: Rc<Account>,
    pub viewed: Viewed,
    directory: PathBuf,
    /// Links given by users may lead to these addresses.
    rules: Cell<Rules>,
    /// The search indexers, which whoever set up the server chose.
    indexers: RefCell<Vec<Url>>,
    entries: RefCell<BTreeMap<InfoHash, Entry>>,
    fetches: Semaphore,
    searches: Semaphore,
    downloads: Semaphore,
    /// The files of some torrent became known.
    found: Notify,
    /// Files are changed one at a time, each to what its torrent is by then.
    writing: Mutex<()>,
}

impl Library {
    /// Reads the descriptions of the torrents saved in a directory, which is made if need be.
    pub fn open(engine: Engine, directory: &Path, rules: Rules) -> io::Result<Library> {
        file::create_directory(directory)?;
        let account = Rc::<Account>::default();
        let mut entries = BTreeMap::new();
        for file in fs::read_dir(directory)? {
            let path = file?.path();
            if path
                .extension()
                .is_none_or(|extension| extension != EXTENSION)
            {
                continue;
            }
            match load(&path, &account) {
                Ok((hash, entry)) => {
                    entries.insert(hash, entry);
                }
                Err(error) => tsr_engine::warning!("{} is left out: {error}", path.display()),
            }
        }
        Ok(Library {
            engine,
            account,
            viewed: Viewed::open(directory.join("viewed.json"))?,
            directory: directory.to_path_buf(),
            rules: Cell::new(rules),
            indexers: RefCell::default(),
            entries: RefCell::new(entries),
            fetches: Semaphore::new(MAX_FETCHES),
            searches: Semaphore::new(MAX_SEARCHES),
            downloads: Semaphore::new(MAX_DOWNLOADS),
            found: Notify::new(),
            writing: Mutex::new(()),
        })
    }

    /// Looks on for the files of the magnet links saved, and goes on with the downloads.
    pub fn resume(self: &Rc<Self>) {
        let hashes: Vec<_> = {
            let entries = self.entries.borrow();
            let links = entries
                .iter()
                .map(|(&hash, entry)| (hash, entry.magnet.is_some()));
            links.collect()
        };
        for (hash, is_link) in hashes {
            if is_link {
                self.search(hash);
            }
            self.download(hash);
        }
    }

    /// Whether this is the folder with the torrents saved.
    pub fn is_own(&self, folder: &Path) -> bool {
        let real = |path: &Path| {
            fs::canonicalize(path)
                .or_else(|_| path::absolute(path))
                .ok()
        };
        real(folder) == real(&self.directory)
    }

    /// Has a torrent stored, in turn with others, if it is to be and is not yet.
    fn download(self: &Rc<Self>, hash: InfoHash) {
        let storage = self.with(&hash, |entry| {
            let wanted = entry.is_download() && !std::mem::replace(&mut entry.downloading, true);
            entry.storage.as_ref().filter(|_| wanted).map(Rc::downgrade)
        });
        let Some(storage) = storage.flatten() else {
            return;
        };
        let library = Rc::clone(self);
        spawn_local(async move {
            // It may be removed and added again meanwhile, and then has another task.
            let is_mine = |entry: &mut Entry| {
                let known = entry.storage.as_ref();
                known.is_some_and(|known| storage.as_ptr() == Rc::as_ptr(known))
            };
            let goes_on =
                || library.with(&hash, |entry| entry.is_download() && is_mine(entry)) == Some(true);
            while goes_on() {
                let Ok(turn) = library.downloads.acquire().await else {
                    break;
                };
                if let Err(error) = library.wake(&hash).await
                    && let Some(storage) = storage.upgrade()
                {
                    storage.fail(format_args!("the torrent cannot be opened"), error);
                }
                library.attend(&hash).await;
                drop(turn);
                if goes_on() {
                    sleep(RETRY).await;
                }
            }
            library.with(&hash, |entry| {
                // It has none while its files are being deleted, and gets it back if that fails.
                if entry.storage.is_none() || is_mine(entry) {
                    entry.downloading = false;
                }
            });
        });
    }

    /// Waits until a torrent is stored, or closed, or gets nowhere while others wait.
    async fn attend(&self, hash: &InfoHash) {
        let (mut before, mut idle) = (0, 0);
        while let Some(status) = self.engine.status(hash).filter(|status| status.open) {
            if self.with(hash, |entry| entry.is_download()) != Some(true) {
                return;
            }
            idle = if status.downloaded == before {
                idle + 1
            } else {
                0
            };
            before = status.downloaded;
            let is_crowded = {
                let entries = self.entries.borrow();
                entries.values().filter(|entry| entry.downloading).count() > MAX_DOWNLOADS
            };
            if idle >= STALLED && is_crowded {
                let cache = self.engine.cache(hash);
                if cache.is_none_or(|cache| cache.readers.is_empty()) {
                    self.rest(hash);
                    return;
                }
            }
            sleep(LOOK).await;
        }
    }

    /// Tells the engine where the torrent is stored.
    fn attach(&self, hash: &InfoHash) {
        if let Some(storage) = self.with(hash, |entry| entry.storage.clone()).flatten() {
            self.engine.store(hash, storage);
        }
    }

    /// Looks for no more files, else what the engine is to forget would be opened again.
    pub fn stop(&self) {
        self.searches.close();
        self.downloads.close();
        for entry in self.entries.borrow_mut().values_mut() {
            entry.searching = false;
        }
    }

    pub fn knows(&self, hash: &InfoHash) -> bool {
        self.entries.borrow().contains_key(hash)
    }

    pub fn with<T>(&self, hash: &InfoHash, look: impl FnOnce(&mut Entry) -> T) -> Option<T> {
        self.entries.borrow_mut().get_mut(hash).map(look)
    }

    /// The torrents to show, the last added first, with what the engine says of the open ones.
    pub fn list(&self) -> Vec<(InfoHash, Option<Status>)> {
        let open = self.engine.list().into_iter().filter(|status| status.open);
        let mut open: BTreeMap<_, _> = open.map(|status| (status.hash, status)).collect();
        let entries = self.entries.borrow();
        let mut shown: Vec<_> = entries
            .iter()
            .filter(|(hash, entry)| entry.saved || open.contains_key(*hash))
            .collect();
        shown.sort_by(|(_, a), (_, b)| (b.added, b.title()).cmp(&(a.added, a.title())));
        let shown = shown.into_iter();
        shown.map(|(hash, _)| (*hash, open.remove(hash))).collect()
    }

    /// Opens a known torrent, or keeps it open. `false` if it is not known.
    pub async fn wake(self: &Rc<Self>, hash: &InfoHash) -> Result<bool, String> {
        if !self.knows(hash) {
            return Ok(false);
        }
        if self.engine.status(hash).is_some_and(|status| status.open) {
            return Ok(true);
        }
        if let Some(link) = self.unresolved(hash) {
            self.tidy(Some(hash));
            self.engine.add(Source::Magnet(&link))?;
            self.attach(hash);
            self.search(*hash);
            return Ok(true);
        }
        let (info, trackers) = self.origin(hash).await?;
        // It may have been removed since.
        if !self.knows(hash) {
            return Ok(false);
        }
        self.tidy(Some(hash));
        self.engine.add_saved(&info, trackers)?;
        self.attach(hash);
        Ok(true)
    }

    /// The link to find the files of a torrent by, if they are not known.
    fn unresolved(&self, hash: &InfoHash) -> Option<String> {
        let link = self.with(hash, |entry| entry.magnet.clone()).flatten()?;
        self.engine.info_bytes(hash).is_none().then_some(link)
    }

    /// What the torrent can be added by again, from the engine or from its file.
    async fn origin(&self, hash: &InfoHash) -> Result<(Rc<[u8]>, Vec<Vec<String>>), String> {
        if let Some(info) = self.engine.info_bytes(hash) {
            return Ok((info, self.engine.trackers(hash)));
        }
        let path = self.path(hash);
        let read = move || {
            let bytes = read(&path)?;
            let torrent = Torrent::parse(&bytes)?;
            Ok::<_, String>((torrent.info_bytes.to_vec(), torrent.trackers))
        };
        let (info, trackers) = spawn_blocking(read)
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| format!("cannot read the saved torrent: {error}"))?;
        Ok((info.into(), trackers))
    }

    /// Makes room for one more torrent: the engine forgets those nobody uses, and those of them
    /// that are not saved are gone.
    fn tidy(&self, but: Option<&InfoHash>) {
        let closed = self.engine.list().into_iter();
        for status in closed.filter(|status| !status.open && Some(&status.hash) != but) {
            self.rest(&status.hash);
        }
    }

    /// Stops all work on a torrent. It stays known if it is saved. One that is being stored goes
    /// on: players close a torrent when they are done with it.
    pub fn close(&self, hash: &InfoHash) {
        if self.with(hash, |entry| entry.is_download()) == Some(true) {
            return;
        }
        self.with(hash, |entry| entry.searching = false);
        self.rest(hash);
    }

    fn rest(&self, hash: &InfoHash) {
        self.engine.remove(hash);
        let mut entries = self.entries.borrow_mut();
        if let Some(entry) = entries.get_mut(hash) {
            match entry.saved {
                true => entry.rest(),
                false => {
                    tsr_engine::debug!("torrent {}: is forgotten, as it is not saved", Short(hash));
                    entries.remove(hash);
                }
            }
        }
    }

    /// Whether there is room for what a client says of a torrent.
    fn check(&self, details: &Details) -> Result<(), String> {
        let length = details.len();
        if length > MAX_DETAILS {
            return Err("the description of the torrent is too long".to_string());
        }
        let entries = self.entries.borrow();
        let known: usize = entries.values().map(|entry| entry.details.len()).sum();
        match length > 0 && known + length > MAX_ALL_DETAILS {
            true => Err("the torrents known have descriptions too long to add more".to_string()),
            false => Ok(()),
        }
    }

    /// Whether links may lead into the local network from now on.
    pub fn set_private(&self, private: bool) {
        let rules = self.rules.get();
        self.rules.set(Rules { private, ..rules });
    }

    /// An indexer gives links to torrent files of its own, wherever it is.
    pub fn set_indexers(&self, urls: &[String]) {
        let urls = urls.iter().filter_map(|url| Url::parse(url).ok());
        self.indexers.replace(urls.collect());
    }

    /// Other ports of an indexer's host are not the indexer.
    pub fn rules_for(&self, url: &Url) -> Rules {
        let rules = self.rules.get();
        let is_it = |it: &Url| it.port == url.port && it.host.eq_ignore_ascii_case(&url.host);
        match self.indexers.borrow().iter().any(is_it) {
            true => Rules {
                private: true,
                loopback: true,
                ..rules
            },
            false => rules,
        }
    }

    #[cfg(test)]
    pub fn is_private(&self) -> bool {
        self.rules.get().private
    }

    /// Adds what a link names. `details` that are not empty replace those known. With a `place` it
    /// is stored there, and saved in any case, unless it is stored already.
    pub async fn add_link(
        self: &Rc<Self>,
        link: Link,
        details: Details,
        save: bool,
        place: Option<Place>,
        since: Option<u64>,
    ) -> Result<InfoHash, String> {
        self.check(&details)?;
        let _turn = match link {
            Link::Magnet(..) => None,
            Link::Url(_) => {
                let turn = timeout(FETCH, self.fetches.acquire()).await;
                Some(turn.map_err(|_| "error parse link: too many are being fetched")?)
            }
        };
        let (mut magnet, mut address) = (None, None);
        let mut file = Vec::new();
        match link {
            Link::Magnet(hash, link) => magnet = Some((hash, link)),
            Link::Url(url) => {
                let found =
                    fetch::get(&url, |url| self.rules_for(url), MAX_SIZE as u64, FETCH).await;
                match found.map_err(|error| format!("error parse link: {error}"))? {
                    Fetched::Body(body) => file = body,
                    Fetched::Magnet(link) => match Link::parse(&link)? {
                        Link::Magnet(hash, link) => magnet = Some((hash, link)),
                        Link::Url(_) => return Err("error parse link: not a magnet".to_string()),
                    },
                }
                address = Some(url);
            }
        }
        let hash = match magnet {
            Some((hash, _)) if self.wake(&hash).await? => hash,
            Some((hash, link)) => {
                if link.len() > MAX_DETAILS {
                    return Err("the magnet link is too long".to_string());
                }
                // One of many added at once waits for its turn: opening it would close another.
                if !save || self.searches.available_permits() > 0 {
                    self.insert(Source::Magnet(&link))?;
                }
                let mut entries = self.entries.borrow_mut();
                entries.entry(hash).or_default().magnet = Some(link);
                hash
            }
            None => self.insert(Source::File(&file))?,
        };
        if address.is_some() {
            self.with(&hash, |entry| entry.address = address);
        }
        self.describe(hash, details, save, place, since).await?;
        Ok(hash)
    }

    /// Adds a torrent file.
    pub async fn add_file(
        self: &Rc<Self>,
        file: &[u8],
        details: Details,
        save: bool,
        place: Option<Place>,
    ) -> Result<InfoHash, String> {
        self.check(&details)?;
        let hash = self.insert(Source::File(file))?;
        self.describe(hash, details, save, place, None).await?;
        Ok(hash)
    }

    fn insert(&self, source: Source<'_>) -> Result<InfoHash, String> {
        self.tidy(None);
        let hash = self.engine.add(source)?;
        self.entries.borrow_mut().entry(hash).or_default();
        Ok(hash)
    }

    async fn describe(
        self: &Rc<Self>,
        hash: InfoHash,
        details: Details,
        save: bool,
        place: Option<Place>,
        since: Option<u64>,
    ) -> Result<(), String> {
        if self.with(&hash, |entry| entry.removing) == Some(true) {
            return Err(REMOVING.to_string());
        }
        let save = save || place.is_some();
        let status = self.engine.status(&hash);
        let known = self.with(&hash, |entry| entry.storage.is_some());
        let mut storage = None;
        if let Some(place) = place.filter(|_| known == Some(false)) {
            let notes = self.path(&hash).with_extension(NOTES);
            let open = Storage::open(place, notes, Rc::clone(&self.account));
            let open = open.map_err(|error| format!("cannot store the torrent: {error}"))?;
            storage = Some(Rc::new(open));
        }
        let is_news = self.with(&hash, |entry| {
            let is_news = entry.added == 0 || save && !entry.saved;
            entry.storage = entry.storage.take().or(storage);
            let mine = &mut entry.details;
            for (old, new) in [
                (&mut mine.title, details.title),
                (&mut mine.category, details.category),
                (&mut mine.poster, details.poster),
                (&mut mine.data, details.data),
            ] {
                if !new.is_empty() {
                    *old = new;
                }
            }
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            let now = now.map_or(0, |now| now.as_secs());
            entry.added = since.map_or(now, |since| since.min(now));
            entry.saved |= save;
            is_news
        });
        if let Some(info) = status.and_then(|status| status.info) {
            self.files(&hash, &info);
            self.tell_added(&hash, is_news);
            if save {
                self.store(&hash).await?;
            }
            self.attach(&hash);
            self.download(hash);
            return Ok(());
        }
        self.with(&hash, |entry| {
            let link = entry.magnet.as_deref().map(Magnet::parse);
            if entry.details.title.is_empty()
                && let Some(Ok(Magnet {
                    name: Some(name), ..
                })) = link
            {
                entry.details.title = heading(&name);
            }
        });
        self.tell_added(&hash, is_news);
        if save {
            self.store(&hash).await?;
        }
        self.attach(&hash);
        self.search(hash);
        self.download(hash);
        Ok(())
    }

    /// Logs that a torrent was added, if that is news.
    fn tell_added(&self, hash: &InfoHash, is_news: Option<bool>) {
        self.with(hash, |entry| {
            if is_news != Some(true) {
                return;
            }
            let name = if entry.name.is_empty() {
                entry.title()
            } else {
                &entry.name
            };
            let place = match &entry.storage {
                Some(storage) => format!("to be stored at {}", storage.location()),
                None if entry.saved => "saved".to_string(),
                None => "until it is closed".to_string(),
            };
            // Of a magnet link it is not known yet.
            let size = match entry.length {
                0 => String::new(),
                length => format!(" of {}", Size(length)),
            };
            tsr_engine::info!("torrent {}: added {name:?}{size}, {place}", Short(hash));
        });
    }

    /// Has the files of a magnet link found, and saved if it is.
    fn search(self: &Rc<Self>, hash: InfoHash) {
        let begun = self.with(&hash, |entry| std::mem::replace(&mut entry.searching, true));
        if begun != Some(false) {
            return;
        }
        let library = Rc::clone(self);
        spawn_local(async move {
            let _turn = loop {
                tokio::select! {
                    turn = library.searches.acquire() => break Some(turn),
                    // Somebody asked for this one, and it was opened before its turn.
                    () = library.found.notified() => {
                        if library.engine.info_bytes(&hash).is_some() {
                            break None;
                        }
                    }
                }
            };
            let found = timeout(METADATA, library.find(&hash)).await;
            let wanted = library.with(&hash, |entry| std::mem::take(&mut entry.searching));
            if found == Ok(true) {
                if let Err(error) = library.store(&hash).await {
                    tsr_engine::error!("torrent {}: {error}", Short(&hash));
                }
            } else if wanted == Some(true) {
                tsr_engine::debug!("torrent {}: nobody has given its files", Short(&hash));
                library.rest(&hash);
            }
        });
    }

    async fn find(self: &Rc<Self>, hash: &InfoHash) -> bool {
        while self.with(hash, |entry| entry.searching) == Some(true) {
            if self.wake(hash).await != Ok(true) {
                return false;
            }
            // The engine forgets it if others need the room.
            if let Some(info) = self.engine.metadata(hash).await {
                return self.files(hash, &info).is_some();
            }
            sleep(LOOK).await;
        }
        false
    }

    /// The torrent that was added by this address.
    pub fn at(&self, address: &str) -> Option<InfoHash> {
        let entries = self.entries.borrow();
        let mut entries = entries.iter();
        let found = entries.find(|(_, entry)| entry.address.as_deref() == Some(address));
        found.map(|(&hash, _)| hash)
    }

    /// Waits for the files of a torrent. `None` if it was removed or nobody has given them.
    pub async fn ready(&self, hash: &InfoHash) -> Option<Rc<Files>> {
        let info = timeout(METADATA, self.engine.metadata(hash)).await.ok()??;
        self.files(hash, &info)
    }

    /// The files in the order clients know. Sorting them takes long when there are thousands.
    pub fn files(&self, hash: &InfoHash, info: &Rc<Info>) -> Option<Rc<Files>> {
        self.with(hash, |entry| {
            if entry.length == 0 {
                self.found.notify_waiters();
            }
            entry.name.clone_from(&info.name);
            entry.length = info.length;
            let files = entry
                .files
                .take()
                .filter(|files| Rc::ptr_eq(&files.info, info));
            let files = files.unwrap_or_else(|| Rc::new(Files::new(Rc::clone(info))));
            Rc::clone(entry.files.insert(files))
        })
    }

    /// Replaces the details, but for `data` that is empty.
    pub async fn set(&self, hash: &InfoHash, details: Details) -> Result<(), String> {
        self.check(&details)?;
        let saved = self.with(hash, |entry| {
            let data = std::mem::take(&mut entry.details.data);
            entry.details = details;
            if entry.details.data.is_empty() {
                entry.details.data = data;
            }
            entry.saved
        });
        match saved {
            Some(true) => self.store(hash).await,
            _ => Ok(()),
        }
    }

    pub async fn save(&self, hash: &InfoHash) -> Result<(), String> {
        let is_news = self.with(hash, |entry| !std::mem::replace(&mut entry.saved, true));
        self.tell_added(hash, is_news);
        self.store(hash).await
    }

    /// Forgets torrents for good, and what was viewed of them. Of what is stored that goes which is
    /// to be deleted. A torrent of which it could not be stays.
    pub async fn remove(
        self: &Rc<Self>,
        hashes: &[InfoHash],
        what: Option<Delete>,
    ) -> Result<(), String> {
        let mut removed = Ok(());
        for hash in hashes {
            if self.with(hash, |entry| entry.removing) == Some(true) {
                removed = Err(REMOVING.to_string());
                continue;
            }
            let storage = self.with(hash, |entry| {
                entry.removing = entry.storage.is_some();
                entry.storage.take()
            });
            let storage = storage.flatten();
            if let Some(storage) = storage {
                let info = self.origin(hash).await.map(|(info, _)| info);
                self.engine.remove(hash);
                if let Some(what) = what
                    && self.unresolved(hash).is_none()
                    && let Err(error) = delete(&storage, info, what).await
                {
                    self.with(hash, |entry| {
                        entry.storage = Some(storage);
                        entry.removing = false;
                    });
                    // It may have been saved meanwhile, as one that is not stored.
                    if let Err(error) = self.store(hash).await {
                        tsr_engine::error!("torrent {}: {error}", Short(hash));
                    }
                    // Somebody may have opened it meanwhile.
                    self.attach(hash);
                    self.download(*hash);
                    removed = Err(format!("cannot delete the files: {error}"));
                    continue;
                }
                storage.forget().await;
            }
            self.engine.remove(hash);
            if let Some(entry) = self.entries.borrow_mut().remove(hash) {
                tsr_engine::info!("torrent {}: removed {:?}", Short(hash), entry.title());
            }
            self.viewed.remove(hash, None);
            removed = removed.and(self.store(hash).await);
        }
        removed.and(self.save_viewed().await)
    }

    /// Forgets all torrents.
    pub async fn wipe(self: &Rc<Self>) -> Result<(), String> {
        let hashes: Vec<_> = self.entries.borrow().keys().copied().collect();
        self.remove(&hashes, Some(Delete::Uploads)).await
    }

    /// Notes that a file is being watched. Nobody waits for the disk.
    pub fn watched(self: &Rc<Self>, hash: &InfoHash, number: u32) {
        match self.viewed.set(hash, number, None) {
            Ok(true) => {
                let library = Rc::clone(self);
                spawn_local(async move {
                    if let Err(error) = library.save_viewed().await {
                        tsr_engine::error!("{error}");
                    }
                });
            }
            Ok(false) => {}
            Err(error) => tsr_engine::warning!("torrent {}: {error}", Short(hash)),
        }
    }

    pub async fn save_viewed(&self) -> Result<(), String> {
        let _turn = self.writing.lock().await;
        self.viewed.save().await
    }

    /// Waits for the files being changed, and lets no more change until what it gives is dropped.
    pub async fn settle(&self) -> MutexGuard<'_, ()> {
        self.writing.lock().await
    }

    /// Makes the file of a torrent what it should be, or not be.
    async fn store(&self, hash: &InfoHash) -> Result<(), String> {
        let _turn = self.writing.lock().await;
        let path = self.path(hash);
        let saved = self.with(hash, |entry| entry.saved);
        let written = match saved {
            Some(true) => self.write(hash, path).await,
            _ => {
                let removed = spawn_blocking(move || fs::remove_file(path)).await;
                match removed.map_err(io::Error::from).flatten() {
                    Err(error) if error.kind() != ErrorKind::NotFound => Err(error.to_string()),
                    _ => Ok(()),
                }
            }
        };
        if written.is_err() {
            self.with(hash, |entry| entry.saved = self.path(hash).exists());
        }
        written.map_err(|error| format!("cannot save the torrent: {error}"))
    }

    async fn write(&self, hash: &InfoHash, path: PathBuf) -> Result<(), String> {
        let origin = match self.unresolved(hash) {
            Some(_) => None,
            None => Some(self.origin(hash).await?),
        };
        let bytes = self.with(hash, |entry| {
            if entry.details.data.is_empty()
                && let Some(files) = &entry.files
            {
                let list = file_list(files);
                if list.len() <= MAX_DETAILS {
                    entry.details.data = list;
                }
            }
            let origin = origin.as_ref();
            encode(origin.map(|(info, trackers)| (&**info, &**trackers)), entry)
        });
        // Removed while its file was read: whoever did that comes next.
        let Some(bytes) = bytes else {
            return Ok(());
        };
        if bytes.len() > MAX_SIZE {
            return Err("it is too large".to_string());
        }
        let written = spawn_blocking(move || file::replace(&path, &bytes)).await;
        let written = written.map_err(io::Error::from).flatten();
        written.map_err(|error| error.to_string())?;
        if origin.is_some() {
            self.with(hash, |entry| entry.magnet = None);
        }
        Ok(())
    }

    fn path(&self, hash: &InfoHash) -> PathBuf {
        self.directory.join(hex(hash)).with_extension(EXTENSION)
    }
}

async fn delete(
    storage: &Storage,
    info: Result<Rc<[u8]>, String>,
    what: Delete,
) -> Result<(), String> {
    storage.delete(&Rc::new(Info::parse(&info?)?), what).await
}

/// The name in a magnet link as a title, cleaned as TorrServer does.
fn heading(name: &str) -> String {
    let name = name.replace("rutor.info", "").replace('_', " ");
    name.trim_matches(' ').to_string()
}

/// What TorrServer puts in `data` for lack of anything else. Lampa reads it.
fn file_list(files: &Files) -> String {
    let object = |name: &str, value| Value::Object(vec![(name.to_string(), value)]);
    let mut out = String::new();
    object("TorrServer", object("Files", files.list())).write(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand::{Directory, Server, run, show};
    use tokio::task::coop;
    use tokio::time::sleep;
    use tsr_wire::torrent::info_hash;

    #[test]
    fn saved_magnets_stay_until_their_files_are_found() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let library = &server.app.library;
            let add = async |link: &str| {
                let link = Link::parse(link).unwrap();
                library
                    .add_link(link, Details::default(), true, None, None)
                    .await
            };
            for at in 0..20 {
                let link = format!("magnet:?xt=urn:btih:{at:040x}&dn=Film_{at}");
                add(&link).await.unwrap();
            }
            let show = show();
            let hash = info_hash(Torrent::parse(&show).unwrap().info_bytes);
            let link = format!("magnet:?xt=urn:btih:{}", hex(&hash));
            assert_eq!(add(&link).await, Ok(hash));
            assert_eq!(library.list().len(), 21);

            let again = Library::open(
                library.engine.clone(),
                &server.directory.0,
                library.rules.get(),
            );
            let again = again.unwrap();
            assert_eq!(again.list().len(), 21);
            let mut first = [0; 20];
            first[19] = 7;
            let title = again.with(&first, |entry| entry.title().to_string());
            assert_eq!(title.as_deref(), Some("Film 7"));

            // One that somebody wants does not wait for the others.
            assert_eq!(library.wake(&hash).await, Ok(true));
            server.meet_peer(&hash).await;
            assert!(library.ready(&hash).await.is_some());
            while library.with(&hash, |entry| entry.magnet.is_some()) == Some(true) {
                sleep(Duration::from_millis(10)).await;
            }
            let (loaded, entry) = load(&library.path(&hash), &library.account).unwrap();
            assert_eq!((loaded, entry.magnet), (hash, None));
            assert!(entry.length > 0);
        });
    }

    #[test]
    fn what_is_being_removed_is_not_added() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let library = &server.app.library;
            let downloads = server.directory.0.join("downloads");
            let (show, details) = (show(), Details::default);
            let place = || Some(Place::Folder(downloads.clone()));
            let hash = library.add_file(&show, details(), true, place()).await;
            let hashes = [hash.unwrap()];
            server.meet_peer(&hashes[0]).await;
            let is_whole = |entry: &mut Entry| {
                let storage = entry.storage.as_ref();
                storage.is_some_and(|storage| storage.is_whole())
            };
            while library.with(&hashes[0], is_whole) != Some(true) {
                sleep(Duration::from_millis(10)).await;
            }
            let remove = || async {
                // The disk may be done before the others are asked. Whoever has used up its turn waits
                // for the next one all the same.
                while coop::has_budget_remaining() {
                    coop::consume_budget().await;
                }
                library.remove(&hashes, Some(Delete::All)).await
            };
            let add = || library.add_file(&show, details(), true, place());
            let busy = || Err(REMOVING.to_string());

            // The disk is away, so it stays, and is stored as before.
            let away = server.directory.0.join("away");
            fs::rename(&downloads, &away).unwrap();
            let set = library.set(&hashes[0], details());
            let (removed, added, set) = tokio::join!(remove(), add(), set);
            assert_eq!(set, Ok(()));
            let (_, saved) = load(&library.path(&hashes[0]), &library.account).unwrap();
            assert!(saved.storage.is_some());
            assert!(removed.is_err_and(|error| error != REMOVING));
            assert_eq!(added, busy());
            assert_eq!(library.with(&hashes[0], is_whole), Some(true));
            fs::rename(&away, &downloads).unwrap();
            // It was opened meanwhile, and has no peers now.
            let mut reader = library.engine.open(&hashes[0], 0, 0..9).await.unwrap();
            assert!(reader.ready().await.is_ok());
            assert_eq!(add().await, Ok(hashes[0]));

            let (removed, again, added) = tokio::join!(remove(), remove(), add());
            assert_eq!((removed, again), (Ok(()), busy().map(drop)));
            assert_eq!(added, busy());
            assert!(!library.knows(&hashes[0]) && !library.path(&hashes[0]).exists());
            assert_eq!(add().await, Ok(hashes[0]));
        });
    }

    #[test]
    fn all_descriptions_together_have_a_limit() {
        run(async {
            let server = Server::new(Directory::new(), None);
            let library = &server.app.library;
            let details = |length| Details {
                data: "x".repeat(length),
                ..Details::default()
            };
            for at in 0..MAX_ALL_DETAILS / MAX_DETAILS {
                assert_eq!(library.check(&details(MAX_DETAILS)), Ok(()));
                let mut hash = [0; 20];
                hash[..8].copy_from_slice(&(at as u64).to_be_bytes());
                let entry = Entry {
                    details: details(MAX_DETAILS),
                    ..Entry::default()
                };
                library.entries.borrow_mut().insert(hash, entry);
            }
            assert!(library.check(&details(1)).is_err());
            // Torrents nothing is said of can still be added.
            assert_eq!(library.check(&details(0)), Ok(()));
        });
    }
}
