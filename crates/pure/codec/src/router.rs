//! How a phone learns its IPv6 prefix: a Router Solicitation and the Router Advertisement that
//! answers it (IETF RFC 4861 §4.1 and §4.2, TS 23.501 §5.8.2.2.3).

use alloc::vec::Vec;
use core::net::{IpAddr, Ipv6Addr};

use crate::icmp::{ICMP_V6, icmp_sum, send_icmp};
use crate::traffic::IpHeader;

/// Where every router of a link listens (IETF RFC 4291 §2.7.1).
pub const ALL_ROUTERS: Ipv6Addr = Ipv6Addr::new(0xFF02, 0, 0, 0, 0, 0, 0, 2);

const SOLICITATION: u8 = 133;
const ADVERTISEMENT: u8 = 134;
/// Such a packet was not forwarded on its way, so it is from this link (IETF RFC 4861 §3.1).
const HOPS: u8 = 255;
const PREFIX_OPTION: u8 = 3;

/// The address with this interface identifier in a prefix of 64 bits.
#[must_use]
pub const fn address_in(prefix: Ipv6Addr, interface: u64) -> Ipv6Addr {
    let network = prefix.to_bits() >> 64 << 64;
    Ipv6Addr::from_bits(network | interface as u128)
}

/// The link-local address with this interface identifier (IETF RFC 4291 §2.5.6).
#[must_use]
pub const fn link_local(interface: u64) -> Ipv6Addr {
    address_in(Ipv6Addr::new(0xFE80, 0, 0, 0, 0, 0, 0, 0), interface)
}

/// A phone asks the routers for the prefix of its session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Solicitation {
    /// The link-local address of the phone.
    pub source: Ipv6Addr,
}

impl Solicitation {
    /// Reads a packet. `None` if it is anything else, or not valid (IETF RFC 4861 §6.1.1).
    #[must_use]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        let (source, _, message) = receive(packet, SOLICITATION)?;
        options(message.get(8..)?)
            .all(|option| option.is_some())
            .then_some(Self { source })
    }

    /// Writes the packet.
    #[must_use]
    pub fn encode(&self) -> Option<Vec<u8>> {
        let message = Vec::from([SOLICITATION, 0, 0, 0, 0, 0, 0, 0]);
        send_icmp((self.source.into(), ALL_ROUTERS.into()), message, HOPS)
    }
}

/// A router tells a phone the prefix of its session, which the phone can use as long as it has the
/// session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Advertisement {
    /// The link-local address of the router.
    pub source: Ipv6Addr,
    /// The link-local address of the phone.
    pub destination: Ipv6Addr,
    /// The first address of the prefix, which has 64 bits.
    pub prefix: Ipv6Addr,
}

impl Advertisement {
    /// Reads a packet. `None` if it is anything else, not valid (IETF RFC 4861 §6.1.2), or has no
    /// prefix from which a phone can make an address (IETF RFC 4862 §5.5.3).
    #[must_use]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        let (source, destination, message) = receive(packet, ADVERTISEMENT)?;
        let options: Option<Vec<_>> = options(message.get(16..)?).collect();
        let prefix = options?.into_iter().find_map(prefix_in)?;
        source.is_unicast_link_local().then_some(Self {
            source,
            destination,
            prefix,
        })
    }

    /// Writes the packet.
    #[must_use]
    pub fn encode(&self) -> Option<Vec<u8>> {
        // The usual limit on hops, no other way to get an address, and the longest time that a
        // router can stay (IETF RFC 8319 §4). The rest is not specified.
        let mut message = Vec::from([ADVERTISEMENT, 0, 0, 0, 64, 0, 0xFF, 0xFF]);
        message.extend([0; 8]);
        // The phone makes its own address (flag A), and reaches everybody through the router (no
        // flag L, IETF RFC 8273 §4). The prefix never expires.
        message.extend([PREFIX_OPTION, 4, 64, 0x40]);
        message.extend([0xFF; 8]);
        message.extend([0; 4]);
        message.extend(address_in(self.prefix, 0).octets());
        send_icmp((self.source.into(), self.destination.into()), message, HOPS)
    }
}

/// Reads a message of this type, with who sent it and to whom.
fn receive(packet: &[u8], kind: u8) -> Option<(Ipv6Addr, Ipv6Addr, &[u8])> {
    if packet.get(7) != Some(&HOPS) {
        return None;
    }
    let (header, message) = IpHeader::receive(packet)?;
    let addresses = (header.source, header.destination);
    let (IpAddr::V6(source), IpAddr::V6(destination)) = addresses else {
        return None;
    };
    let is_valid = header.protocol == ICMP_V6
        && message.starts_with(&[kind, 0])
        && icmp_sum(addresses, message) == Some(0);
    is_valid.then_some((source, destination, message))
}

/// The options of a message, whose lengths count eights of octets. One that is `None` is broken,
/// and nothing can be read behind it.
fn options(mut rest: &[u8]) -> impl Iterator<Item = Option<&[u8]>> {
    core::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let length = rest.get(1).map(|eights| 8 * usize::from(*eights));
        let split = length
            .filter(|length| *length > 0)
            .and_then(|it| rest.split_at_checked(it));
        let (option, after) = split.unzip();
        rest = after.unwrap_or_default();
        Some(option)
    })
}

/// The prefix in an option, if a phone can make an address with it.
fn prefix_in(option: &[u8]) -> Option<Ipv6Addr> {
    let ([PREFIX_OPTION, 4, 64, flags, valid @ ..], prefix) = option.split_first_chunk::<8>()?
    else {
        return None;
    };
    let prefix: [u8; 16] = prefix.get(8..)?.try_into().ok()?;
    let prefix = Ipv6Addr::from_octets(prefix);
    let is_usable = flags & 0x40 != 0 && *valid != [0; 4] && !prefix.is_unicast_link_local();
    is_usable.then_some(address_in(prefix, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHONE: Ipv6Addr = Ipv6Addr::new(0xFE80, 0, 0, 0, 0, 0, 0, 2);
    const ROUTER: Ipv6Addr = Ipv6Addr::new(0xFE80, 0, 0, 0, 0, 0, 0, 1);
    const PREFIX: Ipv6Addr = Ipv6Addr::new(0x2001, 0xDB8, 0x0A00, 1, 0, 0, 0, 0);

    /// The checksums come from a separate computation in Python.
    const SOLICITATION: [u8; 48] = [
        0x60, 0, 0, 0, 0, 8, 58, 255, //
        0xFE, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, //
        0xFF, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, //
        133, 0, 0x7D, 0x35, 0, 0, 0, 0,
    ];
    const ADVERTISEMENT: [u8; 88] = [
        0x60, 0, 0, 0, 0, 48, 58, 255, //
        0xFE, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, //
        0xFE, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, //
        134, 0, 0xC1, 0x91, 64, 0, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, //
        3, 4, 64, 0x40, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, //
        0x20, 1, 0x0D, 0xB8, 0x0A, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,
    ];

    const ANSWER: Advertisement = Advertisement {
        source: ROUTER,
        destination: PHONE,
        prefix: PREFIX,
    };

    /// The packet with changed octets and the checksum that belongs to them.
    fn changed(packet: &[u8], changes: &[(usize, u8)]) -> Vec<u8> {
        let mut packet = packet.to_vec();
        for &(at, octet) in changes {
            packet[at] = octet;
        }
        packet[42..44].fill(0);
        let read = |at: usize| Ipv6Addr::from_octets(packet[at..at + 16].try_into().unwrap());
        let sum = icmp_sum((read(8).into(), read(24).into()), &packet[40..]).unwrap();
        packet[42..44].copy_from_slice(&sum.to_be_bytes());
        packet
    }

    #[test]
    fn both_messages_have_every_field_in_its_place() {
        let question = Solicitation { source: PHONE };
        assert_eq!(question.encode().unwrap(), SOLICITATION);
        assert_eq!(Solicitation::decode(&SOLICITATION), Some(question));
        assert_eq!(ANSWER.encode().unwrap(), ADVERTISEMENT);
        assert_eq!(Advertisement::decode(&ADVERTISEMENT), Some(ANSWER));
        // Neither is the other.
        assert_eq!(Solicitation::decode(&ADVERTISEMENT), None);
        assert_eq!(Advertisement::decode(&SOLICITATION), None);
    }

    #[test]
    fn damaged_messages_are_refused() {
        for at in 0..ADVERTISEMENT.len() {
            // The traffic class and the flow label are in no checksum, but the version is.
            if (1..4).contains(&at) {
                continue;
            }
            let mut damaged = ADVERTISEMENT;
            damaged[at] ^= 0x10;
            assert_eq!(Advertisement::decode(&damaged), None, "{at}");
            assert_eq!(Advertisement::decode(&ADVERTISEMENT[..at]), None, "{at}");
        }
    }

    #[test]
    fn messages_that_are_not_valid_are_refused() {
        assert_eq!(changed(&ADVERTISEMENT, &[]), ADVERTISEMENT);
        for (at, octet) in [
            (7, 254),   // It came over a router.
            (6, 17),    // UDP.
            (41, 1),    // A code that it does not have.
            (8, 0x20),  // Not from this link.
            (57, 0),    // An option without a length.
            (57, 5),    // One that is longer than the packet.
            (56, 5),    // Another option.
            (58, 48),   // A prefix of another length.
            (59, 0x80), // One without the flag that lets phones make addresses.
        ] {
            let packet = changed(&ADVERTISEMENT, &[(at, octet)]);
            assert_eq!(Advertisement::decode(&packet), None, "{at}");
        }
        let expired = changed(&ADVERTISEMENT, &[(60, 0), (61, 0), (62, 0), (63, 0)]);
        assert_eq!(Advertisement::decode(&expired), None);
        let link_local = changed(&ADVERTISEMENT, &[(72, 0xFE), (73, 0x80)]);
        assert_eq!(Advertisement::decode(&link_local), None);
        for (at, octet) in [(7, 254), (41, 1)] {
            let packet = changed(&SOLICITATION, &[(at, octet)]);
            assert_eq!(Solicitation::decode(&packet), None, "{at}");
        }
    }

    /// Some senders put their link address there.
    #[test]
    fn other_options_do_not_matter() {
        let mut packet = SOLICITATION.to_vec();
        packet[5] = 16;
        packet.extend([1, 1, 0, 0, 0, 0, 0, 0]);
        let question = Some(Solicitation { source: PHONE });
        assert_eq!(Solicitation::decode(&changed(&packet, &[])), question);
        assert_eq!(Solicitation::decode(&changed(&packet, &[(49, 0)])), None);
        assert_eq!(Solicitation::decode(&changed(&packet, &[(49, 2)])), None);

        let mut packet = ADVERTISEMENT[..56].to_vec();
        packet.extend([5, 1, 0, 0, 0, 0, 5, 0x78]);
        packet.extend(&ADVERTISEMENT[56..]);
        packet[5] = 56;
        assert_eq!(Advertisement::decode(&changed(&packet, &[])), Some(ANSWER));
    }

    #[test]
    fn an_address_has_the_prefix_and_the_interface() {
        let address = Ipv6Addr::new(0x2001, 0xDB8, 0x0A00, 1, 0, 0, 0, 2);
        assert_eq!(address_in(PREFIX, 2), address);
        assert_eq!(address_in(address, 1), address_in(PREFIX, 1));
        assert_eq!(link_local(2), PHONE);
        assert_eq!(link_local(u64::MAX).segments()[..4], [0xFE80, 0, 0, 0]);
    }
}
