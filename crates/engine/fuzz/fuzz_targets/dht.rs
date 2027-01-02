//! Nodes that answer anything, at any time: a search asks no more than it may, asks and finds
//! nothing but public addresses, always knows when to go on, and ends.

#![no_main]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use libfuzzer_sys::fuzz_target;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
// The modules below find them where the engine has them.
use tsr_engine::{debug, log};
use tsr_wire::krpc::{Answer, Id, Transaction};

#[path = "../../src/dht/lookup.rs"]
mod lookup;
#[path = "../../src/dht/model.rs"]
mod model;

const TARGET: Id = [0x5a; 20];
/// What a search may ask and find, as `lookup` has it.
const QUERIES: usize = 100;
const TOLD: usize = 16;
const TRIES: usize = 2;
const PEERS: usize = 2000;

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !matches!(ip.octets()[0], 0 | 10 | 127 | 224..),
        IpAddr::V6(ip) => ip.segments()[0] & 0xe000 == 0x2000,
    }
}

/// Few addresses, so that they meet again.
fn address(bytes: [u8; 3]) -> SocketAddr {
    let [network, host, kind] = bytes;
    let ip = match kind & 3 {
        0 => Ipv6Addr::new(0x2400 | u16::from(network), 0, 0, 0, 0, 0, 0, host.into()).into(),
        _ => Ipv4Addr::new(network, 1, kind >> 4, host).into(),
    };
    SocketAddr::new(ip, u16::from(kind & 0xc) << 4)
}

struct Search {
    key: u64,
    peers: UnboundedReceiver<SocketAddr>,
    found: usize,
}

fuzz_target!(|data: &[u8]| {
    let mut input = data;
    let mut now = Instant::now();
    let mut core = lookup::Core::new(is_public);
    core.v6 = data.len() % 4 != 0;
    core.ports = [Some(6881), None];
    let mut searches: Vec<Search> = Vec::new();
    let mut started = 0;
    let mut sent: Vec<(SocketAddr, Transaction)> = Vec::new();
    let mut asked = HashMap::<SocketAddr, usize>::new();
    while let Some(&[what, more]) = input.split_off(..2) {
        match what & 7 {
            0 if started < 8 => {
                let (out, peers) = unbounded_channel();
                let key = core.start(TARGET, out);
                started += 1;
                let found = 0;
                searches.push(Search { key, peers, found });
            }
            0 | 1 => {
                let Some(&[a, b]) = input.split_off(..2) else {
                    break;
                };
                core.hint(address([more, a, b]));
            }
            2 => {
                let Some(search) = searches.get(usize::from(more >> 1)) else {
                    continue;
                };
                match more & 1 {
                    0 => core.finish(search.key),
                    _ => core.cancel(search.key),
                }
            }
            3 => now += Duration::from_millis(u64::from(more) * 20),
            // Bytes of any kind, from one that was asked.
            4 => {
                let Some(packet) = input.split_off(..usize::from(more).min(input.len())) else {
                    break;
                };
                if let Some((from, _)) = sent.get(usize::from(what >> 3)) {
                    core.receive(*from, packet);
                }
            }
            _ => {
                let at = usize::from(what >> 3);
                let Some((from, transaction)) = sent.len().checked_sub(at + 1).map(|at| sent[at])
                else {
                    continue;
                };
                let (nodes, peers) = (usize::from(more & 15), usize::from(more >> 4));
                let Some(bytes) = input.split_off(..1 + nodes * 4 + peers * 3) else {
                    break;
                };
                // An id as close to the torrent as the byte says.
                let near = |byte: u8| -> Id {
                    let mut id = TARGET;
                    id[usize::from(byte) % 20] ^= byte | 1;
                    id
                };
                let (nodes, peers) = bytes[1..].split_at(nodes * 4);
                let nodes = nodes.as_chunks::<4>().0.iter();
                let nodes = nodes.map(|&[id, a, b, c]| (near(id), address([a, b, c])));
                let nodes: Vec<_> = nodes.collect();
                let peers = peers.as_chunks::<3>().0.iter().map(|bytes| address(*bytes));
                let peers: Vec<_> = peers.collect();
                let packet = model::reply(&near(bytes[0]), &nodes, &peers, &transaction);
                assert!(Answer::parse(&packet).is_ok());
                core.receive(from, &packet);
            }
        }
        tick(&mut core, now, &mut sent, &mut asked, what & 0x80 == 0);
        for search in &mut searches {
            while let Ok(peer) = search.peers.try_recv() {
                assert!(is_public(peer.ip()) && peer.port() != 0);
                assert!(core.v6 || peer.is_ipv4());
                search.found += 1;
            }
            assert!(search.found <= PEERS);
        }
        assert!(sent.len() <= started * 2 * (QUERIES + TOLD));
        assert!(
            asked
                .values()
                .all(|count| *count <= started * (TRIES + TOLD))
        );
    }
    // Nobody answers any more.
    for _ in 0..2 * QUERIES {
        now += Duration::from_secs(3);
        tick(&mut core, now, &mut sent, &mut asked, true);
    }
    assert!(core.is_idle(), "a search goes on without end");
});

fn tick(
    core: &mut lookup::Core,
    now: Instant,
    sent: &mut Vec<(SocketAddr, Transaction)>,
    asked: &mut HashMap<SocketAddr, usize>,
    works: bool,
) {
    let v6 = core.v6;
    let mut send = |to: SocketAddr, packet: &[u8]| {
        assert!(is_public(to.ip()) && to.port() != 0 && (v6 || to.is_ipv4()));
        *asked.entry(to).or_default() += 1;
        let query = tsr_wire::bencode::parse(packet).unwrap().dict().unwrap();
        let transaction = query.get("t").unwrap().bytes().unwrap();
        sent.push((to, transaction.try_into().unwrap()));
        works
    };
    core.poll(now, &mut send);
    for key in core.stuck(1) {
        core.resolved(key, [address([1, 1, 0x1d])].into_iter());
    }
    core.poll(now, &mut send);
    match core.deadline() {
        Some(at) => assert!(at > now, "a timer that is due stays due"),
        None => assert!(core.is_idle(), "nothing tells when to go on"),
    }
}
