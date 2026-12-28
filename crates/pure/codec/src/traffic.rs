//! User packets as simulated nodes hand them to each other, and what a node on the way
//! reads in them.
//!
//! A run with many phones cannot send every packet of each. So a message with
//! `stands_for` is an example: nobody sends the other packets, but whoever gets the
//! message treats it as if it were all of them.

use alloc::vec::Vec;
use core::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use rusty_core_node::HideKeys;
use serde::{Deserialize, Serialize};

use crate::pfcp::Dscp;

/// A UDP datagram with one [GTP-U packet](crate::gtpu::Packet), between a gNB and the
/// UPF (N3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunnelDatagram {
    /// The GTP-U packet.
    pub octets: Vec<u8>,
    /// How the IP header around it is marked for the network between the two.
    pub marking: Option<Dscp>,
    /// If it is an example, the user packets that it stands for.
    pub stands_for: Option<Example>,
}

impl TunnelDatagram {
    /// A datagram that stands for nothing but itself.
    #[must_use]
    pub const fn new(octets: Vec<u8>) -> Self {
        Self {
            octets,
            marking: None,
            stands_for: None,
        }
    }
}

/// An IP packet outside of tunnels: between the UPF and a data network (N6), or between a
/// phone and its gNB.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpPacket {
    /// The packet, from its IP header on.
    pub octets: Vec<u8>,
    /// If it is an example, the packets that it stands for.
    pub stands_for: Option<Example>,
}

impl IpPacket {
    /// How much traffic it is.
    #[must_use]
    pub fn amount(&self) -> Amount {
        amount_of(self.stands_for, self.octets.len())
    }
}

/// How much traffic a user packet with so many octets is, or the example that it is.
#[must_use]
pub fn amount_of(stands_for: Option<Example>, octets: usize) -> Amount {
    let one = Amount {
        packets: 1,
        octets: octets as u64,
    };
    stands_for.map_or(one, |example| example.amount)
}

/// The packets that a message stands for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Example {
    /// How much it is.
    #[serde(flatten)]
    pub amount: Amount,
    /// How many packets of the same burst went before in messages of their own, because something on the
    /// way sends large bursts in parts. So who answers the first packet of a burst answers once.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub before: u64,
    /// Over how many nanoseconds until it arrives its packets came, because something on the way sends them
    /// one after the other. Zero if all came together.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub over_ns: u64,
}

impl Example {
    /// The same, if all of its packets are sent on together.
    #[must_use]
    pub const fn at_once(self) -> Self {
        Self { over_ns: 0, ..self }
    }
}

impl From<Amount> for Example {
    /// A whole burst.
    fn from(amount: Amount) -> Self {
        Self {
            amount,
            before: 0,
            over_ns: 0,
        }
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference"
)]
const fn is_zero(number: &u64) -> bool {
    *number == 0
}

/// User packets hold no key of this core.
impl HideKeys for TunnelDatagram {
    fn without_keys(&self) -> Self {
        self.clone()
    }
}

/// User packets hold no key of this core.
impl HideKeys for IpPacket {
    fn without_keys(&self) -> Self {
        self.clone()
    }
}

/// An amount of user traffic.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Amount {
    /// Number of packets.
    pub packets: u64,
    /// Octets of the IP packets, without the headers of tunnels.
    pub octets: u64,
}

impl Amount {
    /// Both together. It stops at the highest number, because what a message stands for
    /// is only a claim.
    #[must_use]
    pub const fn plus(self, other: Self) -> Self {
        Self {
            packets: self.packets.saturating_add(other.packets),
            octets: self.octets.saturating_add(other.octets),
        }
    }
}

/// The fields of an IPv4 packet that packet filters look at (IETF RFC 791 §3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ipv4Header {
    /// Type of service: a DSCP and two bits for congestion.
    pub traffic_class: u8,
    /// Protocol of the content, such as 17 for UDP.
    pub protocol: u8,
    /// Who sent it.
    pub source: Ipv4Addr,
    /// Whom it is for.
    pub destination: Ipv4Addr,
    /// Source and destination port. `None` for a protocol without ports, and for a
    /// fragment other than the first.
    pub ports: Option<(u16, u16)>,
}

impl Ipv4Header {
    /// Reads the header of a packet. `None` unless the octets are one IPv4 packet, going
    /// by its lengths. The checksum is left to the receiver of the packet.
    #[must_use]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        let (header, _) = packet.split_first_chunk::<20>()?;
        let &[
            version_and_length,
            traffic_class,
            length_high,
            length_low,
            _,
            _,
            fragment_high,
            fragment_low,
            _,
            protocol,
            _,
            _,
            addresses @ ..,
        ] = header;
        let [s1, s2, s3, s4, d1, d2, d3, d4] = addresses;
        let length = usize::from(u16::from_be_bytes([length_high, length_low]));
        let header_length = 4 * usize::from(version_and_length & 0x0F);
        if version_and_length >> 4 != 4 || header_length < 20 || length != packet.len() {
            return None;
        }
        let content = packet.get(header_length..)?;
        let offset = u16::from_be_bytes([fragment_high, fragment_low]) & 0x1FFF;
        Some(Self {
            traffic_class,
            protocol,
            source: Ipv4Addr::new(s1, s2, s3, s4),
            destination: Ipv4Addr::new(d1, d2, d3, d4),
            ports: ports(protocol, content).filter(|_| offset == 0),
        })
    }
}

/// TCP, UDP and SCTP start with their ports.
fn ports(protocol: u8, content: &[u8]) -> Option<(u16, u16)> {
    match content {
        [a, b, c, d, ..] if matches!(protocol, 6 | 17 | 132) => {
            Some((u16::from_be_bytes([*a, *b]), u16::from_be_bytes([*c, *d])))
        }
        _ => None,
    }
}

/// The fields of an IP packet that packet filters look at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IpHeader {
    /// Type of service or traffic class: a DSCP and two bits for congestion.
    pub traffic_class: u8,
    /// Protocol of the content, such as 17 for UDP. With IPv6, it is what follows the extension
    /// headers.
    pub protocol: u8,
    /// Who sent it.
    pub source: IpAddr,
    /// Whom it is for. It has the same version as the source.
    pub destination: IpAddr,
    /// Source and destination port. `None` for a protocol without ports, and for a
    /// fragment other than the first.
    pub ports: Option<(u16, u16)>,
}

impl From<Ipv4Header> for IpHeader {
    fn from(header: Ipv4Header) -> Self {
        Self {
            traffic_class: header.traffic_class,
            protocol: header.protocol,
            source: header.source.into(),
            destination: header.destination.into(),
            ports: header.ports,
        }
    }
}

impl IpHeader {
    /// Reads the header of a packet. `None` unless the octets are one IPv4 or IPv6 packet, going
    /// by its lengths. The checksum of IPv4 is left to the receiver of the packet.
    #[must_use]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        match packet.first()? >> 4 {
            4 => Ipv4Header::decode(packet).map(Self::from),
            6 => Some(ipv6(packet)?.header),
            _ => None,
        }
    }

    /// Reads a packet that arrives where it goes, and its content. `None` for a damaged header and
    /// for a fragment.
    pub(crate) fn receive(packet: &[u8]) -> Option<(Self, &[u8])> {
        if packet.first()? >> 4 == 6 {
            let read = ipv6(packet)?;
            return (!read.is_fragment).then_some((read.header, read.content));
        }
        let header = Ipv4Header::decode(packet)?;
        let words = packet.first()? & 0x0F;
        let (ip, content) = packet.split_at_checked(4 * usize::from(words))?;
        // More fragments follow, or the offset of this one.
        let fragment = u16::from_be_bytes([*ip.get(6)?, *ip.get(7)?]) & 0x3FFF;
        (fragment == 0 && checksum(ip) == 0).then_some((header.into(), content))
    }
}

/// The length of the header that every IPv6 packet has.
const IPV6_HEADER: usize = 40;

/// What is in an IPv6 packet.
struct Ipv6<'a> {
    header: IpHeader,
    content: &'a [u8],
    is_fragment: bool,
}

/// Reads an IPv6 packet and its extension headers (IETF RFC 8200 §3 and §4).
fn ipv6(packet: &[u8]) -> Option<Ipv6<'_>> {
    let (start, mut content) = packet.split_first_chunk::<IPV6_HEADER>()?;
    let ([v, c, _, _, l1, l2, next, _], addresses) = start.split_first_chunk::<8>()?;
    let (source, destination) = addresses.split_first_chunk::<16>()?;
    let length = usize::from(u16::from_be_bytes([*l1, *l2]));
    if v >> 4 != 6 || length != content.len() {
        return None;
    }
    let (mut protocol, mut offset, mut is_fragment) = (*next, 0, false);
    // Behind the start of a later fragment, there is only a piece of the content.
    while offset == 0 {
        let (length, after) = match (protocol, content) {
            // Options for each hop, a way to take, and options for the receiver.
            (0 | 43 | 60, [after, eights, ..]) => (8 + 8 * usize::from(*eights), *after),
            (44, [after, _, f1, f2, _, _, _, _, ..]) => {
                let fragment = u16::from_be_bytes([*f1, *f2]);
                offset = fragment >> 3;
                is_fragment = is_fragment || fragment & 0xFFF9 != 0;
                (8, *after)
            }
            (0 | 43 | 44 | 60, _) => return None,
            _ => break,
        };
        protocol = after;
        content = content.get(length..)?;
    }
    Some(Ipv6 {
        header: IpHeader {
            traffic_class: v << 4 | c >> 4,
            protocol,
            source: IpAddr::V6(Ipv6Addr::from_octets(*source)),
            destination: IpAddr::V6(Ipv6Addr::from_octets(destination.try_into().ok()?)),
            ports: ports(protocol, content).filter(|_| offset == 0),
        },
        content,
        is_fragment,
    })
}

/// A usual limit on hops.
pub(crate) const HOPS: u8 = 64;

/// Starts a packet with its IP header, which `length` octets of content are to follow. `None` if
/// that is too long, or if the addresses have different versions.
pub(crate) fn start_packet(
    (source, destination): (IpAddr, IpAddr),
    (protocol, length): (u8, usize),
    hops: u8,
) -> Option<Vec<u8>> {
    match (source, destination) {
        (IpAddr::V4(source), IpAddr::V4(destination)) => {
            let [l1, l2] = u16::try_from(IPV4_HEADER + length).ok()?.to_be_bytes();
            let [s1, s2, s3, s4] = source.octets();
            let [d1, d2, d3, d4] = destination.octets();
            // The bit says not to split the packet, which then needs no number of its own
            // (IETF RFC 6864 §4.1).
            let ip = |[c1, c2]: [u8; 2]| {
                [
                    0x45, 0, l1, l2, 0, 0, 0x40, 0, hops, protocol, c1, c2, s1, s2, s3, s4, d1, d2,
                    d3, d4,
                ]
            };
            let mut packet = Vec::with_capacity(IPV4_HEADER + length);
            // A checksum is computed with zeros in its place.
            packet.extend(ip(checksum(&ip([0; 2])).to_be_bytes()));
            Some(packet)
        }
        (IpAddr::V6(source), IpAddr::V6(destination)) => {
            let [l1, l2] = u16::try_from(length).ok()?.to_be_bytes();
            let mut packet = Vec::with_capacity(IPV6_HEADER + length);
            packet.extend([0x60, 0, 0, 0, l1, l2, protocol, hops]);
            packet.extend(source.octets());
            packet.extend(destination.octets());
            Some(packet)
        }
        _ => None,
    }
}

/// The checksum of content that also covers the addresses, the protocol and the `length` (IETF RFC
/// 768 and RFC 8200 §8.1). It is 0 for content that has the right one. If there are only zeros
/// at the end, they can be left out.
pub(crate) fn covering_sum(
    addresses: (IpAddr, IpAddr),
    (protocol, length): (u8, u16),
    content: &[u8],
) -> u16 {
    let mut covered = Vec::with_capacity(36 + content.len());
    for address in [addresses.0, addresses.1] {
        match address {
            IpAddr::V4(address) => covered.extend(address.octets()),
            IpAddr::V6(address) => covered.extend(address.octets()),
        }
    }
    // IPv6 has more zeros here, which change nothing.
    covered.extend([0, protocol]);
    covered.extend(length.to_be_bytes());
    covered.extend(content);
    checksum(&covered)
}

/// The length of an IPv4 header without options.
const IPV4_HEADER: usize = 20;

/// The checksum of IPv4, ICMP and UDP (IETF RFC 1071). It is 0 for octets that contain
/// their right checksum.
#[must_use]
pub fn checksum(octets: &[u8]) -> u16 {
    let (pairs, last) = octets.as_chunks::<2>();
    let last = last.first().map(|&octet| [octet, 0]);
    let words = pairs.iter().copied().chain(last);
    let sum = words.fold(0_u16, |sum, word| {
        let (sum, carry) = sum.overflowing_add(u16::from_be_bytes(word));
        // This cannot overflow again.
        sum + u16::from(carry)
    });
    !sum
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    /// A UDP packet of 28 octets with no data.
    const UDP: [u8; 28] = [
        0x45, 0xB8, 0, 28, 0, 1, 0x40, 0, 64, 17, 0, 0, 10, 45, 0, 2, 198, 51, 100, 7, 0x9C, 0x40,
        0, 53, 0, 8, 0, 0,
    ];

    fn changed(changes: &[(usize, u8)]) -> [u8; 28] {
        let mut packet = UDP;
        for &(at, octet) in changes {
            packet[at] = octet;
        }
        packet
    }

    #[test]
    fn the_header_of_a_packet_is_read() {
        let expected = Ipv4Header {
            traffic_class: 0xB8,
            protocol: 17,
            source: Ipv4Addr::new(10, 45, 0, 2),
            destination: Ipv4Addr::new(198, 51, 100, 7),
            ports: Some((40_000, 53)),
        };
        assert_eq!(Ipv4Header::decode(&UDP), Some(expected));
        // With 4 octets of options, the ports are later.
        let ports = Some((8, 0));
        let header = Ipv4Header::decode(&changed(&[(0, 0x46)])).unwrap();
        assert_eq!(header, Ipv4Header { ports, ..expected });
    }

    #[test]
    fn only_some_packets_have_ports() {
        let ports = |changes: &[_]| Ipv4Header::decode(&changed(changes)).unwrap().ports;
        assert!(ports(&[(9, 6)]).is_some());
        assert!(ports(&[(9, 132)]).is_some());
        // The first fragment has them, the others do not.
        assert!(ports(&[(6, 0x20)]).is_some());
        assert_eq!(ports(&[(6, 0x20), (7, 1)]), None);
        assert_eq!(ports(&[(6, 0x01)]), None);
        // ICMP has none.
        assert_eq!(ports(&[(9, 1)]), None);
        // Nothing follows the header.
        assert_eq!(ports(&[(0, 0x47)]), None);
    }

    #[test]
    fn what_is_not_one_ipv4_packet_is_refused() {
        for changes in [
            // IPv6, a header that is too short or longer than the packet, and a length
            // that is too short or too long.
            (0, 0x65),
            (0, 0x44),
            (0, 0x48),
            (3, 27),
            (3, 29),
        ] {
            assert_eq!(Ipv4Header::decode(&changed(&[changes])), None);
        }
        for length in 0..UDP.len() {
            assert_eq!(Ipv4Header::decode(&UDP[..length]), None);
        }
    }

    /// From `2001:db8::1` to `2001:db8::2`, with these headers and content behind the first.
    fn ipv6_packet(next: u8, content: &[u8]) -> Vec<u8> {
        let mut packet = vec![0x6B, 0x8F, 0xFF, 0xFF, 0, 0, next, 64];
        packet[5] = u8::try_from(content.len()).unwrap();
        for last in [1, 2] {
            packet.extend(Ipv6Addr::new(0x2001, 0xDB8, 0, 0, 0, 0, 0, last).octets());
        }
        packet.extend(content);
        packet
    }

    const PORTS: [u8; 8] = [0x9C, 0x40, 0, 53, 0, 8, 0, 0];

    #[test]
    fn the_header_of_an_ipv6_packet_is_read() {
        let expected = IpHeader {
            traffic_class: 0xB8,
            protocol: 17,
            source: Ipv6Addr::new(0x2001, 0xDB8, 0, 0, 0, 0, 0, 1).into(),
            destination: Ipv6Addr::new(0x2001, 0xDB8, 0, 0, 0, 0, 0, 2).into(),
            ports: Some((40_000, 53)),
        };
        let packet = ipv6_packet(17, &PORTS);
        assert_eq!(IpHeader::decode(&packet), Some(expected));
        for length in 0..packet.len() {
            assert_eq!(IpHeader::decode(&packet[..length]), None);
        }
        // The same function reads IPv4.
        let ipv4 = IpHeader::from(Ipv4Header::decode(&UDP).unwrap());
        assert_eq!(IpHeader::decode(&UDP), Some(ipv4));
        assert_eq!(ipv4.source, IpAddr::V4(Ipv4Addr::new(10, 45, 0, 2)));
        assert_eq!(IpHeader::decode(&[0x50; 40]), None);
    }

    /// Hop-by-hop options, a routing header of 16 octets, and options for the receiver.
    #[test]
    fn extension_headers_of_ipv6_are_skipped() {
        let mut content = vec![43, 0, 1, 4, 0, 0, 0, 0];
        content.extend([60, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        content.extend([17, 0, 1, 4, 0, 0, 0, 0]);
        content.extend(PORTS);
        let packet = ipv6_packet(0, &content);
        let (header, rest) = IpHeader::receive(&packet).unwrap();
        assert_eq!((header.protocol, header.ports), (17, Some((40_000, 53))));
        assert_eq!(rest, PORTS);
        // One that ends behind the packet.
        for end in [1, 7, 9, 23, 25, 31] {
            let packet = ipv6_packet(0, &content[..end]);
            assert_eq!(IpHeader::decode(&packet), None, "{end}");
        }
        // Nothing behind the last one is no reason to refuse it.
        let empty = IpHeader::decode(&ipv6_packet(0, &content[..32])).unwrap();
        assert_eq!((empty.protocol, empty.ports), (17, None));
    }

    #[test]
    fn only_the_first_fragment_of_an_ipv6_packet_has_ports() {
        let fragment = |high, low| {
            let mut content = vec![17, 0, high, low, 0, 0, 0, 1];
            content.extend(PORTS);
            let packet = ipv6_packet(44, &content);
            let header = IpHeader::decode(&packet).unwrap();
            assert_eq!(header.protocol, 17);
            (header.ports.is_some(), IpHeader::receive(&packet).is_some())
        };
        // A packet of one fragment is whole (IETF RFC 6946).
        assert_eq!(fragment(0, 0), (true, true));
        assert_eq!(fragment(0, 1), (true, false));
        assert_eq!(fragment(0, 8), (false, false));
        assert_eq!(fragment(1, 1), (false, false));
        // What looks like more headers in a later fragment is a piece of the content.
        let mut content = vec![60, 0, 0, 8, 0, 0, 0, 1];
        content.extend([17, 0xFF, 0, 0, 0, 0, 0, 0]);
        let header = IpHeader::decode(&ipv6_packet(44, &content)).unwrap();
        assert_eq!(header.protocol, 60);
    }

    /// The numbers of IETF RFC 1071 §3.
    #[test]
    fn the_checksum_matches_the_published_example() {
        assert_eq!(checksum(&[0, 1, 0xF2, 3, 0xF4, 0xF5, 0xF6, 0xF7]), !0xDDF2);
        assert_eq!(checksum(&[]), 0xFFFF);
        assert_eq!(checksum(&vec![0xFF; 65_535]), 0x00FF);
    }

    #[test]
    fn amounts_do_not_overflow() {
        let most = Amount {
            packets: u64::MAX,
            octets: 5,
        };
        let sum = Amount {
            packets: u64::MAX,
            octets: 10,
        };
        assert_eq!(most.plus(most), sum);
    }
}
