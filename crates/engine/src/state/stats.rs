//! What can be told of the torrents, their peers and the network, for those who watch the server.
//! Looking keeps no torrent open.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tsr_wire::tracker::Tracker as Target;

use super::{Shared, State, Torrent, Trouble};
use crate::InfoHash;
use crate::cache::{CacheStats, ReaderStats, TorrentId};
use crate::dht::DhtStats;
use crate::queue::Source;
use crate::schedule::Pace;

/// Outcomes of connections with peers since the start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dials {
    pub tcp: u64,
    pub tcp_failed: u64,
    pub utp: u64,
    pub utp_failed: u64,
    /// Of those that succeeded.
    pub encrypted: u64,
    /// Peers that called us and were let in, or not.
    pub incoming: u64,
    pub incoming_failed: u64,
}

/// What has happened to the pieces of a torrent since it was added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub verified: u64,
    /// Pieces whose hash was wrong.
    pub corrupt: u64,
    /// Bytes of blocks that were of no use.
    pub wasted: u64,
    /// Blocks asked of a second peer.
    pub repeats: u64,
    /// Pieces that made room for others.
    pub evicted: u64,
}

impl Tally {
    pub(super) fn add(&mut self, other: Tally) {
        self.verified += other.verified;
        self.corrupt += other.corrupt;
        self.wasted += other.wasted;
        self.repeats += other.repeats;
        self.evicted += other.evicted;
    }
}

#[derive(Clone, Debug)]
pub struct PeerStats {
    pub hash: InfoHash,
    pub address: SocketAddr,
    /// As the peer calls itself, or by the start of its id.
    pub client: String,
    /// `None` over TCP.
    pub utp: Option<tsr_utp::Stats>,
    pub encrypted: bool,
    pub incoming: bool,
    pub source: &'static str,
    pub connected: Duration,
    /// Bytes per second, and all since it was connected.
    pub download_rate: u64,
    pub upload_rate: u64,
    pub downloaded: u64,
    pub uploaded: u64,
    /// Pieces it has.
    pub pieces: u32,
    /// Those of the torrent; 0 while they are not known.
    pub of: u32,
    /// It gives us nothing, and we give it nothing.
    pub choking: bool,
    pub choked: bool,
    /// It wants something of ours.
    pub interested: bool,
    /// Blocks it waits for from us.
    pub owed: usize,
    pub pace: Pace,
}

/// How many addresses of a torrent there are, and of what kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AddressStats {
    pub known: usize,
    pub pex: usize,
    pub dht: usize,
    pub tracker: usize,
    pub retracker: usize,
    pub connecting: usize,
    pub connected: usize,
    /// Their last call was not answered.
    pub failed: usize,
    /// They have sent something of use.
    pub worked: usize,
    pub banned: usize,
}

#[derive(Clone, Debug)]
pub struct TrackerStats {
    /// Without the path: that may hold a key.
    pub url: String,
    pub source: &'static str,
    pub answered: bool,
    /// Since its last answer or failure.
    pub ago: Option<Duration>,
    pub peers: usize,
    pub seeds: Option<u32>,
    pub leechers: Option<u32>,
    /// Seconds it asked to be left alone for.
    pub interval: Option<u32>,
    /// Until it is asked again.
    pub next: Option<Duration>,
    pub error: Option<String>,
}

/// What a tracker said the last time.
#[derive(Default)]
pub struct Report {
    pub at: Option<Instant>,
    pub peers: usize,
    pub seeds: Option<u32>,
    pub leechers: Option<u32>,
    pub interval: Option<u32>,
    pub next: Option<Instant>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TorrentStats {
    pub hash: InfoHash,
    pub open: bool,
    pub joined: bool,
    pub private: bool,
    /// Since it was opened.
    pub opened: Option<Duration>,
    pub download_rate: u64,
    pub upload_rate: u64,
    pub downloaded: u64,
    pub uploaded: u64,
    pub tally: Tally,
    /// Pieces in memory, those of them that are checked, and the bytes they take.
    pub cached: u64,
    pub checked: u64,
    pub held: u64,
    /// Peers that send the list of files, while it is not known.
    pub describing: usize,
    /// Pieces of that list that have come, of how many.
    pub metadata: Option<(usize, usize)>,
    /// Peers are given nothing for now, as a reader waits for data.
    pub paused: bool,
    /// Why nothing comes, once that has lasted.
    pub trouble: Option<Trouble>,
    /// Until it is closed, if nobody reads it in that time.
    pub closes_in: Option<Duration>,
    pub addresses: AddressStats,
    pub trackers: Vec<TrackerStats>,
    pub readers: Vec<ReaderStats>,
    /// Parts to store, those stored, and whether one is being written or that has failed.
    pub storing: Option<(usize, usize, bool, bool)>,
}

#[derive(Clone, Copy, Debug)]
pub struct NetworkStats {
    /// Where peers can connect to us over IPv4 and IPv6, as far as others see.
    pub port: Option<u16>,
    pub port_v6: Option<u16>,
    pub ipv6: bool,
    pub tcp_listening: bool,
    /// Connections and bytes of memory of the uTP sockets.
    pub utp_connections: usize,
    pub utp_memory: usize,
    pub dht: DhtStats,
    pub dials: Dials,
    /// Trackers asked right now, and the most at once.
    pub announcing: usize,
    pub announces_limit: usize,
    pub cache: CacheStats,
    pub tally: Tally,
}

fn name(source: Source) -> &'static str {
    match source {
        Source::Pex => "pex",
        Source::Dht => "dht",
        Source::Tracker => "tracker",
        Source::Retracker => "retracker",
    }
}

/// Where a tracker is, without what may let others in.
fn without_path(url: &str) -> String {
    let scheme = url.split_once("://").map_or("", |(scheme, _)| scheme);
    match Target::parse(url) {
        Ok(Target::Http(target) | Target::Udp(target)) => {
            format!("{scheme}://{}", target.authority())
        }
        Err(_) => format!("{scheme}://"),
    }
}

impl State {
    /// With what has not been added to the tally of the torrent yet.
    fn tally(&self, id: TorrentId, torrent: &Torrent) -> Tally {
        let mut tally = torrent.tally;
        tally.repeats += u64::from(torrent.schedule.repeats);
        tally.evicted += u64::from(self.cache.evicted_lately(id));
        tally
    }

    pub fn torrent_stats(&self, hash: &InfoHash) -> Option<TorrentStats> {
        let id = self.find(hash)?;
        let torrent = &self.torrents[&id];
        let now = Instant::now();
        let (mut cached, mut checked, mut held) = (0, 0, 0);
        for piece in self.cache.pieces(id) {
            cached += u64::from(piece.held > 0);
            checked += u64::from(piece.done);
            held += u64::from(piece.held) * crate::pool::SLOT as u64;
        }
        let trackers = torrent.trackers.iter().map(|tracker| {
            let report = &tracker.report;
            TrackerStats {
                url: without_path(&tracker.url),
                source: name(tracker.source),
                answered: tracker.answered,
                ago: report.at.map(|at| now.saturating_duration_since(at)),
                peers: report.peers,
                seeds: report.seeds,
                leechers: report.leechers,
                interval: report.interval,
                next: report.next.map(|at| at.saturating_duration_since(now)),
                error: report.error.clone(),
            }
        });
        Some(TorrentStats {
            hash: torrent.hash,
            open: torrent.open,
            joined: torrent.joined,
            private: torrent.is_private(),
            opened: torrent.open.then(|| torrent.opened.elapsed()),
            download_rate: torrent.rate,
            upload_rate: torrent.upload_rate,
            downloaded: torrent.downloaded,
            uploaded: torrent.uploaded,
            tally: self.tally(id, torrent),
            cached,
            checked,
            held,
            describing: torrent.metadata.peers(),
            metadata: torrent.metadata.progress(),
            paused: torrent.paused,
            trouble: torrent.trouble(),
            closes_in: (torrent.open
                && !torrent.is_downloading()
                && self.cache.readers(id).next().is_none())
            .then(|| {
                let unused = now.saturating_duration_since(torrent.used);
                self.limits.idle.saturating_sub(unused)
            }),
            addresses: torrent.address_stats(),
            trackers: trackers.collect(),
            readers: self.cache.reader_stats(id, now),
            storing: self.cache.storing(id),
        })
    }

    pub fn peer_stats(&self) -> Vec<PeerStats> {
        let now = Instant::now();
        let mut peers = Vec::new();
        for torrent in self.torrents.values() {
            let of = torrent
                .info
                .as_ref()
                .map_or(0, |info| info.pieces.len() as u32);
            for (&id, link) in &torrent.links {
                let Some(peer) = torrent.peers.get(&id) else {
                    continue;
                };
                let source = torrent.addresses.get(&link.address);
                let client = link.client.clone().unwrap_or_else(|| {
                    String::from_utf8_lossy(&link.peer_id[..8])
                        .trim_matches('-')
                        .replace(char::is_control, "")
                });
                peers.push(PeerStats {
                    hash: torrent.hash,
                    address: link.address,
                    client,
                    utp: link.transport.utp(),
                    encrypted: link.transport.cipher.is_some(),
                    incoming: link.incoming,
                    source: source.map_or("pex", |address| name(address.source)),
                    connected: now.saturating_duration_since(link.since),
                    download_rate: u64::from(peer.rate),
                    upload_rate: link.upload_rate,
                    downloaded: peer.got,
                    uploaded: link.sent,
                    pieces: peer.pieces.count(),
                    of,
                    choking: peer.choked,
                    choked: link.upload.choked,
                    interested: link.upload.interested,
                    owed: link.upload.owed(),
                    pace: peer.pacing(),
                });
            }
        }
        peers
    }
}

impl Torrent {
    fn address_stats(&self) -> AddressStats {
        let mut stats = AddressStats {
            known: self.addresses.len(),
            connected: self.peers.len(),
            connecting: self.busy().saturating_sub(self.peers.len()),
            banned: self.banned.len(),
            ..AddressStats::default()
        };
        for address in self.addresses.values() {
            *match address.source {
                Source::Pex => &mut stats.pex,
                Source::Dht => &mut stats.dht,
                Source::Tracker => &mut stats.tracker,
                Source::Retracker => &mut stats.retracker,
            } += 1;
            stats.failed += usize::from(address.failures > 0);
            stats.worked += usize::from(address.worked);
        }
        stats
    }
}

impl Shared {
    pub fn network_stats(&self) -> NetworkStats {
        let state = self.state.borrow();
        let (mut utp_connections, mut utp_memory) = (0, 0);
        for socket in self.utp.borrow().iter().flatten() {
            let (connections, memory) = socket.usage();
            (utp_connections, utp_memory) = (utp_connections + connections, utp_memory + memory);
        }
        let mut tally = state.past_tally;
        for (&id, torrent) in &state.torrents {
            tally.add(state.tally(id, torrent));
        }
        NetworkStats {
            port: self.port(),
            port_v6: self.udp.port(true),
            ipv6: self.udp.v6(),
            tcp_listening: self.udp.tcp.get().is_some(),
            utp_connections,
            utp_memory,
            dht: self.dht.stats(),
            dials: self.dials.get(),
            announcing: super::MAX_ANNOUNCES.saturating_sub(self.announces.available_permits()),
            announces_limit: super::MAX_ANNOUNCES,
            cache: state.cache.stats(),
            tally,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tracker_is_named_without_what_lets_in() {
        for (url, shown) in [
            (
                "https://t.example/announce?passkey=secret",
                "https://t.example",
            ),
            (
                "udp://t.example:6969/secret/announce",
                "udp://t.example:6969",
            ),
            ("http://user:secret@t.example/a", "http://t.example"),
            ("nonsense", "://"),
        ] {
            let told = without_path(url);
            assert!(!told.contains("secret"), "{told}");
            assert!(
                told.starts_with(shown.split("://").next().unwrap()),
                "{url}: {told}"
            );
        }
    }
}
