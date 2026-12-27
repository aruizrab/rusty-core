//! Test traffic between simulated phones and the host in a data network: UDP packets
//! (IETF RFC 768) in IPv4, in bursts.
//!
//! The first packet of a burst from a phone can ask the host for a burst in return. How it
//! says so is our own format: the first four octets of the data are the number of packets
//! and their length, or zeros. The next eight are the [number](LoadPacket::number) of the
//! packet. All other data is zeros.

use alloc::vec::Vec;
use core::{fmt, net::Ipv4Addr};

use serde::{Deserialize, Serialize};

use crate::traffic::{Amount, IpPacket, checksum};
use crate::udp::{Datagram, UDP, sent_sum, udp_sum};

/// Where the host waits for test traffic, one of the ports that nobody can reserve
/// (IETF RFC 6335 §6). The phones use it too.
const PORT: u16 = 50_000;
const IPV4_HEADER: usize = 20;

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
    /// The shortest packet, which has just enough data to ask for a burst and for a number.
    pub const MIN_OCTETS: u16 = 40;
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

    /// How many packets it has.
    #[must_use]
    pub const fn packets(self) -> u16 {
        self.packets
    }

    /// How long each one is.
    #[must_use]
    pub const fn octets(self) -> u16 {
        self.octets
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
            first.number = first.number.wrapping_add(1);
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
    /// Where this packet is among all that the phone gets, so that the phone notices when one
    /// comes twice. A host does not know what it sent before. So a phone that asks says here
    /// where the first packet belongs, and the host counts on from there. In other packets
    /// from phones, nobody reads it.
    pub number: u64,
}

impl LoadPacket {
    /// Reads a packet. `None` if it is anything else, damaged, or only a fragment.
    #[must_use]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        let Datagram {
            source,
            destination,
            data,
        } = Datagram::decode(packet)?;
        if [source.port(), destination.port()] != [PORT; 2] {
            return None;
        }
        let ([p1, p2, o1, o2], data) = data.split_first_chunk::<4>()?;
        let (number, _) = data.split_first_chunk()?;
        let wanted = match (
            u16::from_be_bytes([*p1, *p2]),
            u16::from_be_bytes([*o1, *o2]),
        ) {
            (0, 0) => None,
            (packets, octets) => Some(Burst::new(packets, octets).ok()?),
        };
        Some(Self {
            source: *source.ip(),
            destination: *destination.ip(),
            wanted,
            number: u64::from_be_bytes(*number),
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
        let [i1, i2, i3, i4, i5, i6, i7, i8] = self.number.to_be_bytes();
        let start = |[c1, c2]: [u8; 2]| {
            [
                p1, p2, p1, p2, u1, u2, c1, c2, n1, n2, o1, o2, i1, i2, i3, i4, i5, i6, i7, i8,
            ]
        };
        // The zeros that follow do not change a checksum, which is computed with zeros in
        // its own place.
        let sum = sent_sum(udp_sum(
            self.source,
            self.destination,
            length - header,
            &start([0; 2]),
        ));
        let mut packet = Vec::with_capacity(length.into());
        packet.extend(ip(checksum(&ip([0; 2])).to_be_bytes()));
        packet.extend(start(sum.to_be_bytes()));
        packet.resize(length.into(), 0);
        packet
    }
}

#[cfg(test)]
mod tests {
    use crate::udp::whole_sum;

    use super::*;

    const PHONE: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
    const HOST: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);

    fn asking() -> LoadPacket {
        LoadPacket {
            source: PHONE,
            destination: HOST,
            wanted: Some(Burst::new(3, 100).unwrap()),
            number: 0x0102_0304_0506_0708,
        }
    }

    /// The checksums come from a separate computation in Python.
    #[test]
    fn a_packet_has_every_field_in_its_place() {
        let expected = [
            0x45, 0, 0, 41, 0, 0, 0x40, 0, 64, 17, 0x06, 0x8F, 10, 0, 0, 1, 198, 51, 100,
            1, //
            0xC3, 0x50, 0xC3, 0x50, 0, 21, 0x34, 0x72, 0, 3, 0, 100, //
            1, 2, 3, 4, 5, 6, 7, 8, 0,
        ];
        assert_eq!(asking().encode(41), expected);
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
            let expected = LoadPacket {
                wanted,
                number: asking().number + number as u64,
                ..asking()
            };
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
            (1, 40, true),
            (10_000, 1358, true),
            (0, 100, false),
            (10_001, 100, false),
            (1, 39, false),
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
            let sum = whole_sum(PHONE, HOST, &packet[20..]).to_be_bytes();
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
