//! N3: UDP datagrams with the packets of phones (TS 29.281 §4.4.2).

use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::thread;
use std::time::Duration;

use rusty_core_codec::gtpu::{Message, Packet};
use rusty_core_codec::traffic::TunnelDatagram;

use super::inbox::Inbox;

/// Where each side receives (TS 29.281 §4.4.2).
pub(super) const PORT: u16 = 2152;
/// How long reading waits before it looks whether the core has ended.
const PATIENCE: Duration = Duration::from_millis(100);

/// The socket.
pub(super) struct Tunnels {
    socket: UdpSocket,
    /// How packets are marked at the moment: the second octet of the IP header.
    marking: u8,
    /// Where the latest questions came from. Their answers go back there, and not to
    /// [`PORT`] (TS 29.281 §4.4.2.2).
    asked_from: BTreeMap<Ipv4Addr, u16>,
}

impl Tunnels {
    pub(super) fn open(address: Ipv4Addr) -> io::Result<Self> {
        let socket = UdpSocket::bind((address, PORT))?;
        socket.set_read_timeout(Some(PATIENCE))?;
        Ok(Self {
            socket,
            marking: 0,
            asked_from: BTreeMap::new(),
        })
    }

    /// Another handle of the socket, for [`read`].
    pub(super) fn socket(&self) -> io::Result<UdpSocket> {
        self.socket.try_clone()
    }

    /// Looks at a packet before the core gets it.
    pub(super) fn received(&mut self, from: SocketAddrV4, octets: &[u8]) {
        if is(octets, &Message::EchoRequest) {
            self.asked_from.insert(*from.ip(), from.port());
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
        let is_answer = is(&datagram.octets, &Message::EchoResponse);
        let port = match self.asked_from.get(&to) {
            Some(&port) if is_answer => port,
            _ => PORT,
        };
        drop(self.socket.send_to(&datagram.octets, (to, port)));
    }

    /// Forgets who asked, once everything is answered.
    pub(super) fn answered(&mut self) {
        self.asked_from.clear();
    }
}

/// Reads packets into `inbox` until the core ends.
pub(super) fn read(socket: &UdpSocket, inbox: &Inbox) {
    let mut buffer = vec![0; usize::from(u16::MAX)];
    while inbox.is_open() {
        match socket.recv_from(&mut buffer) {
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

fn is(octets: &[u8], message: &Message<'_>) -> bool {
    Packet::decode(octets).is_ok_and(|packet| packet.message == *message)
}
