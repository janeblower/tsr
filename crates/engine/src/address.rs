//! Which addresses a torrent may send us to. Trackers and peers come from strangers, who could
//! aim us at the router or at a service of this machine.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// The tracker that many providers run inside their own networks under this name.
pub const LOCAL_TRACKER: &str = "retracker.local";

#[derive(Clone, Copy, Debug, Default)]
pub struct Rules {
    /// Private networks are allowed: the name of the tracker is [`LOCAL_TRACKER`].
    pub private: bool,
    /// This machine is allowed, for test stands.
    pub loopback: bool,
    /// Of the Internet only IPv4 is allowed.
    pub v4_only: bool,
}

impl Rules {
    pub fn allow(self, address: IpAddr) -> bool {
        match address.to_canonical() {
            ip if ip.is_loopback() => self.loopback,
            IpAddr::V4(ip) => {
                let [a, b, ..] = ip.octets();
                let shared = a == 100 && b & 0xc0 == 64;
                let unusable = a == 0 || a >= 224 || ip.is_link_local();
                !unusable && (self.private || !(ip.is_private() || shared))
            }
            IpAddr::V6(ip) => {
                let unusable =
                    ip.is_unspecified() || ip.is_multicast() || ip.is_unicast_link_local();
                let inner = embedded(ip).is_none_or(|ip| self.allow(ip.into()));
                !unusable && inner && !self.v4_only && (self.private || !ip.is_unique_local())
            }
        }
    }
}

/// Some trackers name peers of IPv4 as `::ffff:a.b.c.d`. Each has one address here, the one that can
/// be called without IPv6.
pub fn plain(peer: SocketAddr) -> SocketAddr {
    SocketAddr::new(peer.ip().to_canonical(), peer.port())
}

/// Who is behind an address, whatever the port. A customer of a provider has 2^64 addresses of
/// IPv6. On a test stand all peers are at one address, and there it is the port that counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Host(IpAddr, u16);

impl Host {
    pub fn of(peer: &SocketAddr) -> Host {
        match peer.ip().to_canonical() {
            IpAddr::V6(ip) => Host(Ipv6Addr::from_bits(ip.to_bits() >> 64 << 64).into(), 0),
            ip if ip == Ipv4Addr::LOCALHOST => Host(ip, peer.port()),
            ip => Host(ip, 0),
        }
    }
}

/// The IPv4 address that a translator or a 6to4 relay would send this one to.
fn embedded(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let word = |high: u16, low: u16| Ipv4Addr::from(u32::from(high) << 16 | u32::from(low));
    match ip.segments() {
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => Some(word(high, low)),
        [0x2002, high, low, ..] => Some(word(high, low)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_the_same_at_every_port() {
        for (one, other, same) in [
            ("8.8.8.8:1", "8.8.8.8:2", true),
            ("8.8.8.8:1", "8.8.8.9:1", false),
            ("8.8.8.8:1", "[::ffff:8.8.8.8]:2", true),
            ("[2001:db8:1:2::1]:1", "[2001:db8:1:2:3:4:5:6]:2", true),
            ("[2001:db8:1:2::1]:1", "[2001:db8:1:3::1]:1", false),
            ("127.0.0.2:1", "127.0.0.2:2", true),
            ("127.0.0.1:1", "127.0.0.1:2", false),
        ] {
            let [first, second] = [one, other].map(|peer| Host::of(&peer.parse().unwrap()));
            assert_eq!(first == second, same, "{one} {other}");
        }
    }

    #[test]
    fn strangers_do_not_send_us_into_the_local_network() {
        let public = Rules::default();
        let local = Rules {
            private: true,
            ..Rules::default()
        };
        let stand = Rules {
            loopback: true,
            ..Rules::default()
        };
        // For each: a public tracker, the local one, a test stand.
        for (address, expected) in [
            ("8.8.8.8", [true, true, true]),
            ("2001:4860:4860::8888", [true, true, true]),
            ("192.168.1.1", [false, true, false]),
            ("10.0.0.1", [false, true, false]),
            ("172.16.0.1", [false, true, false]),
            ("100.64.0.1", [false, true, false]),
            ("fd00::1", [false, true, false]),
            ("::ffff:192.168.1.1", [false, true, false]),
            ("64:ff9b::c0a8:101", [false, true, false]),
            ("2002:c0a8:101::1", [false, true, false]),
            ("127.0.0.1", [false, false, true]),
            ("127.9.0.1", [false, false, true]),
            ("::1", [false, false, true]),
            ("::ffff:127.0.0.1", [false, false, true]),
            ("169.254.169.254", [false; 3]),
            ("fe80::1", [false; 3]),
            ("0.0.0.0", [false; 3]),
            ("::", [false; 3]),
            ("224.0.0.1", [false; 3]),
            ("255.255.255.255", [false; 3]),
            ("ff02::1", [false; 3]),
        ] {
            let ip: IpAddr = address.parse().unwrap();
            assert_eq!(
                [public, local, stand].map(|rules| rules.allow(ip)),
                expected,
                "{address}"
            );
        }
        let old = Rules {
            v4_only: true,
            ..Rules::default()
        };
        assert!(old.allow("8.8.8.8".parse().unwrap()));
        assert!(!old.allow("2001:4860:4860::8888".parse().unwrap()));
    }
}
