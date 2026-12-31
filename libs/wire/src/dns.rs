//! The messages of DNS (RFC 1035) as a responder of mDNS (RFC 6762) needs them: questions and
//! records are read, and answers, probes and announcements written.

/// The largest message mDNS allows.
pub const MAX_PACKET: usize = 9000;

pub const A: u16 = 1;
pub const PTR: u16 = 12;
pub const TXT: u16 = 16;
pub const AAAA: u16 = 28;
pub const SRV: u16 = 33;
/// Asks for records of every kind.
pub const ANY: u16 = 255;

/// The class of the Internet, the only one there is.
pub const IN: u16 = 1;
/// The bit next to the class: the asker takes an answer sent to it alone, and a record takes the
/// place of all others of its name and kind.
pub const TOP: u16 = 1 << 15;

/// This is an answer, and by the one the name belongs to.
pub const RESPONSE: u16 = 0x8400;
const IS_RESPONSE: u16 = 1 << 15;
const OPCODE: u16 = 0x7800;
const TRUNCATED: u16 = 1 << 9;

const HEADER: usize = 12;
const MAX_LABEL: usize = 63;
const MAX_NAME: usize = 255;
/// How often a name may go on elsewhere. Those that write names need it once.
const MAX_JUMPS: usize = 16;

/// A name as it is written, without compression: labels, each after its length, and a zero.
#[derive(Clone, Copy)]
pub struct Name {
    bytes: [u8; MAX_NAME],
    length: u8,
}

impl Name {
    /// `None` if a label or all of them are too long.
    pub fn new(labels: &[&str]) -> Option<Name> {
        let mut name = Name::EMPTY;
        for label in labels {
            name.push(label.as_bytes())?;
        }
        name.end()
    }

    const EMPTY: Name = Name {
        bytes: [0; MAX_NAME],
        length: 0,
    };

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.length)]
    }

    fn push(&mut self, label: &[u8]) -> Option<()> {
        let start = usize::from(self.length);
        let end = start + 1 + label.len();
        // The zero has to fit too.
        if label.is_empty() || label.len() > MAX_LABEL || end >= MAX_NAME {
            return None;
        }
        self.bytes[start] = label.len() as u8;
        self.bytes[start + 1..end].copy_from_slice(label);
        self.length = end as u8;
        Some(())
    }

    fn end(mut self) -> Option<Name> {
        self.bytes[usize::from(self.length)] = 0;
        self.length += 1;
        Some(self)
    }
}

/// The case of letters does not count. No length is the code of a letter.
impl PartialEq for Name {
    fn eq(&self, other: &Name) -> bool {
        self.as_bytes().eq_ignore_ascii_case(other.as_bytes())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// In a question: what the asker knows already.
    Answer,
    /// In a question: what the asker is about to call its own.
    Authority,
    Additional,
}

#[derive(Clone, Copy)]
pub struct Question {
    pub name: Name,
    pub kind: u16,
    /// With [`TOP`].
    pub class: u16,
}

#[derive(Clone, Copy)]
pub struct Record<'a> {
    pub section: Section,
    pub name: Name,
    pub kind: u16,
    /// With [`TOP`].
    pub class: u16,
    pub ttl: u32,
    packet: &'a [u8],
    data: (usize, usize),
}

impl Record<'_> {
    /// The data with names in it written in full, as they are compared. `None` if it is malformed.
    pub fn data(&self) -> Option<Vec<u8>> {
        let (start, end) = self.data;
        let before = match self.kind {
            PTR => 0,
            SRV => 6,
            _ => return Some(self.packet[start..end].to_vec()),
        };
        // A name does not go on after the data, so what follows is out of sight.
        let mut reader = Reader {
            packet: &self.packet[..end],
            at: start,
        };
        let mut data = reader.take(before)?.to_vec();
        data.extend_from_slice(reader.name()?.as_bytes());
        (reader.at == end).then_some(data)
    }
}

/// A message all of whose names and lengths are good.
#[derive(Clone, Copy)]
pub struct Message<'a> {
    packet: &'a [u8],
    pub id: u16,
    pub is_response: bool,
    /// More of what the asker knows is in the next message.
    pub is_truncated: bool,
    counts: [u16; 4],
    /// Where the records begin.
    records: usize,
}

impl<'a> Message<'a> {
    pub fn parse(packet: &'a [u8]) -> Result<Message<'a>, &'static str> {
        const MALFORMED: &str = "malformed DNS message";
        if packet.len() > MAX_PACKET {
            return Err("too long a DNS message");
        }
        let mut reader = Reader { packet, at: 0 };
        let mut header = [0; HEADER / 2];
        for word in &mut header {
            *word = reader.word().ok_or(MALFORMED)?;
        }
        let [id, flags, counts @ ..] = header;
        if flags & OPCODE != 0 {
            return Err("not a question or an answer of DNS");
        }
        for _ in 0..counts[0] {
            reader.question().ok_or(MALFORMED)?;
        }
        let message = Message {
            packet,
            id,
            is_response: flags & IS_RESPONSE != 0,
            is_truncated: flags & TRUNCATED != 0,
            counts,
            records: reader.at,
        };
        let all = counts[1..].iter().map(|&count| usize::from(count)).sum();
        match message.records().count() == all {
            true => Ok(message),
            false => Err(MALFORMED),
        }
    }

    pub fn questions(&self) -> impl Iterator<Item = Question> + use<'a> {
        let mut reader = Reader {
            packet: self.packet,
            at: HEADER,
        };
        (0..self.counts[0]).map_while(move |_| reader.question())
    }

    pub fn records(&self) -> impl Iterator<Item = Record<'a>> + use<'a> {
        let mut reader = Reader {
            packet: self.packet,
            at: self.records,
        };
        let [_, answers, authorities, additional] = self.counts;
        let sections = [
            (Section::Answer, answers),
            (Section::Authority, authorities),
            (Section::Additional, additional),
        ];
        let sections = sections.into_iter();
        let sections = sections.flat_map(|(section, count)| (0..count).map(move |_| section));
        sections.map_while(move |section| reader.record(section))
    }
}

struct Reader<'a> {
    packet: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let bytes = self.packet.get(self.at..)?.get(..length)?;
        self.at += length;
        Some(bytes)
    }

    fn word(&mut self) -> Option<u16> {
        let bytes = self.take(2)?.try_into().ok()?;
        Some(u16::from_be_bytes(bytes))
    }

    fn question(&mut self) -> Option<Question> {
        Some(Question {
            name: self.name()?,
            kind: self.word()?,
            class: self.word()?,
        })
    }

    fn record(&mut self, section: Section) -> Option<Record<'a>> {
        let Question { name, kind, class } = self.question()?;
        let ttl = u32::from_be_bytes(self.take(4)?.try_into().ok()?);
        let length = self.word()?;
        let start = self.at;
        self.take(length.into())?;
        Some(Record {
            section,
            name,
            kind,
            class,
            ttl,
            packet: self.packet,
            data: (start, self.at),
        })
    }

    fn name(&mut self) -> Option<Name> {
        let mut name = Name::EMPTY;
        let (mut at, mut jumps, mut end) = (self.at, 0, None);
        loop {
            let length = *self.packet.get(at)?;
            match length >> 6 {
                0 if length == 0 => break,
                0 => {
                    let next = at + 1 + usize::from(length);
                    name.push(self.packet.get(at + 1..next)?)?;
                    at = next;
                }
                3 => {
                    let target =
                        usize::from(length & 0x3f) << 8 | usize::from(*self.packet.get(at + 1)?);
                    end.get_or_insert(at + 2);
                    jumps += 1;
                    // Only back, so that no name goes round.
                    if target >= at || jumps > MAX_JUMPS {
                        return None;
                    }
                    at = target;
                }
                _ => return None,
            }
        }
        self.at = end.unwrap_or(at + 1);
        name.end()
    }
}

/// Writes a message.
pub struct Writer {
    out: Vec<u8>,
    limit: usize,
    /// The ends of names already there and where, to point to.
    known: Vec<(Vec<u8>, u16)>,
}

impl Writer {
    /// What does not fit into `limit` bytes is left out.
    pub fn new(id: u16, flags: u16, limit: usize) -> Writer {
        let mut out = Vec::with_capacity(limit.min(1500));
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&flags.to_be_bytes());
        out.resize(HEADER, 0);
        Writer {
            out,
            limit,
            known: Vec::new(),
        }
    }

    /// Questions come before records.
    pub fn question(&mut self, question: &Question) {
        let start = self.out.len();
        self.put_name(question.name.as_bytes());
        self.out.extend_from_slice(&question.kind.to_be_bytes());
        self.out.extend_from_slice(&question.class.to_be_bytes());
        self.keep(start, 0);
    }

    /// Records come in the order of their sections. `data` has the names in it in full.
    pub fn record(
        &mut self,
        section: Section,
        name: &Name,
        kind: u16,
        class: u16,
        ttl: u32,
        data: &[u8],
    ) {
        let start = self.out.len();
        self.put_name(name.as_bytes());
        self.out.extend_from_slice(&kind.to_be_bytes());
        self.out.extend_from_slice(&class.to_be_bytes());
        self.out.extend_from_slice(&ttl.to_be_bytes());
        let length = self.out.len();
        self.out.extend_from_slice(&[0; 2]);
        match kind {
            PTR => self.put_name(data),
            // Old resolvers do not look for names elsewhere in a record like SRV.
            _ => self.out.extend_from_slice(data),
        }
        let size = (self.out.len() - length - 2) as u16;
        self.out[length..length + 2].copy_from_slice(&size.to_be_bytes());
        self.keep(start, 1 + section as usize);
    }

    pub fn finish(self) -> Vec<u8> {
        self.out
    }

    /// Counts what was written from `start` on, or takes it back if it is too much.
    fn keep(&mut self, start: usize, count: usize) {
        if self.out.len() > self.limit {
            self.out.truncate(start);
            self.known.retain(|(_, at)| usize::from(*at) < start);
            return;
        }
        let at = 4 + 2 * count;
        let count = u16::from_be_bytes([self.out[at], self.out[at + 1]]) + 1;
        self.out[at..at + 2].copy_from_slice(&count.to_be_bytes());
    }

    fn put_name(&mut self, mut name: &[u8]) {
        while let [length, rest @ ..] = name
            && *length > 0
        {
            if let Some((_, at)) = self.known.iter().find(|(known, _)| known == name) {
                self.out.extend_from_slice(&(0xc000 | at).to_be_bytes());
                return;
            }
            // A pointer has 14 bits.
            if self.out.len() < 1 << 14 {
                self.known.push((name.to_vec(), self.out.len() as u16));
            }
            let (label, rest) = rest.split_at(usize::from(*length));
            self.out.push(*length);
            self.out.extend_from_slice(label);
            name = rest;
        }
        self.out.push(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> Name {
        Name::new(&text.split('.').collect::<Vec<_>>()).unwrap()
    }

    /// Two questions, the second of which ends like the first, and a record that points twice.
    const PACKET: &[u8] = b"\0\x07\x02\0\0\x02\0\x01\0\0\0\0\
        \x05_http\x04_tcp\x05local\0\0\x0c\0\x01\
        \x02Tv\xc0\x0c\0\xff\x80\x01\
        \xc0\x0c\0\x0c\0\x01\0\0\0\x78\0\x02\xc0\x22";

    #[test]
    fn a_question_is_read_as_the_specification_has_it() {
        let message = Message::parse(PACKET).unwrap();
        assert!(message.id == 7 && message.is_truncated && !message.is_response);
        let questions: Vec<_> = message.questions().collect();
        assert!(questions[0].name == name("_HTTP._tcp.local"));
        assert_eq!((questions[0].kind, questions[0].class), (PTR, IN));
        assert!(questions[1].name == name("Tv._http._tcp.local"));
        assert_eq!((questions[1].kind, questions[1].class), (ANY, IN | TOP));
        let records: Vec<_> = message.records().collect();
        let [record] = &records[..] else {
            panic!("{} records", records.len());
        };
        assert!(record.section == Section::Answer && record.name == questions[0].name);
        assert_eq!((record.kind, record.ttl), (PTR, 120));
        let instance = questions[1].name;
        assert_eq!(record.data().as_deref(), Some(instance.as_bytes()));
    }

    #[test]
    fn what_is_written_is_short_and_read_again() {
        let (kind, instance, host) = (
            name("_http._tcp.local"),
            name("Tv._http._tcp.local"),
            name("nas.local"),
        );
        let place = [&[0, 0, 0, 0, 0x1f, 0x9a], host.as_bytes()].concat();
        let write = |limit| {
            let mut out = Writer::new(7, RESPONSE, limit);
            out.question(&Question {
                name: kind,
                kind: PTR,
                class: IN,
            });
            out.record(Section::Answer, &kind, PTR, IN, 9, instance.as_bytes());
            out.record(Section::Additional, &instance, SRV, IN | TOP, 9, &place);
            out.record(Section::Additional, &host, A, IN | TOP, 9, &[10, 0, 0, 1]);
            out.finish()
        };
        let packet = write(1440);
        // The kind is written once, and the host in full in SRV and once more.
        assert_eq!(
            packet.len(),
            12 + 22 + (2 + 10 + 5) + (2 + 10 + 17) + (6 + 10 + 4)
        );
        let message = Message::parse(&packet).unwrap();
        assert!(message.is_response && message.questions().count() == 1);
        let read: Vec<_> = message
            .records()
            .map(|it| (it.section, it.kind, it.data().unwrap()))
            .collect();
        assert_eq!(
            read,
            [
                (Section::Answer, PTR, instance.as_bytes().to_vec()),
                (Section::Additional, SRV, place.clone()),
                (Section::Additional, A, vec![10, 0, 0, 1]),
            ]
        );
        // The place does not fit and is left out, and nothing points to it.
        let short = write(packet.len() - 21);
        let records = Message::parse(&short).unwrap().records();
        let left: Vec<_> = records.map(|it| (it.kind, it.name == host)).collect();
        assert_eq!(left, [(PTR, false), (A, true)]);
        assert_eq!(write(12).len(), 12);
    }

    #[test]
    fn malformed_messages_are_refused() {
        for end in 0..PACKET.len() {
            assert!(Message::parse(&PACKET[..end]).is_err(), "{end}");
        }
        let question =
            |name: &[u8]| [b"\0\0\0\0\0\x01\0\0\0\0\0\0", name, b"\0\x0c\0\x01"].concat();
        assert!(Message::parse(&question(b"\x01a\0")).is_ok());
        let long = [&[63; 64 * 4][..], b"\0"].concat();
        for name in [
            &b"\xc0\x0c"[..],
            b"\xc0\x0d\xc0\x0c",
            b"\xc0\xff",
            b"\x01a\xc0\x0c",
            b"\x40a\0",
            b"\x80a\0",
            &long,
        ] {
            assert!(Message::parse(&question(name)).is_err(), "{name:?}");
        }
        // Each points to the one before it.
        let mut chain = question(b"\0");
        chain[5] = 20;
        let mut before = 12_u16;
        for _ in 1..20 {
            let at = chain.len() as u16;
            chain.extend((0xc000 | before).to_be_bytes());
            chain.extend(b"\0\x0c\0\x01");
            before = at;
        }
        assert!(Message::parse(&chain).is_err());
        assert!(Message::parse(&[0; MAX_PACKET + 1]).is_err());
        // An update of DNS.
        assert!(Message::parse(b"\0\0\x28\0\0\0\0\0\0\0\0\0").is_err());
    }

    #[test]
    fn malformed_data_is_no_data() {
        for (kind, data, is_good) in [
            (PTR, &b"\x01a\0"[..], true),
            (PTR, b"\x01a\0x", false),
            (PTR, b"\x02a\0", false),
            (PTR, b"", false),
            (SRV, b"\0\0\0\0\0\x01\0", true),
            (SRV, b"\0\0\0", false),
            (TXT, b"\xff", true),
        ] {
            let mut packet = b"\0\0\x84\0\0\0\0\x01\0\0\0\0\0\0".to_vec();
            packet.push(kind as u8);
            packet.extend(b"\0\x01\0\0\0\0\0");
            packet.push(data.len() as u8);
            packet.extend(data);
            packet.extend(b"\0\0");
            let message = Message::parse(&packet).unwrap();
            let record = message.records().next().unwrap();
            assert_eq!(record.data().is_some(), is_good, "{kind} {data:?}");
        }
    }

    #[test]
    fn names_have_bounds() {
        let label = "x".repeat(63);
        assert!(Name::new(&[&label]).is_some());
        assert!(Name::new(&[&(label.clone() + "x")]).is_none());
        assert!(Name::new(&["a", ""]).is_none());
        assert!(Name::new(&[&label, &label, &label, &label[..61]]).is_some());
        assert!(Name::new(&[&label, &label, &label, &label[..62]]).is_none());
        assert!(name("a.b") != name("a.c") && name("a.b") != name("a"));
    }
}
