//! N3: UDP datagrams with the packets of phones (TS 29.281 §4.4.2).

use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::thread;
use std::time::Duration;

use rustix::net::sockopt::{set_socket_recv_buffer_size, socket_recv_buffer_size};
use rusty_core_codec::gtpu::{Message, Packet};
use rusty_core_codec::traffic::TunnelDatagram;
use rusty_core_types::collections::{BTreeMap, BTreeSet};

use super::inbox::Inbox;

/// Where each side receives (TS 29.281 §4.4.2).
pub(super) const PORT: u16 = 2152;
/// How many octets of packets can wait in the kernel, with what it keeps about them. The TCP of a
/// phone can send many at once.
const BURST: usize = 4 * 1024 * 1024;
/// What Linux usually gives when asked for so much. It is enough for one phone
/// (docs/performance.md).
const ENOUGH: usize = 2 * 212_992;
/// How long reading waits before it looks whether the core has ended.
const PATIENCE: Duration = Duration::from_millis(100);

/// The socket.
pub(super) struct Tunnels {
    socket: UdpSocket,
    /// How packets are marked at the moment: the second octet of the IP header.
    marking: u8,
    /// The ports that Echo Requests came from, by the address and the number of the request. The
    /// answers go back there, and not to [`PORT`] (TS 29.281 §4.4.2.2). The core answers in
    /// the order of the requests, so two with the same number are no problem.
    asked_from: BTreeMap<(Ipv4Addr, u16), VecDeque<u16>>,
}

impl Tunnels {
    pub(super) fn open(address: Ipv4Addr) -> io::Result<Self> {
        let socket = UdpSocket::bind((address, PORT))?;
        socket.set_read_timeout(Some(PATIENCE))?;
        // The kernel gives as much of it as its settings allow.
        set_socket_recv_buffer_size(&socket, BURST)?;
        Ok(Self {
            socket,
            marking: 0,
            asked_from: BTreeMap::new(),
        })
    }

    /// How much room there is for bursts, if that is so little that they get lost.
    pub(super) fn little_room(&self) -> Option<usize> {
        too_little(socket_recv_buffer_size(&self.socket).ok()?)
    }

    /// Another handle of the socket, for [`read`].
    pub(super) fn socket(&self) -> io::Result<UdpSocket> {
        self.socket.try_clone()
    }

    /// Looks at a packet before the core gets it.
    pub(super) fn received(&mut self, from: SocketAddrV4, octets: &[u8]) {
        if let Some(number) = echo(octets, &Message::EchoRequest) {
            let ports = self.asked_from.entry((*from.ip(), number)).or_default();
            ports.push_back(from.port());
        }
    }

    /// Sends a packet. The network may lose any packet, so nobody hears of errors.
    pub(super) fn send(&mut self, to: Ipv4Addr, datagram: &TunnelDatagram) {
        let marking = datagram.marking.map_or(0, |dscp| dscp.0 << 2);
        if marking != self.marking
            && rustix::net::sockopt::set_ip_tos(&self.socket, marking).is_ok()
        {
            self.marking = marking;
        }
        let asked_from = echo(&datagram.octets, &Message::EchoResponse).and_then(|number| {
            let ports = self.asked_from.get_mut(&(to, number))?;
            ports.pop_front()
        });
        let port = asked_from.unwrap_or(PORT);
        drop(self.socket.send_to(&datagram.octets, (to, port)));
    }

    /// Forgets who asked, once everything is answered.
    pub(super) fn answered(&mut self) {
        self.asked_from.clear();
    }
}

/// Reads packets into `inbox` until the core ends, only of the allowed addresses if there are
/// some.
pub(super) fn read(socket: &UdpSocket, allowed: Option<&BTreeSet<IpAddr>>, inbox: &Inbox) {
    let is_allowed = |from: Ipv4Addr| allowed.is_none_or(|it| it.contains(&from.into()));
    let mut buffer = vec![0; usize::from(u16::MAX)];
    while inbox.is_open() {
        match socket.recv_from(&mut buffer) {
            Ok((_, SocketAddr::V4(from))) if !is_allowed(*from.ip()) => {
                inbox.refuse_n3(*from.ip());
            }
            Ok((length, SocketAddr::V4(from))) => inbox.add_n3(from, &buffer[..length]),
            Ok((_, SocketAddr::V6(_))) => {}
            Err(error) => {
                let waited = [io::ErrorKind::WouldBlock, io::ErrorKind::TimedOut];
                if !waited.contains(&error.kind()) {
                    thread::sleep(PATIENCE); // It may be over soon.
                }
            }
        }
    }
}

/// The room that was asked for, if it is too little. Linux doubles it, for what it keeps about each
/// packet (socket(7)).
fn too_little(doubled: usize) -> Option<usize> {
    (doubled < ENOUGH).then_some(doubled / 2)
}

/// The number of a packet, if it is this message. A request without one is a mistake
/// (TS 29.281 §5.1), which the UPF answers with 0.
fn echo(octets: &[u8], message: &Message<'_>) -> Option<u16> {
    let packet = Packet::decode(octets).ok()?;
    (packet.message == *message).then_some(packet.sequence.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use rusty_core_types::Teid;

    use crate::run::complaints::Strangers;

    use super::*;

    fn packet(message: Message<'_>, number: u16) -> Vec<u8> {
        let packet = Packet {
            teid: Teid(0),
            sequence: Some(number),
            container: None,
            message,
        };
        packet.encode().unwrap()
    }

    #[test]
    fn little_room_for_bursts_is_noticed() {
        let tunnels = Tunnels::open(Ipv4Addr::new(127, 0, 0, 37)).unwrap();
        // Any machine allows this little.
        set_socket_recv_buffer_size(&tunnels.socket, 4096).unwrap();
        assert_eq!(tunnels.little_room(), Some(4096));
        assert_eq!(too_little(ENOUGH), None);
        assert_eq!(too_little(ENOUGH - 2), Some(ENOUGH / 2 - 1));
    }

    #[test]
    fn only_packets_from_the_list_are_read() {
        let us = Ipv4Addr::new(127, 0, 0, 78);
        let tunnels = Tunnels::open(us).unwrap();
        let socket = tunnels.socket().unwrap();
        let [gnb, stranger] = [[127, 0, 0, 1], [127, 0, 0, 2]].map(Ipv4Addr::from);
        let allowed = [gnb.into()].into();
        let inbox = Inbox::default();
        thread::scope(|scope| {
            scope.spawn(|| read(&socket, Some(&allowed), &inbox));
            for (from, octet) in [(stranger, 1), (gnb, 2)] {
                let sender = UdpSocket::bind((from, 0)).unwrap();
                sender.send_to(&[octet], (us, PORT)).unwrap();
            }
            let content = inbox.take(PATIENCE * 50);
            inbox.end();
            let read: Vec<_> = content.n3.iter().map(|(_, octets)| &octets[..]).collect();
            assert_eq!(read, [[2]]);
            let mut expected = Strangers::default();
            expected.add(stranger.into());
            assert_eq!(content.strangers, expected);
        });
    }

    /// Several programs can share an address, also behind a router that hides them.
    #[test]
    fn each_echo_is_answered_where_it_came_from() {
        let mut tunnels = Tunnels::open(Ipv4Addr::new(127, 0, 0, 77)).unwrap();
        let home = Ipv4Addr::LOCALHOST;
        let radios = [(1, 5), (2, 6), (3, 5), (4, 0)].map(|(id, number)| {
            let socket = UdpSocket::bind((home, 0)).unwrap();
            socket.set_read_timeout(Some(PATIENCE * 50)).unwrap();
            (id, number, socket)
        });
        for (_, number, socket) in &radios {
            let from = SocketAddrV4::new(home, socket.local_addr().unwrap().port());
            let request = match number {
                0 => vec![0x30, 1, 0, 0, 0, 0, 0, 0], // It lacks its number.
                _ => packet(Message::EchoRequest, *number),
            };
            tunnels.received(from, &request);
        }
        for (_, number, _) in &radios {
            let answer = TunnelDatagram::new(packet(Message::EchoResponse, *number));
            tunnels.send(home, &answer);
        }
        for (id, number, socket) in &radios {
            let mut buffer = [0; 100];
            let (length, from) = socket.recv_from(&mut buffer).unwrap();
            let expected = packet(Message::EchoResponse, *number);
            assert_eq!(buffer[..length], expected, "radio {id}");
            assert_eq!(from.port(), PORT);
        }
    }
}
