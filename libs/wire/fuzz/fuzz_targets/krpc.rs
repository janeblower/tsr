//! An answer never names more than its bytes hold, and a query is bencode whatever is asked for.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tsr_wire::bencode::{Value, parse};
use tsr_wire::krpc::{Answer, announce_peer, get_peers, id_fits};

fuzz_target!(|data: &[u8]| {
    if let Ok(Answer {
        reply: Some(reply), ..
    }) = Answer::parse(data)
    {
        let mut size = 0;
        for (id, address) in reply.nodes(false) {
            assert!(address.is_ipv4());
            id_fits(&id, address.ip());
            size += 26;
        }
        for (id, address) in reply.nodes(true) {
            assert!(address.is_ipv6());
            id_fits(&id, address.ip());
            size += 38;
        }
        size += reply.peers().count() * 8;
        assert!(size <= data.len());
        assert!(reply.token.is_none_or(|token| token.len() <= 64));
    }
    if let Some((transaction, rest)) = data.split_first_chunk()
        && let Some((id, rest)) = rest.split_first_chunk()
        && let Some((hash, rest)) = rest.split_first_chunk()
    {
        let mut out = Vec::new();
        get_peers(&mut out, *transaction, id, hash, rest.is_empty());
        let query = parse(&out).unwrap().dict().unwrap();
        assert_eq!(query.get("t"), Some(Value::Bytes(transaction)));
        let args = query.get("a").unwrap().dict().unwrap();
        assert_eq!(args.get("info_hash"), Some(Value::Bytes(hash)));
        out.clear();
        announce_peer(&mut out, *transaction, id, hash, 1, rest.len() % 2 == 0, rest);
        let args = parse(&out).unwrap().dict().unwrap().get("a").unwrap();
        assert_eq!(args.dict().unwrap().get("token"), Some(Value::Bytes(rest)));
    }
});
