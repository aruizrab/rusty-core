//! The captures, one for each interface.

use std::io::{self, Write};
use std::net::Ipv4Addr;

use rusty_core_codec::{
    pfcp::{Dscp, delivery::Datagram},
    traffic::{Amount, TunnelDatagram},
};
use rusty_core_node::{EventId, NodeId, Time};
use rusty_core_setup::{outside_address, signaling_address as address};
use rusty_core_types::collections::{BTreeMap, BTreeSet};

use crate::pcapng::{LinkType, PcapngWriter};
use crate::sctp::{Associations, Protocol, Stream};
use crate::udp;

/// Writes every message between phones and the AMF once, when it crosses the radio.
pub(crate) struct N1Capture<W> {
    file: PcapngWriter<W>,
    /// How many messages it has. One can take several packets.
    messages: u64,
    /// The nodes whose names are in the file.
    named: BTreeSet<NodeId>,
}

impl<W: Write> N1Capture<W> {
    /// The messages as they are sent.
    pub(crate) fn new(out: W) -> io::Result<Self> {
        Self::with(out, "n1", None)
    }

    /// A copy without encryption, which has to say so.
    pub(crate) fn decrypted(out: W) -> io::Result<Self> {
        let comment = "A decrypted copy of N1, not what was sent. A comment at each message that \
                       differs says how it was sent.";
        Self::with(out, "n1-decrypted", Some(comment))
    }

    fn with(out: W, interface: &str, comment: Option<&str>) -> io::Result<Self> {
        Ok(Self {
            file: PcapngWriter::new(out, interface, LinkType::ExportedPdu, comment)?,
            messages: 0,
            named: BTreeSet::new(),
        })
    }

    /// Adds a NAS message.
    ///
    /// Nothing that Wireshark knows carries such a message over a network, except for N2. So it
    /// gets a header that tells Wireshark how to read it, with addresses to show, as in files that
    /// Wireshark exports.
    pub(crate) fn sent(
        &mut self,
        (time, event): (Time, EventId),
        [from, to]: [NodeId; 2],
        octets: &[u8],
        comment: Option<&str>,
        name: impl Fn(NodeId) -> String,
    ) -> io::Result<()> {
        for node in [from, to] {
            if self.named.insert(node) {
                self.file.name(address(node).into(), &name(node))?;
            }
        }
        let [from, to] = [from, to].map(|node| address(node).octets());
        // The tags of wsutil/exported_pdu_tlvs.h in Wireshark: the dissector, both addresses and the
        // end. The length of a value has to be a multiple of four, which it is for all of these.
        let mut packet = Vec::with_capacity(56 + octets.len());
        for (tag, value) in [
            (12_u16, &b"nas-5gs\0"[..]),
            (22, &from),
            (23, &to),
            (0, &[]),
        ] {
            let length = u16::try_from(value.len()).expect("only short values are written");
            packet.extend(tag.to_be_bytes());
            packet.extend(length.to_be_bytes());
            packet.extend(value);
        }
        packet.extend(octets);
        self.messages += 1;
        self.file.packet(time, Some(event), comment, &packet)
    }

    pub(crate) const fn messages(&self) -> u64 {
        self.messages
    }

    pub(crate) fn into_inner(self) -> W {
        self.file.into_inner()
    }
}

/// Writes every message of an interface over SCTP once, when it is sent.
pub(crate) struct SctpCapture<W> {
    file: PcapngWriter<W>,
    /// How many messages it has. One can take several packets.
    messages: u64,
    associations: Associations,
    /// The nodes whose names are in the file.
    named: BTreeSet<NodeId>,
}

impl<W: Write> SctpCapture<W> {
    pub(crate) fn new(out: W, interface: &str, protocol: Protocol) -> io::Result<Self> {
        Ok(Self {
            file: PcapngWriter::new(out, interface, LinkType::Ipv6, None)?,
            associations: Associations::new(protocol),
            messages: 0,
            named: BTreeSet::new(),
        })
    }

    /// Adds a message. `octets` must hold no keys.
    pub(crate) fn sent(
        &mut self,
        (time, event): (Time, EventId),
        [from, to]: [NodeId; 2],
        (octets, stream): (&[u8], Stream),
        name: impl Fn(NodeId) -> String,
    ) -> io::Result<()> {
        for node in [from, to] {
            if self.named.insert(node) {
                self.file.name(address(node).into(), &name(node))?;
            }
        }
        let packets = self.associations.packets(from, to, stream, octets);
        // A message in several packets has its number at the first.
        let numbers = std::iter::once(Some(event)).chain(std::iter::repeat(None));
        for (packet, number) in packets.iter().zip(numbers) {
            self.file.packet(time, number, None, packet)?;
        }
        self.messages += 1;
        Ok(())
    }

    pub(crate) const fn messages(&self) -> u64 {
        self.messages
    }

    pub(crate) fn into_inner(self) -> W {
        self.file.into_inner()
    }
}

/// A message for a [`UdpCapture`].
pub(crate) struct UdpMessage<'a> {
    octets: &'a [u8],
    /// The marking of its packet.
    marking: Option<Dscp>,
    comment: Option<String>,
}

impl<'a> From<&'a TunnelDatagram> for UdpMessage<'a> {
    fn from(datagram: &'a TunnelDatagram) -> Self {
        // One that stands for a single packet is that packet.
        let others = datagram
            .stands_for
            .filter(|example| example.amount.packets != 1);
        Self {
            octets: &datagram.octets,
            marking: datagram.marking,
            comment: others.map(|example| {
                let Amount { packets, octets } = example.amount;
                format!("stands for {packets} packets with {octets} octets")
            }),
        }
    }
}

impl<'a> From<&'a Datagram> for UdpMessage<'a> {
    fn from(Datagram(octets): &'a Datagram) -> Self {
        Self {
            octets,
            marking: None,
            comment: None,
        }
    }
}

/// Writes every message of an interface over UDP once, when it is sent.
pub(crate) struct UdpCapture<W> {
    file: PcapngWriter<W>,
    /// How many messages it has. One can take several packets.
    messages: u64,
    port: u16,
    /// The nodes whose names are in the file.
    named: BTreeSet<NodeId>,
}

impl<W: Write> UdpCapture<W> {
    /// `port` is where the protocol of this interface listens.
    pub(crate) fn new(out: W, interface: &str, port: u16) -> io::Result<Self> {
        Ok(Self {
            file: PcapngWriter::new(out, interface, LinkType::Ipv4, None)?,
            port,
            messages: 0,
            named: BTreeSet::new(),
        })
    }

    /// Adds a message. Both nodes need an address.
    pub(crate) fn sent(
        &mut self,
        (time, event): (Time, EventId),
        [from, to]: [NodeId; 2],
        message: UdpMessage<'_>,
        addresses: &BTreeMap<NodeId, Ipv4Addr>,
        name: impl Fn(NodeId) -> String,
    ) -> io::Result<()> {
        let address = |node| {
            let error = || io::Error::other(format!("{} has no address", name(node)));
            let known = addresses.get(&node).copied();
            known.or_else(|| outside_address(node)).ok_or_else(error)
        };
        let ends = [address(from)?, address(to)?];
        for (node, address) in [from, to].into_iter().zip(ends) {
            if self.named.insert(node) {
                self.file.name(address.into(), &name(node))?;
            }
        }
        let UdpMessage {
            octets,
            marking,
            comment,
        } = message;
        let packet = udp::packet(ends, self.port, marking, octets)?;
        self.messages += 1;
        self.file
            .packet(time, Some(event), comment.as_deref(), &packet)
    }

    pub(crate) const fn messages(&self) -> u64 {
        self.messages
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
        let mut capture = SctpCapture::new(Vec::new(), "n2", Protocol::NGAP).unwrap();
        let nodes = [NodeId::new(1, 0), NodeId::new(2, 0)];
        let event = EventId::default();
        let octets = vec![0xAB; 2 * usize::from(u16::MAX)];

        let when = (Time::ZERO, event);
        capture
            .sent(when, nodes, (&octets, Stream::Common), |_| {
                "node".to_owned()
            })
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
