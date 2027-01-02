//! Others in the network who send anything: what is said is a message they can read, and never
//! without end.

#![no_main]

use std::net::SocketAddr;
use std::time::Duration;

use libfuzzer_sys::fuzz_target;
use tokio::time::Instant;
use tsr_wire::dns::{ANY, IN, Message, Name, PTR, Question, SRV, Section, TOP, Writer};

#[path = "../../src/mdns/responder.rs"]
mod responder;
use responder::{Outcome, Own, PORT, Responder, Service, records};

/// As much as goes through every network, and how many are answered alone in a second.
const LIMIT: usize = 1440;
const ALONE: u32 = 20;

fn ours(number: u8) -> Vec<Own> {
    let service = |kind, port| Service {
        kind,
        port,
        about: vec!["path=/".to_string(), "version=1".to_string()],
    };
    let services = [service("_torrserver", 8090), service("_http", 8090)];
    let addresses = [
        [192, 168, 1, 2].into(),
        [0xfe80, 0, 0, 0, 0, 0, 0, 2].into(),
    ];
    records(
        &format!("TSR {number}"),
        &format!("tsr-{number}"),
        &services,
        &addresses,
    )
}

/// A message of questions and records, most of them about our names.
fn message(number: u8, flags: u8, parts: &[u8]) -> Vec<u8> {
    let (ours, host) = (format!("tsr {number}"), format!("TSR-{number}"));
    let names: [&[&str]; 8] = [
        &["_services", "_dns-sd", "_udp", "local"],
        &["_http", "_tcp", "local"],
        &["_torrserver", "_tcp", "local"],
        &[&ours, "_http", "_tcp", "local"],
        &[&ours, "_torrserver", "_tcp", "local"],
        &[&host, "local"],
        &["tsr", "local"],
        &["local"],
    ];
    let mut out = Writer::new(7, u16::from(flags) << 8, 9000);
    for &[what, kind, ttl, data] in parts.as_chunks::<4>().0 {
        let name = Name::new(names[usize::from(what & 7)]).unwrap();
        let kind = if kind < 64 { kind.into() } else { ANY };
        let class = IN | (u16::from(what >> 7) * TOP);
        let section = match what >> 3 & 3 {
            0 => {
                out.question(&Question { name, kind, class });
                continue;
            }
            1 => Section::Answer,
            2 => Section::Authority,
            _ => Section::Additional,
        };
        let data = match kind {
            PTR => name.as_bytes().to_vec(),
            SRV => [&[0, 0, 0, 0, 31, data], name.as_bytes()].concat(),
            _ => vec![192, 168, 1, data],
        };
        let ttl = u32::from(ttl) << 6;
        out.record(section, &name, kind, class, ttl, &data);
    }
    out.finish()
}

fuzz_target!(|data: &[u8]| {
    let mut input = data;
    let mut now = Instant::now();
    let mut responder = Responder::new(now);
    let mut number = 1;
    let _ = responder.replace(ours(number), now);
    let mut said: Vec<Vec<u8>> = Vec::new();
    let (mut since, mut alone) = (now, 0);
    while let Some(&[what, more]) = input.split_off(..2) {
        let size = usize::from(more).min(input.len());
        let heard = match what & 7 {
            0 => {
                now += Duration::from_millis(1 << (more & 15));
                None
            }
            1 => input.split_off(..size).map(<[u8]>::to_vec),
            2 | 3 => input
                .split_off(..size)
                .map(|parts| message(number, what & 0x84, parts)),
            // What we have said, as if another one did, maybe the other way round.
            4 | 5 => said.get(usize::from(more & 15)).cloned().map(|mut said| {
                said[2] ^= what & 0x80;
                said
            }),
            6 => {
                let other = ours(more & 1);
                let farewell = responder.replace(other, now);
                assert!(farewell.is_none_or(|it| it.len() <= LIMIT));
                number = more & 1;
                None
            }
            _ => {
                responder.delay(Duration::from_secs(more.into()));
                None
            }
        };
        if let Some(heard) = &heard
            && let Ok(message) = Message::parse(heard)
        {
            let port = if what & 0x40 == 0 { PORT } else { 1234 };
            let from = SocketAddr::from(([192, 168, 1, what >> 4 & 3], port));
            let strange =
                responder.strange(&message, |name, kind, data| responder.has(name, kind, data));
            match responder.receive(&message, &strange, from, now) {
                Outcome::Nothing => {}
                Outcome::Reply(reply) => {
                    assert!(responder.is_announced() && !message.is_response);
                    check(&reply);
                    if now - since >= Duration::from_secs(1) {
                        (since, alone) = (now, 0);
                    }
                    alone += 1;
                    // The second it counts from may begin within that of ours.
                    assert!(alone <= 2 * ALONE);
                }
                Outcome::Taken => {
                    assert!(!responder.is_announced());
                    number ^= 1;
                    assert!(responder.replace(ours(number), now).is_none());
                }
            }
        }
        let mut count = 0;
        while let Some(packet) = responder.say(now) {
            check(&packet);
            said.insert(0, packet);
            count += 1;
            assert!(count <= 2, "it speaks without end");
        }
        said.truncate(16);
        assert!(responder.due().is_none_or(|due| due > now));
    }
});

fn check(packet: &[u8]) {
    assert!(packet.len() <= LIMIT);
    let message = Message::parse(packet).unwrap();
    assert!(message.records().all(|record| record.data().is_some()));
}
