//! Tells the home network of the server over mDNS (RFC 6762) and DNS-SD (RFC 6763), under the
//! names TorrServer has there.

mod responder;

use std::collections::BTreeSet;
use std::future::{pending, poll_fn};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::task::{Context, Poll};
use std::time::Duration;

use if_addrs::{IfAddr, Interface};
use socket2::{Domain, SockRef, Socket, Type};
use tokio::io::ReadBuf;
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::task::{JoinHandle, spawn_local};
use tokio::time::{Instant, sleep_until};
use tsr_wire::dns::{MAX_PACKET, Message};

use crate::api::VERSION;
use crate::listen::reaches;
use responder::{Outcome, Own, PORT, Responder, Service, records};

const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const GROUP_V6: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 0xfb);

/// A network that comes up gets its addresses one after the other.
const SETTLE: Duration = Duration::from_secs(1);
/// How often the addresses are looked at where the system does not tell of changes.
const LOOK: Duration = Duration::from_secs(60);
/// After a message the next ones wait for so long. Nobody needs an answer sooner, and a flood costs
/// no more time than a noisy network.
const PAUSE: Duration = Duration::from_millis(100);
/// How many are read then. The rest are lost.
const MOST: usize = 20;
/// After so many names that were taken somebody is playing with us.
const PATIENCE: u32 = 10;
/// With IPv6 a machine has some for each network and each day.
const MAX_ADDRESSES: usize = 8;
/// The longest part of a name.
const MAX_LABEL: usize = 63;

/// Networks of containers and virtual machines, whose names start so.
const VIRTUAL: [&str; 6] = ["veth", "docker", "cni", "flannel", "cali", "vmnet"];

/// What others are told: the name, and where the server answers.
#[derive(Clone, PartialEq)]
pub struct Offer {
    name: String,
    http: Option<SocketAddr>,
    https: Option<SocketAddr>,
}

impl Offer {
    /// `None` if no other machine can reach the server.
    pub fn new(name: &str, http: Option<SocketAddr>, https: Option<SocketAddr>) -> Option<Offer> {
        let [http, https] = [http, https].map(|at| at.filter(|at| !at.ip().is_loopback()));
        let name = name.to_string();
        (http.is_some() || https.is_some()).then_some(Offer { name, http, https })
    }

    /// What there is to tell those on a link where this machine has these addresses. `number` is
    /// for when others have the names already.
    fn records(&self, number: u32, addresses: &[(IpAddr, u8)]) -> Vec<Own> {
        let usable = addresses.iter().map(|(ip, _)| *ip);
        let usable = usable.filter(|ip| !is_link_local(*ip)).collect::<Vec<_>>();
        let at = |open: Option<SocketAddr>| {
            let reached = usable.iter().copied();
            let reached = reached.filter(|ip| open.is_some_and(|open| reaches(open, *ip)));
            reached.collect::<Vec<_>>()
        };
        let [mut http, mut https] = [self.http, self.https].map(at);
        // One host has all of the services, so they are told of only where both can be reached.
        if http.iter().any(|ip| https.contains(ip)) {
            http.retain(|ip| https.contains(ip));
            https.clone_from(&http);
        } else if !http.is_empty() {
            https.clear();
        }
        let port = |open: Option<SocketAddr>, at: &[IpAddr]| {
            open.filter(|_| !at.is_empty()).map(|open| open.port())
        };
        let (plain, secret) = (port(self.http, &http), port(self.https, &https));
        let Some(main) = plain.or(secret) else {
            return Vec::new();
        };
        let about = vec![format!("version={VERSION}"), "path=/".to_string()];
        let mut more = about.clone();
        more.extend(secret.map(|port| format!("https={port}")));
        let service = |kind, port, about: &Vec<String>| Service {
            kind,
            port,
            about: about.clone(),
        };
        let mut services = vec![service("_torrserver", main, &more)];
        services.extend(plain.map(|port| service("_http", port, &more)));
        services.extend(secret.map(|port| service("_https", port, &about)));
        let mut addresses = if http.is_empty() { https } else { http };
        addresses.truncate(MAX_ADDRESSES);
        let (name, host) = (numbered(&self.name, number), host_name(number));
        records(&name, &host, &services, &addresses)
    }
}

/// The name as one label. Many clients take a dot in it for the end of the label.
fn numbered(name: &str, number: u32) -> String {
    let suffix = match number {
        1 => String::new(),
        number => format!(" ({number})"),
    };
    let name = name.replace('.', "-");
    let name = match name.trim() {
        "" => "TSR",
        name => name,
    };
    let end = name.floor_char_boundary(MAX_LABEL - suffix.len());
    name[..end].trim_end().to_string() + &suffix
}

/// Not the bare name of the machine: another program may tell of that, and would think that it is
/// taken when we know of other addresses.
fn host_name(number: u32) -> String {
    let machine = machine().unwrap_or_default().to_ascii_lowercase();
    let machine = machine.replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let mut name = format!("tsr-{}", machine.trim_matches('-'));
    name.truncate(MAX_LABEL - 11);
    if number > 1 {
        name = format!("{name}-{number}");
    }
    name.trim_end_matches('-').to_string()
}

/// What the server is called when nobody has said, so that two at home can be told apart.
pub fn usual_name() -> String {
    machine().map_or("TSR".to_string(), |machine| format!("TSR {machine}"))
}

/// The name of this machine without its domain.
fn machine() -> Option<String> {
    #[cfg(target_os = "macos")]
    let name = {
        // Asked for once: a film would wait each time.
        static NAME: std::sync::LazyLock<Option<String>> =
            std::sync::LazyLock::new(|| crate::memory::sysctl("kern.hostname"));
        NAME.clone()?
    };
    #[cfg(not(target_os = "macos"))]
    let name = match cfg!(windows) {
        true => std::env::var("COMPUTERNAME").ok(),
        // The first one is out of sight in a strict service of systemd.
        false => ["/proc/sys/kernel/hostname", "/etc/hostname"]
            .iter()
            .find_map(|path| std::fs::read_to_string(path).ok()),
    }?;
    let name = name.trim().split('.').next().unwrap_or_default();
    (!name.is_empty()).then(|| name.to_string())
}

/// Tells of the server until dropped, and then that it is gone.
pub struct Announcer {
    offer: watch::Sender<Offer>,
    task: JoinHandle<()>,
}

impl Announcer {
    pub fn start(offer: Offer) -> Announcer {
        let (offer, offers) = watch::channel(offer);
        let task = spawn_local(run(offers));
        Announcer { offer, task }
    }

    pub fn set(&self, offer: Offer) {
        self.offer.send_if_modified(|old| {
            let is_other = *old != offer;
            *old = offer;
            is_other
        });
    }

    /// Waits until the farewell is said.
    pub async fn stop(self) {
        drop(self.offer);
        let _ = self.task.await;
    }
}

async fn run(mut offers: watch::Receiver<Offer>) {
    let offer = offers.borrow_and_update().clone();
    let changes = Changes::new();
    let mut announcement = Announcement {
        offer,
        number: 1,
        links: Vec::new(),
        failed: BTreeSet::new(),
    };
    let mut buffer = vec![0; MAX_PACKET];
    let mut look = Some(Instant::now());
    let mut pause = None::<Instant>;
    loop {
        let now = Instant::now();
        if look.take_if(|at| *at <= now).is_some() {
            announcement.look(now);
            look = changes.0.is_none().then_some(now + LOOK);
        }
        announcement.say(now);
        pause = pause.filter(|until| *until > now);
        let due = announcement
            .links
            .iter()
            .filter_map(|it| it.responder.due());
        let due = due.chain(look).chain(pause).min();
        tokio::select! {
            changed = offers.changed() => {
                if changed.is_err() {
                    announcement.leave();
                    return;
                }
                let offer = offers.borrow_and_update().clone();
                if offer.name != announcement.offer.name {
                    announcement.number = 1;
                }
                announcement.offer = offer;
                look = Some(now);
            }
            () = changes.next() => look = Some(look.map_or(now + SETTLE, |at| at.min(now + SETTLE))),
            () = poll_fn(|context| announcement.read(context, &mut buffer)), if pause.is_none() => {
                pause = Some(Instant::now() + PAUSE);
            }
            () = sleep_until(due.unwrap_or(now)), if due.is_some() => {}
        }
    }
}

/// What the system tells of addresses that come and go. None: it does not.
struct Changes(Option<UdpSocket>);

impl Changes {
    #[cfg(target_os = "linux")]
    fn new() -> Changes {
        use netlink_sys::{Socket, SocketAddr, protocols::NETLINK_ROUTE};
        use std::os::fd::AsFd;
        /// `RTMGRP_IPV4_IFADDR` and `RTMGRP_IPV6_IFADDR`.
        const ADDRESSES: u32 = 0x10 | 0x100;
        let open = || {
            let mut socket = Socket::new(NETLINK_ROUTE)?;
            socket.set_non_blocking(true)?;
            socket.bind(&SocketAddr::new(0, ADDRESSES))?;
            // It is no UDP, but read in the same way.
            UdpSocket::from_std(socket.as_fd().try_clone_to_owned()?.into())
        };
        Changes(open().ok())
    }

    #[cfg(not(target_os = "linux"))]
    fn new() -> Changes {
        Changes(None)
    }

    /// Waits for one. What it is is found out later.
    async fn next(&self) {
        match &self.0 {
            // An error means that there were more than fit.
            Some(socket) => drop(socket.recv(&mut [0; 512]).await),
            None => pending().await,
        }
    }
}

/// A network this machine is in.
#[derive(PartialEq)]
struct Network {
    /// Of the interface.
    name: String,
    /// The number of the interface, for IPv6. Android does not tell it without root.
    index: Option<u32>,
    /// With the length of the prefix that all of the network share.
    addresses: Vec<(IpAddr, u8)>,
}

struct Link {
    network: Network,
    /// Each with the address that reaches all.
    sockets: Vec<(UdpSocket, SocketAddr)>,
    responder: Responder,
}

impl Link {
    fn send(&self, packet: &[u8]) {
        for (socket, all) in &self.sockets {
            send(socket, packet, *all);
        }
    }

    fn leave(&self) {
        tsr_engine::debug!("mdns: takes the server back at {}", self.network.name);
        if let Some(farewell) = self.responder.farewell() {
            self.send(&farewell);
        }
    }

    /// Whether the address is in this network: nobody else is answered.
    fn is_near(&self, ip: IpAddr) -> bool {
        is_link_local(ip)
            || self.network.addresses.iter().any(|(own, prefix)| {
                let (own, ip, width) = match (own, ip) {
                    (IpAddr::V4(own), IpAddr::V4(ip)) => {
                        (own.to_bits().into(), ip.to_bits().into(), 32)
                    }
                    (IpAddr::V6(own), IpAddr::V6(ip)) => (own.to_bits(), ip.to_bits(), 128),
                    _ => return false,
                };
                let differs: u128 = own ^ ip;
                differs >> (width - u32::from(*prefix).min(width)).min(127) == 0
            })
    }
}

/// A message that is lost is sent again soon or asked for.
fn send(socket: &UdpSocket, packet: &[u8], to: SocketAddr) {
    let _ = SockRef::from(socket).send_to(packet, &to.into());
}

struct Announcement {
    offer: Offer,
    /// Of the name, more than 1 if others have it.
    number: u32,
    links: Vec<Link>,
    /// The networks it was said of that nothing can be announced there. "" is all of them.
    failed: BTreeSet<String>,
}

impl Announcement {
    /// Finds out which networks there are and what there is to tell in each.
    fn look(&mut self, now: Instant) {
        let interfaces = match if_addrs::get_if_addrs() {
            Ok(interfaces) => interfaces,
            Err(error) => {
                if self.failed.insert(String::new()) {
                    tsr_engine::warning!(
                        "mdns: cannot announce the server: no list of networks: {error}"
                    );
                }
                return;
            }
        };
        let mut old = std::mem::take(&mut self.links);
        for network in networks(interfaces) {
            let records = self.offer.records(self.number, &network.addresses);
            if records.is_empty() {
                continue;
            }
            let known = old
                .iter()
                .position(|link| link.network.name == network.name);
            let known = known.map(|at| old.swap_remove(at));
            let mut link = match known {
                Some(link) if link.network == network => link,
                known => match open(&network) {
                    Ok(sockets) => Link {
                        network,
                        sockets,
                        responder: known.map_or(Responder::new(now), |link| link.responder),
                    },
                    Err(error) => {
                        let name = network.name;
                        if self.failed.insert(name.clone()) {
                            tsr_engine::warning!(
                                "mdns: cannot announce the server at {name}: {error}"
                            );
                        }
                        continue;
                    }
                },
            };
            self.failed.remove(&link.network.name);
            if let Some(farewell) = link.responder.replace(records, now) {
                link.send(&farewell);
            }
            self.links.push(link);
        }
        old.iter().for_each(Link::leave);
        if !self.links.is_empty() {
            self.failed.remove("");
        } else if self.failed.is_empty() {
            self.failed.insert(String::new());
            tsr_engine::info!(
                "mdns: not announced: no network has an address the server answers at"
            );
        }
    }

    fn say(&mut self, now: Instant) {
        for link in &mut self.links {
            let was_announced = link.responder.is_announced();
            while let Some(packet) = link.responder.say(now) {
                link.send(&packet);
            }
            if !was_announced && link.responder.is_announced() {
                let name = numbered(&self.offer.name, self.number);
                let at = &link.network.name;
                tsr_engine::info!("mdns: announced as {name:?} at {at}");
            }
        }
    }

    fn leave(&self) {
        self.links.iter().for_each(Link::leave);
    }

    /// Reads what messages there are and answers them. Waits if there are none.
    fn read(&mut self, context: &mut Context<'_>, buffer: &mut [u8]) -> Poll<()> {
        let mut count = 0;
        for at in 0..self.links.len() {
            for number in 0..self.links[at].sockets.len() {
                while count < MOST {
                    let mut read = ReadBuf::new(buffer);
                    let (socket, _) = &self.links[at].sockets[number];
                    let Poll::Ready(from) = socket.poll_recv_from(context, &mut read) else {
                        break;
                    };
                    count += 1;
                    if let Ok(from) = from {
                        self.answer(at, number, read.filled(), from);
                    }
                }
            }
        }
        match count {
            0 => Poll::Pending,
            _ => Poll::Ready(()),
        }
    }

    fn answer(&mut self, at: usize, socket: usize, packet: &[u8], from: SocketAddr) {
        let now = Instant::now();
        let link = &self.links[at];
        let Ok(message) = Message::parse(packet) else {
            return;
        };
        if !link.is_near(from.ip()) {
            return;
        }
        // Two of our links may lead into one network.
        let strange = link.responder.strange(&message, |name, kind, data| {
            let mut links = self.links.iter();
            links.any(|link| link.responder.has(name, kind, data))
        });
        let link = &mut self.links[at];
        match link.responder.receive(&message, &strange, from, now) {
            Outcome::Nothing => {}
            Outcome::Reply(packet) => {
                tsr_engine::debug!("mdns: {from} asks for us and is answered");
                send(&link.sockets[socket].0, &packet, from);
            }
            Outcome::Taken => {
                let name = numbered(&self.offer.name, self.number);
                tsr_engine::debug!("mdns: {from} has the name {name:?} too, so ours gets a number");
                self.rename(now);
            }
        }
    }

    fn rename(&mut self, now: Instant) {
        self.number += 1;
        for link in &mut self.links {
            let records = self.offer.records(self.number, &link.network.addresses);
            if let Some(farewell) = link.responder.replace(records, now) {
                link.send(&farewell);
            }
            if self.number > PATIENCE {
                link.responder.delay(LOOK);
            }
        }
    }
}

/// The networks others may be in.
fn networks(interfaces: Vec<Interface>) -> Vec<Network> {
    let mut networks = Vec::<Network>::new();
    // It may have an address that others know, but there is nobody in it.
    let own = interfaces.iter().find(|it| it.is_loopback());
    let own = own.map(|it| system_name(&it.name).to_string());
    for interface in interfaces {
        let name = system_name(&interface.name);
        if own.as_deref() == Some(name) || interface.is_p2p || cfg!(unix) && is_virtual(name) {
            continue;
        }
        let address = match &interface.addr {
            IfAddr::V4(it) => (IpAddr::from(it.ip), it.prefixlen),
            IfAddr::V6(it) => (IpAddr::from(it.ip), it.prefixlen),
        };
        match networks.iter_mut().find(|known| known.name == name) {
            Some(known) => known.addresses.push(address),
            None => networks.push(Network {
                name: name.to_string(),
                index: interface.index,
                addresses: vec![address],
            }),
        }
    }
    networks
}

/// Linux may call further addresses of `eth0` `eth0:1`.
fn system_name(name: &str) -> &str {
    match name.split_once(':') {
        Some((name, _)) if cfg!(target_os = "linux") => name,
        _ => name,
    }
}

fn is_virtual(name: &str) -> bool {
    // Docker calls its networks so. `br-lan` is the home network of a router.
    let is_bridge = name
        .strip_prefix("br-")
        .is_some_and(|id| id.len() == 12 && id.bytes().all(|digit| digit.is_ascii_hexdigit()));
    is_bridge || VIRTUAL.iter().any(|start| name.starts_with(start))
}

fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unicast_link_local(),
    }
}

/// Takes the port next to other programs, for each family the network has.
fn open(network: &Network) -> io::Result<Vec<(UdpSocket, SocketAddr)>> {
    let mut addresses = network.addresses.iter().map(|(ip, _)| *ip);
    let v4 = addresses.clone().find_map(|ip| match ip {
        IpAddr::V4(ip) => Some(open_v4(ip)),
        IpAddr::V6(_) => None,
    });
    let v6 = addresses
        .any(|ip| ip.is_ipv6())
        .then(|| open_v6(network.index));
    let (mut sockets, mut failure) = (Vec::new(), None);
    for opened in v4.into_iter().chain(v6) {
        match opened {
            Ok(socket) => sockets.push(socket),
            Err(error) => failure = Some(error),
        }
    }
    match failure {
        Some(error) if sockets.is_empty() => Err(error),
        _ => Ok(sockets),
    }
}

fn open_v4(ip: Ipv4Addr) -> io::Result<(UdpSocket, SocketAddr)> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, None)?;
    // At the group nothing comes that is meant for another program, or from another network.
    // What Apple's systems send from a socket bound to the group gets nowhere.
    let at = if cfg!(all(unix, not(target_vendor = "apple"))) {
        GROUP
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    #[cfg(target_os = "linux")]
    socket.set_multicast_all_v4(false)?;
    socket.join_multicast_v4(&GROUP, &ip)?;
    socket.set_multicast_if_v4(&ip)?;
    socket.set_multicast_ttl_v4(255)?;
    socket.set_ttl_v4(255)?;
    share(socket, (at, PORT).into(), (GROUP, PORT).into())
}

fn open_v6(index: Option<u32>) -> io::Result<(UdpSocket, SocketAddr)> {
    let index = index.ok_or_else(|| io::Error::other("IPv6 needs the number of the interface"))?;
    let socket = Socket::new(Domain::IPV6, Type::DGRAM, None)?;
    let all = SocketAddrV6::new(GROUP_V6, PORT, 0, index).into();
    let at = match cfg!(all(unix, not(target_vendor = "apple"))) {
        true => all,
        false => (Ipv6Addr::UNSPECIFIED, PORT).into(),
    };
    socket.set_only_v6(true)?;
    socket.join_multicast_v6(&GROUP_V6, index)?;
    socket.set_multicast_if_v6(index)?;
    socket.set_multicast_hops_v6(255)?;
    socket.set_unicast_hops_v6(255)?;
    share(socket, at, all)
}

fn share(socket: Socket, at: SocketAddr, all: SocketAddr) -> io::Result<(UdpSocket, SocketAddr)> {
    socket.set_nonblocking(true)?;
    socket.set_reuse_address(true)?;
    // The system's own responder has the port: there this is what shares it.
    #[cfg(target_vendor = "apple")]
    socket.set_reuse_port(true)?;
    socket.bind(&at.into())?;
    Ok((UdpSocket::from_std(socket.into())?, all))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsr_wire::dns::{A, AAAA, SRV};

    fn offer(http: &str, https: Option<&str>) -> Option<Offer> {
        let https = https.map(|at| at.parse().unwrap());
        Offer::new("Tv", Some(http.parse().unwrap()), https)
    }

    #[test]
    fn only_what_others_can_reach_is_announced() {
        assert!(offer("127.0.0.1:80", None).is_none());
        assert!(offer("127.0.0.1:80", Some("[::1]:81")).is_none());
        let [v4, v6, local, other] = ["10.0.0.1", "fd00::1", "fe80::1", "192.168.0.1"]
            .map(|ip| (ip.parse::<IpAddr>().unwrap(), 24));
        let home = [local, v4, v6];
        let counts = |http, https, addresses: &[(IpAddr, u8)]| {
            let records = offer(http, https).unwrap().records(1, addresses);
            let count = |kind| records.iter().filter(|own| own.is_kind(kind)).count();
            [SRV, A, AAAA].map(count)
        };
        for (http, https, addresses, expected) in [
            ("0.0.0.0:80", None, &home[..], [2, 1, 0]),
            ("[::]:80", None, &home, [2, 1, 1]),
            ("10.0.0.1:80", None, &home, [2, 1, 0]),
            ("10.0.0.1:80", None, &[other], [0, 0, 0]),
            ("[::]:80", None, &[local], [0, 0, 0]),
            ("[::]:80", Some("0.0.0.0:81"), &home, [3, 1, 0]),
            ("127.0.0.1:80", Some("[::]:81"), &home, [2, 1, 1]),
            // They have no address in common, and one host cannot say so.
            ("10.0.0.1:80", Some("[fd00::1]:81"), &home, [2, 1, 0]),
        ] {
            assert_eq!(counts(http, https, addresses), expected, "{http} {https:?}");
        }
    }

    #[test]
    fn names_fit_into_a_label() {
        assert_eq!(numbered(" nas.lan ", 1), "nas-lan");
        assert_eq!(numbered(" ", 2), "TSR (2)");
        let long = "Дом".repeat(20);
        for number in [1, 12] {
            let name = numbered(&long, number);
            assert!((60..=MAX_LABEL).contains(&name.len()), "{name}");
        }
        assert!(host_name(u32::MAX).len() <= MAX_LABEL);
        assert!(!usual_name().is_empty());
    }

    #[test]
    fn only_neighbours_are_answered() {
        let link = Link {
            network: Network {
                name: "lan0".to_string(),
                index: None,
                addresses: ["10.0.0.1", "fd00::1"]
                    .map(|ip| (ip.parse().unwrap(), 24))
                    .into(),
            },
            sockets: Vec::new(),
            responder: Responder::new(Instant::now()),
        };
        for (ip, is_near) in [
            ("10.0.0.9", true),
            ("10.0.1.9", false),
            ("fd00:9::1", true),
            ("fd01::1", false),
            ("fe80::1", true),
            ("169.254.1.1", true),
            ("8.8.8.8", false),
        ] {
            assert_eq!(link.is_near(ip.parse().unwrap()), is_near, "{ip}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn networks_are_known_without_numbers() {
        use if_addrs::{IfOperStatus, Ifv4Addr};
        let interface = |name: &str, ip: &str| Interface {
            name: name.to_string(),
            addr: IfAddr::V4(Ifv4Addr {
                ip: ip.parse().unwrap(),
                netmask: Ipv4Addr::new(255, 255, 255, 0),
                prefixlen: 24,
                broadcast: None,
            }),
            index: None,
            oper_status: IfOperStatus::Up,
            is_p2p: false,
            mac_addr: None,
        };
        let found = networks(vec![
            interface("lo", "127.0.0.1"),
            interface("lo", "10.9.9.9"),
            interface("eth0", "10.0.0.1"),
            interface("eth0:1", "10.0.1.1"),
            interface("wlan0", "10.0.2.1"),
        ]);
        let found: Vec<_> = found
            .iter()
            .map(|it| (it.name.as_str(), it.addresses.len()))
            .collect();
        assert_eq!(found, [("eth0", 2), ("wlan0", 1)]);
    }

    #[test]
    fn networks_of_containers_are_passed_over() {
        for (name, is_passed) in [
            ("br-7ddf22b9db96", true),
            ("br-lan", false),
            ("veth1", true),
            ("eth0", false),
        ] {
            assert_eq!(is_virtual(name), is_passed, "{name}");
        }
    }
}
