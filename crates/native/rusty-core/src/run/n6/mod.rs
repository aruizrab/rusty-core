//! N6: the way from phones to real networks (ADR 16).

use std::collections::BTreeSet;
use std::io;
use std::net::Ipv4Addr;
use std::time::Duration;

use rustix::event::Timespec;
use rusty_core_codec::traffic::Ipv4Header;
use rusty_core_codec::udp;
use rusty_core_scenario::Block;
use rusty_core_types::{PduSessionId, Supi};

use super::inbox::Inbox;
use super::n3;

mod closed;
mod probe;
mod sockets;
mod tcp;
mod tun;

use closed::Doorkeeper;
pub(super) use closed::can_open;
use sockets::Sockets;
use tun::Device;

/// How long reading waits before it looks whether the core has ended.
const PATIENCE: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 100_000_000,
};
/// The longest packet for a phone. On N3 it goes into another one, with headers of IPv4, UDP and
/// GTP-U with the number of the flow (TS 29.281 §5.1, TS 38.415 §5.5.2.1).
const LONGEST: usize = 65_535 - 20 - 8 - 16;

/// The way from phones to real networks, and what is closed on it.
pub(super) struct Gateway {
    doorkeeper: Doorkeeper,
    way: Way,
}

enum Way {
    Sockets(Sockets),
    Tun(Device),
}

/// Why a packet of a phone goes nowhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// Phones do not reach the address.
    Closed(Ipv4Addr),
    /// It is for the port of GTP-U at this address.
    Tunnel(Ipv4Addr),
    /// This way does not carry packets of this kind.
    Unsupported,
}

/// This way does not carry packets of this kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Unsupported;

impl Gateway {
    /// Through ordinary sockets. `allow` is what phones reach besides public addresses, and
    /// `gnbs` has the known gNBs.
    pub(super) fn sockets(allow: Vec<Block>, gnbs: BTreeSet<Ipv4Addr>) -> io::Result<Self> {
        Ok(Self {
            doorkeeper: Doorkeeper { allow, gnbs },
            way: Way::Sockets(Sockets::open()?),
        })
    }

    /// Through the TUN device with this name. The rest is as for [`Gateway::sockets`].
    pub(super) fn tun(
        name: &str,
        allow: Vec<Block>,
        gnbs: BTreeSet<Ipv4Addr>,
    ) -> Result<Self, String> {
        Ok(Self {
            doorkeeper: Doorkeeper { allow, gnbs },
            way: Way::Tun(Device::open(name)?),
        })
    }

    /// Whether the kernel lets phones send pings this way.
    pub(super) fn can_ping(&self) -> bool {
        match &self.way {
            Way::Sockets(_) => Sockets::can_ping(),
            Way::Tun(_) => true,
        }
    }

    /// A phone has got this address.
    pub(super) fn opened(&self, owner: Supi, session: PduSessionId, address: Ipv4Addr) {
        match &self.way {
            Way::Sockets(sockets) => sockets.opened(owner, session, address),
            // The kernel keeps what it remembers of an address, and docs/run.md says so.
            Way::Tun(_) => {}
        }
    }

    /// Sends a packet of a phone. The network may lose any packet, so nobody hears of errors.
    pub(super) fn send(&self, packet: &[u8], now: Duration) -> Result<(), Refusal> {
        let header = Ipv4Header::decode(packet).ok_or(Refusal::Unsupported)?;
        let host = header.destination;
        // A gNB could take a packet to this port (TS 29.281 §4.4.2.3) for one of the core, and
        // hand what is in it to another phone. Not every gNB is known, so the port is closed
        // everywhere.
        if header.protocol == udp::UDP && header.ports.is_some_and(|(_, to)| to == n3::PORT) {
            return Err(Refusal::Tunnel(host));
        }
        // For each packet, because this machine may have the address by now.
        if !self.doorkeeper.opens(host) {
            return Err(Refusal::Closed(host));
        }
        let sent = match &self.way {
            Way::Sockets(sockets) => sockets.send(packet, now),
            Way::Tun(device) => device.send(packet),
        };
        sent.map_err(|Unsupported| Refusal::Unsupported)
    }

    /// Reads what comes for phones into `inbox` until the core ends. `clock` tells the same time
    /// as in [`Gateway::send`].
    pub(super) fn read(&self, inbox: &Inbox, clock: impl Fn() -> Duration) {
        match &self.way {
            Way::Sockets(sockets) => sockets.read(inbox, clock),
            Way::Tun(device) => device.read(inbox),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddrV4;

    use rusty_core_codec::udp::Datagram;

    use super::*;

    const TCP: u8 = 6;

    #[test]
    fn some_hosts_and_a_port_are_closed() {
        let gateway = Gateway::sockets(vec![Block::one(Ipv4Addr::LOCALHOST)], BTreeSet::new());
        let gateway = gateway.unwrap();
        let send = |ip, port, protocol| {
            let datagram = Datagram {
                source: SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 4000),
                destination: SocketAddrV4::new(ip, port),
                data: b"secrets",
            };
            let mut packet = datagram.encode().unwrap();
            packet[9] = protocol;
            gateway.send(&packet, Duration::ZERO)
        };
        let (open, closed) = (Ipv4Addr::LOCALHOST, Ipv4Addr::new(169, 254, 169, 254));
        for protocol in [TCP, udp::UDP] {
            assert_eq!(send(closed, 80, protocol), Err(Refusal::Closed(closed)));
        }
        assert_eq!(send(open, 80, udp::UDP), Ok(()));
        assert_eq!(send(open, n3::PORT, udp::UDP), Err(Refusal::Tunnel(open)));
        // The same port of TCP is something else.
        assert_eq!(send(open, n3::PORT, TCP), Ok(()));
        assert_eq!(send(open, 80, 132), Err(Refusal::Unsupported));
        let nothing = gateway.send(b"", Duration::ZERO);
        assert_eq!(nothing, Err(Refusal::Unsupported));
    }
}
