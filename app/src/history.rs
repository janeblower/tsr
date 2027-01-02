//! The last quarter of an hour of the server, for charts.

use std::collections::{BTreeMap, VecDeque};
use std::rc::Weak;
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::time::{Instant, sleep};
use tsr_engine::InfoHash;

use crate::api::App;
use crate::{host, memory};

/// Seconds between two samples, and how many are kept.
pub const PERIOD: u64 = 5;
pub const SAMPLES: usize = 180;

/// One value of each of so many series, the oldest first.
#[derive(Default)]
pub struct Series<const N: usize>(VecDeque<[u64; N]>);

impl<const N: usize> Series<N> {
    fn push(&mut self, sample: [u64; N]) {
        if self.0.len() == SAMPLES {
            self.0.pop_front();
        }
        self.0.push_back(sample);
    }

    pub fn column(&self, at: usize) -> impl Iterator<Item = u64> {
        self.0.iter().map(move |sample| sample[at])
    }
}

/// What is sampled of the server, in this order.
pub const SERVER: [&str; 10] = [
    "download",
    "upload",
    "peers",
    "utp",
    "buffer",
    "viewers",
    "memory",
    "busy",
    "cpu",
    "connections",
];
/// The same of each open torrent.
pub const TORRENT: [&str; 4] = ["download", "upload", "peers", "buffer"];

#[derive(Default)]
pub struct History {
    pub server: Series<10>,
    pub torrents: BTreeMap<InfoHash, Series<4>>,
}

/// Samples while the server is there. Keeps no torrent open.
pub async fn run(app: Weak<App>) {
    let metrics = Handle::current().metrics();
    let read = || {
        let busy = metrics.worker_total_busy_duration(0);
        (Instant::now(), busy, host::cpu_millis().unwrap_or_default())
    };
    let mut last = read();
    loop {
        sleep(Duration::from_secs(PERIOD)).await;
        let Some(app) = app.upgrade() else {
            return;
        };
        let now = read();
        let passed = (now.0 - last.0).as_millis().max(1);
        // In percent of one core.
        let share = |millis: u128| u64::try_from(millis * 100 / passed).unwrap_or(u64::MAX);
        let busy = share((now.1.saturating_sub(last.1)).as_millis());
        let cpu = share(now.2.saturating_sub(last.2).into());
        last = now;
        sample(&app, busy, cpu);
    }
}

pub fn sample(app: &App, busy: u64, cpu: u64) {
    app.connections.borrow_mut().measure();
    let engine = &app.library.engine;
    let mut open = engine.list();
    open.retain(|torrent| torrent.open);
    let peers = engine.peers();
    let utp = peers.iter().filter(|peer| peer.utp.is_some()).count();
    let (viewers, connections) = {
        let connections = app.connections.borrow();
        (connections.viewers(), connections.open.len())
    };
    let mut history = app.history.borrow_mut();
    history.server.push([
        open.iter().map(|torrent| torrent.download_rate).sum(),
        open.iter().map(|torrent| torrent.upload_rate).sum(),
        peers.len() as u64,
        utp as u64,
        engine.usage().held,
        viewers as u64,
        memory::taken().unwrap_or_default(),
        busy,
        cpu,
        connections as u64,
    ]);
    history
        .torrents
        .retain(|hash, _| open.iter().any(|torrent| torrent.hash == *hash));
    for torrent in open {
        let held = engine.details(&torrent.hash).map_or(0, |it| it.held);
        history.torrents.entry(torrent.hash).or_default().push([
            torrent.download_rate,
            torrent.upload_rate,
            torrent.peers.connected as u64,
            held,
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_samples_are_kept() {
        let mut series = Series::<1>::default();
        (0..SAMPLES as u64 + 2).for_each(|at| series.push([at]));
        let kept: Vec<_> = series.column(0).collect();
        assert_eq!((kept.len(), kept[0]), (SAMPLES, 2));
    }
}
