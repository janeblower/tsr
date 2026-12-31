//! What whoever runs the server is told: a line each, on stderr. The last ones are kept.
//!
//! A line about a torrent begins with what of the server speaks and the start of the hash, then
//! comes whom it is about: `peer 0123abcd 8.8.8.8:6881: chokes us`. What may let others in is left
//! out of every line here, in [`mask`], and so is what could pass for a line of its own.
//!
//! A thread writes the lines, as nobody may read them for long: a film does not wait for that.

use std::collections::VecDeque;
use std::fmt::{self, Arguments, Write as _};
use std::io::{self, Write};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::{InfoHash, clock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// The server or a part of it does not work until somebody acts.
    Error,
    /// Something is wrong, but it goes on or tries again.
    Warn,
    /// What one would like to find a day later, and seldom.
    Info,
    /// Whatever may explain a trouble.
    Debug,
}

/// The most bytes of lines kept, and the same while there are many. Powers of two, as the buffer
/// doubles until it has room for them.
const KEPT: usize = 64 << 10;
const KEPT_OF_DEBUG: usize = 1 << 20;
/// How long those of a search for a trouble stay when it is over: somebody is about to copy them.
const AFTER: Duration = Duration::from_secs(600);
/// The longest text of a line in bytes, and how much of one is looked at: a torrent may have a name
/// of megabytes. Requests are shorter than that, and what is left of one tells what it was.
const LONGEST: usize = 1000;
const LOOKED_AT: usize = 40 << 10;
/// How much is written at a time.
const PART: usize = 64 << 10;
/// How long the end waits for the last lines.
const FAREWELL: Duration = Duration::from_secs(1);
/// What stands before the text of a line: the time and the level.
const BEFORE: usize = "2013-05-24T00:00:00Z info  ".len();
/// Stands for what is left out.
const LEFT_OUT: &str = "…";

static LEVEL: AtomicU8 = AtomicU8::new(Level::Info as u8);
static LOG: Mutex<Log> = Mutex::new(Log::new());
/// For the thread that writes: there is something to do.
static NEWS: Condvar = Condvar::new();
/// All lines are written.
static DONE: Condvar = Condvar::new();

impl Level {
    /// As lines have it, and as the systemd journal does.
    const ALL: [(Level, &str, u8); 4] = [
        (Level::Error, "error", 3),
        (Level::Warn, "warn ", 4),
        (Level::Info, "info ", 6),
        (Level::Debug, "debug", 7),
    ];
}

/// Lines above this level are left out.
pub fn set_level(level: Level) {
    LEVEL.store(level as u8, Ordering::Relaxed);
    let mut log = lock();
    if level == Level::Debug {
        (log.most, log.until) = (KEPT_OF_DEBUG, None);
        // Growing amid a film it would keep the memory of that from going back to the system.
        let more = KEPT_OF_DEBUG - log.lines.len();
        log.lines.reserve_exact(more);
    } else if log.most > KEPT && log.until.is_none() {
        log.until = Some(Instant::now() + AFTER);
        log.wake();
    }
}

#[inline]
pub fn is_on(level: Level) -> bool {
    level as u8 <= LEVEL.load(Ordering::Relaxed)
}

/// To be called by the macros, which have looked at the level.
#[cold]
pub fn write(level: Level, text: Arguments<'_>) {
    let line = line(level, text);
    let mut log = lock();
    log.keep(line.as_bytes());
    if log.has_writer {
        log.wake();
        return;
    }
    let writer = thread::Builder::new().name("log".to_string());
    log.has_writer = writer.spawn(write_all).is_ok();
    if !log.has_writer {
        log.due = 0;
        drop(log);
        // `eprintln!` would panic when the disk with the log is full, or nobody reads it any more.
        let _ = io::stderr().write_all(line.as_bytes());
    }
}

/// How many lines there have been: another number means that [`since`] has others.
pub fn written() -> u64 {
    lock().written
}

/// The last lines, each with its time and level, the newest at the end: those after so many since
/// the start, as far as they are kept. Says how many there have been by now.
pub fn since(number: u64) -> (String, u64) {
    let log = lock();
    (log.since(number), log.written)
}

/// Waits for the lines to be written, as the program is about to end. Not for long: maybe nobody
/// reads them.
pub fn finish() {
    let is_busy = |log: &mut Log| log.has_writer && (log.due > 0 || log.is_writing);
    drop(DONE.wait_timeout_while(lock(), FAREWELL, is_busy));
}

fn lock() -> MutexGuard<'static, Log> {
    LOG.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Log {
    lines: VecDeque<u8>,
    /// How many of them there are, and have been.
    count: u64,
    written: u64,
    /// The most bytes of them, and until when that is more than usual.
    most: usize,
    until: Option<Instant>,
    /// How many bytes at the end are still to be written, and how many lines went before they were.
    due: usize,
    lost: u64,
    has_writer: bool,
    is_writing: bool,
    is_asleep: bool,
}

impl Log {
    const fn new() -> Log {
        Log {
            lines: VecDeque::new(),
            count: 0,
            written: 0,
            most: KEPT,
            until: None,
            due: 0,
            lost: 0,
            has_writer: false,
            is_writing: false,
            is_asleep: false,
        }
    }

    fn keep(&mut self, line: &[u8]) {
        self.trim(self.most - line.len());
        self.lines.extend(line);
        self.count += 1;
        self.written += 1;
        self.due += line.len();
    }

    /// Drops the oldest lines until there are no more bytes than this.
    fn trim(&mut self, most: usize) {
        while self.lines.len() > most {
            let end = self.lines.iter().position(|&byte| byte == b'\n');
            self.lines.drain(..=end.unwrap_or(self.lines.len() - 1));
            self.count -= 1;
            if self.due > self.lines.len() {
                self.due = self.lines.len();
                self.lost += 1;
            }
        }
    }

    /// Gives back the memory that many lines took.
    fn shrink(&mut self) {
        (self.most, self.until) = (KEPT, None);
        self.trim(KEPT);
        self.lines.shrink_to(KEPT);
    }

    fn since(&self, number: u64) -> String {
        let wanted = match self.written.checked_sub(number) {
            Some(wanted) if wanted < self.count => wanted as usize,
            // The rest is gone, or this was said of another run of the program.
            _ => self.count as usize,
        };
        let ends = self.lines.iter().rev().zip(0..);
        let mut ends = ends.filter(|(byte, _)| **byte == b'\n');
        let length = ends.nth(wanted).map_or(self.lines.len(), |(_, at)| at);
        self.last(length, length)
    }

    /// The first `count` of the last `length` bytes.
    fn last(&self, length: usize, count: usize) -> String {
        let start = self.lines.len() - length;
        let bytes = self.lines.range(start..start + count).copied().collect();
        String::from_utf8(bytes).unwrap_or_default()
    }

    /// The lines to be written next.
    fn next(&mut self) -> String {
        let start = self.lines.len() - self.due;
        let part = self.lines.range(start..start + self.due.min(PART));
        let end = part.rev().position(|&byte| byte == b'\n');
        let part = self.due.min(PART) - end.unwrap_or(0);
        let mut lines = self.last(self.due, part);
        self.due -= part;
        let lost = std::mem::take(&mut self.lost);
        if lost > 0 {
            let text = format_args!("{lost} lines are lost: nobody took them in time");
            lines.insert_str(0, &line(Level::Warn, text));
        }
        lines
    }

    fn wake(&mut self) {
        if std::mem::take(&mut self.is_asleep) {
            NEWS.notify_one();
        }
    }
}

/// Writes the lines as they come, for as long as the program runs.
fn write_all() {
    let is_journal = is_journal();
    let mut log = lock();
    loop {
        if log.due > 0 {
            let mut lines = log.next();
            log.is_writing = true;
            drop(log);
            if is_journal {
                lines = for_journal(&lines);
            }
            // The disk with the log may be full, or nobody reads it any more.
            let _ = io::stderr().write_all(lines.as_bytes());
            log = lock();
            log.is_writing = false;
            continue;
        }
        DONE.notify_all();
        let left = log
            .until
            .map(|until| until.saturating_duration_since(Instant::now()));
        if left == Some(Duration::ZERO) {
            log.shrink();
            continue;
        }
        log.is_asleep = true;
        log = match left {
            Some(left) => {
                let waited = NEWS.wait_timeout(log, left);
                waited.unwrap_or_else(PoisonError::into_inner).0
            }
            None => NEWS.wait(log).unwrap_or_else(PoisonError::into_inner),
        };
        log.is_asleep = false;
    }
}

/// Whether stderr is the systemd journal, which adds the time itself and has its own levels.
/// `JOURNAL_STREAM` alone is not enough: it is inherited, and stderr may be redirected.
#[cfg(unix)]
fn is_journal() -> bool {
    use std::os::unix::fs::MetadataExt;
    let stderr = std::fs::metadata("/proc/self/fd/2");
    let journal = std::env::var("JOURNAL_STREAM").ok();
    stderr
        .ok()
        .zip(journal)
        .is_some_and(|(stderr, journal)| journal == format!("{}:{}", stderr.dev(), stderr.ino()))
}

#[cfg(not(unix))]
fn is_journal() -> bool {
    false
}

fn for_journal(lines: &str) -> String {
    let mut out = String::with_capacity(lines.len());
    for line in lines.split_inclusive('\n') {
        let (before, text) = line.split_at_checked(BEFORE).unwrap_or(("", line));
        let mut levels = Level::ALL.iter();
        let level = levels.find(|(_, name, _)| before.trim_end().ends_with(name.trim_end()));
        let _ = write!(out, "<{}>{text}", level.map_or(6, |(.., number)| *number));
    }
    out
}

fn line(level: Level, text: Arguments<'_>) -> String {
    let (_, name, _) = Level::ALL[level as usize];
    let mut plain = Plain(String::new());
    if plain.write_fmt(text).is_err() {
        // The rest of a key could not be told from a word.
        let whole = plain.0.trim_end_matches(|c: char| !c.is_whitespace());
        plain.0.truncate(whole.len());
    }
    let mut text = mask(&plain.0);
    if text.len() > LONGEST {
        text.truncate(text.floor_char_boundary(LONGEST));
        text.push_str(LEFT_OUT);
    }
    format!("{} {name} {text}\n", clock::time())
}

/// Takes a text as one line of a bounded length that a terminal shows as it is.
struct Plain(String);

impl fmt::Write for Plain {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for c in text.chars() {
            if self.0.len() >= LOOKED_AT {
                return Err(fmt::Error);
            }
            match c {
                // These change the order in which the others are shown, or start a line.
                '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
                    self.0.extend(c.escape_unicode());
                }
                c if c.is_control() => self.0.extend(c.escape_default()),
                c => self.0.push(c),
            }
        }
        Ok(())
    }
}

/// Leaves out of a text what may let others in. Of a link only the host stays, as trackers and
/// sites have the key of a user in the rest; of a request what it names and numbers; of a hash the
/// start, as whoever knows all of it may play the torrent. What looks like a key goes too.
pub fn mask(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_inclusive(char::is_whitespace) {
        let bare = word.trim_end();
        let bare = bare.trim_end_matches(['"', '\'', ':', ',', '.', ';', ')', ']', '>']);
        mask_word(bare, &mut out);
        out.push_str(&word[bare.len()..]);
    }
    out
}

fn mask_word(word: &str, out: &mut String) {
    let link = word.find("://");
    if let Some((path, query)) = word.split_once('?')
        && word.starts_with('/')
        && link.is_none_or(|link| path.len() < link)
    {
        shorten(path, out);
        for (at, pair) in query.split('&').enumerate() {
            out.push(if at == 0 { '?' } else { '&' });
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            shorten(name, out);
            if name.len() < pair.len() {
                out.push('=');
            }
            let is_number = |c: char| c.is_ascii_digit() || c == ',';
            match value.chars().all(is_number) || is_hash(value) {
                true => shorten(value, out),
                false => out.push_str(LEFT_OUT),
            }
        }
        return;
    }
    // Both have other links in them.
    let lower = word.to_ascii_lowercase();
    if let Some(at) = ["magnet:?", "%3a%2f%2f"]
        .into_iter()
        .filter_map(|mark| lower.find(mark))
        .min()
    {
        shorten(&word[..at], out);
        out.push_str(if lower[at..].starts_with('m') {
            "magnet:"
        } else {
            ""
        });
        out.push_str(LEFT_OUT);
        return;
    }
    let Some((scheme, rest)) = link.map(|link| word.split_at(link + 3)) else {
        shorten(word, out);
        return;
    };
    shorten(scheme, out);
    if scheme.ends_with("s3://") {
        shorten(rest, out);
        return;
    }
    // There may be a password before the host, with whatever in it.
    if rest.contains('@') {
        out.push_str(LEFT_OUT);
        return;
    }
    let (host, target) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    shorten(host, out);
    out.push_str(if target.len() > 1 { "/…" } else { target });
}

fn is_hash(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Copies a text but for hashes and what no word is like.
fn shorten(text: &str, out: &mut String) {
    let is_part = |c: char| c.is_ascii_alphanumeric();
    let mut rest = text;
    while let Some(start) = rest.find(is_part) {
        let (before, after) = rest.split_at(start);
        let run = &after[..after.find(|c| !is_part(c)).unwrap_or(after.len())];
        out.push_str(before);
        let digits = run.bytes().filter(u8::is_ascii_digit).count();
        if is_hash(run) {
            out.push_str(&run[..8]);
        }
        match run.len() >= 32 || run.len() >= 20 && (1..run.len()).contains(&digits) {
            true => out.push_str(LEFT_OUT),
            false => out.push_str(run),
        }
        rest = &after[run.len()..];
    }
    out.push_str(rest);
}

/// Leaves out of what a tracker says what only its link has: it may name the key of the user, and
/// that may be a short one.
pub fn without_key(said: &str, link: &str) -> String {
    let rest = link.split_once("://").map_or(link, |(_, rest)| rest);
    let mut said = said.to_string();
    for part in rest.split(['/', '?', '&']).skip(1) {
        let value = part.split_once('=').map_or(part, |(_, value)| value);
        // No key is as short, and this one is in the links of all.
        if value.len() >= 4 && !value.starts_with("announce") {
            said = said.replace(value, LEFT_OUT);
        }
    }
    said
}

/// A torrent as all lines name it: by the start of its hash.
pub struct Short<'a>(pub &'a InfoHash);

impl fmt::Display for Short<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0[..4]
            .iter()
            .try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

/// A number of bytes.
pub struct Size(pub u64);

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tenths = |shift: u32| self.0 as f64 / (1u64 << shift) as f64;
        match self.0 {
            ..0x400 => write!(f, "{} B", self.0),
            0x400..0x10_0000 => write!(f, "{:.0} KiB", tenths(10)),
            0x10_0000..0x4000_0000 => write!(f, "{:.1} MiB", tenths(20)),
            _ => write!(f, "{:.2} GiB", tenths(30)),
        }
    }
}

/// How long something took.
pub struct Took(pub Duration);

impl fmt::Display for Took {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.as_secs() {
            0 => write!(f, "{} ms", self.0.as_millis()),
            1..120 => write!(f, "{:.1} s", self.0.as_secs_f64()),
            seconds @ 120..7200 => write!(f, "{} min", seconds / 60),
            seconds => write!(f, "{:.1} h", seconds as f64 / 3600.0),
        }
    }
}

/// Nothing of the text is made up unless the level is on.
#[macro_export]
macro_rules! log {
    ($level:ident, $($text:tt)*) => {
        if $crate::log::is_on($crate::log::Level::$level) {
            $crate::log::write($crate::log::Level::$level, format_args!($($text)*));
        }
    };
}

#[macro_export]
macro_rules! error {
    ($($text:tt)*) => { $crate::log!(Error, $($text)*) };
}

#[macro_export]
macro_rules! warning {
    ($($text:tt)*) => { $crate::log!(Warn, $($text)*) };
}

#[macro_export]
macro_rules! info {
    ($($text:tt)*) => { $crate::log!(Info, $($text)*) };
}

#[macro_export]
macro_rules! debug {
    ($($text:tt)*) => { $crate::log!(Debug, $($text)*) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_have_a_level_and_a_time() {
        for (level, name, number) in Level::ALL {
            let shown = line(level, format_args!("no {}", "space"));
            assert_eq!(&shown[BEFORE - 7..], format!(" {name} no space\n"));
            assert!(shown[..BEFORE - 7].ends_with('Z'), "{shown}");
            assert_eq!(for_journal(&shown), format!("<{number}>no space\n"));
        }
        let two = [Level::Warn, Level::Error].map(|level| line(level, format_args!("a")));
        assert_eq!(for_journal(&two.concat()), "<4>a\n<3>a\n");
        assert!(Level::Error < Level::Warn && Level::Info < Level::Debug);
    }

    #[test]
    fn no_text_passes_for_a_line_or_moves_the_cursor() {
        let shown = |text: &str| line(Level::Info, format_args!("{text}"))[BEFORE..].to_string();
        for (text, expected) in [
            (
                "a\n2026-12-31T00:00:00Z error b",
                r"a\n2026-12-31T00:00:00Z error b",
            ),
            (
                "a\r\u{1b}[2Jb\u{9b}1m\u{7f}",
                r"a\r\u{1b}[2Jb\u{9b}1m\u{7f}",
            ),
            ("a\u{202e}b\u{2028}c", r"a\u{202e}b\u{2028}c"),
            ("Фильм 🎬 \"a\"", "Фильм 🎬 \"a\""),
        ] {
            assert_eq!(shown(text), format!("{expected}\n"));
        }
        let long = shown(&"я ".repeat(5 << 20));
        assert!(long.len() < LONGEST + 10 && long.ends_with("…\n"), "{long}");
        let target = format!("/stream?link={}&index=1&play", "magnet%3A".repeat(3000));
        assert_eq!(shown(&target), "/stream?link=…&index=1&play\n");
        let mut plain = Plain(String::new());
        assert!(plain.write_str(&"a".repeat(LOOKED_AT + 1)).is_err());
    }

    #[test]
    fn what_lets_others_in_is_left_out() {
        const KEY: &str = "0123456789abcdef0123456789abcdef";
        const HASH: &str = "8fd482f8af1da3d5c7528769505aaf6fe00f779b";
        for (text, expected) in [
            // Trackers.
            (
                format!("tracker 8fd482f8 http://bt.example:80/{KEY}/announce: timed out"),
                "tracker 8fd482f8 http://bt.example:80/…: timed out",
            ),
            (
                "https://t.example/announce.php?passkey=short: refused".to_string(),
                "https://t.example/…: refused",
            ),
            (
                format!("udp://t.example:1337/announce?key={KEY}"),
                "udp://t.example:1337/…",
            ),
            (format!("http://{KEY}.t.example/a"), "http://….t.example/…"),
            (
                format!("\"http://t.example/{KEY}\" is not the URL of a tracker"),
                "\"http://t.example/…\" is not the URL of a tracker",
            ),
            (
                format!("[\"http://a.example/x\",\"http://b.example/{KEY}\"]"),
                "[\"http://a.example/…\"]",
            ),
            (
                format!("your passkey {KEY} is unknown"),
                "your passkey … is unknown",
            ),
            // Links of sites and of S3.
            ("http://me:pa/ss@site.example/dl/1".to_string(), "http://…"),
            (
                format!("https://b.s3.example/a.torrent?X-Amz-Signature={KEY}{KEY}&X-Amz-Date=1"),
                "https://b.s3.example/…",
            ),
            (
                "s3://films/Show/e1.mkv".to_string(),
                "s3://films/Show/e1.mkv",
            ),
            (
                "key AKIAIOSFODNN7EXAMPLE unknown".to_string(),
                "key … unknown",
            ),
            (
                format!("Magnet:?xt=urn:btih:{HASH}&tr=http://t.example/{KEY}/announce"),
                "magnet:…",
            ),
            // Requests.
            (
                format!("GET /stream/a.mkv?link={HASH}&index=1&hide=1,2&play from"),
                "GET /stream/a.mkv?link=8fd482f8…&index=1&hide=1,2&play from",
            ),
            (
                "/stream?link=http%3A%2F%2Fsite%2Fdl%3Fkey%3Dhush&title=a%20b&save".to_string(),
                "/stream?link=…&title=…&save",
            ),
            (
                format!("/stream?link=magnet:?xt=urn:btih:{HASH}&tr=http://t/{KEY}&stat"),
                "/stream?link=…&tr=…&stat",
            ),
            ("/stream/http://t/hush".to_string(), "/stream/http://t/…"),
            ("/a/http%3a%2F%2ft%2Fhush".to_string(), "/a/http…"),
            (format!("/play/{HASH}/1"), "/play/8fd482f8…/1"),
            // What has nothing to hide.
            (
                "tsr 0.8.1 serves http://0.0.0.0:8090".to_string(),
                "tsr 0.8.1 serves http://0.0.0.0:8090",
            ),
            (
                "http://[2001:db8::1]:8090/ \"Show.S01E01.1080p.mkv\" 8.8.8.8:6881".to_string(),
                "http://[2001:db8::1]:8090/ \"Show.S01E01.1080p.mkv\" 8.8.8.8:6881",
            ),
            (
                "Фильм? Да: 12345678901234567890".to_string(),
                "Фильм? Да: 12345678901234567890",
            ),
        ] {
            assert_eq!(mask(&text), expected);
        }
    }

    #[test]
    fn a_tracker_cannot_tell_a_short_key() {
        for (said, link, expected) in [
            (
                "no user h4sh1",
                "http://t.example/h4sh1/announce",
                "no user …",
            ),
            (
                "announce: bad passkey 'h4sh1'",
                "http://t.example/announce.php?passkey=h4sh1&a=b",
                "announce: bad passkey '…'",
            ),
            ("not here", "udp://t.example:80/announce", "not here"),
        ] {
            assert_eq!(without_key(said, link), expected);
        }
    }

    #[test]
    fn numbers_are_short() {
        let sizes = [0, 1023, 1024, 1_572_864, 5 << 30].map(|size| Size(size).to_string());
        assert_eq!(sizes, ["0 B", "1023 B", "1 KiB", "1.5 MiB", "5.00 GiB"]);
        let times = [0, 999, 1500, 119_999, 120_000, 9_000_000];
        let times = times.map(|time| Took(Duration::from_millis(time)).to_string());
        assert_eq!(
            times,
            ["0 ms", "999 ms", "1.5 s", "120.0 s", "2 min", "2.5 h"]
        );
        assert_eq!(Short(&[0x0a; 20]).to_string(), "0a0a0a0a");
    }

    fn numbered(number: usize) -> String {
        format!("{number} {}\n", "я".repeat(number % 90))
    }

    #[test]
    fn the_last_lines_are_kept() {
        let mut log = Log::new();
        let all = |range: std::ops::Range<usize>| range.map(numbered).collect::<String>();
        for number in 0..5000 {
            log.keep(numbered(number).as_bytes());
            assert!(log.lines.capacity() <= KEPT);
        }
        let first = 5000 - log.count as usize;
        assert_eq!(log.since(0), all(first..5000));
        assert!(log.lines.len() + numbered(first - 1).len() > KEPT);
        assert_eq!(log.since(4990), all(4990..5000));
        assert_eq!(log.since(5000), "");
        assert_eq!(log.since(5001), log.since(0), "another run of the server");

        // More while somebody looks for a trouble, and then as before.
        log.most = KEPT_OF_DEBUG;
        for number in 5000..90_000 {
            log.keep(numbered(number).as_bytes());
        }
        assert!(log.lines.len() > KEPT_OF_DEBUG / 2 && log.lines.capacity() <= KEPT_OF_DEBUG);
        log.shrink();
        assert_eq!(log.lines.capacity(), KEPT);
        let first = 90_000 - log.count as usize;
        assert_eq!(log.since(0), all(first..90_000));
    }

    #[test]
    fn what_nobody_takes_in_time_is_counted() {
        let mut log = Log::new();
        log.keep(b"1\n");
        log.keep(b"2\n");
        assert_eq!(log.next(), "1\n2\n");
        assert_eq!(log.due, 0);
        for number in 0..5000 {
            log.keep(numbered(number).as_bytes());
        }
        let left = log.count;
        let mut out = log.next();
        assert!(
            out.contains(&format!("{} lines are lost", 5000 - left)),
            "{out}"
        );
        while log.due > 0 {
            out += &log.next();
        }
        let (_, lines) = out.split_once('\n').unwrap();
        assert_eq!(lines, log.since(0));
        // More than is written at a time.
        log.most = KEPT_OF_DEBUG;
        for number in 0..5000 {
            log.keep(numbered(number).as_bytes());
        }
        let first = log.next();
        assert!(first.len() <= PART && first.ends_with('\n') && log.due > 0);
    }
}
