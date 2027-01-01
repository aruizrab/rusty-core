//! Test traffic between simulated phones and the host in a data network: UDP packets
//! (IETF RFC 768) in IPv4, in bursts.
//!
//! The first packet of a burst from a phone can ask the host for a burst in return. How it
//! says so is our own format: the first six octets of the data are the number of packets,
//! their length and that of the last one, or zeros. The next six are the
//! [number](LoadPacket::number) of the packet. All other data is zeros.
//!
//! A phone sends each of its [streams](crate::stream) from another port, so that they can be told
//! apart in a capture too.

use alloc::vec::Vec;
use core::{fmt, net::SocketAddrV4};

use serde::{Deserialize, Serialize};

use crate::session::PacketsOf;
use crate::traffic::{Amount, IpPacket, checksum};
use crate::udp::{Datagram, UDP, sent_sum, udp_sum};

/// Where the host waits for test traffic, one of the ports that nobody can reserve
/// (IETF RFC 6335 §6). The phones use it and those after it.
pub const PORT: u16 = 50_000;
const IPV4_HEADER: usize = 20;

/// The port of a phone for its stream with this number.
#[must_use]
pub fn port_of(stream: u8) -> u16 {
    PORT + u16::from(stream)
}

/// The number of the stream for which a phone uses this port.
#[must_use]
pub fn stream_of(port: u16) -> Option<u8> {
    port.checked_sub(PORT)?.try_into().ok()
}

/// The packets of a stream, those that a phone sends for it and those that come back.
#[must_use]
pub fn packets_of(stream: u8) -> PacketsOf {
    PacketsOf {
        protocol: Some(UDP),
        phone_port: Some(port_of(stream)),
        ..PacketsOf::default()
    }
}

/// Packets of the same length that are sent at once. Only the last one can have another length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Burst {
    packets: u16,
    octets: u16,
    last: u16,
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
    /// The largest burst in octets.
    pub const MAX_SIZE: u64 = Self::MAX_PACKETS as u64 * Self::MAX_OCTETS as u64;

    /// Creates a burst. `octets` is the length of each IP packet.
    ///
    /// # Errors
    ///
    /// If a number is outside the limits of this type.
    pub const fn new(packets: u16, octets: u16) -> Result<Self, InvalidBurst> {
        Self::with_last(packets, octets, octets)
    }

    const fn with_last(packets: u16, octets: u16, last: u16) -> Result<Self, InvalidBurst> {
        let fits = packets >= 1
            && packets <= Self::MAX_PACKETS
            && octets >= Self::MIN_OCTETS
            && octets <= Self::MAX_OCTETS
            && last >= Self::MIN_OCTETS
            && last <= octets;
        if fits {
            Ok(Self {
                packets,
                octets,
                last,
            })
        } else {
            Err(InvalidBurst)
        }
    }

    /// The nearest burst that is possible.
    #[must_use]
    pub fn near(packets: u64, octets: u64) -> Self {
        let octets = octets.clamp(Self::MIN_OCTETS.into(), Self::MAX_OCTETS.into());
        let octets = u16::try_from(octets).unwrap_or(Self::MAX_OCTETS);
        let packets = packets.clamp(1, Self::MAX_PACKETS.into());
        Self {
            packets: u16::try_from(packets).unwrap_or(Self::MAX_PACKETS),
            octets,
            last: octets,
        }
    }

    /// So many octets in as few packets as possible: all are as long as they can be, and the last one
    /// has the rest, but at least [`MIN_OCTETS`](Self::MIN_OCTETS). What is larger than
    /// [`MAX_SIZE`](Self::MAX_SIZE) becomes that.
    #[must_use]
    pub fn of_size(octets: u64) -> Self {
        let octets = octets.clamp(1, Self::MAX_SIZE);
        let packets = octets.div_ceil(Self::MAX_OCTETS.into());
        let before = (packets - 1) * u64::from(Self::MAX_OCTETS);
        let last = Self::near(1, octets - before).last;
        Self {
            octets: if packets == 1 { last } else { Self::MAX_OCTETS },
            last,
            ..Self::near(packets, 0)
        }
    }

    /// All of its packets.
    #[must_use]
    pub fn amount(self) -> Amount {
        Amount {
            packets: self.packets.into(),
            octets: u64::from(self.packets.saturating_sub(1)) * u64::from(self.octets)
                + u64::from(self.last),
        }
    }

    /// The packets to send: all of them if `real`, or else one that stands for them.
    pub fn send(self, mut first: LoadPacket, real: bool) -> impl Iterator<Item = IpPacket> {
        let (count, stands_for) = if real {
            (self.packets, None)
        } else {
            (1, Some(self.amount().into()))
        };
        (1..=count).map(move |number| {
            let is_last = number == self.packets;
            let octets = first.encode(if is_last { self.last } else { self.octets });
            first.wanted = None;
            first.number = first.number.wrapping_add(1);
            IpPacket {
                octets,
                stands_for,
                departure: None,
            }
        })
    }
}

/// A packet of test traffic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadPacket {
    /// Who sent it. A host uses [`PORT`], and a phone the [port of the stream](port_of).
    pub source: SocketAddrV4,
    /// Whom it is for.
    pub destination: SocketAddrV4,
    /// What the receiver should send back.
    pub wanted: Option<Burst>,
    /// Where this packet is among all that the phone gets, so that the phone notices when one
    /// comes twice, or when one was for somebody else. A host does not know what it sent before. So
    /// a phone that asks says here where the first packet belongs, and the host counts on from
    /// there. In other packets from phones, nobody reads it. It is less than 2^48.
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
        let ports = [source.port(), destination.port()];
        if !ports.contains(&PORT) || !ports.iter().all(|port| stream_of(*port).is_some()) {
            return None;
        }
        let ([p1, p2, o1, o2, e1, e2, n1, n2, n3, n4, n5, n6], _) =
            data.split_first_chunk::<12>()?;
        let wanted = match (
            u16::from_be_bytes([*p1, *p2]),
            u16::from_be_bytes([*o1, *o2]),
            u16::from_be_bytes([*e1, *e2]),
        ) {
            (0, 0, 0) => None,
            (packets, octets, last) => Some(Burst::with_last(packets, octets, last).ok()?),
        };
        Some(Self {
            source,
            destination,
            wanted,
            number: u64::from_be_bytes([0, 0, *n1, *n2, *n3, *n4, *n5, *n6]),
        })
    }

    /// Writes the packet with this length, or with [`Burst::MIN_OCTETS`] if it is less.
    fn encode(&self, octets: u16) -> Vec<u8> {
        let length = octets.max(Burst::MIN_OCTETS);
        let [l1, l2] = length.to_be_bytes();
        let [s1, s2, s3, s4] = self.source.ip().octets();
        let [d1, d2, d3, d4] = self.destination.ip().octets();
        // The same fields as in a ping, see `Echo::encode`.
        let ip = |[c1, c2]: [u8; 2]| {
            [
                0x45, 0, l1, l2, 0, 0, 0x40, 0, 64, UDP, c1, c2, s1, s2, s3, s4, d1, d2, d3, d4,
            ]
        };
        let header = u16::try_from(IPV4_HEADER).unwrap_or_default();
        let [u1, u2] = (length - header).to_be_bytes();
        let [p1, p2] = self.source.port().to_be_bytes();
        let [q1, q2] = self.destination.port().to_be_bytes();
        let (packets, size, last) = self.wanted.map_or((0, 0, 0), |wanted| {
            (wanted.packets, wanted.octets, wanted.last)
        });
        let [[n1, n2], [o1, o2], [e1, e2]] = [packets, size, last].map(u16::to_be_bytes);
        let [_, _, i1, i2, i3, i4, i5, i6] = self.number.to_be_bytes();
        let start = |[c1, c2]: [u8; 2]| {
            [
                p1, p2, q1, q2, u1, u2, c1, c2, n1, n2, o1, o2, e1, e2, i1, i2, i3, i4, i5, i6,
            ]
        };
        // The zeros that follow do not change a checksum, which is computed with zeros in
        // its own place.
        let sum = sent_sum(udp_sum(
            *self.source.ip(),
            *self.destination.ip(),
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
    use core::net::Ipv4Addr;

    use crate::udp::whole_sum;

    use super::*;

    const PHONE: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
    const HOST: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);

    fn asking() -> LoadPacket {
        LoadPacket {
            source: SocketAddrV4::new(PHONE, port_of(2)),
            destination: SocketAddrV4::new(HOST, PORT),
            wanted: Some(Burst::with_last(3, 100, 50).unwrap()),
            number: 0x0102_0304_0506,
        }
    }

    /// The checksums come from a separate computation in Python.
    #[test]
    fn a_packet_has_every_field_in_its_place() {
        let expected = [
            0x45, 0, 0, 41, 0, 0, 0x40, 0, 64, 17, 0x06, 0x8F, 10, 0, 0, 1, 198, 51, 100,
            1, //
            0xC3, 0x52, 0xC3, 0x50, 0, 21, 0x3B, 0x46, 0, 3, 0, 100, 0, 50, //
            1, 2, 3, 4, 5, 6, 0,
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
            stands_for: Some(amount.into()),
            departure: None,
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
            let burst = Burst {
                packets,
                octets,
                last: octets,
            };
            let wanted = Some(burst);
            let packet = LoadPacket { wanted, ..asking() }.encode(100);
            assert_eq!(LoadPacket::decode(&packet).is_some(), valid);
        }
    }

    #[test]
    fn a_size_fills_as_many_packets_as_it_needs() {
        for (size, packets, octets, last) in [
            (0, 1, 40, 40),
            (39, 1, 40, 40),
            (41, 1, 41, 41),
            (1358, 1, 1358, 1358),
            // The last one cannot be so short.
            (1359, 2, 1358, 40),
            (1500, 2, 1358, 142),
            (2716, 2, 1358, 1358),
            (500_000, 369, 1358, 256),
            (13_580_000, 10_000, 1358, 1358),
            (u64::MAX, 10_000, 1358, 1358),
        ] {
            let burst = Burst::of_size(size);
            assert_eq!(Ok(burst), Burst::with_last(packets, octets, last), "{size}");
            let sent: usize = (burst.send(asking(), true))
                .map(|packet| packet.octets.len())
                .sum();
            assert_eq!(sent as u64, burst.amount().octets, "{size}");
        }
        assert_eq!(Burst::near(0, 0), Burst::new(1, 40).unwrap());
        assert_eq!(
            Burst::near(u64::MAX, u64::MAX),
            Burst::new(10_000, 1358).unwrap()
        );
        assert!(Burst::with_last(2, 100, 101).is_err());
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
            (23, 81),  // Neither is the one of a host.
            (25, 39),  // Shorter than the IP header says.
        ] {
            assert_eq!(LoadPacket::decode(&changed(&[(at, octet)])), None, "{at}");
        }
    }
}
