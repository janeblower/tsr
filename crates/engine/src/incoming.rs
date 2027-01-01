//! Peers that connect to us. Behind a router they are those we have called before, or all if it lets
//! them through to the port set by hand.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::net::SocketAddr;
use std::rc::{Rc, Weak};
use std::task::Poll;
use std::time::{Duration, Instant};

use tokio::net::TcpListener;
use tokio::sync::mpsc::Receiver;
use tokio::task::JoinSet;
use tokio::time::sleep;

use crate::connect::answer;
use crate::state::Shared;
use crate::task::Task;
use crate::transport::Stream;

/// Connections that have not shown yet which torrent they are for.
const STRANGERS: usize = 16;

/// Takes connections over uTP until their socket is closed.
pub async fn run(shared: Rc<Shared>, mut incoming: Receiver<tsr_utp::Stream>) {
    let mut strangers = JoinSet::new();
    while let Some(stream) = incoming.recv().await {
        while strangers.try_join_next().is_some() {}
        if strangers.len() == STRANGERS {
            // Those that come meanwhile call again when nobody answers.
            strangers.join_next().await;
        }
        let address = stream.peer_addr();
        strangers.spawn_local(meet(Rc::clone(&shared), Stream::Utp(stream), address));
    }
}

async fn meet(shared: Rc<Shared>, stream: Stream, address: SocketAddr) {
    let met = answer(&shared, stream, address).await;
    let mut dials = shared.dials.get();
    match &met {
        Ok((_, met)) => {
            dials.incoming += 1;
            dials.encrypted += u64::from(met.way.encrypted);
        }
        Err(_) => dials.incoming_failed += 1,
    }
    shared.dials.set(dials);
    match met {
        Ok((torrent, met)) => shared.admit(torrent, address, met, Instant::now()),
        Err(error) => crate::debug!("peer {address}: called us, not let in: {error}"),
    }
}

/// Takes connections over TCP until dropped, and then the port is free at once.
pub struct Door {
    _listener: Rc<TcpListener>,
    _task: Task,
}

impl Door {
    pub fn open(shared: &Rc<Shared>, listener: TcpListener) -> Door {
        let listener = Rc::new(listener);
        let task = listen(Rc::clone(shared), Rc::downgrade(&listener));
        Door {
            _listener: listener,
            _task: Task::spawn(task),
        }
    }
}

async fn listen(shared: Rc<Shared>, listener: Weak<TcpListener>) {
    let mut strangers = VecDeque::new();
    let accept = || {
        poll_fn(|cx| match listener.upgrade() {
            Some(listener) => listener.poll_accept(cx).map(Some),
            None => Poll::Ready(None),
        })
    };
    while let Some(accepted) = accept().await {
        let Ok((stream, address)) = accepted else {
            // Mostly there are no descriptors left: some may be by then.
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        let _ = stream.set_nodelay(true);
        strangers.retain(|stranger: &Task| !stranger.0.is_finished());
        if strangers.len() == STRANGERS {
            // This port is open to everybody, and whoever says nothing would keep the peers out.
            strangers.pop_front();
        }
        let stranger = meet(Rc::clone(&shared), Stream::Tcp(stream), address);
        strangers.push_back(Task::spawn(stranger));
    }
}
