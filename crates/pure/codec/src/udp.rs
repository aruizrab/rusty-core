//! UDP (IETF RFC 768) in IPv4 packets.

use alloc::vec::Vec;
use core::net::{Ipv4Addr, SocketAddrV4};

use crate::traffic::{Ipv4Header, checksum};

/// The number of UDP in an IPv4 header.
pub(crate) const UDP: u8 = 17;
const IPV4_HEADER: usize = 20;
const UDP_HEADER: usize = 8;

/// A whole datagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Datagram<'a> {
    /// Who sent it.
    pub source: SocketAddrV4,
    /// Whom it is for.
    pub destination: SocketAddrV4,
    /// What it carries.
    pub data: &'a [u8],
}

impl<'a> Datagram<'a> {
    /// Reads a packet. `None` if it is anything else, damaged, or only a fragment.
    #[must_use]
    pub fn decode(packet: &'a [u8]) -> Option<Self> {
        let header = Ipv4Header::decode(packet)?;
        let words = packet.first()? & 0x0F;
        let (ip, udp) = packet.split_at_checked(4 * usize::from(words))?;
        // More fragments follow, or the offset of this one.
        let fragment = u16::from_be_bytes([*ip.get(6)?, *ip.get(7)?]) & 0x3FFF;
        let ([_, _, _, _, l1, l2, c1, c2], data) = udp.split_first_chunk::<UDP_HEADER>()?;
        // A sender can leave the checksum out.
        let is_unchecked = [*c1, *c2] == [0; 2];
        let is_whole = fragment == 0
            && usize::from(u16::from_be_bytes([*l1, *l2])) == udp.len()
            && checksum(ip) == 0
            && (is_unchecked || whole_sum(header.source, header.destination, udp) == 0);
        if header.protocol != UDP || !is_whole {
            return None;
        }
        let (from, to) = header.ports?;
        Some(Self {
            source: SocketAddrV4::new(header.source, from),
            destination: SocketAddrV4::new(header.destination, to),
            data,
        })
    }

    /// Writes the packet. `None` if the data is too long for one.
    #[must_use]
    pub fn encode(&self) -> Option<Vec<u8>> {
        let length = UDP_HEADER + self.data.len();
        let [l1, l2] = u16::try_from(IPV4_HEADER + length).ok()?.to_be_bytes();
        let [u1, u2] = u16::try_from(length).ok()?.to_be_bytes();
        let (source, destination) = (*self.source.ip(), *self.destination.ip());
        let [s1, s2, s3, s4] = source.octets();
        let [d1, d2, d3, d4] = destination.octets();
        // The same fields as in a ping, see `Echo::encode`.
        let ip = |[c1, c2]: [u8; 2]| {
            [
                0x45, 0, l1, l2, 0, 0, 0x40, 0, 64, UDP, c1, c2, s1, s2, s3, s4, d1, d2, d3, d4,
            ]
        };
        let [p1, p2] = self.source.port().to_be_bytes();
        let [q1, q2] = self.destination.port().to_be_bytes();
        let mut packet = Vec::with_capacity(IPV4_HEADER + length);
        packet.extend(ip(checksum(&ip([0; 2])).to_be_bytes()));
        // A checksum is computed with zeros in its place.
        packet.extend([p1, p2, q1, q2, u1, u2, 0, 0]);
        packet.extend(self.data);
        let sum = sent_sum(whole_sum(source, destination, packet.get(IPV4_HEADER..)?));
        let place = packet.get_mut(IPV4_HEADER + 6..IPV4_HEADER + UDP_HEADER)?;
        place.copy_from_slice(&sum.to_be_bytes());
        Some(packet)
    }
}

/// How to send a checksum: 0 would mean that there is none.
pub(crate) const fn sent_sum(sum: u16) -> u16 {
    match sum {
        0 => u16::MAX,
        sum => sum,
    }
}

/// The checksum of a whole datagram, which is 0 if it contains the right one.
pub(crate) fn whole_sum(source: Ipv4Addr, destination: Ipv4Addr, udp: &[u8]) -> u16 {
    let length = u16::try_from(udp.len()).unwrap_or_default();
    udp_sum(source, destination, length, udp)
}

/// It covers the addresses, the protocol and the length too.
pub(crate) fn udp_sum(source: Ipv4Addr, destination: Ipv4Addr, length: u16, udp: &[u8]) -> u16 {
    let mut covered = Vec::with_capacity(12 + udp.len());
    covered.extend(source.octets());
    covered.extend(destination.octets());
    covered.extend([0, UDP]);
    covered.extend(length.to_be_bytes());
    covered.extend(udp);
    checksum(&covered)
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    const DATAGRAM: Datagram<'_> = Datagram {
        source: SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 40_000),
        destination: SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 1), 53),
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
