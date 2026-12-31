//! What whoever runs the server is told: a line each, on stderr. The last ones are kept.

use std::collections::VecDeque;
use std::fmt::Arguments;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::clock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Something does not work and may need the user.
    Warn,
    /// What the server does by itself, and seldom.
    Info,
    /// Failures of trackers and corrupt pieces.
    Debug,
}

/// The most bytes of lines kept. A power of two, as the buffer doubles until it has room for them.
const KEPT: usize = 64 << 10;

static LEVEL: AtomicU8 = AtomicU8::new(Level::Info as u8);

/// Lines above this level are left out.
pub fn set_level(level: Level) {
    LEVEL.store(level as u8, Ordering::Relaxed);
}

pub fn write(level: Level, text: Arguments<'_>) {
    if level as u8 > LEVEL.load(Ordering::Relaxed) {
        return;
    }
    static JOURNAL: OnceLock<bool> = OnceLock::new();
    let mut line = line(level, text, false);
    RECENT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keep(line.as_bytes());
    if *JOURNAL.get_or_init(is_journal) {
        line = self::line(level, text, true);
    }
    // `eprintln!` would panic when the disk with the log is full, or nobody reads it any more.
    let _ = io::stderr().write_all(line.as_bytes());
}

static RECENT: Mutex<Recent> = Mutex::new(Recent {
    lines: VecDeque::new(),
    written: 0,
});

struct Recent {
    lines: VecDeque<u8>,
    written: u64,
}

impl Recent {
    fn keep(&mut self, line: &[u8]) {
        self.written += 1;
        if line.len() > KEPT {
            return;
        }
        while self.lines.len() + line.len() > KEPT {
            let end = self.lines.iter().position(|&byte| byte == b'\n');
            self.lines.drain(..=end.unwrap_or(self.lines.len() - 1));
        }
        self.lines.extend(line);
    }
}

/// How many lines there have been: another number means that [`recent`] has others.
pub fn written() -> u64 {
    let recent = RECENT.lock().unwrap_or_else(PoisonError::into_inner);
    recent.written
}

/// The last lines, each with its time and level, the newest at the end.
pub fn recent() -> String {
    let recent = RECENT.lock().unwrap_or_else(PoisonError::into_inner);
    let (first, second) = recent.lines.as_slices();
    String::from_utf8_lossy(&[first, second].concat()).into_owned()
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

fn line(level: Level, text: Arguments<'_>, journal: bool) -> String {
    let (number, name) = match level {
        Level::Warn => (4, "warn "),
        Level::Info => (6, "info "),
        Level::Debug => (7, "debug"),
    };
    match journal {
        true => format!("<{number}>{text}\n"),
        false => format!("{} {name} {text}\n", clock::time()),
    }
}

#[macro_export]
macro_rules! warning {
    ($($text:tt)*) => { $crate::log::write($crate::log::Level::Warn, format_args!($($text)*)) };
}

#[macro_export]
macro_rules! info {
    ($($text:tt)*) => { $crate::log::write($crate::log::Level::Info, format_args!($($text)*)) };
}

#[macro_export]
macro_rules! debug {
    ($($text:tt)*) => { $crate::log::write($crate::log::Level::Debug, format_args!($($text)*)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_have_a_level_and_a_time() {
        let of = |level, journal| line(level, format_args!("no {}", "space"), journal);
        assert_eq!(of(Level::Warn, true), "<4>no space\n");
        let shown = of(Level::Info, false);
        assert!(shown.ends_with("Z info  no space\n"), "{shown}");
        assert_eq!(shown.len(), "2013-05-24T00:00:00Z info  no space\n".len());
    }

    #[test]
    fn the_last_lines_are_kept() {
        let mut recent = Recent {
            lines: VecDeque::new(),
            written: 0,
        };
        let line = |number: usize| format!("{number} {}\n", "я".repeat(number % 90));
        for number in 0..5000 {
            recent.keep(line(number).as_bytes());
            assert!(recent.lines.capacity() <= KEPT);
        }
        recent.keep(&[b'x'; KEPT + 1]);
        assert_eq!(recent.written, 5001);
        let kept = String::from_utf8(recent.lines.into()).unwrap();
        let first = 5000 - kept.lines().count();
        assert_eq!(kept, (first..5000).map(line).collect::<String>());
        assert!(kept.len() + line(first - 1).len() > KEPT);
    }
}
