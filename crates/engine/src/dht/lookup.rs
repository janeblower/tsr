//! The searches without sockets and clocks: whom to ask, given the time and what was answered.
//!
//! A search asks the nodes closest to the torrent first and goes on until it has spent its
//! queries. It does not stop when the closest nodes stop naming closer ones: that would let a
//! few nodes with made-up ids next to the torrent end it.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use tsr_wire::krpc::{self, Answer, Id, Transaction};

use crate::log::Short;

/// What one search may ask of each family. In 13 swarms so many found 90 % of what twice as many
/// did.
const QUERIES: usize = 100;
/// Queries of one search and family that wait for an answer at a time.
const PARALLEL: usize = 16;
/// How long a silent node holds one of those places, and how long its answer is still taken.
const PATIENCE: Duration = Duration::from_millis(500);
const TIMEOUT: Duration = Duration::from_secs(3);
/// How often a node is asked: datagrams get lost.
const TRIES: u8 = 2;
/// Nodes of one family and peers taken from one reply, so that no node fills a search alone.
const NODES_PER_REPLY: usize = 8;
const PEERS_PER_REPLY: usize = 100;
/// The peers of a search. With this many it ends.
const PEERS: usize = 2000;
/// Nodes asked in one network: an address costs a liar more than an id.
const PER_NETWORK: usize = 2;
/// Nodes told of us at the end of a search, the closest to the torrent: those that did not choose
/// their ids, and as many of the others. That is where searches of others end.
const TOLD: usize = 8;
/// By how many bits a node with an id of its own choice may be closer to the torrent than those
/// whose ids are given by their addresses. In an honest DHT few are; such nodes are asked last.
const CROWD_BITS: u32 = 3;
/// Remembered nodes a search starts from, of each family.
const SEEDS: usize = 16;
/// Nodes without an id a search takes, and how many are kept while there is no search.
const HINTS: usize = 64;

pub struct Core {
    id: Id,
    /// Whether the network has IPv6.
    pub v6: bool,
    /// Where peers can connect to us over each family.
    pub ports: [Option<u16>; 2],
    /// That is where our datagrams come from, whatever port nodes see. Else they are to take the one
    /// we name.
    pub seen: bool,
    public: fn(IpAddr) -> bool,
    secret: RandomState,
    count: u64,
    /// The last node to answer for each family and first byte of an id: spread over the whole
    /// DHT, some are near any torrent.
    known: BTreeMap<(bool, u8), (Id, SocketAddr)>,
    hints: VecDeque<SocketAddr>,
    lookups: Vec<Lookup>,
    flights: Vec<Flight>,
}

struct Lookup {
    key: u64,
    target: Id,
    nodes: Vec<Node>,
    hints: usize,
    queries: [usize; 2],
    answers: usize,
    /// How close the nodes come that answered and did not choose their ids, for each family.
    reached: [u64; 2],
    peers: HashSet<SocketAddr>,
    out: UnboundedSender<SocketAddr>,
    routers: Routers,
}

/// The way into the DHT when no node is known: needs DNS, so it is taken only then.
#[derive(Clone, Copy, PartialEq)]
enum Routers {
    Unused,
    /// So many names are being resolved.
    Resolving(usize),
}

struct Node {
    /// From the torrent; zero if the id is not known.
    distance: Id,
    address: SocketAddr,
    /// Whether the node did not choose its id: the address gives it, or no id is known.
    fits: bool,
    asked: u8,
    /// Whether it may be asked.
    open: bool,
    /// Lets us tell it of ourselves.
    token: Option<Box<[u8]>>,
}

struct Flight {
    lookup: u64,
    node: usize,
    to: SocketAddr,
    transaction: Transaction,
    sent: Instant,
    late: bool,
}

impl Core {
    pub fn new(public: fn(IpAddr) -> bool) -> Core {
        let secret = RandomState::new();
        let mut id = Id::default();
        for (at, part) in id.chunks_mut(8).enumerate() {
            part.copy_from_slice(&secret.hash_one(("id", at)).to_ne_bytes()[..part.len()]);
        }
        Core {
            id,
            v6: false,
            ports: [None; 2],
            seen: true,
            public,
            secret,
            count: 0,
            known: BTreeMap::new(),
            hints: VecDeque::new(),
            lookups: Vec::new(),
            flights: Vec::new(),
        }
    }

    pub fn is_idle(&self) -> bool {
        self.lookups.is_empty()
    }

    pub fn start(&mut self, target: Id, out: UnboundedSender<SocketAddr>) -> u64 {
        self.count += 1;
        let mut lookup = Lookup {
            key: self.count,
            target,
            nodes: Vec::new(),
            hints: 0,
            queries: [0; 2],
            answers: 0,
            reached: [0; 2],
            peers: HashSet::new(),
            out,
            routers: Routers::Unused,
        };
        for v6 in [false, true] {
            let mut seeds: Vec<_> = self
                .known
                .range((v6, 0)..=(v6, u8::MAX))
                .map(|(_, node)| *node)
                .collect();
            seeds.sort_unstable_by_key(|(id, _)| distance(id, &target));
            for (id, address) in seeds.into_iter().take(SEEDS) {
                if self.v6 || !v6 {
                    lookup.add(&id, address);
                }
            }
        }
        for address in self.hints.drain(..) {
            if self.v6 || !address.is_ipv6() {
                lookup.hint(address);
            }
        }
        self.lookups.push(lookup);
        self.count
    }

    pub fn cancel(&mut self, key: u64) {
        self.lookups.retain(|lookup| lookup.key != key);
        self.flights.retain(|flight| flight.lookup != key);
    }

    /// Ends a search at what it has found, telling the nodes that answered of us.
    pub fn finish(&mut self, key: u64) {
        self.flights.retain(|flight| flight.lookup != key);
        if let Some(lookup) = self.lookups.iter_mut().find(|lookup| lookup.key == key) {
            lookup.queries = [QUERIES; 2];
        }
    }

    pub fn clear(&mut self) {
        self.lookups.clear();
        self.flights.clear();
    }

    /// Takes a node whose id is not known, from a peer.
    pub fn hint(&mut self, address: SocketAddr) {
        if !self.usable(address) {
            return;
        }
        if self.lookups.is_empty() {
            self.hints.truncate(HINTS - 1);
            self.hints.push_front(address);
        }
        for lookup in &mut self.lookups {
            lookup.hint(address);
        }
    }

    /// The searches that [`Core::poll`] left with nobody to ask, each named once: they need the
    /// routers.
    pub fn stuck(&mut self, names: usize) -> Vec<u64> {
        let flights = &self.flights;
        self.lookups
            .iter_mut()
            .filter(|lookup| {
                lookup.wants_routers()
                    && !lookup.nodes.iter().any(|node| node.open && node.asked == 0)
                    && !flights
                        .iter()
                        .any(|flight| flight.lookup == lookup.key && !flight.late)
            })
            .map(|lookup| {
                lookup.routers = Routers::Resolving(names);
                lookup.key
            })
            .collect()
    }

    /// What one of the names given to [`Core::stuck`] resolved to.
    pub fn resolved(&mut self, key: u64, addresses: impl Iterator<Item = SocketAddr>) {
        let addresses: Vec<_> = addresses
            .take(NODES_PER_REPLY)
            .filter(|address| self.usable(*address))
            .collect();
        if let Some(lookup) = self.lookups.iter_mut().find(|lookup| lookup.key == key) {
            if let Routers::Resolving(left) = &mut lookup.routers {
                *left = left.saturating_sub(1);
            }
            for address in addresses {
                lookup.push(Id::default(), address, true);
            }
        }
    }

    /// Sends what is due, and ends the searches that have nothing left to wait for. `send` says
    /// whether a packet could be sent.
    pub fn poll(&mut self, now: Instant, mut send: impl FnMut(SocketAddr, &[u8]) -> bool) {
        self.expire(now);
        let mut packet = Vec::new();
        for lookup in &mut self.lookups {
            for v6 in [false, true] {
                let mut waiting = self
                    .flights
                    .iter()
                    .filter(|flight| {
                        flight.lookup == lookup.key && !flight.late && flight.to.is_ipv6() == v6
                    })
                    .count();
                while waiting < PARALLEL
                    && let Some(at) = lookup.pick(v6)
                {
                    self.count += 1;
                    let transaction = (self.secret.hash_one(self.count) as u32).to_ne_bytes();
                    packet.clear();
                    krpc::get_peers(&mut packet, transaction, &self.id, &lookup.target, self.v6);
                    let to = lookup.nodes[at].address;
                    if send(to, &packet) {
                        waiting += 1;
                        self.flights.push(Flight {
                            lookup: lookup.key,
                            node: at,
                            to,
                            transaction,
                            sent: now,
                            late: false,
                        });
                    }
                }
            }
        }
        let flights = &self.flights;
        self.lookups.retain(|lookup| {
            let goes_on = lookup.wants_routers()
                || matches!(lookup.routers, Routers::Resolving(1..))
                || flights.iter().any(|flight| flight.lookup == lookup.key);
            if !goes_on {
                let (hash, [v4, v6]) = (Short(&lookup.target), lookup.queries);
                let answers = lookup.answers;
                crate::debug!(
                    "dht {hash}: {answers} nodes answered to {v4} questions over IPv4 \
                     and {v6} over IPv6"
                );
            }
            for (v6, port) in [false, true].into_iter().zip(self.ports) {
                let Some(port) = port.filter(|_| !goes_on) else {
                    continue;
                };
                for (to, token) in lookup.hosts(v6) {
                    self.count += 1;
                    let transaction = (self.secret.hash_one(self.count) as u32).to_ne_bytes();
                    packet.clear();
                    let (id, target, seen) = (&self.id, &lookup.target, self.seen);
                    krpc::announce_peer(&mut packet, transaction, id, target, port, seen, token);
                    // Nobody waits for the answer, and one node less does no harm.
                    send(to, &packet);
                }
            }
            goes_on
        });
    }

    /// When to call [`Core::poll`] if nothing comes before.
    pub fn deadline(&self) -> Option<Instant> {
        self.flights.iter().map(Flight::deadline).min()
    }

    fn expire(&mut self, now: Instant) {
        let (lookups, known) = (&mut self.lookups, &mut self.known);
        self.flights.retain_mut(|flight| {
            if flight.deadline() > now {
                return true;
            }
            if flight.late {
                known.retain(|_, (_, address)| *address != flight.to);
                return false;
            }
            flight.late = true;
            if let Some(lookup) = lookups
                .iter_mut()
                .find(|lookup| lookup.key == flight.lookup)
            {
                lookup.nodes[flight.node].open = true;
            }
            true
        });
    }

    /// Takes a datagram. Gives our own address as the node sees it, if it says.
    pub fn receive(&mut self, from: SocketAddr, packet: &[u8]) -> Option<SocketAddr> {
        if !self.flights.iter().any(|flight| flight.to == from) {
            return None;
        }
        let answer = Answer::parse(packet).ok()?;
        let at = self
            .flights
            .iter()
            .position(|flight| flight.to == from && flight.transaction == answer.transaction)?;
        self.take(at, from, &answer);
        answer.seen
    }

    fn take(&mut self, at: usize, from: SocketAddr, answer: &Answer<'_>) {
        let (key, node) = (self.flights[at].lookup, self.flights[at].node);
        self.flights
            .retain(|flight| (flight.lookup, flight.node) != (key, node));
        let (v6, public) = (self.v6, self.public);
        let Some(lookup) = self.lookups.iter_mut().find(|lookup| lookup.key == key) else {
            return;
        };
        lookup.nodes[node].open = false;
        lookup.answers += 1;
        let Some(reply) = answer.reply else {
            return;
        };
        let distance = distance(&reply.id, &lookup.target);
        let fits = krpc::id_fits(&reply.id, from.ip());
        if fits {
            let reached = &mut lookup.reached[usize::from(from.is_ipv6())];
            *reached = match *reached {
                0 => leading(&distance),
                before => before.min(leading(&distance)),
            };
        }
        let node = &mut lookup.nodes[node];
        if node.distance == Id::default() || node.distance == distance {
            self.known
                .insert((from.is_ipv6(), reply.id[0]), (reply.id, from));
        }
        (node.distance, node.fits) = (distance, fits);
        node.token = reply.token.map(Into::into);
        for family in [false, true] {
            for (id, address) in reply.nodes(family).take(NODES_PER_REPLY) {
                if usable(address, v6, public) {
                    lookup.add(&id, address);
                }
            }
        }
        for peer in reply.peers().take(PEERS_PER_REPLY) {
            if usable(peer, v6, public) && lookup.peers.insert(peer) {
                // The other end is dropped together with the search.
                let _ = lookup.out.send(peer);
                if lookup.peers.len() == PEERS {
                    self.finish(key);
                    return;
                }
            }
        }
    }

    fn usable(&self, address: SocketAddr) -> bool {
        usable(address, self.v6, self.public)
    }
}

fn usable(address: SocketAddr, v6: bool, public: fn(IpAddr) -> bool) -> bool {
    address.port() != 0 && (v6 || address.is_ipv4()) && public(address.ip())
}

impl Lookup {
    fn add(&mut self, id: &Id, address: SocketAddr) {
        self.push(
            distance(id, &self.target),
            address,
            krpc::id_fits(id, address.ip()),
        );
    }

    fn hint(&mut self, address: SocketAddr) {
        if self.hints < HINTS {
            self.hints += 1;
            self.push(Id::default(), address, true);
        }
    }

    fn push(&mut self, distance: Id, address: SocketAddr, fits: bool) {
        if !self
            .nodes
            .iter()
            .any(|node| node.distance == distance && node.address == address)
        {
            self.nodes.push(Node {
                distance,
                address,
                fits,
                asked: 0,
                open: true,
                token: None,
            });
        }
    }

    /// The nodes to tell of us, with their tokens.
    fn hosts(&self, v6: bool) -> impl Iterator<Item = (SocketAddr, &[u8])> {
        let mut nodes: Vec<_> = self
            .nodes
            .iter()
            .filter(|node| node.address.is_ipv6() == v6)
            .filter_map(|node| Some((node, node.token.as_deref()?)))
            .collect();
        nodes.sort_unstable_by_key(|(node, _)| node.distance);
        let (fit, odd): (Vec<_>, Vec<_>) = nodes.into_iter().partition(|(node, _)| node.fits);
        let nodes = fit.into_iter().take(TOLD).chain(odd.into_iter().take(TOLD));
        nodes.map(|(node, token)| (node.address, token))
    }

    fn wants_routers(&self) -> bool {
        self.routers == Routers::Unused
            && self.answers < NODES_PER_REPLY
            && self.queries.iter().all(|spent| *spent < QUERIES)
    }

    /// The node to ask next, counted as asked.
    ///
    /// Every other query goes to the closest node that did not choose its id, so liars next to
    /// the torrent get at most half of the queries.
    fn pick(&mut self, v6: bool) -> Option<usize> {
        let family = usize::from(v6);
        if self.queries[family] == QUERIES {
            return None;
        }
        let strict = self.queries[family] % 2 == 1;
        loop {
            let at = strict
                .then(|| self.closest(v6, |node| node.fits && node.asked == 0))
                .flatten()
                .or_else(|| self.closest(v6, |node| node.asked < TRIES))?;
            self.nodes[at].open = false;
            if self.nodes[at].asked == 0 && self.is_crowded(self.nodes[at].address) {
                continue;
            }
            self.nodes[at].asked += 1;
            self.queries[family] += 1;
            return Some(at);
        }
    }

    fn closest(&self, v6: bool, allowed: impl Fn(&Node) -> bool) -> Option<usize> {
        self.nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.open && node.address.is_ipv6() == v6 && allowed(node))
            .min_by_key(|(_, node)| {
                let odd = !node.fits
                    && leading(&node.distance) < self.reached[usize::from(v6)] >> CROWD_BITS;
                (node.asked, odd, node.distance)
            })
            .map(|(at, _)| at)
    }

    /// Whether this address, maybe under another id, or enough of its neighbours were asked.
    fn is_crowded(&self, address: SocketAddr) -> bool {
        let mut neighbours = 0;
        for node in self.nodes.iter().filter(|node| node.asked > 0) {
            if node.address == address {
                return true;
            }
            neighbours += usize::from(network(node.address.ip()) == network(address.ip()));
        }
        neighbours >= PER_NETWORK
    }
}

impl Flight {
    fn deadline(&self) -> Instant {
        self.sent + if self.late { TIMEOUT } else { PATIENCE }
    }
}

/// The start of a distance as a number, to compare distances by their size.
fn leading(distance: &Id) -> u64 {
    distance[..8]
        .iter()
        .fold(0, |number, byte| number << 8 | u64::from(*byte))
}

fn distance(id: &Id, target: &Id) -> Id {
    std::array::from_fn(|at| id[at] ^ target[at])
}

/// The /24 of an IPv4 address, the /64 of an IPv6 one: what one owner gets easily.
fn network(ip: IpAddr) -> u128 {
    match ip {
        IpAddr::V4(ip) => u128::from(ip.to_bits() >> 8),
        IpAddr::V6(ip) => ip.to_bits() >> 64,
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;

    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::super::is_public;
    use super::super::model::{Kind, Net, Rng, SEEN, reply};
    use super::*;

    struct Run {
        found: HashSet<SocketAddr>,
        took: Duration,
        queries: usize,
        asked_routers: bool,
    }

    /// Plays one search against a network that answers in 20-400 ms and loses packets.
    fn play(core: &mut Core, net: &mut Net, loss: usize) -> Run {
        let start = Instant::now();
        let mut now = start;
        let (out, mut peers) = unbounded_channel();
        core.start(net.target, out);
        let mut coming = BinaryHeap::new();
        let (mut queries, mut asked_routers) = (0, false);
        loop {
            core.poll(now, |to, packet| {
                queries += 1;
                if let Some(answer) = net.answer(to, packet)
                    && !net.rng.chance(loss)
                {
                    let delay = Duration::from_millis(20 + net.rng.below(380) as u64);
                    coming.push(Reverse((now + delay, to, answer)));
                }
                true
            });
            if let [key] = core.stuck(1)[..] {
                asked_routers = true;
                core.resolved(key, net.routers());
                continue;
            }
            if core.is_idle() {
                break;
            }
            let deadline = core.deadline().unwrap();
            match coming.peek() {
                Some(Reverse((at, ..))) if *at <= deadline => {
                    let Reverse((at, from, answer)) = coming.pop().unwrap();
                    now = at;
                    core.receive(from, &answer);
                }
                _ => now = deadline,
            }
        }
        Run {
            found: std::iter::from_fn(|| peers.try_recv().ok()).collect(),
            took: now - start,
            queries,
            asked_routers,
        }
    }

    fn check(net: &Net, run: &Run, least: usize, seed: u64) {
        assert!(run.found.len() >= least, "seed {seed}: {}", run.found.len());
        assert!(run.found.iter().all(|peer| net.peers.contains(peer)));
        assert!(run.queries <= 2 * QUERIES, "seed {seed}: {}", run.queries);
        assert!(
            run.took < Duration::from_secs(20),
            "seed {seed}: {:?}",
            run.took
        );
    }

    #[test]
    fn peers_are_found_through_losses_and_silent_nodes() {
        for seed in 0..20 {
            let mut net = Net::new(seed, 400, (0, 0), |rng, _| rng.v4());
            let run = play(&mut Core::new(is_public), &mut net, 20);
            check(&net, &run, 60, seed);
        }
    }

    #[test]
    fn liars_next_to_the_torrent_do_not_stop_a_search() {
        // Liars that sit on the torrent, and liars that try not to stand out.
        for common in [8, 1] {
            let mut found = 0;
            for seed in 0..20 {
                let mut net = Net::new(seed, 400, (50, common), |rng, _| rng.v4());
                let run = play(&mut Core::new(is_public), &mut net, 10);
                check(&net, &run, 10, seed);
                found += run.found.len();
            }
            assert!(found >= 20 * 45, "{common} common bytes: {found}");
        }
    }

    #[test]
    fn both_families_are_searched_over_one_socket() {
        for seed in 0..5 {
            let mut net = Net::new(seed, 400, (0, 0), |rng, at| {
                if at % 2 == 0 { rng.v4() } else { rng.v6() }
            });
            let mut core = Core::new(is_public);
            core.v6 = true;
            let run = play(&mut core, &mut net, 5);
            check(&net, &run, 60, seed);
        }
    }

    #[test]
    fn the_next_search_starts_from_the_nodes_that_answered() {
        let mut net = Net::new(1, 400, (0, 0), |rng, _| rng.v4());
        let mut core = Core::new(is_public);
        assert!(play(&mut core, &mut net, 0).asked_routers);
        assert!(core.known.len() > SEEDS && core.known.len() <= 256);
        for (id, address) in core.known.values() {
            let node = net.nodes.iter().find(|node| node.address == *address);
            assert!(node.is_some_and(|node| node.kind == Kind::Honest && node.id == *id));
        }
        let run = play(&mut core, &mut net, 0);
        assert!(!run.asked_routers);
        check(&net, &run, 60, 1);
        for node in &mut net.nodes[4..] {
            node.kind = Kind::Silent;
        }
        assert!(play(&mut core, &mut net, 0).asked_routers);
    }

    #[test]
    fn the_closest_nodes_are_told_of_us() {
        // Liars take the places of nodes that chose their ids, and of no others.
        for (liars, least) in [((0, 0), 75), ((50, 8), 35)] {
            let mut closest = 0;
            for seed in 0..10 {
                let mut net = Net::new(seed, 400, liars, |rng, _| rng.v4());
                let mut core = Core::new(is_public);
                play(&mut core, &mut net, 0);
                assert_eq!(net.told, [], "no port was given");
                core.ports = [Some(4321); 2];
                play(&mut core, &mut net, 0);
                assert!(net.told.len() <= 2 * TOLD);
                let honest = net.nodes.iter().filter(|node| node.kind == Kind::Honest);
                let mut honest: Vec<_> = honest.map(|node| (node.id, node.address)).collect();
                honest.sort_by_key(|(id, _)| distance(id, &net.target));
                let told = |address| net.told.contains(&(address, 4321));
                closest += honest[..8].iter().filter(|(_, node)| told(*node)).count();
            }
            assert!(closest >= least, "{closest} of 80 with {} liars", liars.0);
        }
    }

    #[test]
    fn a_search_that_found_enough_ends_and_tells() {
        // A port set by hand counts whatever others see.
        for seen in [true, false] {
            let (mut core, mut peers, node, transaction, now) = asked();
            (core.ports[0], core.seen) = (Some(6881), seen);
            let mut rng = Rng(5);
            core.lookups[0].peers = (1..PEERS).map(|_| rng.v4()).collect();
            let answer = reply(&[1; 20], &[], &[rng.v4()], &transaction);
            assert_eq!(core.receive(node, &answer), Some(SEEN));
            assert!(peers.try_recv().is_ok());
            let mut told = Vec::new();
            core.poll(now, |to, packet| {
                let has = |text: &[u8]| packet.windows(text.len()).any(|part| part == text);
                told.push((to, has(b"4:porti6881e"), has(b"12:implied_porti1e")));
                true
            });
            assert!(core.is_idle());
            assert_eq!(told, [(node, true, seen)]);
        }
    }

    /// A search with one query sent to a node of a peer.
    fn asked() -> (
        Core,
        UnboundedReceiver<SocketAddr>,
        SocketAddr,
        Vec<u8>,
        Instant,
    ) {
        let mut core = Core::new(is_public);
        let node = "1.2.3.4:5".parse().unwrap();
        core.hint(node);
        let (out, peers) = unbounded_channel();
        core.start([7; 20], out);
        let (now, mut query) = (Instant::now(), Vec::new());
        core.poll(now, |to, packet| {
            assert_eq!(to, node);
            query = packet.to_vec();
            true
        });
        let transaction = query[query.len() - 11..][..4].to_vec();
        (core, peers, node, transaction, now)
    }

    #[test]
    fn only_the_node_asked_may_answer_and_only_once() {
        let (mut core, mut peers, node, transaction, now) = asked();
        let other_node = "9.8.7.6:5".parse().unwrap();
        core.hint(other_node);
        core.poll(now, |to, _| to == other_node);
        let peer = "5.6.7.8:9".parse().unwrap();
        let good = reply(&[1; 20], &[], &[peer], &transaction);
        core.receive("1.2.3.4:6".parse().unwrap(), &good);
        core.receive(other_node, &good);
        let mut other = transaction.clone();
        other[0] ^= 1;
        core.receive(node, &reply(&[1; 20], &[], &[peer], &other));
        core.receive(node, b"d1:rd2:id");
        assert!(peers.try_recv().is_err());
        core.receive(node, &good);
        assert_eq!(peers.try_recv(), Ok(peer));
        let more = reply(
            &[1; 20],
            &[],
            &["5.6.7.8:10".parse().unwrap()],
            &transaction,
        );
        core.receive(node, &more);
        assert!(peers.try_recv().is_err());
    }

    #[test]
    fn a_late_answer_counts_until_the_timeout() {
        let peer = "5.6.7.8:9".parse().unwrap();
        for (after, taken) in [(TIMEOUT - PATIENCE, true), (TIMEOUT, false)] {
            let (mut core, mut peers, node, transaction, now) = asked();
            core.poll(now + PATIENCE, |_, _| true);
            core.poll(now + after, |_, _| true);
            core.receive(node, &reply(&[1; 20], &[], &[peer], &transaction));
            assert_eq!(peers.try_recv().is_ok(), taken);
        }
    }

    #[test]
    fn one_reply_gives_a_bounded_number_of_public_addresses() {
        let (mut core, mut peers, node, transaction, _) = asked();
        let mut rng = Rng(3);
        let inside = ["127.0.0.1:1", "192.168.1.1:80", "8.8.8.8:0", "224.0.0.1:1"]
            .map(|address| address.parse().unwrap());
        let mut nodes: Vec<_> = inside.iter().map(|node| (rng.id(), *node)).collect();
        nodes.extend((0..50).map(|_| (rng.id(), rng.v4())));
        let mut named = inside.to_vec();
        named.extend((0..PEERS).map(|_| rng.v4()));
        core.receive(node, &reply(&[1; 20], &nodes, &named, &transaction));
        let found: Vec<_> = std::iter::from_fn(|| peers.try_recv().ok()).collect();
        assert_eq!(found, named[inside.len()..PEERS_PER_REPLY]);
        // The node asked is the first.
        assert_eq!(
            core.lookups[0].nodes.len(),
            1 + NODES_PER_REPLY - inside.len()
        );
    }

    #[test]
    fn one_network_is_asked_little() {
        let (mut core, _peers, node, transaction, now) = asked();
        let nodes: Vec<_> = (1..=8)
            .map(|last| ([last; 20], SocketAddr::from(([9, 9, 9, last], 1))))
            .collect();
        core.receive(node, &reply(&[1; 20], &nodes, &[], &transaction));
        let mut count = 0;
        core.poll(now, |_, _| {
            count += 1;
            true
        });
        assert_eq!(count, PER_NETWORK);
    }

    #[test]
    fn a_search_ends_without_a_network_and_when_it_is_cancelled() {
        let mut core = Core::new(is_public);
        let (out, _peers) = unbounded_channel();
        core.start([7; 20], out.clone());
        let now = Instant::now();
        core.poll(now, |_, _| false);
        let keys = core.stuck(1);
        assert_eq!(keys.len(), 1);
        core.poll(now, |_, _| false);
        assert!(!core.is_idle(), "the names are still being resolved");
        core.resolved(keys[0], ["1.2.3.4:5".parse().unwrap()].into_iter());
        core.poll(now, |_, _| false);
        assert!(core.is_idle());

        let (mut core, mut peers, node, transaction, now) = asked();
        let other = core.start([8; 20], out);
        core.cancel(1);
        core.receive(node, &reply(&[1; 20], &[], &[node], &transaction));
        assert!(peers.try_recv().is_err());
        assert!(!core.is_idle());
        core.cancel(other);
        core.poll(now, |_, _| true);
        assert!(core.is_idle() && core.deadline().is_none());
    }
}
