//! Our own SCTP over raw sockets, one for each of our addresses. So it is known which
//! address a packet came to, and each packet can be sent from the right one.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use getrandom::SysRng;
use rand_core::UnwrapErr;
use rustix::net::sockopt::{Timeout, set_socket_timeout};
use rustix::net::{
    AddressFamily, Protocol, RecvFlags, SendFlags, SocketAddrAny, SocketFlags, SocketType, bind,
    recvfrom, sendto, socket_with,
};
use rustix::thread::{CapabilitySet, capabilities, set_capabilities};
use rusty_core_node::Time;
use rusty_core_sctp::{Action, AssociationId, Ctx, Datagram, Endpoint, Event};
use rusty_core_types::collections::BTreeMap;

use crate::shared::{PATIENCE, Shared};

/// The longest packet of IP.
const MAX_PACKET: usize = 65_535;

/// How many peers to remember the route to.
const MAX_ROUTES: usize = 4096;
const ROUTE_LIFETIME: Duration = Duration::from_secs(1);

pub(crate) struct RawSocket {
    address: IpAddr,
    fd: OwnedFd,
}

/// Opens a raw socket for each address.
pub(crate) fn open(addresses: &[IpAddr]) -> io::Result<Vec<RawSocket>> {
    // A program file can carry the capability in a way that does not stop it from starting
    // where the capability is not allowed. Then it is not in effect until we ask for it.
    let before = capabilities(None)?;
    let mut raised = before;
    raised.effective |= before.permitted & CapabilitySet::NET_RAW;
    let changes = raised != before;
    if changes {
        set_capabilities(None, raised)?;
    }
    let sockets = addresses.iter().map(|&address| RawSocket::open(address));
    let sockets = sockets.collect();
    if changes {
        set_capabilities(None, before)?;
    }
    sockets
}

impl RawSocket {
    fn open(address: IpAddr) -> io::Result<Self> {
        let family = match address {
            IpAddr::V4(_) => AddressFamily::INET,
            IpAddr::V6(_) => AddressFamily::INET6,
        };
        let sctp = std::num::NonZeroU32::new(132).map(Protocol::from_raw);
        let fd = socket_with(family, SocketType::RAW, SocketFlags::CLOEXEC, sctp)?;
        bind(&fd, &SocketAddr::new(address, 0))?;
        set_socket_timeout(&fd, Timeout::Recv, Some(PATIENCE))?;
        Ok(Self { address, fd })
    }

    /// Waits a while for a packet.
    fn receive<'a>(&self, buffer: &'a mut [u8]) -> io::Result<Option<(IpAddr, &'a [u8])>> {
        let received = recvfrom(&self.fd, &mut *buffer, RecvFlags::empty());
        let (length, _, from) = match received {
            Ok(received) => received,
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let octets = &buffer[..length];
        Ok(match self.address {
            // Only IPv4 comes with its header.
            IpAddr::V4(_) => read_ipv4(octets),
            IpAddr::V6(_) => from
                .and_then(|from: SocketAddrAny| SocketAddr::try_from(from).ok())
                .map(|from| (from.ip(), octets)),
        })
    }

    fn send(&self, destination: IpAddr, octets: &[u8]) -> io::Result<usize> {
        let to = SocketAddr::new(destination, 0);
        Ok(sendto(&self.fd, octets, SendFlags::DONTWAIT, &to)?)
    }
}

/// Returns the sender of an IPv4 packet and what follows the header (RFC 791 §3.1).
fn read_ipv4(packet: &[u8]) -> Option<(IpAddr, &[u8])> {
    let words = usize::from(packet.first()? & 0x0F);
    let from: [u8; 4] = packet.get(12..16)?.try_into().ok()?;
    Some((Ipv4Addr::from(from).into(), packet.get(4 * words..)?))
}

/// Passes the packets of a socket on, until it is not needed any more.
pub(crate) fn read(shared: &Shared, generation: u32, socket: &RawSocket) {
    let mut buffer = vec![0; MAX_PACKET];
    while let Some(state) = shared.lock_for_reading(generation) {
        drop(state);
        match socket.receive(&mut buffer) {
            Ok(Some((from, octets))) => {
                let mut state = shared.lock();
                if state.needs(generation) {
                    let to = socket.address;
                    state.call(|endpoint, ctx| endpoint.receive(from, to, octets, ctx));
                    shared.wake(&state);
                }
            }
            Ok(None) => {}
            // Such as a network that is down. It may come back.
            Err(_) => thread::sleep(PATIENCE),
        }
    }
}

/// An endpoint with its sockets.
pub(crate) struct UserSpace {
    endpoint: Endpoint,
    sockets: Vec<Arc<RawSocket>>,
    /// What its time counts from.
    start: Instant,
    /// Which socket to use for a peer, and until when to believe that.
    routes: BTreeMap<IpAddr, (Instant, Arc<RawSocket>)>,
}

impl UserSpace {
    pub(crate) fn new(endpoint: Endpoint, sockets: Vec<Arc<RawSocket>>) -> Self {
        Self {
            endpoint,
            sockets,
            start: Instant::now(),
            routes: BTreeMap::new(),
        }
    }

    /// When it has something to do.
    pub(crate) fn due(&self) -> Option<Instant> {
        let due = self.endpoint.next_timeout()?;
        self.start.checked_add(due.since(Time::ZERO))
    }

    /// Calls the endpoint, sends its packets and returns its events.
    pub(crate) fn call<R>(
        &mut self,
        call: impl FnOnce(&mut Endpoint, &mut Ctx<'_>) -> R,
    ) -> (R, Vec<Event>) {
        let mut actions = Vec::new();
        let mut ctx = Ctx {
            now: Time::ZERO.after(self.start.elapsed()),
            rng: &mut UnwrapErr(SysRng),
            actions: &mut actions,
        };
        let result = call(&mut self.endpoint, &mut ctx);
        let mut events = Vec::new();
        for action in actions {
            match action {
                Action::Send(datagram) => self.send(&datagram),
                Action::Report(event) => events.push(event),
            }
        }
        (result, events)
    }

    /// Ends all associations and returns them.
    pub(crate) fn abort_all(&mut self) -> Vec<AssociationId> {
        let all: Vec<_> = self.endpoint.associations().collect();
        for &association in &all {
            self.call(|endpoint, ctx| endpoint.abort(association, ctx));
        }
        all
    }

    fn send(&mut self, datagram: &Datagram) {
        let to = datagram.destination;
        let own = datagram.source;
        let known = own.and_then(|own| self.sockets.iter().find(|it| it.address == own));
        let socket = known.cloned().or_else(|| self.route(to));
        if let Some(socket) = socket {
            // SCTP sends it again, as it does when a packet gets lost on its way.
            drop(socket.send(to, &datagram.octets));
        }
    }

    /// The socket with the address that the routes of the system choose for a peer, or any
    /// of its family if that is not one of ours.
    fn route(&mut self, to: IpAddr) -> Option<Arc<RawSocket>> {
        let now = Instant::now();
        if let Some((until, socket)) = self.routes.get(&to)
            && now < *until
        {
            return Some(Arc::clone(socket));
        }
        // Nothing is sent: connecting such a socket only looks for the route.
        let any = SocketAddr::new(
            match to {
                IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
                IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
            },
            0,
        );
        let chosen = UdpSocket::bind(any).and_then(|socket| {
            socket.connect((to, 9))?;
            Ok(socket.local_addr()?.ip())
        });
        let fits = |socket: &&Arc<RawSocket>| socket.address.is_ipv4() == to.is_ipv4();
        let mut fitting = self.sockets.iter().filter(fits);
        let best = fitting
            .clone()
            .find(|socket| chosen.as_ref().is_ok_and(|own| *own == socket.address));
        let socket = Arc::clone(best.or_else(|| fitting.next())?);
        if self.routes.len() >= MAX_ROUTES {
            self.routes.clear();
        }
        let entry = (now + ROUTE_LIFETIME, Arc::clone(&socket));
        self.routes.insert(to, entry);
        Some(socket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_of_ipv4_is_cut_off() {
        let mut packet = vec![0; 28];
        packet[0] = 0x46; // Version 4, and six words with one of options.
        packet[12..16].copy_from_slice(&[192, 0, 2, 2]);
        packet[24..].copy_from_slice(b"SCTP");
        let from = Ipv4Addr::new(192, 0, 2, 2).into();
        assert_eq!(read_ipv4(&packet), Some((from, &b"SCTP"[..])));
        for length in 0..24 {
            assert_eq!(read_ipv4(&packet[..length]), None);
        }
    }
}
