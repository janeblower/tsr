//! A reader: where it is, and how fast it goes.

use super::*;

/// Bytes per second a reader is taken to need at least when blocks are asked for: it is not known
/// what one that waits would.
pub(super) const RATE: u64 = 4 << 20;
/// Seconds the pace of a reader is averaged over, and after how many it is known.
const TERM: u32 = 32;
pub(super) const KNOWN: u32 = 8;
/// A client that takes nothing for so many seconds is paused, which says nothing of its pace.
pub(super) const PAUSE: u32 = 60;

pub(super) struct Reader {
    pub(super) id: ReaderId,
    pub(super) torrent: TorrentId,
    pub(super) pos: u64,
    pub(super) end: u64,
    /// Where the file ends, whatever the reader was asked for.
    pub(super) file_end: u64,
    /// The start and end of its window, as last computed.
    pub(super) window: Range<u64>,
    /// Where the windows were last computed for it.
    pub(super) planned: u64,
    /// It wants data that is not here, since then.
    pub(super) waiting: Option<Instant>,
    /// Its client takes no data, since then.
    pub(super) blocked: Option<Instant>,
    /// Pieces it was given parts of before they were checked, with their generations and the
    /// first block given.
    pub(super) unchecked: Vec<(u32, u64, u32)>,
    /// Bytes per second it takes, and where it was when that was last measured.
    pub(super) rate: u64,
    pub(super) measured: u64,
    /// Bytes per second of the film, over how many seconds that was seen, and for how many its
    /// client has taken nothing. `None` until the client once had enough: before that it fills
    /// itself as fast as it can.
    pub(super) pace: Option<(u64, u32, u32)>,
    /// It had to wait in the last second, and how often its window by time was doubled for that.
    pub(super) stalled: bool,
    pub(super) doubled: u32,
    pub(super) waker: Option<Waker>,
    pub(super) closed: bool,
    /// It skips most of what another reads.
    pub(super) along: bool,
}

impl Reader {
    pub(super) fn new(
        id: ReaderId,
        torrent: TorrentId,
        range: Range<u64>,
        file_end: u64,
    ) -> Reader {
        Reader {
            id,
            torrent,
            pos: range.start,
            end: range.end,
            file_end,
            window: range.start..range.start,
            planned: range.start,
            waiting: None,
            blocked: None,
            unchecked: Vec::new(),
            rate: RATE,
            measured: range.start,
            pace: None,
            stalled: false,
            doubled: 0,
            waker: None,
            closed: false,
            along: false,
        }
    }

    /// Gives it up. Whoever waits for it is told.
    pub(super) fn shut(&mut self) {
        self.closed = true;
        self.wake();
    }

    /// Notes how much it took in a second.
    pub(super) fn pace(&mut self, taken: u64) {
        let Some((pace, known, still)) = &mut self.pace else {
            self.pace = self.blocked.map(|_| (0, 0, 0));
            return;
        };
        let stalled = *known >= KNOWN && self.waiting.is_some();
        self.doubled += u32::from(stalled && !self.stalled);
        self.stalled = stalled;
        if taken == 0 {
            // A reader that waits for data is held up by the swarm, not paused.
            *still = if self.waiting.is_some() {
                0
            } else {
                *still + 1
            };
            return;
        }
        // Players take in bursts: the seconds before one belong to it, but only a few of them, as
        // it may have been a pause.
        let still = std::mem::take(still);
        let span = still.min(KNOWN) + 1;
        if still < PAUSE && self.waiting.is_none() {
            let all = (*known + span).min(TERM);
            let new = span.min(all);
            let sum = *pace * u64::from(all - new) + taken / u64::from(span) * u64::from(new);
            (*pace, *known) = (sum / u64::from(all), all);
        }
    }

    /// Whether it still wants something.
    pub(super) fn is_open(&self) -> bool {
        !self.closed && self.pos < self.end
    }

    /// How soon it comes to a place in the torrent.
    pub(super) fn reaches(&self, at: u64) -> Duration {
        let rate = self.rate.max(RATE);
        Duration::from_millis(at.saturating_sub(self.pos).saturating_mul(1000) / rate)
    }

    /// How far it comes in a time.
    pub(super) fn covers(&self, time: Duration) -> u64 {
        let rate = self.rate.max(RATE);
        rate.saturating_mul(time.as_millis() as u64) / 1000
    }

    pub(super) fn wake(&mut self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}
