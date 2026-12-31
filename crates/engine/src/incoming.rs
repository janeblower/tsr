//! Peers that connect to us. Behind a router they are those we have called before.

use std::rc::Rc;
use std::time::Instant;

use tokio::sync::mpsc::Receiver;
use tokio::task::JoinSet;
use tsr_utp::Stream;

use crate::connect::answer;
use crate::state::Shared;

/// Connections that have not shown yet which torrent they are for.
const STRANGERS: usize = 16;

/// Takes connections until their socket is closed.
pub async fn run(shared: Rc<Shared>, mut incoming: Receiver<Stream>) {
    let mut strangers = JoinSet::new();
    while let Some(stream) = incoming.recv().await {
        while strangers.try_join_next().is_some() {}
        if strangers.len() == STRANGERS {
            // Those that come meanwhile call again when nobody answers.
            strangers.join_next().await;
        }
        let shared = Rc::clone(&shared);
        strangers.spawn_local(async move {
            let address = stream.peer_addr();
            match answer(&shared, stream).await {
                Ok((torrent, met)) => shared.admit(torrent, address, met, Instant::now()),
                Err(error) => crate::debug!("peer {address}: called us, not let in: {error}"),
            }
        });
    }
}
