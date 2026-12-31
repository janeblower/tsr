//! Takes one track out of MKV and WebM, as compressed as it is there: the page decodes itself what
//! its browser does not know, and has no need of the picture for that.
//!
//! The file is taken for a row of elements, whatever holds them: so it does not matter whether the
//! size of a cluster is known, and reading can go on from any of them.

use std::io;
use std::ops::Range;
use std::time::Duration;

use tokio::task::yield_now;
use tokio::time::{Instant, sleep, timeout_at};
use tsr_engine::Reader;

const SEGMENT: u32 = 0x1853_8067;
const CLUSTER: u32 = 0x1f43_b675;
const TIMESTAMP: u32 = 0xe7;
const SIMPLE_BLOCK: u32 = 0xa3;
const BLOCK_GROUP: u32 = 0xa0;
const BLOCK: u32 = 0xa1;

/// What is read at a time of a film on a disk: a frame of the picture is mostly larger.
pub const STEP: u64 = 16 << 10;
/// A block of sound is far smaller; one larger than this is passed over.
const LARGEST: u64 = 256 << 10;
/// An answer ends once it has this much, or has come this far in the file or over so many
/// elements, whatever they are.
const MOST: usize = 1 << 20;
const FARTHEST: u64 = 256 << 20;
const ELEMENTS: u32 = 20_000;
/// How long an answer that has something waits for more: each is a request, and there would be
/// dozens in a second.
const PATIENCE: Duration = Duration::from_millis(300);
/// How long an answer that has nothing new waits for the picture to go on, and how often it looks.
const HOLD: Duration = Duration::from_secs(10);
const LOOK: Duration = Duration::from_millis(100);
/// The other connections have their turn after so many.
const TURN: u32 = 64;
/// In place of the time of a frame that goes on right after the one before.
const GOES_ON: u64 = u64::MAX;

/// Where to go on: the place of an element in the file, and the time of the cluster it is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub at: u64,
    pub cluster: u64,
}

/// The rest of a file.
pub trait Source {
    fn left(&self) -> u64;
    fn skip(&mut self, count: u64);
    /// Whether the picture was read farther than this, or is within a time.
    async fn follow(&mut self, wait: Duration) -> bool;
    /// Whether what comes next is here before `until`.
    async fn comes(&mut self, until: Instant) -> bool;
    /// Adds as many bytes to `out`, or fewer at the end.
    async fn take(&mut self, count: usize, out: &mut Vec<u8>) -> io::Result<()>;
}

impl Source for Reader {
    fn left(&self) -> u64 {
        Reader::left(self)
    }

    fn skip(&mut self, count: u64) {
        Reader::skip(self, count);
    }

    async fn follow(&mut self, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        while !self.is_behind() {
            if Instant::now() >= until {
                return false;
            }
            sleep(LOOK).await;
        }
        true
    }

    async fn comes(&mut self, until: Instant) -> bool {
        timeout_at(until, self.ready()).await.is_ok()
    }

    async fn take(&mut self, count: usize, out: &mut Vec<u8>) -> io::Result<()> {
        let end = out.len() + count;
        while out.len() < end && Reader::left(self) > 0 {
            self.ready().await?;
            self.give(|parts| {
                let before = out.len();
                for part in parts {
                    out.extend_from_slice(&part[..part.len().min(end - out.len())]);
                }
                Ok(out.len() - before)
            })?;
        }
        Ok(())
    }
}

fn number(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |value, &byte| value << 8 | u64::from(byte))
}

/// A number that tells its own length by its first byte, and that length. With all bits set it is
/// that of an unknown size.
fn variable(bytes: &[u8]) -> Option<(u64, usize)> {
    let first = *bytes.first()?;
    let length = first.leading_zeros() as usize + 1;
    let rest = bytes.get(1..length)?;
    let value = u64::from(first) & (0xff >> length);
    Some((value << (8 * rest.len()) | number(rest), length))
}

/// The name and the size of the next element; no size if it is unknown. `None` at the end, or
/// where there is none.
async fn element(source: &mut impl Source) -> io::Result<Option<(u32, Option<u64>)>> {
    let mut head = Vec::with_capacity(12);
    source.take(1, &mut head).await?;
    let name = head.first().map_or(8, |first| first.leading_zeros()) as usize + 1;
    if name > 4 {
        return Ok(None);
    }
    source.take(name, &mut head).await?;
    let wide = head.get(name).map_or(8, |first| first.leading_zeros()) as usize + 1;
    if wide > 8 {
        return Ok(None);
    }
    source.take(wide - 1, &mut head).await?;
    let (name, size) = head.split_at(name);
    Ok(variable(size).map(|(size, wide)| {
        let known = size != (1 << (7 * wide)) - 1;
        (number(name) as u32, known.then_some(size))
    }))
}

/// Where the frames are in what follows the flags of a block. `None` if that makes no sense.
fn frames(flags: u8, body: &[u8]) -> Option<Vec<Range<usize>>> {
    let lacing = flags >> 1 & 3;
    let (mut at, count) = match lacing {
        0 => (0, 1),
        _ => (1, usize::from(*body.first()?) + 1),
    };
    let mut sizes: Vec<usize> = Vec::with_capacity(count);
    match lacing {
        0 => {}
        1 => {
            while sizes.len() + 1 < count {
                let mut size = 0;
                loop {
                    let byte = *body.get(at)?;
                    at += 1;
                    size += usize::from(byte);
                    if byte < 255 {
                        break;
                    }
                }
                sizes.push(size);
            }
        }
        2 => {
            let size = (body.len() - 1) / count;
            sizes.resize(count - 1, size);
            if size * count != body.len() - 1 {
                return None;
            }
        }
        _ => {
            while sizes.len() + 1 < count {
                let (value, wide) = variable(body.get(at..)?)?;
                at += wide;
                let size = match sizes.last() {
                    None => value as i64,
                    // The others tell how much more than the one before, around the middle.
                    Some(&last) => last as i64 + value as i64 - ((1 << (7 * wide - 1)) - 1),
                };
                sizes.push(usize::try_from(size).ok()?);
            }
        }
    }
    let mut found = Vec::with_capacity(count);
    for size in sizes {
        let end = at.checked_add(size).filter(|&end| end <= body.len())?;
        found.push(at..end);
        at = end;
    }
    found.push(at..body.len());
    Some(found)
}

/// A frame without what only makes DTS lossless: that is most of it, and the page has no use for it.
fn core(frame: &[u8]) -> &[u8] {
    match frame {
        &[0x7f, 0xfe, 0x80, 0x01, _, a, b, c, ..] => {
            let length = usize::from(a & 3) << 12 | usize::from(b) << 4 | usize::from(c >> 4);
            &frame[..frame.len().min(length + 1)]
        }
        _ => frame,
    }
}

fn put(out: &mut Vec<u8>, time: u64, frame: &[u8]) {
    out.extend(time.to_be_bytes());
    out.extend((frame.len() as u32).to_be_bytes());
    out.extend(frame);
}

/// The frames of `track` up to the time `until`. If it is there already, it waits for the picture to
/// be read farther and goes along: what that has passed does not stay for long, and a client cannot
/// know how far it is, as much may be on the way.
///
/// Each frame comes after its time and its length: 8 and 4 bytes, big-endian. If the file goes on, an
/// empty one has for its time where to, and then come the time of the cluster there and the time that
/// was reached. Times are in the ticks of the file.
///
/// It also ends when the rest is still to come from peers and it has had something for a while: that
/// may be needed now.
///
/// `source` begins at `from`, where an element of the file does.
pub async fn cut(
    source: &mut impl Source,
    track: u64,
    from: Place,
    until: u64,
) -> io::Result<Vec<u8>> {
    let (all, mut cluster, mut reached) = (source.left(), from.cluster, 0);
    let mut out = Vec::new();
    let mut bytes = Vec::new();
    let mut more_until = None;
    for passed in 1.. {
        let place = from.at + (all - source.left());
        let mut over = out.len() >= MOST
            || place - from.at >= FARTHEST
            || passed > ELEMENTS
            || !out.is_empty() && {
                let until = *more_until.get_or_insert_with(|| Instant::now() + PATIENCE);
                !source.comes(until).await
            };
        if passed % TURN == 0 {
            yield_now().await;
        }
        let Some((name, size)) = (match over {
            true => Some((0, None)),
            false => element(source).await?,
        }) else {
            break;
        };
        match (name, size) {
            _ if over => {}
            (SEGMENT | CLUSTER | BLOCK_GROUP, _) => continue,
            (_, None) => break,
            (TIMESTAMP, Some(size @ ..=8)) => {
                bytes.clear();
                source.take(size as usize, &mut bytes).await?;
                cluster = number(&bytes);
                continue;
            }
            (SIMPLE_BLOCK | BLOCK, Some(size)) => {
                let end = source.left().saturating_sub(size);
                bytes.clear();
                source.take(size.min(1) as usize, &mut bytes).await?;
                let wide = bytes.first().map_or(8, |first| first.leading_zeros()) as usize;
                // Its number, then the time and the flags.
                if wide < 8 && size >= wide as u64 + 4 {
                    source.take(wide + 3, &mut bytes).await?;
                    if let Some((number, wide)) = variable(&bytes)
                        && let Some(&[high, low, flags]) = bytes.get(wide..)
                    {
                        let time = i16::from_be_bytes([high, low]);
                        let time = cluster.saturating_add_signed(time.into());
                        reached = reached.max(time);
                        let wait = if out.is_empty() { HOLD } else { Duration::ZERO };
                        over = time >= until && !source.follow(wait).await;
                        if !over && number == track && size <= LARGEST {
                            bytes.clear();
                            let rest = source.left().saturating_sub(end);
                            source.take(rest as usize, &mut bytes).await?;
                            let times = [time].into_iter().chain(std::iter::repeat(GOES_ON));
                            let found = frames(flags, &bytes).unwrap_or_default();
                            for (frame, time) in found.into_iter().zip(times) {
                                if !frame.is_empty() {
                                    put(&mut out, time, core(&bytes[frame]));
                                }
                            }
                        }
                    }
                }
                if !over {
                    source.skip(source.left().saturating_sub(end));
                }
            }
            (_, Some(size)) => source.skip(size),
        }
        if over {
            put(&mut out, place, &[]);
            out.extend(cluster.to_be_bytes());
            out.extend(reached.to_be_bytes());
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand::run;

    /// A file in memory that notes how much of it was looked at.
    struct Bytes<'a> {
        left: &'a [u8],
        seen: usize,
        /// Whether it has to be waited for.
        slow: bool,
        /// How much has to be looked at to come to where the picture is.
        picture: usize,
    }

    impl Source for Bytes<'_> {
        fn left(&self) -> u64 {
            self.left.len() as u64
        }

        fn skip(&mut self, count: u64) {
            let count = usize::try_from(count).unwrap_or(usize::MAX);
            self.left = &self.left[count.min(self.left.len())..];
        }

        async fn follow(&mut self, _: Duration) -> bool {
            self.seen < self.picture
        }

        async fn comes(&mut self, _: Instant) -> bool {
            !self.slow
        }

        async fn take(&mut self, count: usize, out: &mut Vec<u8>) -> io::Result<()> {
            let count = count.min(self.left.len());
            out.extend(&self.left[..count]);
            self.seen += count;
            self.left = &self.left[count..];
            Ok(())
        }
    }

    fn name(name: u32) -> Vec<u8> {
        let bytes = name.to_be_bytes();
        bytes[name.leading_zeros() as usize / 8..].to_vec()
    }

    fn el(id: u32, parts: &[&[u8]]) -> Vec<u8> {
        let content = parts.concat();
        let size = (content.len() as u64) | 1 << 56;
        [name(id), size.to_be_bytes().to_vec(), content].concat()
    }

    fn block(track: u8, time: i16, flags: u8, body: &[u8]) -> Vec<u8> {
        el(
            SIMPLE_BLOCK,
            &[&[0x80 | track], &time.to_be_bytes(), &[flags], body],
        )
    }

    fn cluster(time: u16, blocks: &[&[u8]]) -> Vec<u8> {
        let time = el(TIMESTAMP, &[&time.to_be_bytes()]);
        el(CLUSTER, &[&time, &blocks.concat()])
    }

    async fn take(file: &[u8], from: Place, until: u64) -> (Vec<(u64, Vec<u8>)>, usize) {
        let mut source = Bytes {
            left: &file[from.at as usize..],
            seen: 0,
            slow: false,
            picture: 0,
        };
        let out = cut(&mut source, 2, from, until).await.unwrap();
        let (mut out, mut found) = (&out[..], Vec::new());
        while !out.is_empty() {
            let time = number(&out[..8]);
            let length = match number(&out[8..12]) {
                0 => 16,
                length => length as usize,
            };
            found.push((time, out[12..12 + length].to_vec()));
            out = &out[12 + length..];
        }
        (found, source.seen)
    }

    const START: Place = Place { at: 0, cluster: 0 };

    #[test]
    fn a_track_is_taken_out_in_parts() {
        run(async {
            let picture = vec![7; 100_000];
            let group = el(
                BLOCK_GROUP,
                &[
                    &el(BLOCK, &[&[0x82], &[0, 80, 0], b"group"]),
                    &el(0x9b, &[&[32]]),
                ],
            );
            let first = cluster(
                1000,
                &[
                    &block(1, 0, 0x80, &picture),
                    &block(2, -3, 0x80, b"one"),
                    &block(1, 40, 0, &picture),
                    &block(3, 41, 0x80, b"other"),
                    &group,
                ],
            );
            let second = cluster(
                2000,
                &[&block(2, 0, 0x80, b"two"), &block(1, 5, 0, &picture)],
            );
            let head = el(0x1a45_dfa3, &[b"matroska"]);
            let cues = el(0x1c53_bb6b, &[&[0xa3; 500]]);
            let file = [
                head,
                el(
                    SEGMENT,
                    &[&el(0x1549_a966, &[&[0xa3; 90]]), &first, &second, &cues],
                ),
            ]
            .concat();
            let all = [
                (997, b"one".to_vec()),
                (1080, b"group".to_vec()),
                (2000, b"two".to_vec()),
            ];
            let (whole, seen) = take(&file, START, u64::MAX).await;
            assert_eq!(whole, all);
            assert!(seen < 300, "{seen} bytes of {} were read", file.len());
            // In parts, however small, it comes to the same.
            let (mut place, mut parts, mut until) = (START, Vec::new(), 900);
            loop {
                let (mut part, _) = take(&file, place, until).await;
                until += 30;
                let next = part.pop_if(|(_, frame)| frame.len() == 16);
                parts.extend(part);
                let Some((at, cluster)) = next else {
                    break;
                };
                place = Place {
                    at,
                    cluster: number(&cluster[..8]),
                };
            }
            assert_eq!(parts, all);
        });
    }

    #[test]
    fn clusters_of_unknown_size_are_taken() {
        run(async {
            let live = |time: u8, frame: &[u8]| {
                let unknown = [1, 255, 255, 255, 255, 255, 255, 255];
                let inside = [el(TIMESTAMP, &[&[time]]), block(2, 0, 0, frame)].concat();
                [name(CLUSTER), unknown.to_vec(), inside].concat()
            };
            let file = [name(SEGMENT), vec![0xff], live(10, b"a"), live(20, b"b")].concat();
            let (found, _) = take(&file, START, u64::MAX).await;
            assert_eq!(found, [(10, b"a".to_vec()), (20, b"b".to_vec())]);
        });
    }

    #[test]
    fn laced_frames_are_told_apart() {
        run(async {
            let long = [9; 300];
            let xiph = [&[2, 255, 45, 1][..], &long, b"b", b"cc"].concat();
            let fixed = [&[2][..], b"aa", b"bb", b"cc"].concat();
            // 300 in two bytes, then 299 less.
            let less = ((8191_u16 - 299) | 0x4000).to_be_bytes();
            let ebml = [&[2, 0x41, 0x2c][..], &less, &long, b"b", b"cc"].concat();
            let long = long.to_vec();
            for (flags, body, wanted) in [
                (2, &xiph, [long.clone(), b"b".to_vec(), b"cc".to_vec()]),
                (4, &fixed, [b"aa".to_vec(), b"bb".to_vec(), b"cc".to_vec()]),
                (6, &ebml, [long, b"b".to_vec(), b"cc".to_vec()]),
            ] {
                let file = cluster(5, &[&block(2, 0, flags, body)]);
                let (found, _) = take(&file, START, u64::MAX).await;
                let wanted: Vec<_> = [5, GOES_ON, GOES_ON].into_iter().zip(wanted).collect();
                assert_eq!(found, wanted, "{flags}");
            }
        });
    }

    #[test]
    fn of_dts_only_the_core_is_taken() {
        run(async {
            // It says that it is 96 bytes long.
            let head = [0x7f, 0xfe, 0x80, 1, 0xfc, 0x3c, 5, 0xf2, 0x77];
            let mut frame = [&head[..], &[5; 200]].concat();
            let file = cluster(5, &[&block(2, 0, 0, &frame), &block(2, 9, 0, &frame[..20])]);
            let (found, _) = take(&file, START, u64::MAX).await;
            let cut = frame[..20].to_vec();
            frame.truncate(96);
            assert_eq!(found, [(5, frame), (14, cut)]);
        });
    }

    #[test]
    fn a_hostile_file_does_no_harm() {
        run(async {
            let good = block(2, 0, 0, b"good");
            let huge = [
                name(SIMPLE_BLOCK),
                vec![1, 255, 255, 255, 255, 255, 255, 254],
            ]
            .concat();
            for (file, wanted) in [
                (vec![], 0),
                (vec![0; 5000], 0),
                (b"just a text, and not a film".to_vec(), 0),
                ([good.clone(), huge.clone(), good.clone()].concat(), 1),
                ([good.clone(), huge, vec![0x82, 0, 0, 0]].concat(), 1),
                ([good.clone(), good[..11].to_vec()].concat(), 1),
                // Of no size, of one too small for a block, and too large to be sound.
                (
                    [
                        el(SIMPLE_BLOCK, &[]),
                        el(BLOCK, &[&[0x82, 0]]),
                        good.clone(),
                    ]
                    .concat(),
                    1,
                ),
                (
                    [block(2, 0, 0, &vec![1; 300_000]), good.clone()].concat(),
                    1,
                ),
                // A row of frames that does not fit into its block.
                (
                    [
                        block(2, 0, 2, &[255, 255, 255]),
                        block(2, 0, 6, &[9, 1]),
                        good.clone(),
                    ]
                    .concat(),
                    1,
                ),
                (
                    [
                        block(2, 0, 4, &[2, 1]),
                        block(2, 0, 6, &[2, 0x81, 0x80, 1]),
                        good,
                    ]
                    .concat(),
                    1,
                ),
            ] {
                let (found, _) = take(&file, START, u64::MAX).await;
                let found = found.iter().filter(|(_, frame)| frame == b"good");
                assert_eq!(found.count(), wanted, "{:?}", &file[..file.len().min(40)]);
            }
            let bytes: Vec<u8> = (0..200_000_u32)
                .map(|at| (at.wrapping_mul(at) / 7 % 251) as u8)
                .collect();
            for at in 0..500 {
                let _ = take(&bytes[at..], START, u64::MAX).await;
            }
        });
    }

    #[test]
    fn the_sound_goes_on_with_the_picture() {
        run(async {
            let row: Vec<u8> = (0..20).flat_map(|at| block(2, at, 0, b"abc")).collect();
            for (picture, wanted) in [(0, 0), (100, 6), (1000, 20)] {
                let mut source = Bytes {
                    left: &row,
                    seen: 0,
                    slow: false,
                    picture,
                };
                let out = cut(&mut source, 2, START, 0).await.unwrap();
                let found = out.windows(3).filter(|&part| part == b"abc");
                assert_eq!(found.count(), wanted);
            }
        });
    }

    #[test]
    fn what_is_here_does_not_wait_for_the_rest() {
        run(async {
            let picture = block(1, 7, 0, &[0; 50]);
            let start = [
                el(TIMESTAMP, &[&[9]]),
                picture.clone(),
                block(2, 5, 0, b"one"),
            ]
            .concat();
            let file = [&start[..], &picture, &block(2, 9, 0, b"two")].concat();
            let mut source = Bytes {
                left: &file,
                seen: 0,
                slow: true,
                picture: 0,
            };
            let mut wanted = Vec::new();
            put(&mut wanted, 14, b"one");
            put(&mut wanted, start.len() as u64, &[]);
            wanted.extend([9_u64, 16].map(u64::to_be_bytes).concat());
            let out = cut(&mut source, 2, START, 100).await.unwrap();
            assert_eq!(out, wanted);
        });
    }

    #[test]
    fn a_part_has_an_end() {
        run(async {
            // Empty elements without end, and more sound than anybody needs at once.
            let empty = [0xec, 0x80].repeat(1 << 20);
            let (found, seen) = take(&empty, START, u64::MAX).await;
            assert_eq!(found, [(seen as u64, vec![0; 16])]);
            assert!(seen <= 2 * ELEMENTS as usize);
            let loud = block(2, 0, 0, &[1; 200_000]).repeat(20);
            let (found, _) = take(&loud, START, u64::MAX).await;
            assert_eq!(found.len(), 7);
        });
    }
}
