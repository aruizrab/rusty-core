//! Pings: echo messages of ICMP (IETF RFC 792) in IPv4 packets.

use alloc::vec::Vec;
use core::net::Ipv4Addr;

use crate::traffic::{Ipv4Header, checksum};

/// The number of ICMP in an IPv4 header (IETF RFC 792).
/// The number of this protocol.
pub const ICMP: u8 = 1;
const IPV4_HEADER: usize = 20;
const ECHO_HEADER: usize = 8;

/// Asks a host to answer, or answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Echo<'a> {
    /// Which of the two.
    pub kind: EchoKind,
    /// Who sent it.
    pub source: Ipv4Addr,
    /// Whom it is for.
    pub destination: Ipv4Addr,
    /// Tells the pings of one sender apart, with the sequence number. An answer has the
    /// same.
    pub identifier: u16,
    /// Number of the ping. An answer has the same.
    pub sequence: u16,
    /// Anything. An answer has the same.
    pub data: &'a [u8],
}

/// What an [`Echo`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EchoKind {
    /// Asks for an answer.
    Request,
    /// The answer.
    Reply,
}

impl<'a> Echo<'a> {
    /// Reads a packet. `None` if it is anything else, damaged, or only a fragment.
    #[must_use]
    pub fn decode(packet: &'a [u8]) -> Option<Self> {
        let header = Ipv4Header::decode(packet)?;
        let words = packet.first()? & 0x0F;
        let (ip, icmp) = packet.split_at_checked(4 * usize::from(words))?;
        // More fragments follow, or the offset of this one.
        let fragment = u16::from_be_bytes([*ip.get(6)?, *ip.get(7)?]) & 0x3FFF;
        let is_whole = fragment == 0 && checksum(ip) == 0 && checksum(icmp) == 0;
        if header.protocol != ICMP || !is_whole {
            return None;
        }
        let ([kind, 0, _, _, i1, i2, s1, s2], data) = icmp.split_first_chunk::<ECHO_HEADER>()?
        else {
            return None;
        };
        Some(Self {
            kind: match kind {
                8 => EchoKind::Request,
                0 => EchoKind::Reply,
                _ => return None,
            },
            source: header.source,
            destination: header.destination,
            identifier: u16::from_be_bytes([*i1, *i2]),
            sequence: u16::from_be_bytes([*s1, *s2]),
            data,
        })
    }

    /// Writes the packet. `None` if the data is too long for one.
    #[must_use]
    pub fn encode(&self) -> Option<Vec<u8>> {
        let length = IPV4_HEADER + ECHO_HEADER + self.data.len();
        let [l1, l2] = u16::try_from(length).ok()?.to_be_bytes();
        let [s1, s2, s3, s4] = self.source.octets();
        let [d1, d2, d3, d4] = self.destination.octets();
        // The bit says not to split the packet, which then needs no number of its own
        // (IETF RFC 6864 §4.1). 64 is a usual limit on hops.
        let ip = |[c1, c2]: [u8; 2]| {
            [
                0x45, 0, l1, l2, 0, 0, 0x40, 0, 64, ICMP, c1, c2, s1, s2, s3, s4, d1, d2, d3, d4,
            ]
        };
        let kind = match self.kind {
            EchoKind::Request => 8,
            EchoKind::Reply => 0,
        };
        let ([i1, i2], [n1, n2]) = (self.identifier.to_be_bytes(), self.sequence.to_be_bytes());
        let icmp = |[c1, c2]: [u8; 2]| {
            let mut message = Vec::from([kind, 0, c1, c2, i1, i2, n1, n2]);
            message.extend(self.data);
            message
        };
        // A checksum is computed with zeros in its place.
        let mut packet = Vec::with_capacity(length);
        packet.extend(ip(checksum(&ip([0; 2])).to_be_bytes()));
        packet.extend(icmp(checksum(&icmp([0; 2])).to_be_bytes()));
        Some(packet)
    }

    /// The answer to a request.
    #[must_use]
    pub const fn reply(self) -> Self {
        Self {
            kind: EchoKind::Reply,
            source: self.destination,
            destination: self.source,
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUEST: Echo<'_> = Echo {
        kind: EchoKind::Request,
        source: Ipv4Addr::new(10, 0, 0, 1),
        destination: Ipv4Addr::new(198, 51, 100, 1),
        identifier: 1,
        sequence: 2,
        data: b"abc",
    };

    /// The checksums come from a separate computation in Python.
    #[test]
    fn a_ping_has_every_field_in_its_place() {
        let expected = [
            0x45, 0, 0, 31, 0, 0, 0x40, 0, 64, 1, 0x06, 0xA9, 10, 0, 0, 1, 198, 51, 100, 1, //
            8, 0, 0x33, 0x9A, 0, 1, 0, 2, b'a', b'b', b'c',
        ];
        assert_eq!(REQUEST.encode().unwrap(), expected);
        assert_eq!(Echo::decode(&expected), Some(REQUEST));
    }

    #[test]
    fn an_answer_goes_back_with_the_same_content() {
        let reply = REQUEST.reply();
        assert_eq!(reply.source, REQUEST.destination);
        assert_eq!(reply.destination, REQUEST.source);
        let octets = reply.encode().unwrap();
        assert_eq!(octets[20], 0);
        assert_eq!(octets[24..], REQUEST.encode().unwrap()[24..]);
        assert_eq!(Echo::decode(&octets), Some(reply));
    }

    #[test]
    fn a_damaged_ping_is_refused() {
        let octets = REQUEST.encode().unwrap();
        for at in 0..octets.len() {
            let mut damaged = octets.clone();
            damaged[at] ^= 0x10;
            assert_eq!(Echo::decode(&damaged), None, "{at}");
            assert_eq!(Echo::decode(&octets[..at]), None, "{at}");
        }
    }

    /// With right checksums.
    #[test]
    fn other_packets_are_refused() {
        let changed = |changes: &[(usize, u8)]| {
            let mut packet = REQUEST.encode().unwrap();
            for &(at, octet) in changes {
                packet[at] = octet;
            }
            for (at, part) in [(10, 0..20), (22, 20..31)] {
                packet[at..at + 2].fill(0);
                let sum = checksum(&packet[part]).to_be_bytes();
                packet[at..at + 2].copy_from_slice(&sum);
            }
            packet
        };
        assert_eq!(Echo::decode(&changed(&[])), Some(REQUEST));
        for (at, octet) in [
            (9, 17),   // UDP.
            (6, 0x20), // The first fragment.
            (7, 1),    // A later one.
            (20, 3),   // Destination unreachable.
            (21, 1),   // A code that echo messages do not have.
        ] {
            assert_eq!(Echo::decode(&changed(&[(at, octet)])), None, "{at}");
        }
    }

    #[test]
    fn data_that_does_not_fit_is_an_error() {
        let with = |length| {
            let data = alloc::vec![0; length];
            Echo {
                data: &data,
                ..REQUEST
            }
            .encode()
            .map(|packet| packet.len())
        };
        assert_eq!(with(65_507), Some(65_535));
        assert_eq!(with(65_508), None);
    }
}
