//! The UDP sockets of the program, one for each family of addresses. uTP and the DHT share them:
//! where a home router lets the one out it lets the other in, and at the port that the nodes of
//! the DHT see, peers find us. At a port set by hand, peers are taken over TCP too.

use std::cell::{Cell, RefCell};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::rc::{Rc, Weak};

use socket2::{Domain, SockRef, Socket, Type};
use tokio::net::{TcpListener, TcpSocket};
use tokio::sync::Notify;
use tsr_utp::Endpoint;

use crate::Mode;
use crate::connect::SEND_BUFFER;

/// What the connections of a socket may hold together.
const MEMORY: usize = 4 << 20;
/// A port counts when it was named so many times more often than others, and no lead is longer
/// than the second number: another port soon wins once the router has changed it.
const LEAD: (u8, u8) = (3, 8);
/// Peers over TCP that wait to be taken.
const BACKLOG: u32 = 32;

#[derive(Default)]
pub struct Udp {
    sockets: RefCell<[Weak<Endpoint>; 2]>,
    votes: [Cell<Vote>; 2],
    pub changed: Notify,
    /// Whether to use IPv6.
    pub ipv6: Cell<Mode>,
    /// The port set by hand. 0 if there is none, or another program has it.
    chosen: Cell<u16>,
    /// How often that was changed: sockets opened before are to be left.
    pub moves: Cell<u32>,
    /// The port set by hand while peers are taken there over TCP. A router is set up for this one,
    /// whichever others see.
    pub tcp: Cell<Option<u16>>,
}

/// The port most nodes name. Some lie, and some are reached by another way; behind a router that
/// takes a port for every address no port leads.
#[derive(Clone, Copy, Default)]
struct Vote {
    port: u16,
    lead: u8,
}

impl Vote {
    fn count(&mut self, port: u16) {
        if port == self.port {
            self.lead = LEAD.1.min(self.lead + 1);
        } else if self.lead == 0 {
            *self = Vote { port, lead: 1 };
        } else {
            self.lead -= 1;
        }
    }
}

/// Whether there is a way to the Internet over IPv6. Connecting a datagram socket sends nothing: it
/// only looks the route up.
fn has_v6() -> bool {
    let to = Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888);
    UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).is_ok_and(|socket| socket.connect((to, 53)).is_ok())
}

fn any(v6: bool, port: u16) -> SocketAddr {
    let ip: IpAddr = match v6 {
        true => Ipv6Addr::UNSPECIFIED.into(),
        false => Ipv4Addr::UNSPECIFIED.into(),
    };
    (ip, port).into()
}

fn bind(v6: bool, port: u16) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(any(v6, port)), Type::DGRAM, None)?;
    if v6 {
        // Else the other family could not have the same port.
        socket.set_only_v6(true)?;
    }
    if port != 0 {
        // One of ours that is about to go may still have it. Of others only those that share it
        // are not noticed, and programs for torrents have it over TCP too.
        socket.set_reuse_address(true)?;
    }
    socket.bind(&any(v6, port).into())?;
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}

/// Takes connections of peers.
pub fn listen(v6: bool, port: u16) -> io::Result<TcpListener> {
    let socket = match v6 {
        true => TcpSocket::new_v6()?,
        false => TcpSocket::new_v4()?,
    };
    if v6 {
        SockRef::from(&socket).set_only_v6(true)?;
    }
    // On Windows this would let another program take the port over, and restarts do not need it.
    socket.set_reuseaddr(cfg!(unix))?;
    // Connections have it from here.
    socket.set_send_buffer_size(SEND_BUFFER)?;
    socket.bind(any(v6, port))?;
    socket.listen(BACKLOG)
}

/// Whether another program has the port, or the system keeps it. Any other error is about the
/// family of addresses, which may be missing.
fn is_taken(error: &io::Error) -> bool {
    use io::ErrorKind::{AddrInUse, PermissionDenied};
    matches!(error.kind(), AddrInUse | PermissionDenied)
}

impl Udp {
    /// Has the sockets opened at this port from now on, or at any with 0. Those there are close when
    /// nobody holds them any more.
    pub fn choose(&self, port: u16) {
        self.chosen.set(port);
        self.moves.set(self.moves.get().wrapping_add(1));
        self.sockets.take();
    }

    pub fn chosen(&self) -> u16 {
        self.chosen.get()
    }

    /// Whether the port could be had for all that is to be there.
    pub fn is_free(&self, port: u16) -> io::Result<()> {
        for v6 in [false, true] {
            if v6 && !self.v6() {
                continue;
            }
            for error in [bind(v6, port).err(), listen(v6, port).err()] {
                match error {
                    Some(error) if is_taken(&error) => return Err(error),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// Goes on without the port set by hand: a film matters more. It is not tried again before
    /// another one is set.
    pub fn give_up(&self, error: &io::Error) {
        let port = self.chosen.take();
        crate::warning!("peers cannot be taken at port {port}: {error}; another port is used");
    }

    /// Takes connections over TCP at the port set by hand. `None` if there is none.
    pub fn listen(&self, v6: bool) -> Option<TcpListener> {
        let port = self.chosen.get();
        if port == 0 || v6 && !self.v6() {
            return None;
        }
        match listen(v6, port) {
            Ok(listener) => Some(listener),
            Err(error) => {
                if is_taken(&error) || !v6 {
                    self.give_up(&error);
                }
                None
            }
        }
    }

    /// Whether IPv6 is used now.
    pub fn v6(&self) -> bool {
        match self.ipv6.get() {
            Mode::Never => false,
            Mode::Auto => has_v6(),
            Mode::Always => true,
        }
    }

    /// The socket for a family, opened if nobody holds one.
    pub fn open(&self, v6: bool) -> io::Result<Rc<Endpoint>> {
        if v6 && !self.v6() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let at = usize::from(v6);
        if let Some(socket) = self.sockets.borrow()[at].upgrade() {
            return Ok(socket);
        }
        let socket = match bind(v6, self.chosen.get()) {
            Err(error) if self.chosen.get() != 0 && is_taken(&error) => {
                self.give_up(&error);
                bind(v6, 0)
            }
            bound => bound,
        }?;
        let socket = tokio::net::UdpSocket::from_std(socket)?;
        let endpoint = Rc::new(Endpoint::new(socket, MEMORY)?);
        self.sockets.borrow_mut()[at] = Rc::downgrade(&endpoint);
        self.votes[at].set(Vote::default());
        Ok(endpoint)
    }

    /// The port to tell others: the one set by hand, or the one they see, or while that is not known
    /// the socket's own. `None` without a socket.
    pub fn port(&self, v6: bool) -> Option<u16> {
        if let Some(port) = self.tcp.get() {
            return Some(port);
        }
        let at = usize::from(v6);
        let socket = self.sockets.borrow()[at].upgrade()?;
        let vote = self.votes[at].get();
        if vote.lead >= LEAD.0 {
            return Some(vote.port);
        }
        Some(socket.socket().local_addr().ok()?.port())
    }

    /// Waits until the port to tell others is not `told`.
    pub async fn moved(&self, told: u16, port: impl Fn() -> Option<u16>) {
        loop {
            let changed = self.changed.notified();
            if port().is_some_and(|port| port != told) {
                return;
            }
            changed.await;
        }
    }

    /// A node has seen our datagrams come from this port.
    pub fn seen(&self, v6: bool, port: u16) {
        let vote = &self.votes[usize::from(v6)];
        let mut next = vote.get();
        next.count(port);
        if vote.replace(next).lead < LEAD.0 && next.lead == LEAD.0 {
            self.changed.notify_waiters();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "local")]
    async fn the_port_most_nodes_name_is_told() {
        let udp = Udp::default();
        assert_eq!(udp.port(false), None);
        let socket = udp.open(false).unwrap();
        assert!(Rc::ptr_eq(&socket, &udp.open(false).unwrap()));
        let own = socket.socket().local_addr().unwrap().port();
        // A router that gives every address another port.
        (1..100).for_each(|port| udp.seen(false, port));
        assert_eq!(udp.port(false), Some(own));
        let votes = async {
            for port in [7, 7, 9, 7, 7, 7] {
                udp.seen(false, port);
                tokio::task::yield_now().await;
            }
        };
        tokio::join!(udp.moved(own, || udp.port(false)), votes);
        for _ in 0..100 {
            udp.seen(false, 7);
        }
        udp.seen(false, 9);
        assert_eq!(udp.port(false), Some(7));
        (0..20).for_each(|_| udp.seen(false, 9));
        assert_eq!(udp.port(false), Some(9));
        assert_eq!(udp.port(true), None);

        drop(socket);
        assert_eq!(udp.port(false), None);
        let socket = udp.open(false).unwrap();
        let own = socket.socket().local_addr().unwrap().port();
        assert_eq!(udp.port(false), Some(own), "the old votes count no more");
    }
}
