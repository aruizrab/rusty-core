//! Packet filters of detection rules (SDF filters, TS 29.244 §8.2.5).

use core::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use rusty_core_codec::{pfcp::SdfFilter, traffic::IpHeader};
use serde::{Deserialize, Serialize};

/// The way that a packet goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    /// From the phone.
    Uplink,
    /// To the phone.
    Downlink,
}

/// A packet filter, read once when its rule arrives. A field that is `None` matches
/// everything.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Filter {
    protocol: Option<u8>,
    remote: Endpoint,
    phone: Endpoint,
    /// The type of service, and which of its bits count.
    traffic_class: Option<[u8; 2]>,
}

/// One end of the traffic.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Endpoint {
    /// An address, and which of its bits count.
    address: Option<Network>,
    /// The lowest and the highest port.
    ports: Option<(u16, u16)>,
}

/// The first address of a network, and a mask with the bits of an address that count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Network {
    V4(Ipv4Addr, Ipv4Addr),
    V6(Ipv6Addr, Ipv6Addr),
}

impl Filter {
    /// `None` if the filter cannot be read, or needs what the UPF does not have: `IPsec`,
    /// flow labels, and filters that other rules refer to by their number (TS 29.244
    /// §5.2.1A.3).
    pub(crate) fn new(filter: &SdfFilter) -> Option<Self> {
        let SdfFilter {
            flow_description,
            traffic_class,
            security_parameter_index: None,
            flow_label: None,
            id: None,
        } = filter
        else {
            return None;
        };
        let read = match flow_description {
            Some(text) => Self::read(text)?,
            None => Self::default(),
        };
        Some(Self {
            // The value, then the mask (TS 29.212 §5.3.15).
            traffic_class: traffic_class.map(u16::to_be_bytes),
            ..read
        })
    }

    /// Reads a description such as `permit out 17 from 192.0.2.0/24 53 to assigned`. Of
    /// what IETF RFC 6733 §4.3.1 has, TS 29.212 §5.4.2 allows only this form.
    fn read(description: &str) -> Option<Self> {
        let mut words = description.split_ascii_whitespace().peekable();
        if (words.next()?, words.next()?) != ("permit", "out") {
            return None;
        }
        let protocol = match words.next()? {
            "ip" => None,
            number => Some(number.parse().ok()?),
        };
        let mut end = |keyword| {
            if words.next()? != keyword {
                return None;
            }
            let address = match words.next()? {
                "any" | "assigned" => None,
                address => Some(read_address(address)?),
            };
            let ports = match words.next_if(|word| *word != "to") {
                Some(ports) => Some(read_ports(ports)?),
                None => None,
            };
            Some(Endpoint { address, ports })
        };
        // It describes packets to the phone.
        let (remote, phone) = (end("from")?, end("to")?);
        words.next().is_none().then_some(Self {
            protocol,
            remote,
            phone,
            traffic_class: None,
        })
    }

    /// Whether a packet matches. For packets from the phone, source and destination are
    /// swapped (TS 29.244 §5.2.1A.2A).
    pub(crate) fn matches(&self, header: &IpHeader, way: Way) -> bool {
        let (source, destination) = match way {
            Way::Uplink => (&self.phone, &self.remote),
            Way::Downlink => (&self.remote, &self.phone),
        };
        let class = self
            .traffic_class
            .is_none_or(|[value, mask]| (header.traffic_class ^ value) & mask == 0);
        class
            && self.protocol.is_none_or(|it| it == header.protocol)
            && source.matches(header.source, header.ports.map(|(port, _)| port))
            && destination.matches(header.destination, header.ports.map(|(_, port)| port))
    }
}

impl Endpoint {
    fn matches(&self, address: IpAddr, port: Option<u16>) -> bool {
        let is_near = |network| match (network, address) {
            (Network::V4(first, mask), IpAddr::V4(address)) => address & mask == first,
            (Network::V6(first, mask), IpAddr::V6(address)) => address & mask == first,
            _ => false,
        };
        let is_between = |(low, high)| port.is_some_and(|port| (low..=high).contains(&port));
        self.address.is_none_or(is_near) && self.ports.is_none_or(is_between)
    }
}

/// Reads `192.0.2.1`, `192.0.2.0/24` or `2001:db8::/32`.
fn read_address(text: &str) -> Option<Network> {
    let (address, length) = match text.split_once('/') {
        Some((address, length)) => (address, Some(length.parse().ok()?)),
        None => (text, None),
    };
    let host_bits = |all: u32| all.checked_sub(length.unwrap_or(all));
    Some(match address.parse().ok()? {
        IpAddr::V4(address) => {
            let mask = u32::MAX.checked_shl(host_bits(32)?).unwrap_or(0);
            let mask = Ipv4Addr::from(mask);
            Network::V4(address & mask, mask)
        }
        IpAddr::V6(address) => {
            let mask = u128::MAX.checked_shl(host_bits(128)?).unwrap_or(0);
            let mask = Ipv6Addr::from(mask);
            Network::V6(address & mask, mask)
        }
    })
}

/// Reads `53` or `1024-2047`.
fn read_ports(text: &str) -> Option<(u16, u16)> {
    let (low, high) = text.split_once('-').unwrap_or((text, text));
    let (low, high) = (low.parse().ok()?, high.parse().ok()?);
    (low <= high).then_some((low, high))
}

#[cfg(test)]
mod tests {
    use alloc::borrow::ToOwned;

    use super::*;

    const EMPTY: SdfFilter = SdfFilter {
        flow_description: None,
        traffic_class: None,
        security_parameter_index: None,
        flow_label: None,
        id: None,
    };

    /// A packet from 192.0.2.7 port 53 to the phone at 10.45.0.2 port 40000.
    const PACKET: IpHeader = IpHeader {
        traffic_class: 0xB9,
        protocol: 17,
        source: IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7)),
        destination: IpAddr::V4(Ipv4Addr::new(10, 45, 0, 2)),
        ports: Some((53, 40_000)),
    };

    fn read(text: &str) -> Option<Filter> {
        Filter::new(&SdfFilter {
            flow_description: Some(text.to_owned()),
            ..EMPTY
        })
    }

    #[track_caller]
    fn check(text: &str, expected: bool) {
        let filter = read(text).unwrap();
        assert_eq!(filter.matches(&PACKET, Way::Downlink), expected, "{text}");
        // The answer of the phone matches as well.
        let (from, to) = PACKET.ports.unwrap();
        let answer = IpHeader {
            source: PACKET.destination,
            destination: PACKET.source,
            ports: Some((to, from)),
            ..PACKET
        };
        assert_eq!(filter.matches(&answer, Way::Uplink), expected, "{text}");
        // A description of the wrong end matches neither.
        if expected && text.contains("192") {
            assert!(!filter.matches(&PACKET, Way::Uplink), "{text}");
        }
    }

    #[test]
    fn a_description_matches_both_ways() {
        check("permit out ip from any to assigned", true);
        check("permit out ip from any to any", true);
        check("permit out 17 from any to assigned", true);
        check("permit out 6 from any to assigned", false);
        check("permit out 17 from 192.0.2.7 to assigned", true);
        check("permit out 17 from 192.0.2.8 to assigned", false);
        check("permit out ip from 192.0.2.200/24 to assigned", true);
        check("permit out ip from 192.0.3.0/24 to assigned", false);
        check("permit out ip from 0.0.0.0/0 to 10.45.0.2/32", true);
        check("permit out ip from any to 10.45.0.3", false);
        check("permit out 17 from any 53 to assigned", true);
        check("permit out 17 from any 54 to assigned", false);
        check("permit out 17 from any to assigned 40000-40001", true);
        check("permit out 17 from any to assigned 39000-39999", false);
        check(
            "permit out 17 from 192.0.2.0/24 1-53 to 10.45.0.0/16 40000",
            true,
        );
    }

    /// Router Solicitations of a phone, which go to all routers.
    #[test]
    fn a_description_can_have_ipv6_addresses() {
        let packet = IpHeader {
            traffic_class: 0,
            protocol: 58,
            source: "fe80::2".parse().unwrap(),
            destination: "ff02::2".parse().unwrap(),
            ports: None,
        };
        for (text, expected) in [
            ("permit out 58 from ff02::2 to any", true),
            ("permit out 58 from ff02::1 to any", false),
            ("permit out 58 from ff02::/16 to fe80::/10", true),
            ("permit out 58 from ff03::/16 to any", false),
            ("permit out ip from ::/0 to assigned", true),
            ("permit out ip from any to assigned", true),
            ("permit out ip from 0.0.0.0/0 to assigned", false),
        ] {
            let filter = read(text).unwrap();
            assert_eq!(filter.matches(&packet, Way::Uplink), expected, "{text}");
        }
        // The other version of IP is never in a network.
        let filter = read("permit out ip from ::/0 to assigned").unwrap();
        assert!(!filter.matches(&PACKET, Way::Downlink));
    }

    #[test]
    fn ports_only_match_packets_that_have_some() {
        let packet = IpHeader {
            ports: None,
            ..PACKET
        };
        let matches = |text| read(text).unwrap().matches(&packet, Way::Downlink);
        assert!(matches("permit out ip from any to assigned"));
        assert!(!matches("permit out ip from any 0-65535 to assigned"));
    }

    #[test]
    fn the_traffic_class_is_compared_under_its_mask() {
        let matches = |class, text: Option<&str>| {
            let filter = SdfFilter {
                flow_description: text.map(ToOwned::to_owned),
                traffic_class: Some(class),
                ..EMPTY
            };
            Filter::new(&filter)
                .unwrap()
                .matches(&PACKET, Way::Downlink)
        };
        assert!(matches(0xB8FC, None));
        assert!(!matches(0xB8FF, None));
        assert!(!matches(0x00FC, None));
        // Both have to match.
        let other = Some("permit out 6 from any to assigned");
        assert!(!matches(0xB8FC, other));
    }

    #[test]
    fn what_cannot_be_applied_is_refused() {
        for text in [
            "",
            "permit",
            "deny out ip from any to assigned",
            "permit in ip from any to assigned",
            "permit out udp from any to assigned",
            "permit out 256 from any to assigned",
            "permit out ip from any",
            "permit out ip to assigned from any",
            "permit out ip from !192.0.2.7 to assigned",
            "permit out ip from 192.0.2.7/33 to assigned",
            "permit out ip from 192.0.2 to assigned",
            "permit out ip from 2001:db8::1/129 to assigned",
            "permit out ip from 2001:db8 to assigned",
            "permit out 17 from any 53,54 to assigned",
            "permit out 17 from any 54-53 to assigned",
            "permit out 17 from any 65536 to assigned",
            "permit out ip from any to assigned 1 established",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
        for filter in [
            SdfFilter {
                security_parameter_index: Some(1),
                ..EMPTY
            },
            SdfFilter {
                flow_label: Some(1),
                ..EMPTY
            },
            SdfFilter {
                id: Some(1),
                ..EMPTY
            },
        ] {
            assert_eq!(Filter::new(&filter), None);
        }
    }
}
