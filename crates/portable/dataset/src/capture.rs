//! The captures, one for each interface.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::net::Ipv4Addr;

use rusty_core_codec::{
    ngap,
    traffic::{Amount, TunnelDatagram},
};
use rusty_core_node::{EventId, NodeId, Time};

use crate::pcapng::{LinkType, PcapngWriter};
use crate::sctp::{Associations, Stream, address};
use crate::udp;

/// Writes every NGAP message once, when it is sent.
pub(crate) struct N2Capture<W> {
    file: PcapngWriter<W>,
    associations: Associations,
    /// The nodes whose names are in the file.
    named: BTreeSet<NodeId>,
}

impl<W: Write> N2Capture<W> {
    pub(crate) fn new(out: W) -> io::Result<Self> {
        Ok(Self {
            file: PcapngWriter::new(out, "n2", LinkType::Ipv6)?,
            associations: Associations::default(),
            named: BTreeSet::new(),
        })
    }

    /// Adds a message. `octets` must hold no keys.
    pub(crate) fn sent(
        &mut self,
        (time, event): (Time, EventId),
        [from, to]: [NodeId; 2],
        octets: &[u8],
        name: impl Fn(NodeId) -> String,
    ) -> io::Result<()> {
        for node in [from, to] {
            if self.named.insert(node) {
                self.file.name(address(node).into(), &name(node))?;
            }
        }
        let stream = match ngap::Message::decode(octets) {
            Ok(received) if received.message.is_ue_associated() => Stream::Phones,
            Ok(_) | Err(_) => Stream::Common,
        };
        let packets = self.associations.packets(from, to, stream, octets);
        // A message in several packets has its number at the first.
        let numbers = std::iter::once(Some(event)).chain(std::iter::repeat(None));
        for (packet, number) in packets.iter().zip(numbers) {
            self.file.packet(time, number, None, packet)?;
        }
        Ok(())
    }

    pub(crate) fn into_inner(self) -> W {
        self.file.into_inner()
    }
}

/// Writes every message of an interface over UDP once, when it is sent.
pub(crate) struct UdpCapture<W> {
    file: PcapngWriter<W>,
    port: u16,
    /// The nodes whose names are in the file.
    named: BTreeSet<NodeId>,
}

impl<W: Write> UdpCapture<W> {
    /// `port` is where the protocol of this interface listens.
    pub(crate) fn new(out: W, interface: &str, port: u16) -> io::Result<Self> {
        Ok(Self {
            file: PcapngWriter::new(out, interface, LinkType::Ipv4)?,
            port,
            named: BTreeSet::new(),
        })
    }

    /// Adds a message. Both nodes need an address.
    pub(crate) fn sent(
        &mut self,
        (time, event): (Time, EventId),
        [from, to]: [NodeId; 2],
        TunnelDatagram {
            octets,
            marking,
            stands_for,
        }: &TunnelDatagram,
        addresses: &BTreeMap<NodeId, Ipv4Addr>,
        name: impl Fn(NodeId) -> String,
    ) -> io::Result<()> {
        let address = |node| {
            let error = || io::Error::other(format!("{} has no address", name(node)));
            addresses.get(&node).copied().ok_or_else(error)
        };
        let ends = [address(from)?, address(to)?];
        for (node, address) in [from, to].into_iter().zip(ends) {
            if self.named.insert(node) {
                self.file.name(address.into(), &name(node))?;
            }
        }
        let packet = udp::packet(ends, self.port, *marking, octets)?;
        // One that stands for a single packet is that packet.
        let others = stands_for.filter(|amount| amount.packets != 1);
        let comment = others.map(|Amount { packets, octets }| {
            format!("stands for {packets} packets with {octets} octets")
        });
        let comment = comment.as_deref();
        self.file.packet(time, Some(event), comment, &packet)
    }

    pub(crate) fn into_inner(self) -> W {
        self.file.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A packet identifier must not repeat, but every packet has the time.
    #[test]
    fn only_the_first_packet_of_a_split_message_names_its_event() {
        let mut capture = N2Capture::new(Vec::new()).unwrap();
        let nodes = [NodeId::new(1, 0), NodeId::new(2, 0)];
        let event = EventId::default();
        let octets = vec![0xAB; 2 * usize::from(u16::MAX)];

        let when = (Time::ZERO, event);
        capture
            .sent(when, nodes, &octets, |_| "node".to_owned())
            .unwrap();

        // The option epb_packetid: its code, its length and the number.
        let id = [&[5, 0, 8, 0][..], &event.as_u64().to_le_bytes()].concat();
        let file = capture.into_inner();
        let count = |text: &[u8]| file.windows(text.len()).filter(|at| *at == text).count();
        assert_eq!(count(&id), 1);
        // The ports, at the start of each SCTP packet.
        assert_eq!(count(&[0x96, 0x0C, 0x96, 0x0C]), 3);
    }
}
