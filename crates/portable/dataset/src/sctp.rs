//! Puts messages into SCTP packets over IPv6, as they would cross a network.
//!
//! A simulation has no transport below N2, so this makes up what the packets
//! need: addresses, tags and numbers. It adds no packets of its own, so there is no
//! handshake and no acknowledgement. The capture looks like one that began when the
//! associations were already up.

use std::collections::BTreeMap;
use std::net::Ipv6Addr;

use rusty_core_node::NodeId;

/// The port on which an AMF listens (TS 38.412 §7). A gNB can send from any port, and
/// here it uses the same.
const NGAP_PORT: u16 = 38412;
/// The payload protocol identifier of NGAP (TS 38.412 §7).
const NGAP_PROTOCOL: u32 = 60;

const IPV6_HEADER: usize = 40;
const COMMON_HEADER: usize = 12;
const DATA_HEADER: usize = 16;
/// The most that fits in one packet. Only a longer message is split, so that nearly
/// every packet is one message.
const MAX_PART: usize = {
    let part = u16::MAX as usize - COMMON_HEADER - DATA_HEADER;
    part - part % 4
};

/// The number of an SCTP stream within an association.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stream {
    /// For what concerns no single phone. It needs a stream of its own
    /// (TS 38.412 §7).
    Common,
    /// For everything about phones.
    Phones,
}

/// All associations of a run.
#[derive(Default)]
pub(crate) struct Associations {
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
            let chunk = DataChunk {
                is_first: number == 0,
                is_last: number == last,
                transmission_number: direction.transmission_number,
                stream,
                sequence_number: *sequence_number,
                part,
            };
            direction.transmission_number = direction.transmission_number.wrapping_add(1);
            packet(from, to, direction.verification_tag, &chunk)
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

/// A DATA chunk (RFC 9260 §3.3.1).
struct DataChunk<'a> {
    is_first: bool,
    is_last: bool,
    transmission_number: u32,
    stream: Stream,
    sequence_number: u16,
    /// At most [`MAX_PART`] octets.
    part: &'a [u8],
}

fn packet(from: NodeId, to: NodeId, verification_tag: u32, chunk: &DataChunk<'_>) -> Vec<u8> {
    let padded = chunk.part.len().next_multiple_of(4);
    let sctp_length = COMMON_HEADER + DATA_HEADER + padded;
    let mut packet = Vec::with_capacity(IPV6_HEADER + sctp_length);

    // Version 6 without a traffic class or flow label (RFC 8200 §3).
    packet.extend(0x6000_0000_u32.to_be_bytes());
    packet.extend(length(sctp_length));
    packet.extend([132, 64]); // SCTP, and a usual hop limit.
    packet.extend(address(from).octets());
    packet.extend(address(to).octets());

    packet.extend(NGAP_PORT.to_be_bytes());
    packet.extend(NGAP_PORT.to_be_bytes());
    packet.extend(verification_tag.to_be_bytes());
    let checksum_at = packet.len();
    packet.extend([0; 4]);

    let flags = u8::from(chunk.is_first) << 1 | u8::from(chunk.is_last);
    packet.extend([0, flags]);
    packet.extend(length(DATA_HEADER + chunk.part.len()));
    packet.extend(chunk.transmission_number.to_be_bytes());
    packet.extend((chunk.stream as u16).to_be_bytes());
    packet.extend(chunk.sequence_number.to_be_bytes());
    packet.extend(NGAP_PROTOCOL.to_be_bytes());
    packet.extend(chunk.part);
    packet.resize(IPV6_HEADER + sctp_length, 0);

    let checksum = crc32c(&packet[IPV6_HEADER..]).to_le_bytes();
    packet[checksum_at..checksum_at + 4].copy_from_slice(&checksum);
    packet
}

fn length(octets: usize) -> [u8; 2] {
    u16::try_from(octets)
        .expect("a part is at most MAX_PART long")
        .to_be_bytes()
}

/// The checksum of SCTP (RFC 9260 Appendix A), sent with its lowest octet first.
fn crc32c(octets: &[u8]) -> u32 {
    let crc = octets.iter().fold(u32::MAX, |crc, &octet| {
        let [low, ..] = crc.to_le_bytes();
        CRC32C[usize::from(low ^ octet)] ^ (crc >> 8)
    });
    !crc
}

/// What each value of an octet does to the checksum.
const CRC32C: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < table.len() {
        #[expect(clippy::cast_possible_truncation, reason = "less than 256")]
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            // The polynomial 0x1EDC6F41 with its bits reversed.
            crc = (crc >> 1) ^ (0x82F6_3B78 * (crc & 1));
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

#[cfg(test)]
mod tests {
    use super::*;

    const A: NodeId = NodeId::new(1, 0);
    const B: NodeId = NodeId::new(124, 1);

    /// Test data of RFC 3720 §B.4, and the usual check value of this CRC.
    #[test]
    fn the_checksum_matches_published_values() {
        assert_eq!(crc32c(&[0; 32]), 0x8A91_36AA);
        assert_eq!(crc32c(&[0xFF; 32]), 0x62A8_AB43);
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    #[test]
    fn a_packet_has_every_field_in_its_place() {
        let packets = Associations::default().packets(A, B, Stream::Phones, &[0xAA; 5]);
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
        let mut associations = Associations::default();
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
        let mut associations = Associations::default();
        let message: Vec<u8> = (0..=u8::MAX).cycle().take(2 * MAX_PART + 1).collect();

        let packets = associations.packets(A, B, Stream::Common, &message);

        let numbers: Vec<_> = packets.iter().map(|packet| numbers(packet)).collect();
        assert_eq!(numbers, [(1, 2, 1, 0, 0), (1, 0, 2, 0, 0), (1, 1, 3, 0, 0)]);
        let parts: Vec<u8> = packets.iter().flat_map(|p| p[68..].to_vec()).collect();
        assert_eq!(parts[..message.len()], message);
        assert_eq!(parts[message.len()..], [0; 3]);
    }
}
