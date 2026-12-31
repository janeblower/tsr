//! What is said on one link, and when (RFC 6762): first whether a name is free, then what is
//! there, and after that answers to those who ask.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tokio::time::Instant;
use tsr_engine::random;
use tsr_wire::dns::{
    A, AAAA, ANY, IN, Message, Name, PTR, Question, RESPONSE, SRV, Section, TOP, TXT, Writer,
};

/// Where questions come from that want an answer of their own kind when they come from elsewhere.
pub const PORT: u16 = 5353;

/// More would not go through every network in one piece.
const LIMIT: usize = 1440;
const PROBES: u8 = 3;
const BETWEEN_PROBES: Duration = Duration::from_millis(250);
/// The least time between two announcements, or two answers to all with the same record.
const APART: Duration = Duration::from_secs(1);
/// How many are answered alone within that time.
const ALONE: u32 = 20;
/// How long those who are not of the link keep what they were told, in seconds.
const BRIEF: u32 = 10;

/// A record of ours.
#[derive(Clone)]
pub struct Own {
    name: Name,
    kind: u16,
    data: Vec<u8>,
    /// When all of the link were last told.
    told: Option<Instant>,
}

impl Own {
    /// Nobody else may have such a record under this name.
    fn is_unique(&self) -> bool {
        self.kind != PTR
    }

    fn is_address(&self) -> bool {
        matches!(self.kind, A | AAAA)
    }

    /// In seconds. As the specification has it: what depends on an address is soon forgotten.
    fn ttl(&self) -> u32 {
        match self.kind {
            PTR | TXT => 4500,
            _ => 120,
        }
    }

    #[cfg(test)]
    pub fn is_kind(&self, kind: u16) -> bool {
        self.kind == kind
    }

    fn is(&self, name: &Name, kind: u16, data: &[u8]) -> bool {
        self.kind == kind && self.data.eq_ignore_ascii_case(data) && self.name == *name
    }
}

/// A service at a port, with what is told about it.
pub struct Service {
    pub kind: &'static str,
    pub port: u16,
    pub about: Vec<String>,
}

/// All that tells of the services at these addresses, by the names of the server and the machine.
pub fn records(name: &str, host: &str, services: &[Service], addresses: &[IpAddr]) -> Vec<Own> {
    let mut records = Vec::new();
    let mut add = |name: Option<Name>, kind, data: Vec<u8>| {
        let told = None;
        records.extend(name.map(|name| Own {
            name,
            kind,
            data,
            told,
        }));
    };
    let bytes = |name: Option<Name>| name.map_or(Vec::new(), |name| name.as_bytes().to_vec());
    let host = Name::new(&[host, "local"]);
    for service in services {
        let kind = Name::new(&[service.kind, "_tcp", "local"]);
        let instance = Name::new(&[name, service.kind, "_tcp", "local"]);
        let every = Name::new(&["_services", "_dns-sd", "_udp", "local"]);
        add(every, PTR, bytes(kind));
        add(kind, PTR, bytes(instance));
        // No priority and no weight.
        let mut place = vec![0; 4];
        place.extend(service.port.to_be_bytes());
        place.extend(bytes(host));
        add(instance, SRV, place);
        let about = service.about.iter();
        let about = about.flat_map(|text| [&[text.len() as u8], text.as_bytes()].concat());
        add(instance, TXT, about.collect());
    }
    for address in addresses {
        match address {
            IpAddr::V4(ip) => add(host, A, ip.octets().to_vec()),
            IpAddr::V6(ip) => add(host, AAAA, ip.octets().to_vec()),
        }
    }
    records
}

/// A record under a name of ours that is not ours.
pub struct Strange {
    section: Section,
    name: Name,
    /// Whether it is on its way out.
    is_gone: bool,
}

/// What comes of a message.
pub enum Outcome {
    Nothing,
    /// The one who sent it is to have this.
    Reply(Vec<u8>),
    /// Another one has our name.
    Taken,
}

enum Stage {
    /// So many times it was asked whether the names are free.
    Probe(u8),
    /// So many times it was told what is there.
    Announce(u8),
    Ready,
}

/// An answer to all that waits for more of the kind.
struct Answer {
    due: Instant,
    /// A bit for each record.
    records: u64,
    /// The only one who has asked, if so: more of what it knows may follow.
    asker: Option<SocketAddr>,
}

pub struct Responder {
    records: Vec<Own>,
    stage: Stage,
    /// When the stage goes on.
    next: Option<Instant>,
    answer: Option<Answer>,
    /// Since when answers to one alone are counted, and how many there were.
    alone: (Instant, u32),
}

impl Responder {
    pub fn new(now: Instant) -> Responder {
        Responder {
            records: Vec::new(),
            stage: Stage::Probe(0),
            next: None,
            answer: None,
            alone: (now, 0),
        }
    }

    /// Whether the names were free, so that others know of the server.
    pub fn is_announced(&self) -> bool {
        !matches!(self.stage, Stage::Probe(_))
    }

    /// Takes other records. Gives the farewell to those that are no more, if any were announced.
    pub fn replace(&mut self, records: Vec<Own>, now: Instant) -> Option<Vec<u8>> {
        let has = |all: &[Own], own: &Own| {
            let mut all = all.iter();
            all.any(|other| other.is(&own.name, own.kind, &own.data))
        };
        if records.len() == self.records.len() && records.iter().all(|own| has(&self.records, own))
        {
            return None;
        }
        let gone = self.records.iter().filter(|old| {
            // The new one of a kind takes the place of the old.
            let mut new = records.iter();
            let is_replaced =
                old.is_unique() && new.any(|new| new.kind == old.kind && new.name == old.name);
            !is_replaced && !has(&records, old)
        });
        let farewell = farewell(gone).filter(|_| self.is_announced());
        let is_new =
            |own: &Own| own.is_unique() && !self.records.iter().any(|old| old.name == own.name);
        let is_known = self.is_announced() && !records.iter().any(is_new);
        self.records = records;
        self.answer = None;
        match is_known {
            true => (self.stage, self.next) = (Stage::Announce(0), Some(now)),
            false => self.probe(now),
        }
        farewell
    }

    /// The end of all that others know. Not of the addresses: another server on this machine may
    /// have told of the same.
    pub fn farewell(&self) -> Option<Vec<u8>> {
        let records = self.records.iter().filter(|own| !own.is_address());
        farewell(records).filter(|_| self.is_announced())
    }

    /// Asks again whether the names are free, a while from now: all may have come up at once.
    fn probe(&mut self, now: Instant) {
        self.stage = Stage::Probe(0);
        self.next = Some(now + within(0, 250));
        self.answer = None;
    }

    pub fn delay(&mut self, wait: Duration) {
        self.next = self.next.map(|next| next + wait);
    }

    /// When there is something to say.
    pub fn due(&self) -> Option<Instant> {
        let answer = self.answer.as_ref().map(|answer| answer.due);
        answer.into_iter().chain(self.next).min()
    }

    /// What there is to say to all by now.
    pub fn say(&mut self, now: Instant) -> Option<Vec<u8>> {
        if let Some(answer) = self.answer.take_if(|answer| answer.due <= now) {
            return Some(self.tell(answer.records, now));
        }
        self.next.take_if(|next| *next <= now)?;
        match self.stage {
            Stage::Probe(asked @ 0..PROBES) => {
                self.stage = Stage::Probe(asked + 1);
                self.next = Some(now + BETWEEN_PROBES);
                Some(self.question())
            }
            Stage::Probe(_) => {
                self.stage = Stage::Announce(1);
                self.next = Some(now + APART);
                Some(self.tell(self.all(), now))
            }
            Stage::Announce(0) => {
                self.stage = Stage::Announce(1);
                self.next = Some(now + APART);
                Some(self.tell(self.all(), now))
            }
            Stage::Announce(_) => {
                self.stage = Stage::Ready;
                Some(self.tell(self.all(), now))
            }
            Stage::Ready => None,
        }
    }

    fn all(&self) -> u64 {
        (1 << self.records.len()) - 1
    }

    /// The records of these bits.
    fn of(&self, bits: u64) -> impl Iterator<Item = &Own> {
        let records = self.records.iter().enumerate();
        records.filter_map(move |(at, own)| (bits >> at & 1 == 1).then_some(own))
    }

    /// The bits of the records that are such.
    fn which(&self, is: impl Fn(&Own) -> bool) -> u64 {
        let records = self.records.iter().enumerate();
        records.fold(0, |bits, (at, own)| bits | u64::from(is(own)) << at)
    }

    /// Whether the names are free, and what for.
    fn question(&self) -> Vec<u8> {
        let mut out = Writer::new(0, 0, LIMIT);
        let mut asked = Vec::new();
        for own in self.records.iter().filter(|own| own.is_unique()) {
            if !asked.contains(&own.name) {
                asked.push(own.name);
                let (name, kind, class) = (own.name, ANY, IN | TOP);
                out.question(&Question { name, kind, class });
            }
        }
        for own in self.records.iter().filter(|own| own.is_unique()) {
            out.record(
                Section::Authority,
                &own.name,
                own.kind,
                IN,
                own.ttl(),
                &own.data,
            );
        }
        out.finish()
    }

    /// An answer to all with these records and those that go with them.
    fn tell(&mut self, records: u64, now: Instant) -> Vec<u8> {
        let further = self.further(records);
        let mut out = Writer::new(0, RESPONSE, LIMIT);
        self.write(&mut out, records, further, u32::MAX);
        for (at, own) in self.records.iter_mut().enumerate() {
            if (records | further) >> at & 1 == 1 {
                own.told = Some(now);
            }
        }
        out.finish()
    }

    /// What those will ask next who are given these.
    fn further(&self, records: u64) -> u64 {
        let names: Vec<_> = self.of(records).filter(|own| own.kind == PTR).collect();
        let is_named = |own: &Own| names.iter().any(|name| name.data == own.name.as_bytes());
        let services = self.which(|own| matches!(own.kind, SRV | TXT) && is_named(own));
        let leads = self.of(records | services).any(|own| own.kind == SRV);
        let addresses = self.which(|own| leads && own.is_address());
        (services | addresses) & !records
    }

    /// `most` is how long it may be kept, in seconds. The brief are for those who know nothing of
    /// records that take the place of others.
    fn write(&self, out: &mut Writer, records: u64, further: u64, most: u32) {
        for (section, bits) in [(Section::Answer, records), (Section::Additional, further)] {
            for own in self.of(bits) {
                let class = if own.is_unique() && most > BRIEF {
                    IN | TOP
                } else {
                    IN
                };
                out.record(
                    section,
                    &own.name,
                    own.kind,
                    class,
                    own.ttl().min(most),
                    &own.data,
                );
            }
        }
    }

    pub fn has(&self, name: &Name, kind: u16, data: &[u8]) -> bool {
        self.records.iter().any(|own| own.is(name, kind, data))
    }

    /// The records of others under names of ours. `is_ours` knows those of our other links.
    pub fn strange(
        &self,
        message: &Message<'_>,
        is_ours: impl Fn(&Name, u16, &[u8]) -> bool,
    ) -> Vec<Strange> {
        let records = message.records().filter_map(|record| {
            let mut own = self.records.iter();
            let is_unique = own
                .any(|own| own.is_unique() && own.kind == record.kind && own.name == record.name);
            let is_wanted = is_unique && record.class & !TOP == IN;
            let data = is_wanted.then(|| record.data()).flatten()?;
            (!is_ours(&record.name, record.kind, &data)).then_some(Strange {
                section: record.section,
                name: record.name,
                is_gone: record.ttl == 0,
            })
        });
        records.collect()
    }

    pub fn receive(
        &mut self,
        message: &Message<'_>,
        strange: &[Strange],
        from: SocketAddr,
        now: Instant,
    ) -> Outcome {
        if message.is_response {
            if strange.iter().all(|record| record.is_gone) {
                return Outcome::Nothing;
            }
            if !self.is_announced() {
                return Outcome::Taken;
            }
            // Whoever is asked once more and still has the name keeps it.
            self.probe(now);
            return Outcome::Nothing;
        }
        if !self.is_announced() {
            // Whoever loses asks again once the other one has the name.
            if self.loses(message, strange) {
                self.stage = Stage::Probe(0);
                self.next = Some(now + APART);
            }
            return Outcome::Nothing;
        }
        self.answer(message, from, now)
    }

    /// Whether another one asks at this time for a name we ask for, and has the greater records.
    fn loses(&self, message: &Message<'_>, strange: &[Strange]) -> bool {
        let mut rivals = strange.iter().filter(|it| it.section == Section::Authority);
        rivals.any(|rival| {
            let theirs = message.records();
            let theirs = theirs
                .filter(|record| record.section == Section::Authority && record.name == rival.name);
            let theirs = theirs.filter_map(|record| Some((record.kind, record.data()?)));
            let ours = self.records.iter().filter(|own| own.name == rival.name);
            let ours = ours.map(|own| (own.kind, own.data.clone()));
            let [mut theirs, mut ours] = [theirs.collect::<Vec<_>>(), ours.collect()];
            theirs.sort();
            ours.sort();
            theirs > ours
        })
    }

    fn answer(&mut self, message: &Message<'_>, from: SocketAddr, now: Instant) -> Outcome {
        let is_simple = from.port() != PORT;
        let (mut all, mut alone) = (0, 0);
        let mut asks = false;
        for question in message.questions() {
            asks = true;
            if !matches!(question.class & !TOP, IN | ANY) {
                continue;
            }
            let wanted = self.which(|own| {
                (question.kind == ANY || question.kind == own.kind) && own.name == question.name
            });
            match is_simple || question.class & TOP != 0 {
                true => alone |= wanted,
                false => all |= wanted,
            }
        }
        let (mut known, mut is_probe) = (0, false);
        for record in message.records() {
            is_probe |= record.section == Section::Authority;
            if record.section == Section::Answer
                && self.records.iter().any(|own| own.name == record.name)
                && let Some(data) = record.data()
            {
                known |= self.which(|own| {
                    own.is(&record.name, record.kind, &data) && record.ttl >= own.ttl() / 2
                });
            }
        }
        if !asks
            && let Some(answer) = &mut self.answer
            && answer.asker == Some(from)
        {
            answer.records &= !known;
            self.answer.take_if(|answer| answer.records == 0);
            return Outcome::Nothing;
        }
        (all, alone) = (all & !known, alone & !known);
        if !is_simple {
            // The others have not heard of these for long, so they are told too.
            let stale = self.which(|own| {
                let quarter = Duration::from_secs(u64::from(own.ttl() / 4));
                own.told.is_none_or(|told| now - told > quarter)
            });
            all |= alone & stale;
            alone &= !stale;
        }
        if all != 0 {
            self.schedule(all, is_probe, message.is_truncated, from, now);
        }
        if alone == 0 || !self.may_answer_alone(now) {
            return Outcome::Nothing;
        }
        let (id, most) = if is_simple {
            (message.id, BRIEF)
        } else {
            (0, u32::MAX)
        };
        let mut out = Writer::new(id, RESPONSE, LIMIT);
        if is_simple {
            message
                .questions()
                .for_each(|question| out.question(&question));
        }
        self.write(&mut out, alone, self.further(alone), most);
        Outcome::Reply(out.finish())
    }

    fn may_answer_alone(&mut self, now: Instant) -> bool {
        if now - self.alone.0 >= APART {
            self.alone = (now, 0);
        }
        self.alone.1 += 1;
        self.alone.1 <= ALONE
    }

    fn schedule(
        &mut self,
        records: u64,
        is_probe: bool,
        is_truncated: bool,
        from: SocketAddr,
        now: Instant,
    ) {
        let wait = match self.of(records).all(Own::is_unique) {
            _ if is_truncated => within(400, 500),
            true => Duration::ZERO,
            // Others may answer as well.
            false => within(20, 120),
        };
        let apart = if is_probe { BETWEEN_PROBES } else { APART };
        let told = self.of(records).filter_map(|own| own.told).max();
        let soonest = told.map_or(now, |told| told + apart);
        let due = soonest.max(now + wait);
        self.answer = Some(match self.answer.take() {
            None => Answer {
                due,
                records,
                asker: Some(from),
            },
            Some(answer) => Answer {
                due: match is_probe {
                    true => answer.due.min(due),
                    false => answer.due.max(soonest),
                },
                records: answer.records | records,
                asker: answer.asker.filter(|asker| *asker == from),
            },
        });
    }
}

/// `None` if there is nothing to take leave of.
fn farewell<'a>(records: impl Iterator<Item = &'a Own>) -> Option<Vec<u8>> {
    let mut records = records.peekable();
    records.peek()?;
    let mut out = Writer::new(0, RESPONSE, LIMIT);
    for own in records {
        out.record(Section::Answer, &own.name, own.kind, IN, 0, &own.data);
    }
    Some(out.finish())
}

/// Some time between these, in milliseconds, so that not all speak at once.
fn within(least: u64, most: u64) -> Duration {
    Duration::from_millis(least + random() % (most - least))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn of(name: &str, port: u16, ip: [u8; 4]) -> Vec<Own> {
        let service = Service {
            kind: "_torrserver",
            port,
            about: vec!["path=/".to_string()],
        };
        records(name, "tsr-nas", &[service], &[ip.into()])
    }

    fn neighbour(port: u16) -> SocketAddr {
        SocketAddr::from(([10, 0, 0, 9], port))
    }

    /// One that has said all it says by itself, and the time it is by then.
    fn announced() -> (Responder, Instant) {
        let mut now = Instant::now();
        let mut responder = Responder::new(now);
        assert!(
            responder
                .replace(of("Tv", 80, [10, 0, 0, 1]), now)
                .is_none()
        );
        let mut said = Vec::new();
        while let Some(due) = responder.due() {
            assert!(responder.say(due - Duration::from_millis(1)).is_none());
            now = due;
            said.push(responder.say(due).unwrap());
        }
        let said = said.iter().map(|packet| Message::parse(packet).unwrap());
        let said = said.map(|it| (it.is_response, it.questions().count(), it.records().count()));
        // Two names and what is proposed for them; then all there is, twice.
        let (probe, all) = ((false, 2, 3), (true, 0, 5));
        assert_eq!(said.collect::<Vec<_>>(), [probe, probe, probe, all, all]);
        (responder, now + 5 * SECOND)
    }

    fn question(labels: &[&str], kind: u16, class: u16) -> Writer {
        let mut out = Writer::new(7, 0, LIMIT);
        let name = Name::new(labels).unwrap();
        out.question(&Question { name, kind, class });
        out
    }

    const KIND: [&str; 3] = ["_torrserver", "_tcp", "local"];

    fn hear(responder: &mut Responder, packet: &[u8], port: u16, now: Instant) -> Outcome {
        let message = Message::parse(packet).unwrap();
        let strange =
            responder.strange(&message, |name, kind, data| responder.has(name, kind, data));
        responder.receive(&message, &strange, neighbour(port), now)
    }

    fn kinds(packet: &[u8]) -> Vec<(Section, u16)> {
        let message = Message::parse(packet).unwrap();
        message.records().map(|it| (it.section, it.kind)).collect()
    }

    const ALL: [(Section, u16); 4] = [
        (Section::Answer, PTR),
        (Section::Additional, SRV),
        (Section::Additional, TXT),
        (Section::Additional, A),
    ];

    #[test]
    fn all_are_answered_once_a_second() {
        let (mut responder, now) = announced();
        let asked = question(&KIND, PTR, IN).finish();
        for _ in 0..100 {
            assert!(matches!(
                hear(&mut responder, &asked, PORT, now),
                Outcome::Nothing
            ));
        }
        let due = responder.due().unwrap();
        assert!(
            (20..=120).contains(&(due - now).as_millis()),
            "{:?}",
            due - now
        );
        assert_eq!(kinds(&responder.say(due).unwrap()), ALL);
        assert!(responder.due().is_none());
        hear(&mut responder, &asked, PORT, due + SECOND / 2);
        assert_eq!(responder.due(), Some(due + SECOND));

        // A name of ours is defended sooner.
        responder.answer = None;
        let mut probe = question(&["tv", "_torrserver", "_TCP", "local"], ANY, IN);
        let name = Name::new(&["tv", "_torrserver", "_tcp", "local"]).unwrap();
        probe.record(Section::Authority, &name, TXT, IN, 9, b"\x01x");
        hear(&mut responder, &probe.finish(), PORT, due);
        assert_eq!(responder.due(), Some(due + BETWEEN_PROBES));
    }

    #[test]
    fn what_is_known_is_not_told() {
        let (mut responder, now) = announced();
        let known = |ttl, asks: bool| {
            let mut out = match asks {
                true => question(&KIND, PTR, IN),
                false => Writer::new(0, 0, LIMIT),
            };
            let kind = Name::new(&KIND).unwrap();
            let instance = Name::new(&["Tv", KIND[0], KIND[1], KIND[2]]).unwrap();
            out.record(Section::Answer, &kind, PTR, IN, ttl, instance.as_bytes());
            out.finish()
        };
        hear(&mut responder, &known(4000, true), PORT, now);
        assert!(responder.due().is_none());
        hear(&mut responder, &known(2000, true), PORT, now);
        assert!(responder.due().is_some());
        responder.answer = None;

        // What is known may be too much for one message.
        let mut asked = question(&KIND, PTR, IN).finish();
        asked[2] |= 2;
        hear(&mut responder, &asked, PORT, now);
        assert!(responder.due().unwrap() - now >= Duration::from_millis(400));
        hear(&mut responder, &known(4000, false), PORT, now);
        assert!(responder.due().is_none());
    }

    #[test]
    fn some_are_answered_alone() {
        let (mut responder, now) = announced();
        let asked = question(&KIND, PTR, IN | TOP).finish();
        let Outcome::Reply(reply) = hear(&mut responder, &asked, PORT, now) else {
            panic!("no reply");
        };
        assert_eq!(kinds(&reply), ALL);
        assert!(responder.due().is_none());
        // After a while the others are to hear it too.
        let later = now + 2000 * SECOND;
        assert!(matches!(
            hear(&mut responder, &asked, PORT, later),
            Outcome::Nothing
        ));
        assert!(responder.due().is_some());

        let asked = question(&KIND, PTR, IN).finish();
        let mut replies = 0;
        for _ in 0..100 {
            if let Outcome::Reply(reply) = hear(&mut responder, &asked, 40000, later) {
                let message = Message::parse(&reply).unwrap();
                assert!(message.id == 7 && message.questions().count() == 1);
                let mut records = message.records();
                assert!(records.all(|it| it.ttl <= BRIEF && it.class == IN));
                replies += 1;
            }
        }
        assert_eq!(replies, ALONE);
    }

    #[test]
    fn a_name_has_one_owner() {
        let now = Instant::now();
        let start = |port| {
            let mut responder = Responder::new(now);
            responder.replace(of("Tv", port, [10, 0, 0, 1]), now);
            responder
        };
        // Both ask at once: the one with the lower port waits.
        let (mut low, mut high) = (start(80), start(81));
        let probes = [&mut low, &mut high].map(|it| it.say(now + SECOND).unwrap());
        hear(&mut low, &probes[1], PORT, now + SECOND);
        hear(&mut high, &probes[0], PORT, now + SECOND);
        assert_eq!(low.due(), Some(now + SECOND * 2));
        assert_eq!(high.due(), Some(now + SECOND + BETWEEN_PROBES));
        // Its own question comes back to it.
        hear(&mut high, &probes[1], PORT, now + SECOND);
        assert_eq!(high.due(), Some(now + SECOND + BETWEEN_PROBES));

        let answer = high.tell(high.all(), now);
        assert!(matches!(hear(&mut low, &answer, PORT, now), Outcome::Taken));
        assert!(matches!(
            hear(&mut high, &answer, PORT, now),
            Outcome::Nothing
        ));
        // One that has the name already asks once more.
        let (mut responder, now) = announced();
        let gone = high.farewell();
        assert!(gone.is_none(), "nobody knows of it");
        hear(
            &mut responder,
            &farewell(high.records.iter()).unwrap(),
            PORT,
            now,
        );
        assert!(responder.is_announced());
        assert!(matches!(
            hear(&mut responder, &answer, PORT, now),
            Outcome::Nothing
        ));
        assert!(!responder.is_announced());
    }

    #[test]
    fn what_is_no_more_is_taken_back() {
        let (mut responder, now) = announced();
        let same = of("Tv", 80, [10, 0, 0, 1]);
        assert!(responder.replace(same, now).is_none() && responder.due().is_none());
        // The new port and address take the place of the old, and the name need not be asked for.
        assert!(
            responder
                .replace(of("Tv", 81, [10, 0, 0, 2]), now)
                .is_none()
        );
        assert!(responder.is_announced() && responder.due() == Some(now));
        let gone = responder
            .replace(of("Other", 81, [10, 0, 0, 2]), now)
            .unwrap();
        let message = Message::parse(&gone).unwrap();
        assert!(message.records().all(|record| record.ttl == 0));
        assert_eq!(kinds(&gone).len(), 3);
        assert!(!responder.is_announced() && responder.farewell().is_none());
        let (responder, _) = announced();
        assert!(
            kinds(&responder.farewell().unwrap())
                .iter()
                .all(|(_, kind)| *kind != A)
        );
    }
}
