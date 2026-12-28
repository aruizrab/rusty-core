//! Test traffic between simulated phones and the host in a data network: UDP packets
//! (IETF RFC 768), in bursts.
//!
//! The first packet of a burst from a phone can ask the host for a burst in return. How it
//! says so is our own format: the first four octets of the data are the number of packets
//! and their length, or zeros. All other data is zeros.

use alloc::vec::Vec;
use core::{
    fmt,
    net::{IpAddr, SocketAddr},
};

use serde::{Deserialize, Serialize};

use crate::traffic::{Amount, IpPacket};
use crate::udp::Datagram;

/// Where the host waits for test traffic, one of the ports that nobody can reserve
/// (IETF RFC 6335 §6). The phones use it too.
const PORT: u16 = 50_000;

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

    /// The burst to use between addresses like this one. The header of IPv6 is longer, so its
    /// shortest packet is too.
    #[must_use]
    pub fn fitting(self, address: IpAddr) -> Self {
        let shortest = match address {
            IpAddr::V4(_) => Self::MIN_OCTETS,
            IpAddr::V6(_) => Self::MIN_OCTETS + 20,
        };
        Self {
            octets: self.octets.max(shortest),
            ..self
        }
    }

    /// The packets to send: all of them if `real`, or else one that stands for them. None if the
    /// addresses have different versions of IP. The burst has to be [fitting](Self::fitting).
    pub fn send(self, mut first: LoadPacket, real: bool) -> impl Iterator<Item = IpPacket> {
        let (count, stands_for) = if real {
            (self.packets, None)
        } else {
            (1, Some(self.amount().into()))
        };
        (0..count).map_while(move |_| {
            let octets = first.encode(self.octets)?;
            first.wanted = None;
            Some(IpPacket { octets, stands_for })
        })
    }
}

/// A packet of test traffic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadPacket {
    /// Who sent it.
    pub source: IpAddr,
    /// Whom it is for.
    pub destination: IpAddr,
    /// What the receiver should send back.
    pub wanted: Option<Burst>,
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
        let ([p1, p2, o1, o2], _) = data.split_first_chunk::<4>()?;
        let wanted = match (
            u16::from_be_bytes([*p1, *p2]),
            u16::from_be_bytes([*o1, *o2]),
        ) {
            (0, 0) => None,
            (packets, octets) => Some(Burst::new(packets, octets).ok()?),
        };
        Some(Self {
            source: source.ip(),
            destination: destination.ip(),
            wanted,
        })
    }

    /// Writes the packet with this length, or with the shortest that has enough data, if that is
    /// more. `None` if the addresses have different versions.
    fn encode(&self, octets: u16) -> Option<Vec<u8>> {
        let (packets, size) = self
            .wanted
            .map_or((0, 0), |wanted| (wanted.packets, wanted.octets));
        let ([n1, n2], [o1, o2]) = (packets.to_be_bytes(), size.to_be_bytes());
        let data = [n1, n2, o1, o2];
        let headers = if self.source.is_ipv4() { 28 } else { 48 };
        let length = usize::from(octets).saturating_sub(headers).max(data.len());
        let start = Datagram {
            source: SocketAddr::new(self.source, PORT),
            destination: SocketAddr::new(self.destination, PORT),
            data: &data,
        };
        let mut packet = start.start(length)?;
        packet.extend(data);
        packet.resize(headers + length, 0);
        Some(packet)
    }
}

#[cfg(test)]
mod tests {
    use core::net::{Ipv4Addr, Ipv6Addr};

    use crate::traffic::{checksum, covering_sum};
    use crate::udp::UDP;

    use super::*;

    const PHONE: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
    const HOST: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1));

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
        assert_eq!(asking().encode(33).unwrap(), expected);
        assert_eq!(LoadPacket::decode(&expected), Some(asking()));
    }

    #[test]
    fn a_burst_can_be_in_ipv6() {
        let phone = Ipv6Addr::new(0x2001, 0xDB8, 0xA00, 1, 0, 0, 0, 2).into();
        let host = Ipv6Addr::new(0x2001, 0xDB8, 0xC633, 0x6401, 0, 0, 0, 1).into();
        let asking = LoadPacket {
            source: phone,
            destination: host,
            ..asking()
        };
        // The checksum comes from a separate computation in Python.
        let expected = [0xC3, 0x50, 0xC3, 0x50, 0, 13, 0xE9, 0x20, 0, 3, 0, 100, 0];
        assert_eq!(asking.encode(53).unwrap()[40..], expected);

        // Its header is longer.
        let shortest = Burst::new(1, 32).unwrap();
        assert_eq!(shortest.fitting(PHONE), shortest);
        assert_eq!(shortest.fitting(phone), Burst::new(1, 52).unwrap());
        for octets in [32, 51, 52, 53, 1358] {
            let burst = Burst::new(2, octets).unwrap().fitting(phone);
            let sent: Vec<_> = burst.send(asking, true).collect();
            let length = sent.iter().map(|packet| packet.octets.len() as u64).sum();
            assert_eq!(
                burst.amount(),
                Amount {
                    packets: 2,
                    octets: length
                }
            );
            assert_eq!(LoadPacket::decode(&sent[0].octets), Some(asking));
        }
        // There is no packet between the two versions.
        let mixed = LoadPacket {
            source: PHONE,
            ..asking
        };
        assert_eq!(shortest.send(mixed, true).count(), 0);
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
            stands_for: Some(amount.into()),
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
            let packet = LoadPacket { wanted, ..asking() }.encode(100).unwrap();
            assert_eq!(LoadPacket::decode(&packet).is_some(), valid);
        }
    }

    #[test]
    fn a_damaged_packet_is_refused() {
        let octets = asking().encode(60).unwrap();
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
            let mut packet = asking().encode(60).unwrap();
            for &(at, octet) in changes {
                packet[at] = octet;
            }
            for at in [10, 26] {
                packet[at..at + 2].fill(0);
            }
            let sum = checksum(&packet[..20]).to_be_bytes();
            packet[10..12].copy_from_slice(&sum);
            let sum = covering_sum((PHONE, HOST), (UDP, 40), &packet[20..]).to_be_bytes();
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
