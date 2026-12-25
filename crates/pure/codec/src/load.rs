//! Test traffic between simulated phones and the host in a data network: UDP packets
//! (IETF RFC 768) in IPv4, in bursts.
//!
//! The first packet of a burst from a phone can ask the host for a burst in return. How it
//! says so is our own format: the first four octets of the data are the number of packets
//! and their length, or zeros. All other data is zeros.

use alloc::vec::Vec;
use core::{fmt, net::Ipv4Addr};

use serde::{Deserialize, Serialize};

use crate::traffic::{Amount, IpPacket, Ipv4Header, checksum};

/// Where the host waits for test traffic, one of the ports that nobody can reserve
/// (IETF RFC 6335 §6). The phones use it too.
const PORT: u16 = 50_000;
/// The number of UDP in an IPv4 header.
const UDP: u8 = 17;
const IPV4_HEADER: usize = 20;
const UDP_HEADER: usize = 8;

/// Packets of the same length that are sent at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Burst {
    packets: u16,
    octets: u16,
}

/// A [`Burst`] has too few or too many packets, or they are too short or too long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidBurst;

impl fmt::Display for InvalidBurst {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a burst has 1 to {} packets of {} to {} octets",
            Burst::MAX_PACKETS,
            Burst::MIN_OCTETS,
            Burst::MAX_OCTETS
        )
    }
}

impl core::error::Error for InvalidBurst {}

impl Burst {
    /// The most packets. This is our choice, so that nobody can make a host send without
    /// end.
    pub const MAX_PACKETS: u16 = 10_000;
    /// The shortest packet, which has just enough data to ask for a burst.
    pub const MIN_OCTETS: u16 = 32;
    /// The longest packet that fits through a tunnel on usual networks
    /// (TS 23.501 §5.6.10.4 and Annex J).
    pub const MAX_OCTETS: u16 = 1358;

    /// Creates a burst. `octets` is the length of each IP packet.
    ///
    /// # Errors
    ///
    /// If a number is outside the limits of this type.
    pub const fn new(packets: u16, octets: u16) -> Result<Self, InvalidBurst> {
        let fits = packets >= 1
            && packets <= Self::MAX_PACKETS
            && octets >= Self::MIN_OCTETS
            && octets <= Self::MAX_OCTETS;
        if fits {
            Ok(Self { packets, octets })
        } else {
            Err(InvalidBurst)
        }
    }

    /// All of its packets.
    #[must_use]
    pub fn amount(self) -> Amount {
        Amount {
            packets: self.packets.into(),
            octets: u64::from(self.packets) * u64::from(self.octets),
        }
    }

    /// The packets to send: all of them if `real`, or else one that stands for them.
    pub fn send(self, mut first: LoadPacket, real: bool) -> impl Iterator<Item = IpPacket> {
        let (count, stands_for) = if real {
            (self.packets, None)
        } else {
            (1, Some(self.amount()))
        };
        (0..count).map(move |_| {
            let octets = first.encode(self.octets);
            first.wanted = None;
            IpPacket { octets, stands_for }
        })
    }
}

/// A packet of test traffic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadPacket {
    /// Who sent it.
    pub source: Ipv4Addr,
    /// Whom it is for.
    pub destination: Ipv4Addr,
    /// What the receiver should send back.
    pub wanted: Option<Burst>,
}

impl LoadPacket {
    /// Reads a packet. `None` if it is anything else, damaged, or only a fragment.
    #[must_use]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        let header = Ipv4Header::decode(packet)?;
        let words = packet.first()? & 0x0F;
        let (ip, udp) = packet.split_at_checked(4 * usize::from(words))?;
        // More fragments follow, or the offset of this one.
        let fragment = u16::from_be_bytes([*ip.get(6)?, *ip.get(7)?]) & 0x3FFF;
        let ([_, _, _, _, l1, l2, _, _], data) = udp.split_first_chunk::<UDP_HEADER>()?;
        let is_whole = fragment == 0
            && usize::from(u16::from_be_bytes([*l1, *l2])) == udp.len()
            && checksum(ip) == 0
            && udp_checksum(header.source, header.destination, udp) == 0;
        if header.protocol != UDP || header.ports != Some((PORT, PORT)) || !is_whole {
            return None;
        }
        let ([p1, p2, o1, o2], _) = data.split_first_chunk::<4>()?;
        let wanted = match (
            u16::from_be_bytes([*p1, *p2]),
            u16::from_be_bytes([*o1, *o2]),
        ) {
            (0, 0) => None,
            (packets, octets) => Some(Burst::new(packets, octets).ok()?),
        };
        Some(Self {
            source: header.source,
            destination: header.destination,
            wanted,
        })
    }

    /// Writes the packet with this length, or with [`Burst::MIN_OCTETS`] if it is less.
    fn encode(&self, octets: u16) -> Vec<u8> {
        let length = octets.max(Burst::MIN_OCTETS);
        let [l1, l2] = length.to_be_bytes();
        let [s1, s2, s3, s4] = self.source.octets();
        let [d1, d2, d3, d4] = self.destination.octets();
        // The same fields as in a ping, see `Echo::encode`.
        let ip = |[c1, c2]: [u8; 2]| {
            [
                0x45, 0, l1, l2, 0, 0, 0x40, 0, 64, UDP, c1, c2, s1, s2, s3, s4, d1, d2, d3, d4,
            ]
        };
        let header = u16::try_from(IPV4_HEADER).unwrap_or_default();
        let [u1, u2] = (length - header).to_be_bytes();
        let [p1, p2] = PORT.to_be_bytes();
        let (packets, size) = self
            .wanted
            .map_or((0, 0), |wanted| (wanted.packets, wanted.octets));
        let ([n1, n2], [o1, o2]) = (packets.to_be_bytes(), size.to_be_bytes());
        let start = |[c1, c2]: [u8; 2]| [p1, p2, p1, p2, u1, u2, c1, c2, n1, n2, o1, o2];
        // The zeros that follow do not change a checksum, which is computed with zeros in
        // its own place. The checksum 0 would mean that there is none.
        let sum = match udp_sum(
            self.source,
            self.destination,
            length - header,
            &start([0; 2]),
        ) {
            0 => u16::MAX,
            sum => sum,
        };
        let mut packet = Vec::with_capacity(length.into());
        packet.extend(ip(checksum(&ip([0; 2])).to_be_bytes()));
        packet.extend(start(sum.to_be_bytes()));
        packet.resize(length.into(), 0);
        packet
    }
}

/// The checksum of a whole UDP packet, which is 0 if it contains the right one.
fn udp_checksum(source: Ipv4Addr, destination: Ipv4Addr, udp: &[u8]) -> u16 {
    let length = u16::try_from(udp.len()).unwrap_or_default();
    udp_sum(source, destination, length, udp)
}

/// It covers the addresses, the protocol and the length too (IETF RFC 768).
fn udp_sum(source: Ipv4Addr, destination: Ipv4Addr, length: u16, udp: &[u8]) -> u16 {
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
    use super::*;

    const PHONE: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
    const HOST: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);

    fn asking() -> LoadPacket {
        LoadPacket {
            source: PHONE,
            destination: HOST,
            wanted: Some(Burst::new(3, 100).unwrap()),
        }
    }

    /// The checksums come from a separate computation in Python.
    #[test]
    fn a_packet_has_every_field_in_its_place() {
        let expected = [
            0x45, 0, 0, 33, 0, 0, 0x40, 0, 64, 17, 0x06, 0x97, 10, 0, 0, 1, 198, 51, 100,
            1, //
            0xC3, 0x50, 0xC3, 0x50, 0, 13, 0x44, 0x96, 0, 3, 0, 100, 0,
        ];
        assert_eq!(asking().encode(33), expected);
        assert_eq!(LoadPacket::decode(&expected), Some(asking()));
    }

    #[test]
    fn a_burst_is_sent_whole_or_as_an_example() {
        let burst = Burst::new(4, 1358).unwrap();
        let amount = Amount {
            packets: 4,
            octets: 5432,
        };
        assert_eq!(burst.amount(), amount);
        let real: Vec<_> = burst.send(asking(), true).collect();
        assert_eq!(real.len(), 4);
        for (number, packet) in real.iter().enumerate() {
            assert_eq!(packet.octets.len(), 1358);
            assert_eq!(packet.stands_for, None);
            // Only the first one asks.
            let wanted = asking().wanted.filter(|_| number == 0);
            let expected = LoadPacket { wanted, ..asking() };
            assert_eq!(LoadPacket::decode(&packet.octets), Some(expected));
        }
        let example: Vec<_> = burst.send(asking(), false).collect();
        let expected = IpPacket {
            octets: real[0].octets.clone(),
            stands_for: Some(amount),
        };
        assert_eq!(example, [expected]);
    }

    #[test]
    fn a_burst_has_limits() {
        for (packets, octets, valid) in [
            (1, 32, true),
            (10_000, 1358, true),
            (0, 100, false),
            (10_001, 100, false),
            (1, 31, false),
            (1, 1359, false),
        ] {
            assert_eq!(Burst::new(packets, octets).is_ok(), valid);
            let burst = Burst { packets, octets };
            let wanted = Some(burst);
            let packet = LoadPacket { wanted, ..asking() }.encode(100);
            assert_eq!(LoadPacket::decode(&packet).is_some(), valid);
        }
    }

    #[test]
    fn a_damaged_packet_is_refused() {
        let octets = asking().encode(60);
        for at in 0..octets.len() {
            let mut damaged = octets.clone();
            damaged[at] ^= 0x10;
            assert_eq!(LoadPacket::decode(&damaged), None, "{at}");
            assert_eq!(LoadPacket::decode(&octets[..at]), None, "{at}");
        }
    }

    /// With right checksums.
    #[test]
    fn other_packets_are_refused() {
        let changed = |changes: &[(usize, u8)]| {
            let mut packet = asking().encode(60);
            for &(at, octet) in changes {
                packet[at] = octet;
            }
            for at in [10, 26] {
                packet[at..at + 2].fill(0);
            }
            let sum = checksum(&packet[..20]).to_be_bytes();
            packet[10..12].copy_from_slice(&sum);
            let sum = udp_checksum(PHONE, HOST, &packet[20..]).to_be_bytes();
            packet[26..28].copy_from_slice(&sum);
            packet
        };
        assert_eq!(LoadPacket::decode(&changed(&[])), Some(asking()));
        for (at, octet) in [
            (9, 6),    // TCP.
            (6, 0x20), // The first fragment.
            (7, 1),    // A later one.
            (21, 0),   // Another port of the sender.
            (23, 0),   // Another port of the receiver.
            (25, 39),  // Shorter than the IP header says.
        ] {
            assert_eq!(LoadPacket::decode(&changed(&[(at, octet)])), None, "{at}");
        }
    }
}
