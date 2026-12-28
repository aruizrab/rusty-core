//! Pings: echo messages of ICMP (IETF RFC 792) in IPv4 packets, and of `ICMPv6` (IETF
//! RFC 4443 §4) in IPv6 packets.

use alloc::vec::Vec;
use core::net::IpAddr;

use crate::traffic::{HOPS, IpHeader, checksum, covering_sum, start_packet};

/// The number of ICMP in an IPv4 header (IETF RFC 792).
pub const ICMP: u8 = 1;
/// The number of `ICMPv6` in an IPv6 header (IETF RFC 4443 §1).
pub const ICMP_V6: u8 = 58;
const ECHO_HEADER: usize = 8;

/// Asks a host to answer, or answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Echo<'a> {
    /// Which of the two.
    pub kind: EchoKind,
    /// Who sent it.
    pub source: IpAddr,
    /// Whom it is for. It has the same version of IP as the source.
    pub destination: IpAddr,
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
        let (header, icmp) = IpHeader::receive(packet)?;
        let addresses = (header.source, header.destination);
        let ([kind, 0, _, _, i1, i2, s1, s2], data) = icmp.split_first_chunk::<ECHO_HEADER>()?
        else {
            return None;
        };
        let kind = match (header.protocol, *kind) {
            (ICMP, 8) | (ICMP_V6, 128) => EchoKind::Request,
            (ICMP, 0) | (ICMP_V6, 129) => EchoKind::Reply,
            _ => return None,
        };
        if header.protocol != protocol_of(header.source) || icmp_sum(addresses, icmp)? != 0 {
            return None;
        }
        Some(Self {
            kind,
            source: header.source,
            destination: header.destination,
            identifier: u16::from_be_bytes([*i1, *i2]),
            sequence: u16::from_be_bytes([*s1, *s2]),
            data,
        })
    }

    /// Writes the packet. `None` if the data is too long for one, or the addresses have different
    /// versions.
    #[must_use]
    pub fn encode(&self) -> Option<Vec<u8>> {
        let addresses = (self.source, self.destination);
        let kind = match (self.kind, self.source) {
            (EchoKind::Request, IpAddr::V4(_)) => 8,
            (EchoKind::Reply, IpAddr::V4(_)) => 0,
            (EchoKind::Request, IpAddr::V6(_)) => 128,
            (EchoKind::Reply, IpAddr::V6(_)) => 129,
        };
        let ([i1, i2], [n1, n2]) = (self.identifier.to_be_bytes(), self.sequence.to_be_bytes());
        let mut icmp = Vec::with_capacity(ECHO_HEADER + self.data.len());
        icmp.extend([kind, 0, 0, 0, i1, i2, n1, n2]);
        icmp.extend(self.data);
        send_icmp(addresses, icmp, HOPS)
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

/// The one of the two that goes with an address.
const fn protocol_of(address: IpAddr) -> u8 {
    match address {
        IpAddr::V4(_) => ICMP,
        IpAddr::V6(_) => ICMP_V6,
    }
}

/// The checksum of a message, which is 0 if it contains the right one. Only that of `ICMPv6` covers
/// the addresses (IETF RFC 4443 §2.3).
pub(crate) fn icmp_sum(addresses: (IpAddr, IpAddr), message: &[u8]) -> Option<u16> {
    let length = u16::try_from(message.len()).ok()?;
    Some(match addresses.0 {
        IpAddr::V4(_) => checksum(message),
        IpAddr::V6(_) => covering_sum(addresses, (ICMP_V6, length), message),
    })
}

/// Writes a packet with a message, which has zeros in the place of its checksum. `None` if it is
/// too long, or if the addresses have different versions.
pub(crate) fn send_icmp(
    addresses: (IpAddr, IpAddr),
    mut message: Vec<u8>,
    hops: u8,
) -> Option<Vec<u8>> {
    let protocol = protocol_of(addresses.0);
    let mut packet = start_packet(addresses, (protocol, message.len()), hops)?;
    let sum = icmp_sum(addresses, &message)?.to_be_bytes();
    message.get_mut(2..4)?.copy_from_slice(&sum);
    packet.append(&mut message);
    Some(packet)
}

#[cfg(test)]
mod tests {
    use core::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    const REQUEST: Echo<'_> = Echo {
        kind: EchoKind::Request,
        source: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
        destination: IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)),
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
    fn a_ping_can_be_in_ipv6() {
        let phone = Ipv6Addr::new(0x2001, 0xDB8, 0xA00, 1, 0, 0, 0, 2);
        let host = Ipv6Addr::new(0x2001, 0xDB8, 0xC633, 0x6401, 0, 0, 0, 1);
        let request = Echo {
            source: phone.into(),
            destination: host.into(),
            ..REQUEST
        };
        let mut expected = Vec::from([0x60, 0, 0, 0, 0, 11, 58, 64]);
        expected.extend(phone.octets());
        expected.extend(host.octets());
        // The checksum comes from a separate computation in Python.
        expected.extend([128, 0, 0x2B, 0xA9, 0, 1, 0, 2, b'a', b'b', b'c']);
        assert_eq!(request.encode().unwrap(), expected);
        assert_eq!(Echo::decode(&expected), Some(request));
        for at in 40..expected.len() {
            let mut damaged = expected.clone();
            damaged[at] ^= 0x10;
            assert_eq!(Echo::decode(&damaged), None, "{at}");
        }

        let reply = request.reply().encode().unwrap();
        assert_eq!(reply[40], 129);
        assert_eq!(Echo::decode(&reply), Some(request.reply()));
        // There is no packet between the two versions.
        let mixed = Echo {
            source: REQUEST.source,
            ..request
        };
        assert_eq!(mixed.encode(), None);
        // The message of one version in a packet of the other.
        let addresses = (REQUEST.source, REQUEST.destination);
        let mut message = Vec::from([128, 0, 0, 0, 0, 1, 0, 2]);
        let sum = checksum(&message).to_be_bytes();
        message[2..4].copy_from_slice(&sum);
        let mut packet = start_packet(addresses, (ICMP_V6, 8), HOPS).unwrap();
        packet.extend(message);
        assert_eq!(Echo::decode(&packet), None);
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
