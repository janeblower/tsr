//! The messages of the DHT (BEP 5, 32) as a read-only node (BEP 43) needs them: it asks
//! `get_peers`, reads the replies, may announce itself and answers nobody.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::bencode::{self, List, Value};

/// The largest datagram worth reading: replies are written to fit an unfragmented one.
pub const MAX_PACKET: usize = 2048;

/// The name of a node, in the same space as the hashes of torrents.
pub type Id = [u8; 20];

/// What a query is matched with its answer by.
pub type Transaction = [u8; 4];

/// The longest token taken from a node. Those in use have up to 20 bytes.
const MAX_TOKEN: usize = 64;

const NODE_V4: usize = 26;
const NODE_V6: usize = 38;

/// Appends the query for the peers of a torrent. `both` asks for nodes of IPv4 and of IPv6;
/// otherwise a node gives those of the family it is asked over.
pub fn get_peers(out: &mut Vec<u8>, transaction: Transaction, id: &Id, info_hash: &Id, both: bool) {
    out.extend_from_slice(b"d1:ad2:id");
    bencode::put_bytes(out, id);
    out.extend_from_slice(b"9:info_hash");
    bencode::put_bytes(out, info_hash);
    if both {
        out.extend_from_slice(b"4:wantl2:n42:n6e");
    }
    out.extend_from_slice(b"e1:q9:get_peers2:roi1e1:t");
    bencode::put_bytes(out, &transaction);
    out.extend_from_slice(b"1:y1:qe");
}

/// Appends the query that tells a node of a peer of the torrent: us, at `port`. If that is `seen`
/// it is the one the query comes from, and only nodes that do not look at that take `port`.
/// `token` is from the node's reply.
pub fn announce_peer(
    out: &mut Vec<u8>,
    transaction: Transaction,
    id: &Id,
    info_hash: &Id,
    port: u16,
    seen: bool,
    token: &[u8],
) {
    out.extend_from_slice(b"d1:ad2:id");
    bencode::put_bytes(out, id);
    if seen {
        out.extend_from_slice(b"12:implied_porti1e");
    }
    out.extend_from_slice(b"9:info_hash");
    bencode::put_bytes(out, info_hash);
    out.extend_from_slice(b"4:port");
    bencode::put_int(out, port.into());
    out.extend_from_slice(b"5:token");
    bencode::put_bytes(out, token);
    out.extend_from_slice(b"e1:q13:announce_peer2:roi1e1:t");
    bencode::put_bytes(out, &transaction);
    out.extend_from_slice(b"1:y1:qe");
}

/// An answer to a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer<'a> {
    pub transaction: Transaction,
    /// The address the query came from, as the node saw it (BEP 42).
    pub seen: Option<SocketAddr>,
    /// `None` if the node refused.
    pub reply: Option<Reply<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply<'a> {
    pub id: Id,
    /// What the node wants to see in an [`announce_peer`].
    pub token: Option<&'a [u8]>,
    /// Whole records of [`NODE_V4`] and [`NODE_V6`] bytes.
    nodes: [&'a [u8]; 2],
    values: Option<List<'a>>,
}

impl<'a> Answer<'a> {
    /// Reads an answer. Queries of other nodes are errors too: they are not for us.
    pub fn parse(packet: &'a [u8]) -> Result<Answer<'a>, &'static str> {
        // Some nodes pad their messages.
        let (value, _) = bencode::parse_prefix(packet)?;
        let dict = value.dict().ok_or("malformed DHT message")?;
        let transaction = dict
            .get("t")
            .and_then(Value::bytes)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or("not a transaction of ours")?;
        let reply = match dict.get("y").and_then(Value::bytes) {
            Some(b"r") => Some(Reply::read(dict.get("r"))?),
            Some(b"e") => None,
            _ => return Err("not an answer"),
        };
        let seen = dict.get("ip").and_then(Value::bytes).and_then(address_of);
        Ok(Answer {
            transaction,
            seen,
            reply,
        })
    }
}

impl<'a> Reply<'a> {
    fn read(value: Option<Value<'a>>) -> Result<Reply<'a>, &'static str> {
        let dict = value.and_then(Value::dict).ok_or("malformed DHT reply")?;
        let nodes = |name, size| {
            let bytes = dict.get(name).and_then(Value::bytes).unwrap_or_default();
            &bytes[..bytes.len() - bytes.len() % size]
        };
        Ok(Reply {
            id: dict
                .get("id")
                .and_then(Value::bytes)
                .and_then(|id| id.try_into().ok())
                .ok_or("a DHT reply without an id")?,
            token: dict
                .get("token")
                .and_then(Value::bytes)
                .filter(|token| token.len() <= MAX_TOKEN),
            nodes: [nodes("nodes", NODE_V4), nodes("nodes6", NODE_V6)],
            values: dict.get("values").and_then(Value::list),
        })
    }

    /// The nodes of one family the reply names, closer to the torrent than its sender.
    pub fn nodes(&self, v6: bool) -> impl Iterator<Item = (Id, SocketAddr)> + use<'a> {
        let size = if v6 { NODE_V6 } else { NODE_V4 };
        self.nodes[usize::from(v6)]
            .chunks_exact(size)
            .filter_map(|record| {
                let (id, address) = record.split_first_chunk()?;
                Some((*id, address_of(address)?))
            })
    }

    /// The peers of the torrent.
    pub fn peers(&self) -> impl Iterator<Item = SocketAddr> + use<'a> {
        self.values
            .into_iter()
            .flat_map(List::iter)
            .filter_map(|value| address_of(value.bytes()?))
    }
}

/// An address and a port as they are packed: 6 bytes, or 18 with IPv6.
fn address_of(bytes: &[u8]) -> Option<SocketAddr> {
    let (ip, port) = bytes.split_last_chunk()?;
    let ip = match ip.len() {
        4 => IpAddr::from(<[u8; 4]>::try_from(ip).ok()?),
        16 => IpAddr::from(<[u8; 16]>::try_from(ip).ok()?),
        _ => return None,
    };
    Some(SocketAddr::new(ip, u16::from_be_bytes(*port)))
}

/// Whether a node may have this id at this address (BEP 42): such a node did not choose where in
/// the DHT it sits. Many honest nodes do not follow the rule.
pub fn id_fits(id: &Id, ip: IpAddr) -> bool {
    let id_start = u32::from_be_bytes([id[0], id[1], id[2], 0]);
    (id_start ^ id_start_at(ip, id[19])) >> 11 == 0
}

/// The first 21 bits of the ids a node at this address may have, given the last byte of the id.
pub fn id_start_at(ip: IpAddr, last: u8) -> u32 {
    let random = last << 5;
    let hash = match ip {
        IpAddr::V4(ip) => {
            let mut masked = (ip & Ipv4Addr::new(0x03, 0x0f, 0x3f, 0xff)).octets();
            masked[0] |= random;
            crc32c(&masked)
        }
        IpAddr::V6(ip) => {
            const MASK: Ipv6Addr = Ipv6Addr::new(0x0103, 0x070f, 0x1f3f, 0x7fff, 0, 0, 0, 0);
            let mut masked = (ip & MASK).octets();
            masked[0] |= random;
            crc32c(&masked[..8])
        }
    };
    hash & !0x7ff
}

fn crc32c(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| {
            (crc >> 1) ^ (0x82f6_3b78 & (crc & 1).wrapping_neg())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: Id = *b"abcdefghij0123456789";
    const HASH: Id = *b"mnopqrstuvwxyz123456";

    #[test]
    fn a_query_is_written_as_the_specification_has_it() {
        let mut out = Vec::new();
        get_peers(&mut out, *b"aabb", &ID, &HASH, false);
        assert_eq!(
            out,
            b"d1:ad2:id20:abcdefghij01234567899:info_hash20:mnopqrstuvwxyz123456e1:q9:get_peers2:roi1e1:t4:aabb1:y1:qe"
        );
        out.clear();
        get_peers(&mut out, *b"aabb", &ID, &HASH, true);
        let args = bencode::parse(&out).unwrap().dict().unwrap().get("a");
        let want = args.unwrap().dict().unwrap().get("want").unwrap();
        assert_eq!(
            want.list().unwrap().iter().collect::<Vec<_>>(),
            [Value::Bytes(b"n4"), Value::Bytes(b"n6")]
        );
        out.clear();
        announce_peer(&mut out, *b"aabb", &ID, &HASH, 6881, false, b"aoeusnth");
        assert_eq!(
            out,
            b"d1:ad2:id20:abcdefghij01234567899:info_hash20:mnopqrstuvwxyz1234564:porti6881e5:token8:aoeusnthe1:q13:announce_peer2:roi1e1:t4:aabb1:y1:qe"
        );
        out.clear();
        announce_peer(&mut out, *b"aabb", &ID, &HASH, 6881, true, b"aoeusnth");
        assert_eq!(
            out,
            b"d1:ad2:id20:abcdefghij012345678912:implied_porti1e9:info_hash20:mnopqrstuvwxyz1234564:porti6881e5:token8:aoeusnthe1:q13:announce_peer2:roi1e1:t4:aabb1:y1:qe"
        );
    }

    #[test]
    fn a_reply_gives_nodes_and_peers_of_both_families() {
        let mut packet =
            b"d2:ip6:\x04\x03\x02\x01\x1a\xe21:rd2:id20:abcdefghij01234567895:nodes27:".to_vec();
        // The odd byte at the end is not a node.
        packet.extend_from_slice(b"mnopqrstuvwxyz123456\x01\x02\x03\x04\x1a\xe1x6:nodes638:");
        packet.extend_from_slice(b"mnopqrstuvwxyz123456\x20\x01\x0d\xb8\0\0\0\0\0\0\0\0\0\0\0\x01");
        packet.extend_from_slice(b"\x1a\xe15:token2:xx6:valuesl6:\x05\x06\x07\x08\0\x505:shorti7e");
        packet.extend_from_slice(b"18:\x20\x01\x0d\xb8\0\0\0\0\0\0\0\0\0\0\0\x02\0\x51ee");
        packet.extend_from_slice(b"1:t4:aabb1:y1:re");
        let answer = Answer::parse(&packet).unwrap();
        assert_eq!(answer.transaction, *b"aabb");
        assert_eq!(answer.seen, Some("4.3.2.1:6882".parse().unwrap()));
        let reply = answer.reply.unwrap();
        assert_eq!((reply.id, reply.token), (ID, Some(&b"xx"[..])));
        assert_eq!(
            reply.nodes(false).collect::<Vec<_>>(),
            [(HASH, "1.2.3.4:6881".parse().unwrap())]
        );
        assert_eq!(
            reply.nodes(true).collect::<Vec<_>>(),
            [(HASH, "[2001:db8::1]:6881".parse().unwrap())]
        );
        assert_eq!(
            reply.peers().collect::<Vec<_>>(),
            [
                "5.6.7.8:80".parse().unwrap(),
                "[2001:db8::2]:81".parse().unwrap()
            ]
        );
    }

    #[test]
    fn what_is_not_an_answer_to_us_is_refused() {
        let refusal = b"d1:eli201e5:Errore1:t4:aabb1:y1:ee";
        assert_eq!(
            Answer::parse(refusal),
            Ok(Answer {
                transaction: *b"aabb",
                seen: None,
                reply: None
            })
        );
        for packet in [
            "",
            "le",
            "de",
            "d1:t4:aabbe",
            "d1:t2:aa1:y1:ee",
            "d1:ti5e1:y1:ee",
            "d1:t4:aabb1:y1:qe",
            "d1:t4:aabb1:y1:re",
            "d1:rle1:t4:aabb1:y1:re",
            "d1:rde1:t4:aabb1:y1:re",
            "d1:rd2:id19:abcdefghij012345678e1:t4:aabb1:y1:re",
            "d1:rd2:id20:abcdefghij0123456789",
        ] {
            assert!(Answer::parse(packet.as_bytes()).is_err(), "{packet:?}");
        }
        let token = "x".repeat(MAX_TOKEN + 1);
        let odd = format!(
            "d2:ip5:abcde1:rd2:id20:abcdefghij01234567895:nodesi1e6:nodes6le5:token65:{token}6:values3:abce1:t4:aabb1:y1:re"
        );
        let answer = Answer::parse(odd.as_bytes()).unwrap();
        let reply = answer.reply.unwrap();
        assert_eq!((answer.seen, reply.token), (None, None));
        assert_eq!(reply.nodes(false).count() + reply.nodes(true).count(), 0);
        assert_eq!(reply.peers().count(), 0);
    }

    #[test]
    fn ids_are_tied_to_addresses_as_the_specification_has_it() {
        for (ip, id) in [
            ("124.31.75.21", "5fbfbff10c5d6a4ec8a88e4c6ab4c28b95eee401"),
            ("21.75.31.124", "5a3ce9c14e7a08645677bbd1cfe7d8f956d53256"),
            ("65.23.51.170", "a5d43220bc8f112a3d426c84764f8c2a1150e616"),
            ("84.124.73.14", "1b0321dd1bb1fe518101ceef99462b947a01ff41"),
            ("43.213.53.83", "e56f6cbf5b7c4be0237986d5243b87aa6d51305a"),
        ] {
            let mut id: Id =
                std::array::from_fn(|at| u8::from_str_radix(&id[at * 2..at * 2 + 2], 16).unwrap());
            assert!(id_fits(&id, ip.parse().unwrap()), "{ip}");
            assert!(!id_fits(&id, "8.8.8.8".parse().unwrap()), "{ip}");
            id[1] ^= 1;
            assert!(!id_fits(&id, ip.parse().unwrap()), "{ip}");
        }
    }
}
