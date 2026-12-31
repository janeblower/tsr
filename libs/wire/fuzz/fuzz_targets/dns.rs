//! Whatever is read of a message is written again and read as the same.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tsr_wire::dns::{IN, MAX_PACKET, Message, PTR, RESPONSE, SRV, TXT, Writer};

fuzz_target!(|data: &[u8]| {
    let Ok(message) = Message::parse(data) else {
        return;
    };
    // Compressed names may be 40 times as long in full, and pointers reach only 16 KiB.
    let mut out = Writer::new(message.id, RESPONSE, MAX_PACKET);
    message
        .questions()
        .for_each(|question| out.question(&question));
    let mut records = Vec::new();
    for record in message.records() {
        assert!(record.name.as_bytes().len() <= 255);
        if let Some(data) = record.data() {
            let kind = if matches!(record.kind, PTR | SRV) {
                record.kind
            } else {
                TXT
            };
            out.record(record.section, &record.name, kind, IN, record.ttl, &data);
            records.push((record, kind, data));
        }
    }
    let packet = out.finish();
    assert!(packet.len() <= MAX_PACKET);
    let again = Message::parse(&packet).unwrap();
    assert!(again.is_response && again.id == message.id);
    let mut records = records.iter();
    for record in again.records() {
        let data = record.data().unwrap();
        // Some may have been left out for want of room.
        let is_same = records.any(|(old, kind, bytes)| {
            old.name == record.name
                && old.section == record.section
                && (*kind, old.ttl) == (record.kind, record.ttl)
                && *bytes == data
        });
        assert!(is_same);
    }
});
