//! Asks trackers and the DHT for peers.

use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::rc::Rc;
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::time::{sleep, timeout};
use tsr_wire::tracker::{
    Announce, Answer, Event, MAX_DATAGRAM, MAX_RESPONSE, Tracker, parse_udp_connect, udp_connect,
};
use tsr_wire::url::Url;

use crate::InfoHash;
use crate::address::{LOCAL_TRACKER, Rules};
use crate::cache::{Cache, TorrentId};
use crate::fetch::{self, Fetched};
use crate::log::{Short, Took, without_key};
use crate::queue::Source;
use crate::state::{ENOUGH, Shared, Torrent, random};

const PATIENCE: Duration = Duration::from_secs(30);
const FAREWELL: Duration = Duration::from_secs(5);
/// How long to wait for an answer over UDP before asking again. Those that answer at all do so
/// within a second.
const RESEND: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(3),
    Duration::from_secs(5),
];
/// What a tracker may choose for the seconds between announces.
const INTERVAL: (u32, u32) = (60, 3600);
const DEFAULT_INTERVAL: u32 = 1800;
/// The same after its first failure and after the second, while there is no peer at all.
const HURRY: (u32, u32) = (5, 10);
/// With so many peers that send, the DHT is searched again only while a reader waits for data all
/// the same. The pause before that doubles from the one to the other.
const FEW: usize = 10;
const PAUSE: (Duration, Duration) = (Duration::from_secs(20), Duration::from_secs(600));
/// What is said to be left of a torrent whose length is not known. Not 0: that is a seed, which
/// is not told of other seeds.
const SOME: u64 = 16 << 10;

impl Torrent {
    /// What to tell a tracker now.
    pub fn announce(&self, shared: &Shared, cache: &Cache) -> Announce {
        let left = self.info.as_ref().map_or(SOME, |info| {
            let pieces = cache
                .whole(self.id)
                .filter_map(|piece| info.piece_size(piece));
            info.length - pieces.map(u64::from).sum::<u64>()
        });
        Announce {
            info_hash: self.hash,
            peer_id: shared.peer_id,
            port: shared.port().unwrap_or(1),
            uploaded: self.uploaded,
            downloaded: self.downloaded,
            left,
            event: Event::Regular,
        }
    }
}

/// Announces a torrent to one tracker for as long as it is open.
pub async fn run(shared: Rc<Shared>, id: TorrentId, url: String, source: Source) {
    let host = match Tracker::parse(&url) {
        Ok(Tracker::Http(url) | Tracker::Udp(url)) => url.host,
        Err(error) => {
            crate::debug!("tracker {url}: cannot be asked: {error}");
            if let Some(torrent) = shared.state.borrow_mut().torrents.get_mut(&id)
                && let Some(tracker) = torrent.tracker(&url)
            {
                tracker.report.error = Some(error);
            }
            return;
        }
    };
    let private = host == LOCAL_TRACKER;
    let (mut event, mut failures) = (Event::Started, 0);
    let (own, hash) = match shared.state.borrow().torrents.get(&id) {
        Some(torrent) => (Rc::clone(&torrent.announces), torrent.hash),
        None => return,
    };
    let hash = Short(&hash);
    loop {
        let announce = {
            let state = shared.state.borrow();
            let Some(torrent) = state.torrents.get(&id) else {
                return;
            };
            Announce {
                event,
                ..torrent.announce(&shared, &state.cache)
            }
        };
        let (answer, took) = {
            let _own = own[usize::from(source == Source::Retracker)]
                .acquire()
                .await;
            let _turn = shared.announces.acquire().await;
            let port = announce.port;
            crate::debug!("tracker {hash} {url}: asked, {event:?}, our port is {port}");
            let asked = Instant::now();
            let answer = ask(&shared, &url, &announce, PATIENCE).await;
            (answer, Took(asked.elapsed()))
        };
        let wait = match answer {
            Ok(answer) => {
                (event, failures) = (Event::Regular, 0);
                if let Some(torrent) = shared.state.borrow_mut().torrents.get_mut(&id)
                    && let Some(tracker) = torrent.tracker(&url)
                {
                    (tracker.told, tracker.answered) = (true, true);
                    let report = &mut tracker.report;
                    (report.at, report.error) = (Some(Instant::now()), None);
                    (report.peers, report.interval) = (answer.peers.len(), answer.interval);
                    (report.seeds, report.leechers) = (answer.seeds, answer.leechers);
                }
                shared.found(id, &answer.peers, source, private);
                let wait = answer.interval.unwrap_or(DEFAULT_INTERVAL);
                let (count, wait) = (answer.peers.len(), wait.clamp(INTERVAL.0, INTERVAL.1));
                crate::debug!("tracker {hash} {url}: peers: {count}, in {took}, next in {wait} s");
                wait
            }
            Err(error) => {
                let refused = error.kind() == ErrorKind::InvalidData;
                let error = without_key(&error.to_string(), &url);
                // Whoever chose it for this torrent may know what to do.
                match failures == 0 && refused && source == Source::Tracker {
                    true => crate::warning!("tracker {hash} {url}: {error}"),
                    false => crate::debug!("tracker {hash} {url}: {error}, in {took}"),
                }
                failures += 1;
                let mut state = shared.state.borrow_mut();
                let mut torrent = state.torrents.get_mut(&id);
                if let Some(tracker) = torrent.as_mut().and_then(|it| it.tracker(&url)) {
                    tracker.answered |= refused;
                    tracker.report.at = Some(Instant::now());
                    tracker.report.error = Some(error);
                }
                let alone = torrent.as_ref().is_some_and(|it| it.peers.is_empty());
                let stored = torrent.is_some_and(|torrent| torrent.is_downloading());
                // Whoever waits at the screen is to see that the network is back.
                if alone && (!stored || state.cache.readers(id).next().is_some()) {
                    failures = failures.min(2);
                }
                pause(failures, alone)
            }
        };
        let wait = Duration::from_secs(wait.into());
        if let Some(torrent) = shared.state.borrow_mut().torrents.get_mut(&id)
            && let Some(tracker) = torrent.tracker(&url)
        {
            tracker.report.next = Some(Instant::now() + wait);
        }
        tokio::select! {
            () = sleep(wait) => {}
            // The DHT has shown at which port others see us, or uTP is on again.
            () = shared.udp.moved(announce.port, || shared.port()) => {}
        }
    }
}

/// The seconds to leave a tracker alone after so many failures in a row.
fn pause(failures: u32, alone: bool) -> u32 {
    match alone {
        true if failures == 1 => HURRY.0,
        true => HURRY.1 << (failures - 2).min(5),
        false => INTERVAL.0 << (failures - 1).min(5),
    }
}

/// Tells a tracker that we leave. Nobody waits for it.
pub async fn stop(shared: Rc<Shared>, announce: Announce, url: String) {
    let announce = Announce {
        event: Event::Stopped,
        ..announce
    };
    let told = timeout(FAREWELL, async {
        let _turn = shared.announces.acquire().await;
        ask(&shared, &url, &announce, FAREWELL).await
    })
    .await;
    let how = if matches!(told, Ok(Ok(_))) {
        "knows"
    } else {
        "may not know"
    };
    crate::debug!(
        "tracker {} {url}: {how} that we leave",
        Short(&announce.info_hash)
    );
}

async fn ask(
    shared: &Shared,
    url: &str,
    announce: &Announce,
    patience: Duration,
) -> io::Result<Answer> {
    let tracker = Tracker::parse(url).map_err(|text| io::Error::new(ErrorKind::Unsupported, text));
    let rules = |url: &Url| Rules {
        private: url.host == LOCAL_TRACKER,
        loopback: shared.loopback,
        v4_only: !shared.udp.v6(),
    };
    match tracker? {
        Tracker::Http(url) => {
            let scheme = if url.https { "https" } else { "http" };
            let target = announce.target(&url.target);
            let url = format!("{scheme}://{}{target}", url.authority());
            match fetch::get(&url, rules, MAX_RESPONSE as u64, patience).await? {
                Fetched::Body(body) => Answer::parse(&body).map_err(refused),
                Fetched::Magnet(_) => Err(refused("a magnet link for an answer".to_string())),
            }
        }
        Tracker::Udp(url) => timeout(patience, ask_udp(&url, rules(&url), announce)).await?,
    }
}

fn refused(text: String) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, text)
}

/// Asks the addresses of a tracker one by one until one answers.
async fn ask_udp(url: &Url, rules: Rules, announce: &Announce) -> io::Result<Answer> {
    let mut last = io::Error::new(ErrorKind::PermissionDenied, "no address it may have");
    for address in fetch::resolve(&url.host, url.port).await? {
        if !rules.allow(address.ip()) {
            continue;
        }
        match ask_at(address, &url.target, announce).await {
            Ok(answer) => return Ok(answer),
            Err(error) => last = error,
        }
    }
    Err(last)
}

async fn ask_at(tracker: SocketAddr, target: &str, announce: &Announce) -> io::Result<Answer> {
    let any: IpAddr = match tracker {
        SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let socket = UdpSocket::bind((any, 0)).await?;
    // From here on it takes datagrams of the tracker alone.
    socket.connect(tracker).await?;
    let transaction = random() as u32;
    let hello = udp_connect(transaction);
    let connection = exchange(&socket, &hello, |packet| {
        parse_udp_connect(packet, transaction)
    });
    let connection = connection.await?;
    let transaction = random() as u32;
    let request = announce.udp(connection, transaction, target);
    exchange(&socket, &request, |packet| {
        Answer::parse_udp(packet, transaction, tracker.is_ipv6())
    })
    .await
}

async fn exchange<T>(
    socket: &UdpSocket,
    request: &[u8],
    read: impl Fn(&[u8]) -> Option<Result<T, String>>,
) -> io::Result<T> {
    let mut packet = [0; MAX_DATAGRAM];
    for patience in RESEND {
        socket.send(request).await?;
        let answer = timeout(patience, async {
            loop {
                let length = socket.recv(&mut packet).await?;
                if let Some(answer) = read(&packet[..length]) {
                    return answer.map_err(refused);
                }
            }
        });
        if let Ok(answer) = answer.await {
            return answer;
        }
    }
    Err(ErrorKind::TimedOut.into())
}

/// Looks for the peers of a torrent in the DHT for as long as it is open.
pub async fn search(shared: Rc<Shared>, torrent: TorrentId, hash: InfoHash) {
    let mut pause = PAUSE.0;
    loop {
        // Without a socket for it there may be one later.
        if let Ok(mut search) = shared.dht.search(hash) {
            let (begun, mut count) = (Instant::now(), 0);
            crate::debug!("dht {}: searched for peers", Short(&hash));
            while let Some(peers) = search.next().await {
                count += peers.len();
                shared.found(torrent, &peers, Source::Dht, false);
                let state = shared.state.borrow();
                let torrent = state.torrents.get(&torrent);
                if torrent.is_some_and(|torrent| torrent.sending() >= ENOUGH) {
                    search.finish();
                }
            }
            let took = Took(begun.elapsed());
            let next = Took(pause);
            crate::debug!(
                "dht {}: peers: {count}, in {took}, next in {next}",
                Short(&hash)
            );
        }
        loop {
            sleep(pause).await;
            pause = (pause * 2).min(PAUSE.1);
            let state = shared.state.borrow();
            let Some(torrent) = state.torrents.get(&torrent) else {
                return;
            };
            let sending = torrent.sending();
            if sending < FEW || sending < ENOUGH && torrent.paused {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tracker_that_fails_is_asked_ever_less_often() {
        let pauses = |alone| [1, 2, 3, 6, 7, 1000].map(|failures| pause(failures, alone));
        assert_eq!(pauses(true), [5, 10, 20, 160, 320, 320]);
        assert_eq!(pauses(false), [60, 120, 240, 1920, 1920, 1920]);
    }
}
