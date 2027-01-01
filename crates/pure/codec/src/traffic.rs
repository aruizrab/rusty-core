//! User packets as simulated nodes hand them to each other, and what a node on the way
//! reads in them.
//!
//! A run with many phones cannot send every packet of each. So a message with
//! `stands_for` is an example: nobody sends the other packets, but whoever gets the
//! message treats it as if it were all of them.

use alloc::{boxed::Box, vec::Vec};
use core::net::Ipv4Addr;
use core::time::Duration;

use rusty_core_node::{HideKeys, NodeId, Time};
use rusty_core_types::PduSessionId;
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
    /// Where and when its user packet began its way, if a simulation notes that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub departure: Option<Box<Departure>>,
}

impl TunnelDatagram {
    /// A datagram that stands for nothing but itself.
    #[must_use]
    pub const fn new(octets: Vec<u8>) -> Self {
        Self {
            octets,
            marking: None,
            stands_for: None,
            departure: None,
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
    /// Where and when it began its way, if a simulation notes that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub departure: Option<Box<Departure>>,
}

impl IpPacket {
    /// How much traffic it is.
    #[must_use]
    pub fn amount(&self) -> Amount {
        amount_of(self.stands_for, self.octets.len())
    }

    /// The packets that it stands for, also if that is only itself.
    #[must_use]
    pub fn traffic(&self) -> Example {
        self.stands_for.unwrap_or_else(|| self.amount().into())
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
    pub before: u32,
    /// Over how many nanoseconds until it arrives its packets came, because something on the way sends them
    /// one after the other. Zero if all came together.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub over_ns: u32,
}

impl Example {
    /// The same, if all of its packets are sent on together.
    #[must_use]
    pub const fn at_once(self) -> Self {
        Self { over_ns: 0, ..self }
    }

    /// Only the first of its packets.
    #[must_use]
    pub const fn first(self, amount: Amount) -> Self {
        Self { amount, ..self }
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

/// Where and when user packets began their way between a UPF and a phone. No real packet says that. A real UPF asks
/// gNBs instead (TS 23.501 §5.33.3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Departure {
    /// The phone or UPF that sent them.
    pub from: NodeId,
    /// The data session, if a phone did.
    pub session: Option<PduSessionId>,
    /// When the last of them left.
    time: Time,
    /// How much earlier the one before it left, in nanoseconds, and so on.
    gap_ns: u64,
    /// How many packets of the burst had left then, with the last one.
    end: u64,
}

impl Departure {
    /// Something that stands for these packets, or for one, leaves now.
    #[must_use]
    pub fn new(
        from: NodeId,
        session: Option<PduSessionId>,
        now: Time,
        stands_for: Option<Example>,
    ) -> Self {
        let all = stands_for.unwrap_or_else(one_packet);
        Self {
            from,
            session,
            time: now,
            gap_ns: u64::from(all.over_ns) / all.amount.packets.max(1),
            end: u64::from(all.before).saturating_add(all.amount.packets),
        }
    }

    /// How many packets arrive now if a message stands for these, or for one, and how long they were under way on
    /// average. It can be a part of what left.
    #[must_use]
    pub fn on_the_way(&self, now: Time, stands_for: Option<Example>) -> (u64, Duration) {
        let part = stands_for.unwrap_or_else(one_packet);
        let packets = part.amount.packets.max(1);
        let after = (self.end).saturating_sub(u64::from(part.before).saturating_add(packets));
        // They came and went evenly, so the one in the middle is the mean. Times of two are exact.
        let left_before =
            u128::from(self.gap_ns) * (2 * u128::from(after) + u128::from(packets - 1));
        let came_before = u128::from(part.over_ns) * u128::from(packets - 1) / u128::from(packets);
        let twice = (2 * now.since(self.time).as_nanos() + left_before).saturating_sub(came_before);
        let mean = u64::try_from(twice / 2).unwrap_or(u64::MAX);
        (part.amount.packets, Duration::from_nanos(mean))
    }
}

fn one_packet() -> Example {
    Example::from(Amount {
        packets: 1,
        octets: 0,
    })
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference"
)]
const fn is_zero(number: &u32) -> bool {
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

    /// What is left without a part of it.
    #[must_use]
    pub const fn minus(self, part: Self) -> Self {
        Self {
            packets: self.packets.saturating_sub(part.packets),
            octets: self.octets.saturating_sub(part.octets),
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
        // TCP, UDP and SCTP start with their ports.
        let ports = match content {
            [a, b, c, d, ..] if offset == 0 && matches!(protocol, 6 | 17 | 132) => {
                Some((u16::from_be_bytes([*a, *b]), u16::from_be_bytes([*c, *d])))
            }
            _ => None,
        };
        Some(Self {
            traffic_class,
            protocol,
            source: Ipv4Addr::new(s1, s2, s3, s4),
            destination: Ipv4Addr::new(d1, d2, d3, d4),
            ports,
        })
    }
}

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

    #[test]
    fn a_departure_knows_how_long_each_part_was_under_way() {
        const MILLISECOND: u32 = 1_000_000;
        let at = |millis: u64| Time::from_nanos(millis * u64::from(MILLISECOND));
        let some = |packets, before, over| {
            let octets = packets * 100;
            Some(Example {
                amount: Amount { packets, octets },
                before,
                over_ns: over * MILLISECOND,
            })
        };
        let left = |stands_for| Departure::new(NodeId::new(7, 0), None, at(10), stands_for);
        let way = |departure: Departure, now, stands_for| {
            let (packets, mean) = departure.on_the_way(at(now), stands_for);
            (packets, mean.as_secs_f64() * 1e3)
        };
        assert_eq!(way(left(None), 12, None), (1, 2.0));
        // Ten at once, of which one arrives every millisecond.
        let burst = left(some(10, 0, 0));
        assert_eq!(way(burst, 15, some(5, 0, 5)), (5, 3.0));
        assert_eq!(way(burst, 20, some(5, 5, 5)), (5, 8.0));
        // Ten that left over 10 ms, and arrive like that.
        let slow = left(some(10, 0, 10));
        assert_eq!(way(slow, 12, some(10, 0, 10)), (10, 2.0));
        // The first five had left at 5 ms.
        assert_eq!(way(slow, 12, some(5, 0, 5)), (5, 7.0));
        // They wait for each other somewhere, and arrive together.
        assert_eq!(way(slow, 12, some(10, 0, 0)), (10, 6.5));
        // A part of what was a part before.
        assert_eq!(way(left(some(10, 40, 0)), 12, some(5, 45, 0)), (5, 2.0));
    }
}
