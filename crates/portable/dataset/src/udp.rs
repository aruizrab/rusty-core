//! Puts messages into UDP datagrams over IPv4, as they would cross a network.

use std::io;
use std::net::Ipv4Addr;

use rusty_core_codec::{pfcp::Dscp, traffic::checksum};

const IPV4_HEADER: usize = 20;
const UDP_HEADER: usize = 8;
const UDP: u8 = 17;

/// A packet with one datagram. Both ends use the same port.
///
/// # Errors
///
/// If the message does not fit into a packet.
pub(crate) fn packet(
    [from, to]: [Ipv4Addr; 2],
    port: u16,
    marking: Option<Dscp>,
    message: &[u8],
) -> io::Result<Vec<u8>> {
    let too_long = |_| {
        let error = "a message is too long for a UDP datagram";
        io::Error::new(io::ErrorKind::InvalidInput, error)
    };
    let udp_length = UDP_HEADER + message.len();
    let length = u16::try_from(IPV4_HEADER + udp_length).map_err(too_long)?;
    let udp_length = u16::try_from(udp_length).map_err(too_long)?;

    // The six bits of the marking come first in their octet (IETF RFC 2474 §3).
    let traffic_class = marking.map_or(0, |marking| marking.0 << 2);
    let mut header = Vec::with_capacity(usize::from(length));
    header.extend([0x45, traffic_class]);
    header.extend(length.to_be_bytes());
    // Not a fragment, and nobody may make it one, so it needs no number
    // (IETF RFC 6864 §4.1).
    header.extend([0, 0, 0x40, 0]);
    header.extend([64, UDP, 0, 0]);
    header.extend(from.octets());
    header.extend(to.octets());
    let sum = checksum(&header).to_be_bytes();
    header[10..12].copy_from_slice(&sum);

    let mut datagram = Vec::with_capacity(usize::from(udp_length));
    datagram.extend(port.to_be_bytes());
    datagram.extend(port.to_be_bytes());
    datagram.extend(udp_length.to_be_bytes());
    datagram.extend([0; 2]);
    datagram.extend(message);

    // The checksum also covers some fields of the IP header (IETF RFC 768).
    let mut covered = Vec::with_capacity(12 + datagram.len());
    covered.extend(from.octets());
    covered.extend(to.octets());
    covered.extend([0, UDP]);
    covered.extend(udp_length.to_be_bytes());
    covered.extend(&datagram);
    let sum = match checksum(&covered) {
        0 => u16::MAX, // Zero would mean that there is no checksum.
        sum => sum,
    };
    datagram[6..8].copy_from_slice(&sum.to_be_bytes());

    header.extend(datagram);
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENDS: [Ipv4Addr; 2] = [Ipv4Addr::new(10, 128, 0, 1), Ipv4Addr::new(172, 16, 0, 2)];

    fn covered_by_udp(packet: &[u8]) -> Vec<u8> {
        let length = u16::try_from(packet.len() - IPV4_HEADER).unwrap();
        let end = [&[0, UDP][..], &length.to_be_bytes(), &packet[20..]].concat();
        [&packet[12..20], &end].concat()
    }

    /// `check-capture.sh` has Wireshark check the checksums too.
    #[test]
    fn a_packet_has_every_field_in_its_place() {
        let packet = packet(ENDS, 2152, Some(Dscp(46)), &[0xAA; 3]).unwrap();
        assert_eq!(packet[..10], [0x45, 0xB8, 0, 31, 0, 0, 0x40, 0, 64, 17]);
        assert_eq!(packet[12..20], [10, 128, 0, 1, 172, 16, 0, 2]);
        assert_eq!(packet[20..26], [8, 104, 8, 104, 0, 11]);
        assert_eq!(packet[28..], [0xAA; 3]);
        assert_eq!(checksum(&packet[..20]), 0);
        assert_eq!(checksum(&covered_by_udp(&packet)), 0);
    }

    #[test]
    fn a_checksum_is_never_missing() {
        let with = |message: u16| packet(ENDS, 2152, None, &message.to_be_bytes()).unwrap();
        let sum = |packet: &[u8]| u16::from_be_bytes([packet[26], packet[27]]);
        // A message with the checksum of an empty one makes the sum zero.
        let packet = with(sum(&with(0)));
        assert_eq!(sum(&packet), u16::MAX);
        assert_eq!(checksum(&covered_by_udp(&packet)), 0);
    }

    #[test]
    fn a_message_that_does_not_fit_is_an_error() {
        let longest = usize::from(u16::MAX) - IPV4_HEADER - UDP_HEADER;
        assert!(packet(ENDS, 2152, None, &vec![0; longest]).is_ok());
        for length in [longest + 1, longest + 100] {
            let error = packet(ENDS, 2152, None, &vec![0; length]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
    }
}
