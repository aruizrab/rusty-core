//! UDP (IETF RFC 768) in IP packets.

use alloc::vec::Vec;
use core::net::SocketAddr;

use crate::traffic::{HOPS, IpHeader, covering_sum, start_packet};

/// The number of UDP in an IP header.
pub const UDP: u8 = 17;
const UDP_HEADER: usize = 8;

/// A whole datagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Datagram<'a> {
    /// Who sent it.
    pub source: SocketAddr,
    /// Whom it is for. It has the same version of IP as the source.
    pub destination: SocketAddr,
    /// What it carries.
    pub data: &'a [u8],
}

impl<'a> Datagram<'a> {
    /// Reads a packet. `None` if it is anything else, damaged, or only a fragment.
    #[must_use]
    pub fn decode(packet: &'a [u8]) -> Option<Self> {
        let (header, udp) = IpHeader::receive(packet)?;
        let ([_, _, _, _, l1, l2, c1, c2], data) = udp.split_first_chunk::<UDP_HEADER>()?;
        // A sender can leave the checksum out, but not with IPv6 (IETF RFC 8200 §8.1).
        let is_unchecked = [*c1, *c2] == [0; 2] && header.source.is_ipv4();
        let length = u16::from_be_bytes([*l1, *l2]);
        let addresses = (header.source, header.destination);
        let is_whole = usize::from(length) == udp.len()
            && (is_unchecked || covering_sum(addresses, (UDP, length), udp) == 0);
        if header.protocol != UDP || !is_whole {
            return None;
        }
        let (from, to) = header.ports?;
        Some(Self {
            source: SocketAddr::new(header.source, from),
            destination: SocketAddr::new(header.destination, to),
            data,
        })
    }

    /// Writes the packet. `None` if the data is too long for one, or the addresses have different
    /// versions.
    #[must_use]
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut packet = self.start(self.data.len())?;
        packet.extend(self.data);
        Some(packet)
    }

    /// Writes the packet without its data. More data than there is in `self` can follow, up to
    /// `length`, if it is all zeros.
    pub(crate) fn start(&self, length: usize) -> Option<Vec<u8>> {
        let length = UDP_HEADER + length;
        let addresses = (self.source.ip(), self.destination.ip());
        let mut packet = start_packet(addresses, (UDP, length), HOPS)?;
        let length = u16::try_from(length).ok()?;
        let [p1, p2] = self.source.port().to_be_bytes();
        let [q1, q2] = self.destination.port().to_be_bytes();
        let [u1, u2] = length.to_be_bytes();
        // A checksum is computed with zeros in its place.
        let mut udp = Vec::with_capacity(UDP_HEADER + self.data.len());
        udp.extend([p1, p2, q1, q2, u1, u2, 0, 0]);
        udp.extend(self.data);
        let sum = sent_sum(covering_sum(addresses, (UDP, length), &udp));
        packet.extend([p1, p2, q1, q2, u1, u2]);
        packet.extend(sum.to_be_bytes());
        Some(packet)
    }
}

/// How to send a checksum: 0 would mean that there is none.
const fn sent_sum(sum: u16) -> u16 {
    match sum {
        0 => u16::MAX,
        sum => sum,
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use core::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use super::*;

    const DATAGRAM: Datagram<'_> = Datagram {
        source: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 40_000),
        destination: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)), 53),
        data: b"abc",
    };

    /// The checksums come from a separate computation in Python.
    #[test]
    fn a_datagram_has_every_field_in_its_place() {
        let expected = [
            0x45, 0, 0, 31, 0, 0, 0x40, 0, 64, 17, 0x06, 0x99, 10, 0, 0, 1, 198, 51, 100,
            1, //
            0x9C, 0x40, 0, 53, 0, 11, 0x6A, 0xCA, b'a', b'b', b'c',
        ];
        assert_eq!(DATAGRAM.encode().unwrap(), expected);
        assert_eq!(Datagram::decode(&expected), Some(DATAGRAM));
        // Without a checksum.
        let mut unchecked = expected;
        unchecked[26..28].fill(0);
        assert_eq!(Datagram::decode(&unchecked), Some(DATAGRAM));
    }

    #[test]
    fn a_datagram_can_be_in_ipv6() {
        let phone = Ipv6Addr::new(0x2001, 0xDB8, 0xA00, 1, 0, 0, 0, 2);
        let host = Ipv6Addr::new(0x2001, 0xDB8, 0xC633, 0x6401, 0, 0, 0, 1);
        let datagram = Datagram {
            source: SocketAddr::new(phone.into(), 40_000),
            destination: SocketAddr::new(host.into(), 53),
            ..DATAGRAM
        };
        let packet = datagram.encode().unwrap();
        let mut expected = vec![0x60, 0, 0, 0, 0, 11, 17, 64];
        expected.extend(phone.octets());
        expected.extend(host.octets());
        // The checksum comes from a separate computation in Python.
        expected.extend([0x9C, 0x40, 0, 53, 0, 11, 0x0F, 0x55, b'a', b'b', b'c']);
        assert_eq!(packet, expected);
        assert_eq!(Datagram::decode(&packet), Some(datagram));
        // Here, it cannot be left out.
        expected[46..48].fill(0);
        assert_eq!(Datagram::decode(&expected), None);
        // There is no packet between the two versions.
        let mixed = Datagram {
            source: DATAGRAM.source,
            ..datagram
        };
        assert_eq!(mixed.encode(), None);
    }

    /// 0 would say that there is no checksum, so the other way to write 0 is sent.
    #[test]
    fn a_checksum_of_zero_is_sent_as_ones() {
        let with = |data| Datagram { data, ..DATAGRAM }.encode().unwrap();
        // The checksum itself, as data, makes the sum of all complete.
        let without = with(&[0; 2]);
        let packet = with(&without[26..28]);
        assert_eq!(packet[26..28], [0xFF; 2]);
        assert!(Datagram::decode(&packet).is_some());
    }

    #[test]
    fn a_datagram_has_a_longest_length() {
        let longest = vec![0; 65_535 - 28];
        let packet = Datagram {
            data: &longest,
            ..DATAGRAM
        }
        .encode()
        .unwrap();
        assert_eq!(Datagram::decode(&packet).unwrap().data, longest);
        let too_long = vec![0; 65_535 - 27];
        assert_eq!(
            Datagram {
                data: &too_long,
                ..DATAGRAM
            }
            .encode(),
            None
        );
    }

    #[test]
    fn a_damaged_datagram_is_refused() {
        let octets = DATAGRAM.encode().unwrap();
        for at in 0..octets.len() {
            let mut damaged = octets.clone();
            damaged[at] ^= 0x10;
            assert_eq!(Datagram::decode(&damaged), None, "{at}");
            assert_eq!(Datagram::decode(&octets[..at]), None, "{at}");
        }
    }
}
