//! The task that stores a torrent while it is open: takes checked pieces out of the cache as they
//! come and writes them, until there is nothing left to store.

use std::io;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tokio::time::timeout;
use tsr_wire::torrent::Info;

use crate::InfoHash;
use crate::cache::{Goal, TorrentId};
use crate::log::{Short, Size, Took};
use crate::state::Shared;
use crate::storage::Storage;

/// After an error it waits this long, and twice as long after each of the next, up to the second.
const PAUSE: (Duration, Duration) = (Duration::from_secs(5), Duration::from_secs(60));
/// How much a power cut may undo: what is written since is checked again.
const SNAPSHOT: Duration = Duration::from_secs(30);

pub async fn run(
    shared: Rc<Shared>,
    id: TorrentId,
    hash: InfoHash,
    info: Rc<Info>,
    storage: Rc<Storage>,
) {
    let mut pause = PAUSE.0;
    loop {
        let before = storage.stored();
        let Err(error) = store(&shared, id, &hash, &info, &storage).await else {
            return;
        };
        storage.fail(
            format_args!("{:?} is not stored", info.name),
            error.to_string(),
        );
        {
            let mut state = shared.state.borrow_mut();
            state.cache.pause(id, true);
            shared.join_swarm(&mut state, id);
            state.plan(Instant::now());
        }
        if storage.stored() > before {
            pause = PAUSE.0;
        }
        storage.wait(pause).await;
        pause = (pause * 2).min(PAUSE.1);
    }
}

async fn store(
    shared: &Rc<Shared>,
    id: TorrentId,
    hash: &InfoHash,
    info: &Rc<Info>,
    storage: &Rc<Storage>,
) -> io::Result<()> {
    let (layout, saved, readable) = storage.prepare(info, hash).await?;
    let hash = Short(hash);
    let (here, all) = (saved.iter().filter(|saved| **saved).count(), saved.len());
    let place = storage.location();
    crate::debug!("storage {hash}: {here} of {all} parts are at {place}");
    let goal = Goal::new(info, Rc::clone(&layout.units), saved, readable);
    let changed = Rc::clone(&goal.changed);
    {
        let mut state = shared.state.borrow_mut();
        state.cache.fits_goal(&goal).map_err(io::Error::other)?;
        state.cache.pursue(id, goal);
        if state.cache.pursues(id) {
            shared.join_swarm(&mut state, id);
        }
        state.plan(Instant::now());
    }
    storage.snapshot().await?;
    let was_whole = storage.is_whole();
    let mut noted = Instant::now();
    while shared.state.borrow().cache.pursues(id) {
        if noted.elapsed() >= SNAPSHOT && storage.has_news() {
            storage.snapshot().await?;
            noted = Instant::now();
        }
        let next = shared.state.borrow_mut().cache.next_write(id);
        let Some(unit) = next.map_err(io::Error::other)? else {
            let _ = timeout(SNAPSHOT, changed.notified()).await;
            continue;
        };
        let source = |bytes| shared.state.borrow().cache.copy(id, bytes);
        let begun = Instant::now();
        let written = storage.write(&layout, unit, source).await;
        let mut state = shared.state.borrow_mut();
        let stored = matches!(written, Ok(true));
        if stored {
            let bytes = &layout.units[unit];
            let (size, took) = (Size(bytes.end - bytes.start), Took(begun.elapsed()));
            crate::debug!("storage {hash}: part {unit} is written, {size} in {took}");
        }
        state.cache.written(id, unit, stored);
        if stored {
            storage.goes_on(&info.name);
            for piece in storage.readable(&layout, unit) {
                state.cache.set_readable(id, piece..piece + 1, true);
            }
        }
        state.plan(Instant::now());
        drop(state);
        written?;
    }
    storage.finish(&layout).await?;
    storage.goes_on(&info.name);
    if !was_whole {
        crate::info!("torrent {hash}: {:?} is stored whole", info.name);
    }
    let mut state = shared.state.borrow_mut();
    state.cache.release_stored(id);
    shared.leave_swarm(&mut state, id);
    state.plan(Instant::now());
    Ok(())
}
