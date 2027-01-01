//! A client of the DHT (BEP 5, 32) that is no part of it (BEP 43): it finds the peers of a
//! torrent, tells the nodes of us if somebody takes connections at our port, and answers no
//! queries.
//!
//! The task that serves it lives as long as there is a search. Between searches only the nodes
//! that answered are kept.

mod lookup;
pub use lookup::DhtStats;
#[cfg(test)]
mod model;
mod udp;

use std::cell::{Cell, RefCell};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::rc::Rc;
use std::time::Instant;

use tokio::sync::Notify;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::task::spawn_local;
use tsr_utp::Endpoint;
use tsr_wire::krpc::{Id, MAX_PACKET};

use crate::{Mode, fetch};
use lookup::Core;
pub use udp::Udp;

/// Well-known nodes, asked when no other is known.
const ROUTERS: [&str; 4] = [
    "router.bittorrent.com:6881",
    "dht.transmissionbt.com:6881",
    "router.utorrent.com:6881",
    "dht.libtorrent.org:25401",
];
/// Datagrams that wait to be read.
const WAITING: usize = 256;

/// The client; clones share the socket and the nodes.
#[derive(Clone)]
pub struct Dht(Rc<Shared>);

struct Shared {
    core: RefCell<Core>,
    udp: Rc<Udp>,
    routers: Vec<String>,
    running: Cell<bool>,
    wake: Notify,
}

/// A search for the peers of one torrent; dropping it ends it.
pub struct Search {
    key: u64,
    shared: Rc<Shared>,
    peers: UnboundedReceiver<SocketAddr>,
}

impl Dht {
    /// With the sockets that uTP uses.
    pub fn over(udp: Rc<Udp>) -> Dht {
        Dht::with(udp, ROUTERS.map(str::to_owned).into(), is_public)
    }

    fn with(udp: Rc<Udp>, routers: Vec<String>, public: fn(IpAddr) -> bool) -> Dht {
        Dht(Rc::new(Shared {
            core: RefCell::new(Core::new(public)),
            udp,
            routers,
            running: Cell::new(false),
            wake: Notify::new(),
        }))
    }

    pub fn stats(&self) -> DhtStats {
        self.0.core.borrow().stats()
    }

    /// Takes the node a peer runs: its address with the port of its `Port` message.
    pub fn add_node(&self, address: SocketAddr) {
        self.0.core.borrow_mut().hint(address);
        self.0.wake.notify_one();
    }

    /// Starts to look for the peers of a torrent.
    pub fn search(&self, info_hash: Id) -> io::Result<Search> {
        let shared = &self.0;
        if !shared.running.get() {
            let sockets = shared.sockets()?;
            shared.running.set(true);
            spawn_local(run(Stop(Rc::clone(shared)), sockets));
        }
        let (out, peers) = mpsc::unbounded_channel();
        let key = shared.core.borrow_mut().start(info_hash, out);
        shared.wake.notify_one();
        Ok(Search {
            key,
            shared: Rc::clone(shared),
            peers,
        })
    }
}

type Sockets = [Option<Rc<Endpoint>>; 2];

impl Shared {
    fn sockets(&self) -> io::Result<Sockets> {
        let v4 = self.udp.open(false)?;
        let v6 = self.udp.open(true).ok();
        self.core.borrow_mut().v6 = v6.is_some();
        Ok([Some(v4), v6])
    }
}

impl Search {
    /// The peers found since the last call, each once; waits for the first. `None` when the
    /// search is over, which takes seconds; a new one may find more. It ends at once if there is
    /// no network, so the caller must pause between searches.
    pub async fn next(&mut self) -> Option<Vec<SocketAddr>> {
        let mut peers = Vec::new();
        let count = self.peers.recv_many(&mut peers, usize::MAX).await;
        (count > 0).then_some(peers)
    }

    /// No more are needed: the nodes asked last are not waited for.
    pub fn finish(&self) {
        self.shared.core.borrow_mut().finish(self.key);
        self.shared.wake.notify_one();
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.shared.core.borrow_mut().cancel(self.key);
        self.shared.wake.notify_one();
    }
}

/// Ends the searches with the task that serves them, even if it panics.
struct Stop(Rc<Shared>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.running.set(false);
        self.0.core.borrow_mut().clear();
    }
}

async fn run(stop: Stop, mut sockets: Sockets) {
    let shared = &stop.0;
    let (sender, mut packets) = mpsc::channel(WAITING);
    let mut moves = None;
    loop {
        if moves != Some(shared.udp.moves.get()) {
            if moves.is_some() {
                sockets = match shared.sockets() {
                    Ok(sockets) => sockets,
                    Err(_) => return,
                };
            }
            moves = Some(shared.udp.moves.get());
            for socket in sockets.iter().flatten() {
                socket.pass_others(sender.clone());
            }
        }
        for socket in sockets.iter().flatten() {
            // Before the first event of the socket tokio takes it for one that would block.
            if socket.socket().writable().await.is_err() {
                return;
            }
        }
        let deadline = {
            let mut core = shared.core.borrow_mut();
            // It is of no use to call peers to a port where nobody takes connections.
            let tcp = shared.udp.tcp.get().is_some();
            core.seen = !tcp;
            core.ports = std::array::from_fn(|v6| {
                let socket = sockets[v6].as_ref();
                let open = tcp || socket.is_some_and(|socket| socket.is_listening());
                open.then(|| shared.udp.port(v6 == 1)).flatten()
            });
            core.poll(Instant::now(), |to, packet| {
                // It may have been turned off since.
                let off = to.is_ipv6() && shared.udp.ipv6.get() == Mode::Never;
                let socket = sockets[usize::from(to.is_ipv6())].as_ref();
                let socket = socket.filter(|_| !off);
                socket.is_some_and(|socket| socket.socket().try_send_to(packet, to).is_ok())
            });
            for key in core.stuck(shared.routers.len()) {
                crate::debug!("dht: no node is known that answers, the routers are asked");
                for name in &shared.routers {
                    spawn_local(resolve(Rc::clone(shared), key, name.clone()));
                }
            }
            if core.is_idle() {
                return;
            }
            core.deadline()
        };
        let timeout = async {
            match deadline {
                Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some((packet, from)) = packets.recv() => {
                if packet.len() <= MAX_PACKET
                    && let Some(seen) = shared.core.borrow_mut().receive(from, &packet)
                {
                    shared.udp.seen(from.is_ipv6(), seen.port());
                }
            }
            () = shared.wake.notified() => {}
            () = timeout => {}
        }
    }
}

async fn resolve(shared: Rc<Shared>, key: u64, name: String) {
    let (host, port) = name.rsplit_once(':').unwrap_or((&name, ""));
    let found = match port.parse() {
        Ok(port) => fetch::resolve(host, port).await,
        Err(_) => Err(io::ErrorKind::InvalidInput.into()),
    };
    shared
        .core
        .borrow_mut()
        .resolved(key, found.into_iter().flatten());
    shared.wake.notify_one();
}

/// Whether an address is one of the Internet: only such addresses are taken from strangers, who
/// could otherwise have us knock on the machines of our own network.
pub fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(matches!(a, 0 | 10 | 127 | 224..)
                || a == 100 && b & 0xc0 == 64
                || a == 172 && b & 0xf0 == 16
                || a == 198 && b & 0xfe == 18
                || matches!(
                    (a, b, c),
                    (169, 254, _)
                        | (192, 168, _)
                        | (192, 0, 0 | 2)
                        | (198, 51, 100)
                        | (203, 0, 113)
                ))
        }
        // Teredo (2001::/32) and 6to4 (2002::/16) lead to IPv4 addresses of their own.
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            a & 0xe000 == 0x2000 && !matches!((a, b), (0x2001, 0 | 0xdb8) | (0x2002, _))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::Duration;

    use tokio::net::UdpSocket;
    use tokio::time::timeout;

    use super::model::{Net, SEEN};
    use super::*;

    const SOON: Duration = Duration::from_secs(20);

    /// Runs nodes in networks of their own in 127.0.0.0/8, at any ports that are free, and gives a
    /// client that knows them. They are in 70 networks, as few of one network are asked, so on
    /// macOS each needs an alias: `sudo ifconfig lo0 alias 127.81.1.1` and so on up to 127.81.70.1.
    async fn network(seed: u64) -> (Dht, Rc<RefCell<Net>>) {
        let mut sockets = Vec::new();
        for at in 1..=70 {
            sockets.push(
                UdpSocket::bind(SocketAddr::from(([127, 81, at, 1], 0)))
                    .await
                    .unwrap(),
            );
        }
        let net = Net::new(seed, 60, (10, 8), |_, at| sockets[at].local_addr().unwrap());
        let net = Rc::new(RefCell::new(net));
        for socket in sockets {
            let address = socket.local_addr().unwrap();
            let net = Rc::clone(&net);
            spawn_local(async move {
                let mut query = [0; 512];
                loop {
                    let (length, from) = socket.recv_from(&mut query).await.unwrap();
                    let answer = net.borrow_mut().answer(address, &query[..length]);
                    if let Some(answer) = answer {
                        socket.send_to(&answer, from).await.unwrap();
                    }
                }
            });
        }
        let routers = net
            .borrow()
            .routers()
            .map(|node| node.to_string())
            .collect();
        (Dht::with(Rc::default(), routers, |_| true), net)
    }

    async fn all(search: &mut Search) -> HashSet<SocketAddr> {
        let mut found = HashSet::new();
        while let Some(peers) = timeout(SOON, search.next()).await.unwrap() {
            assert!(!peers.is_empty());
            for peer in peers {
                assert!(found.insert(peer), "{peer} came twice");
            }
        }
        found
    }

    async fn stopped(dht: &Dht) {
        timeout(SOON, async {
            while dht.0.running.get() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "local")]
    #[cfg_attr(target_os = "macos", ignore = "needs 127.81.1-70.1 on lo0")]
    async fn searches_share_a_socket_and_close_it() {
        let (dht, net) = network(81).await;
        let hash = net.borrow().target;
        let mut searches = [dht.search(hash).unwrap(), dht.search(hash).unwrap()];
        let dropped = dht.search(hash).unwrap();
        drop(dropped);
        for search in &mut searches {
            let found = all(search).await;
            let expected: HashSet<_> = net.borrow().peers.iter().copied().collect();
            assert_eq!(found, expected);
        }
        stopped(&dht).await;
        assert_eq!(Rc::strong_count(&dht.0), 3, "a task is left");
    }

    #[tokio::test(flavor = "local")]
    #[cfg_attr(target_os = "macos", ignore = "needs 127.81.1-70.1 on lo0")]
    async fn a_dropped_search_stops_the_client_and_a_new_one_starts_it() {
        let (dht, net) = network(82).await;
        let hash = net.borrow().target;
        let mut search = dht.search(hash).unwrap();
        assert!(timeout(SOON, search.next()).await.unwrap().is_some());
        assert!(dht.0.running.get());
        drop(search);
        stopped(&dht).await;
        // Nobody waits for this one: there is no task to wake.
        dht.add_node(net.borrow().nodes[0].address);
        let mut search = dht.search(hash).unwrap();
        assert!(!all(&mut search).await.is_empty());
    }

    #[tokio::test(flavor = "local")]
    #[cfg_attr(target_os = "macos", ignore = "needs 127.81.1-70.1 on lo0")]
    async fn who_takes_connections_is_announced_at_the_port_others_see() {
        let (dht, net) = network(83).await;
        let hash = net.borrow().target;
        all(&mut dht.search(hash).unwrap()).await;
        stopped(&dht).await;
        let told = || net.borrow().told.clone();
        assert_eq!(told(), []);

        let socket = dht.0.udp.open(false).unwrap();
        let own = socket.socket().local_addr().unwrap().port();
        let _incoming = socket.listen();
        let mut search = dht.search(hash).unwrap();
        let moved = dht.0.udp.moved(own, || dht.0.udp.port(false));
        tokio::join!(all(&mut search), moved);
        stopped(&dht).await;
        assert_eq!(dht.0.udp.port(false), Some(SEEN.port()));
        timeout(SOON, async {
            while told().len() < 8 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(told().iter().all(|(_, port)| *port == SEEN.port()));
    }

    #[test]
    fn addresses_that_are_not_of_the_internet_are_told() {
        for ip in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "169.254.1.1",
            "172.16.0.1",
            "172.31.0.1",
            "192.0.0.1",
            "192.0.2.1",
            "192.168.0.1",
            "198.18.0.1",
            "198.19.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::1",
            "2001::1",
            "2001:db8::1",
            "2002:a00:1::1",
            "fc00::1",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "100.63.0.1",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.0.1.1",
            "192.167.0.1",
            "198.17.0.1",
            "198.20.0.1",
            "223.255.255.255",
            "::ffff:8.8.8.8",
            "2001:4860:4860::8888",
            "2a00:1450::1",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }
}
