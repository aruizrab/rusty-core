//! Puts messages into SCTP packets over IPv6, as they would cross a network.
//!
//! A simulation has no transport below N2 and Xn, so this makes up what the packets
//! need: addresses, tags and numbers. It adds no packets of its own, so there is no
//! handshake and no acknowledgement. The capture looks like one that began when the
//! associations were already up.

use std::collections::BTreeMap;
use std::net::Ipv6Addr;

use rusty_core_node::NodeId;
use rusty_core_sctp::packet::{Builder, COMMON_HEADER_LEN, Chunk, Data};

/// What an interface carries in its associations.
#[derive(Clone, Copy)]
pub(crate) struct Protocol {
    /// Where it listens. It can come from any port, and here it uses the same.
    port: u16,
    /// Its payload protocol identifier.
    identifier: u32,
}

impl Protocol {
    /// Between gNB and AMF (TS 38.412 §7).
    pub(crate) const NGAP: Self = Self {
        port: 38412,
        identifier: 60,
    };
    /// Between two gNBs (TS 38.422 §7).
    pub(crate) const XNAP: Self = Self {
        port: 38422,
        identifier: 61,
    };
}

const IPV6_HEADER: usize = 40;
/// The most that fits in one packet. Only a longer message is split, so that nearly
/// every packet is one message.
const MAX_PART: usize = {
    let part = u16::MAX as usize - COMMON_HEADER_LEN - Data::HEADER_LEN;
    part - part % 4
};

/// The number of an SCTP stream within an association.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stream {
    /// For what concerns no single phone. It needs a stream of its own
    /// (TS 38.412 §7, TS 38.422 §7).
    Common,
    /// For everything about phones.
    Phones,
}

/// All associations of an interface.
pub(crate) struct Associations {
    protocol: Protocol,
    /// By sender and receiver.
    directions: BTreeMap<(NodeId, NodeId), Direction>,
}

/// One direction of an association.
struct Direction {
    /// What the receiver told the sender to put in each packet.
    verification_tag: u32,
    /// Number of the next DATA chunk.
    transmission_number: u32,
    /// Number of the next message, for each [`Stream`].
    sequence_numbers: [u16; 2],
}

impl Associations {
    pub(crate) const fn new(protocol: Protocol) -> Self {
        Self {
            protocol,
            directions: BTreeMap::new(),
        }
    }

    /// The packets that carry a message. There is one, unless the message is longer
    /// than a packet can be, or is empty, which SCTP cannot carry.
    pub(crate) fn packets(
        &mut self,
        from: NodeId,
        to: NodeId,
        stream: Stream,
        message: &[u8],
    ) -> Vec<Vec<u8>> {
        // Any number but zero will do (RFC 9260 §3.3.2).
        let next_tag = u32::try_from(self.directions.len() + 1).unwrap_or(u32::MAX);
        let direction = self.directions.entry((from, to)).or_insert(Direction {
            verification_tag: next_tag,
            transmission_number: 1,
            sequence_numbers: [0; 2],
        });
        let sequence_number = &mut direction.sequence_numbers[stream as usize];
        let parts = message.chunks(MAX_PART);
        let last = parts.len().saturating_sub(1);
        let packets = parts.enumerate().map(|(number, part)| {
            let chunk = Data {
                immediate: false,
                unordered: false,
                begins: number == 0,
                ends: number == last,
                number: direction.transmission_number,
                stream: stream as u16,
                sequence: *sequence_number,
                protocol: self.protocol.identifier,
                payload: part,
            };
            direction.transmission_number = direction.transmission_number.wrapping_add(1);
            packet(self.protocol, [from, to], direction.verification_tag, chunk)
        });
        let packets = packets.collect();
        *sequence_number = sequence_number.wrapping_add(1);
        packets
    }
}

/// The address of a node: its identifier in the range that is reserved for
/// documentation (RFC 3849), so that it belongs to nobody.
pub(crate) fn address(node: NodeId) -> Ipv6Addr {
    const PREFIX: u128 = 0x2001_0db8 << 96;
    Ipv6Addr::from_bits(PREFIX | u128::from(node.as_u64()))
}

fn packet(
    Protocol { port, .. }: Protocol,
    [from, to]: [NodeId; 2],
    verification_tag: u32,
    chunk: Data<'_>,
) -> Vec<u8> {
    let sctp = Builder::new(port, port, verification_tag).with(&Chunk::Data(chunk));
    let sctp = sctp.finish();
    let length = u16::try_from(sctp.len()).expect("a part is at most MAX_PART long");
    let mut packet = Vec::with_capacity(IPV6_HEADER + sctp.len());

    // Version 6 without a traffic class or flow label (RFC 8200 §3).
    packet.extend(0x6000_0000_u32.to_be_bytes());
    packet.extend(length.to_be_bytes());
    packet.extend([132, 64]); // SCTP, and a usual hop limit.
    packet.extend(address(from).octets());
    packet.extend(address(to).octets());
    packet.extend(sctp);
    packet
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: NodeId = NodeId::new(1, 0);
    const B: NodeId = NodeId::new(124, 1);

    #[test]
    fn a_packet_has_every_field_in_its_place() {
        let packets = Associations::new(Protocol::NGAP).packets(A, B, Stream::Phones, &[0xAA; 5]);
        let [packet] = &packets[..] else {
            panic!("{packets:?}")
        };
        let hex = packet.iter().map(|octet| format!("{octet:02x}"));
        let hex = hex.collect::<Vec<_>>().concat();
        let expected = [
            "60000000002484", // 36 octets of protocol 132.
            "40",
            "20010db8000000000000000100000000",
            "20010db8000000000000007c00000001",
            "960c960c00000001",
        ];
        assert!(hex.starts_with(&expected.concat()), "{hex}");
        // Flags for a whole message, 21 octets, stream 1, protocol 60, padding.
        let chunk = "000300150000000100010000 0000003c aaaaaaaaaa 000000".replace(' ', "");
        assert!(hex.ends_with(&chunk), "{hex}");
    }

    /// Reads the tag, the flags, and the numbers of chunk, stream and message.
    fn numbers(packet: &[u8]) -> (u32, u8, u32, u16, u16) {
        let four = |at: usize| u32::from_be_bytes(packet[at..at + 4].try_into().unwrap());
        let two = |at: usize| u16::from_be_bytes(packet[at..at + 2].try_into().unwrap());
        (four(44), packet[53], four(56), two(60), two(62))
    }

    #[test]
    fn each_direction_and_stream_counts_by_itself() {
        let mut associations = Associations::new(Protocol::NGAP);
        let mut send = |from, to, stream| {
            let packets = associations.packets(from, to, stream, &[1]);
            numbers(&packets[0])
        };
        assert_eq!(send(A, B, Stream::Common), (1, 3, 1, 0, 0));
        assert_eq!(send(B, A, Stream::Common), (2, 3, 1, 0, 0));
        assert_eq!(send(A, B, Stream::Phones), (1, 3, 2, 1, 0));
        assert_eq!(send(A, B, Stream::Phones), (1, 3, 3, 1, 1));
        assert_eq!(send(B, A, Stream::Phones), (2, 3, 2, 1, 0));
    }

    #[test]
    fn a_message_longer_than_a_packet_is_split() {
        let mut associations = Associations::new(Protocol::NGAP);
        let message: Vec<u8> = (0..=u8::MAX).cycle().take(2 * MAX_PART + 1).collect();

        let packets = associations.packets(A, B, Stream::Common, &message);

        let numbers: Vec<_> = packets.iter().map(|packet| numbers(packet)).collect();
        assert_eq!(numbers, [(1, 2, 1, 0, 0), (1, 0, 2, 0, 0), (1, 1, 3, 0, 0)]);
        let parts: Vec<u8> = packets.iter().flat_map(|p| p[68..].to_vec()).collect();
        assert_eq!(parts[..message.len()], message);
        assert_eq!(parts[message.len()..], [0; 3]);
    }
}
