//! SHA-1 of pieces, by a thread of its own while the one that serves the peers has too much to do:
//! that is most of its work. Blocks are copied for it, as their memory may serve other data before
//! it gets to them.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use sha1::{Digest, Sha1};
use tokio::sync::Notify;

/// How much is copied before the thread is told of it: to wake it takes longer than to hash a block.
const BATCH: usize = 256 << 10;
/// How many batches wait for the thread at most.
const BATCHES: u64 = 20;

/// The hash of a piece, as far as it has come.
#[derive(Default)]
pub struct Hash {
    state: Arc<Mutex<Sha1>>,
    /// The number of the last batch it has a part in.
    last: u64,
}

#[cfg(test)]
impl Hash {
    /// To hold up the thread by.
    pub fn state(&self) -> Arc<Mutex<Sha1>> {
        Arc::clone(&self.state)
    }
}

#[cfg(test)]
impl Hasher {
    /// Waits for the thread.
    pub fn rest(&mut self) {
        self.settle(self.ordered);
    }
}

#[derive(Default)]
struct Batch {
    bytes: Vec<u8>,
    /// What to add how many of the bytes to.
    parts: Vec<(Arc<Mutex<Sha1>>, usize)>,
}

impl Batch {
    fn hash(&mut self) {
        let mut bytes = &self.bytes[..];
        for (state, length) in self.parts.drain(..) {
            let (part, rest) = bytes.split_at(length);
            lock(&state).update(part);
            bytes = rest;
        }
        self.bytes.clear();
    }
}

/// The thread, and where batches come back once they are done.
struct Thread {
    orders: Sender<Batch>,
    done: Receiver<Batch>,
    spare: Vec<Batch>,
}

#[derive(Default)]
pub struct Hasher {
    thread: Option<Thread>,
    batch: Batch,
    /// How many batches were ordered, and how many of them are done, which they are in turn.
    ordered: u64,
    done: u64,
    /// The thread has done one more.
    pub news: Arc<Notify>,
}

impl Hasher {
    pub fn is_on(&self) -> bool {
        self.thread.is_some()
    }

    pub fn turn(&mut self, on: bool) {
        if !on {
            self.order();
            self.settle(self.ordered);
            self.batch = Batch::default();
            self.thread = None;
        } else if self.thread.is_none() {
            let (orders, receiver) = channel::<Batch>();
            let (sender, done) = channel();
            let news = Arc::clone(&self.news);
            let work = move || {
                for mut batch in receiver {
                    batch.hash();
                    // Turned off, nobody waits for it.
                    let _ = sender.send(batch);
                    news.notify_one();
                }
            };
            // Without a thread it all goes on as if turned off.
            let started = thread::Builder::new().name("sha1".into()).spawn(work);
            self.thread = started.ok().map(|_| Thread {
                orders,
                done,
                spare: Vec::new(),
            });
        }
    }

    /// Batches handed to the thread since the start, and those it has done.
    pub fn batches(&self) -> (u64, u64) {
        (self.ordered, self.done)
    }

    /// Adds the next bytes of a piece.
    pub fn update(&mut self, hash: &mut Hash, data: &[u8]) {
        if self.thread.is_none() {
            lock(&hash.state).update(data);
            return;
        }
        self.batch.bytes.reserve(BATCH);
        self.batch.bytes.extend_from_slice(data);
        self.batch.parts.push((Arc::clone(&hash.state), data.len()));
        hash.last = self.ordered + 1;
        if self.batch.bytes.len() >= BATCH {
            self.order();
        }
    }

    /// Hands the batch over.
    fn order(&mut self) {
        self.collect();
        if self.ordered - self.done == BATCHES {
            self.settle(self.done + BATCHES / 2);
        }
        if let Some(thread) = &mut self.thread {
            let next = thread.spare.pop().unwrap_or_default();
            let batch = std::mem::replace(&mut self.batch, next);
            let sent = thread.orders.send(batch);
            assert!(sent.is_ok(), "the thread ends after its orders");
            self.ordered += 1;
        }
    }

    fn collect(&mut self) {
        if let Some(thread) = &mut self.thread {
            while let Ok(batch) = thread.done.try_recv() {
                thread.spare.push(batch);
                self.done += 1;
            }
        }
    }

    /// Whether all that was added is in the hash. If not, there will be [`Hasher::news`] of it.
    pub fn is_done(&mut self, hash: &Hash) -> bool {
        if hash.last > self.ordered {
            self.order();
        }
        self.collect();
        hash.last <= self.done
    }

    /// The hash of all that was added, once that is done.
    pub fn finish(&mut self, hash: &mut Hash) -> [u8; 20] {
        debug_assert!(hash.last <= self.done);
        let hash = std::mem::take(hash);
        let state = std::mem::take(&mut *lock(&hash.state));
        state.finalize().into()
    }

    /// Waits until so many batches are done.
    fn settle(&mut self, ordered: u64) {
        while self.done < ordered
            && let Some(thread) = &mut self.thread
        {
            let batch = thread.done.recv();
            thread.spare.push(batch.expect("every batch comes back"));
            self.done += 1;
        }
    }
}

fn lock(state: &Mutex<Sha1>) -> MutexGuard<'_, Sha1> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_the_same_whoever_makes_them() {
        let data: Vec<u8> = (0..400_000_u64).map(|at| ((at * at) >> 7) as u8).collect();
        let mut hasher = Hasher::default();
        let finish = |hasher: &mut Hasher, hash: &mut Hash| {
            while !hasher.is_done(hash) {
                thread::yield_now();
            }
            hasher.finish(hash)
        };
        for round in 0..50 {
            // Three pieces in turns, one of them given up; on for a part of the time.
            let mut hashes = [Hash::default(), Hash::default(), Hash::default()];
            for (at, part) in data.chunks(16 << 10).enumerate() {
                match (at + round) % 11 {
                    0 => hasher.turn(true),
                    7 => hasher.turn(false),
                    _ => {}
                }
                hasher.update(&mut hashes[0], part);
                hasher.update(&mut hashes[1], &part[1..]);
                hasher.update(&mut hashes[2], part);
                assert!(hasher.ordered - hasher.done <= BATCHES);
                if at == 9 {
                    hashes[2] = Hash::default();
                }
            }
            let mut other = Sha1::new();
            for part in data.chunks(16 << 10) {
                other.update(&part[1..]);
            }
            let [first, second, third] = &mut hashes;
            assert_eq!(
                finish(&mut hasher, second),
                <[u8; 20]>::from(other.finalize())
            );
            assert_eq!(
                finish(&mut hasher, first),
                <[u8; 20]>::from(Sha1::digest(&data))
            );
            let rest = Sha1::digest(&data[10 * (16 << 10)..]);
            assert_eq!(finish(&mut hasher, third), <[u8; 20]>::from(rest));
        }
    }
}
