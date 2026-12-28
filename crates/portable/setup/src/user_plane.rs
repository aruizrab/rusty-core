//! What a scenario and a configuration leave open about data sessions: the only data network, and how the SMF
//! and the UPFs are configured for it.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use rusty_core_amf::SmfChoice;
use rusty_core_codec::{
    icmp::{ICMP, ICMP_V6},
    pfcp::{self, NetworkInstance, Timestamp},
    router::address_in,
    sbi::{
        npcf::{Dnai, SteeringRule},
        nudm::{Allowed, DefaultQos, SessionData},
    },
    session::{
        Ambr, Arp, ArpPriority, BitRate, FiveQi, Protected, Protection, SessionType, SscMode,
        TrafficProtection,
    },
    udp::UDP,
};
use rusty_core_node::NodeId;
use rusty_core_scenario::{
    self as scenario, IpSessionType, IpVersion, Name, Protocol, TrafficSplit, UserTraffic,
};
use rusty_core_smf::{self as smf, AddressRange, Anchor, DataNetwork, Smf, UpfChoice, Waypoint};
use rusty_core_types::{Dnn, GnbId, SmallMap, Snssai};
use rusty_core_ue::Host;
use rusty_core_upf::{self as upf, Gnbs};

use crate::core::{INTERNET as INTERNET_NODE, UDM, UPF, UPF_NAME};

/// The number of TCP in an IP header (IETF RFC 9293).
const TCP: u8 = 6;

/// The name of the data network, for people and in signaling.
pub(crate) const INTERNET: &str = "internet";
/// The host in it that answers pings, from a range for documentation (IETF RFC 5737).
pub(crate) const HOST: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
/// The prefixes of phones and servers with IPv6 are in this one for documentation (IETF RFC 3849).
/// Each has the IPv4 address in it that belongs to the same phone or server.
const PREFIXES: Ipv6Addr = Ipv6Addr::new(0x2001, 0xDB8, 0, 0, 0, 0, 0, 0);
/// Private, and apart from the addresses of gNBs and phones, which are in 10.0.0.0/8.
pub(crate) const N4_ADDRESS_OF_SMF: Ipv4Addr = Ipv4Addr::new(172, 16, 0, 1);

/// The address of the SMF for a UPF at this one. N4 stays inside the process, so it only has to
/// be another.
pub(crate) fn n4_address_of_smf(upf: Ipv4Addr) -> Ipv4Addr {
    if upf == N4_ADDRESS_OF_SMF {
        Ipv4Addr::new(172, 16, 0, 2)
    } else {
        N4_ADDRESS_OF_SMF
    }
}
/// The address of the first UPF in a simulation, on N3 and N4. The others have the next ones.
const UPF_ADDRESS: Ipv4Addr = Ipv4Addr::new(172, 16, 0, 2);

/// A simulation begins on 1 January 1970, as in a capture.
pub(crate) const EPOCH: Timestamp = Timestamp::from_unix(0);
/// The bits of an address that all phones have for themselves, below the addresses of gNBs.
const ALL_PHONES_BITS: u32 = 23;
/// The most bits of an address that phones in one slice and at one UPF have for themselves. That
/// leaves room for 16 slices, as many as a scenario can have, with one UPF.
const MAX_PHONE_BITS: u32 = 19;

/// A UPF in a network, and what it reaches.
pub(crate) struct UpfPlace {
    pub(crate) node: NodeId,
    pub(crate) name: String,
    /// On N3, N4 and N9.
    pub(crate) address: Ipv4Addr,
    pub(crate) gnbs: Gnbs,
    /// The identities of these gNBs, if the network has other gNBs too.
    pub(crate) gnb_ids: Option<BTreeSet<GnbId>>,
    /// Hosts in the data network.
    pub(crate) servers: BTreeSet<NodeId>,
    /// The other UPFs that it reaches, by their address on N9.
    pub(crate) upfs: BTreeMap<Ipv4Addr, NodeId>,
    /// The slices whose sessions it takes. All if absent.
    pub(crate) slices: Option<BTreeSet<Snssai>>,
    /// Its share of the sessions.
    pub(crate) weight: u16,
}

/// A host in the data network that answers phones.
pub(crate) struct Server {
    pub(crate) node: NodeId,
    pub(crate) name: String,
    pub(crate) address: Ipv4Addr,
    /// If data sessions can have IPv6.
    pub(crate) ipv6: Option<Ipv6Addr>,
}

impl UpfPlace {
    /// The only one of a network, which reaches everything.
    pub(crate) fn only(gnbs: Gnbs, address: Ipv4Addr) -> Self {
        Self {
            node: UPF,
            name: UPF_NAME.to_owned(),
            address,
            gnbs,
            gnb_ids: None,
            servers: [INTERNET_NODE].into(),
            upfs: BTreeMap::new(),
            slices: None,
            weight: 1,
        }
    }
}

impl Server {
    /// The one that is always there.
    pub(crate) fn internet() -> Self {
        Self {
            node: INTERNET_NODE,
            name: INTERNET.to_owned(),
            address: HOST,
            ipv6: None,
        }
    }

    /// All of its addresses.
    pub(crate) fn addresses(&self) -> BTreeSet<IpAddr> {
        let ipv6 = self.ipv6.map(IpAddr::V6);
        [self.address.into()].into_iter().chain(ipv6).collect()
    }

    /// The address that phones use if they have a choice.
    pub(crate) fn host(&self) -> Host {
        let ipv4 = self.address;
        self.ipv6
            .map_or(ipv4.into(), |ipv6| Host::Either { ipv4, ipv6 })
    }
}

/// The IPv6 address of a server.
fn server_ipv6(address: Ipv4Addr) -> Ipv6Addr {
    let prefix = PREFIXES.to_bits() | u128::from(address.to_bits()) << 64;
    address_in(Ipv6Addr::from_bits(prefix), 1)
}

/// The hosts in the data network of a scenario.
pub(crate) fn servers(network: &scenario::Network) -> Vec<Server> {
    let named = network
        .servers
        .iter()
        .zip(1..)
        .map(|(name, number)| Server {
            node: NodeId::new(INTERNET_NODE.group(), number),
            name: name.to_string(),
            address: after(HOST, number),
            ipv6: None,
        });
    let all = [Server::internet()].into_iter().chain(named);
    let types = network.session_types.iter();
    let has_ipv6 = types.copied().any(|it| it.has(IpVersion::Ipv6));
    all.map(|server| Server {
        ipv6: has_ipv6.then(|| server_ipv6(server.address)),
        ..server
    })
    .collect()
}

/// The UPFs of a scenario, with the node, identity and address of each gNB.
pub(crate) fn upfs(
    network: &scenario::Network,
    servers: &[Server],
    gnbs: &BTreeMap<&Name, (NodeId, GnbId, Ipv4Addr)>,
) -> Vec<UpfPlace> {
    if network.upfs.is_empty() {
        let gnbs = gnbs.values().map(|&(node, _, address)| (address, node));
        let gnbs = Gnbs::Listed(gnbs.collect());
        return vec![UpfPlace {
            servers: servers.iter().map(|server| server.node).collect(),
            ..UpfPlace::only(gnbs, UPF_ADDRESS)
        }];
    }
    let numbered = || network.upfs.keys().zip(0..);
    let node = |number| NodeId::new(UPF.group(), number);
    let places = network.upfs.iter().zip(0..).map(|((name, upf), number)| {
        let reached = || upf.gnbs.iter().filter_map(|gnb| gnbs.get(gnb));
        let servers = servers.iter();
        let servers = servers.filter(|it| upf.servers.iter().any(|name| name.as_str() == it.name));
        let connected = numbered().filter(|&(name, _)| upf.upfs.contains(name));
        UpfPlace {
            node: node(number),
            name: name.to_string(),
            address: after(UPF_ADDRESS, number),
            gnbs: Gnbs::Listed(reached().map(|&(node, _, at)| (at, node)).collect()),
            gnb_ids: Some(reached().map(|&(_, id, _)| id).collect()),
            servers: servers.map(|server| server.node).collect(),
            upfs: connected
                .map(|(_, number)| (after(UPF_ADDRESS, number), node(number)))
                .collect(),
            slices: upf.slices.clone(),
            weight: upf.weight,
        }
    });
    places.collect()
}

/// What decides which UPF a session gets.
pub(crate) fn upf_choice(network: &scenario::Network) -> UpfChoice {
    match network.upf_choice {
        scenario::UpfChoice::Weighted => UpfChoice::Weighted,
        // Others may be added.
        _ => UpfChoice::Nearest,
    }
}

/// For each gNB, the addresses and nodes of the UPFs that reach it.
pub(crate) fn reached_by_gnbs(upfs: &[UpfPlace]) -> BTreeMap<NodeId, BTreeMap<Ipv4Addr, NodeId>> {
    let mut reached: BTreeMap<_, BTreeMap<_, _>> = BTreeMap::new();
    for upf in upfs {
        // The others are not in this program.
        if let Gnbs::Listed(gnbs) = &upf.gnbs {
            for &gnb in gnbs.values() {
                let of_gnb = reached.entry(gnb).or_default();
                of_gnb.insert(upf.address, upf.node);
            }
        }
    }
    reached
}

fn after(address: Ipv4Addr, number: u32) -> Ipv4Addr {
    Ipv4Addr::from_bits(address.to_bits().wrapping_add(number))
}

fn internet() -> Dnn {
    INTERNET.parse().expect("a valid name")
}

/// The same type in signaling.
pub(crate) const fn ip_session_type(session_type: IpSessionType) -> SessionType {
    match session_type {
        IpSessionType::Ipv4 => SessionType::Ipv4,
        IpSessionType::Ipv6 => SessionType::Ipv6,
        IpSessionType::Ipv4v6 => SessionType::Ipv4v6,
    }
}

/// Every slice has the same SMF.
pub(crate) fn smf_choices(
    slices: &[Snssai],
    smf: NodeId,
    upfs: &[UpfPlace],
) -> BTreeMap<Snssai, SmfChoice> {
    let choice = |slice: &Snssai| {
        let choice = SmfChoice {
            smf,
            default_dnn: internet(),
            needs_gnb: upfs.iter().any(|upf| upf.gnb_ids.is_some()),
        };
        (*slice, choice)
    };
    slices.iter().map(choice).collect()
}

/// What a subscriber may do in every slice: open sessions with the data network, of the types that
/// the network offers and on the terms of the operator.
pub(crate) fn data_networks(
    slices: &[Snssai],
    types: &[IpSessionType],
) -> SmallMap<Snssai, SmallMap<Dnn, SessionData>> {
    let mut types = types.iter().map(|&offered| ip_session_type(offered));
    let data = SessionData {
        types: Allowed {
            default: types.next().unwrap_or(SessionType::Ipv4),
            other: types.collect(),
        },
        ssc_modes: Allowed {
            default: SscMode::Mode1,
            other: Vec::new(),
        },
        default_qos: None,
        ambr: None,
    };
    let networks = SmallMap::from([(internet(), data)]);
    let slices = slices.iter().copied();
    slices.map(|slice| (slice, networks.clone())).collect()
}

/// What the SMF tells gNBs.
pub(crate) const fn protection(wanted: UserTraffic) -> TrafficProtection {
    const fn each(wanted: scenario::Protection) -> Protection {
        match wanted {
            scenario::Protection::Required => Protection::Required,
            scenario::Protection::Preferred => Protection::Preferred,
            scenario::Protection::NotNeeded => Protection::NotNeeded,
        }
    }
    TrafficProtection {
        integrity: each(wanted.integrity),
        ciphering: each(wanted.ciphering),
    }
}

/// What a gNB can do.
pub(crate) fn protects(gnb: &scenario::Gnb) -> Protected {
    let can = |what| !gnb.cannot_protect.contains(&what);
    Protected {
        integrity: can(scenario::RadioProtection::Integrity),
        ciphering: can(scenario::RadioProtection::Ciphering),
    }
}

/// `address` is the one on N4.
pub(crate) fn smf(
    slices: &[Snssai],
    address: Ipv4Addr,
    upfs: &[UpfPlace],
    choice: UpfChoice,
    (types, protection): (&[IpSessionType], TrafficProtection),
    pcf: Option<NodeId>,
    epoch: Timestamp,
) -> Smf {
    // A session cannot end at a UPF that reaches no server itself.
    let anchors: Vec<_> = (upfs.iter().filter(|upf| !upf.servers.is_empty())).collect();
    let of_slice = |slice: &Snssai| -> Vec<&UpfPlace> {
        let anchors = anchors.iter().copied();
        let serves = |upf: &UpfPlace| upf.slices.as_ref().is_none_or(|all| all.contains(slice));
        anchors.filter(|upf| serves(upf)).collect()
    };
    let ranges = slices.iter().map(|slice| of_slice(slice).len()).sum();
    let mut addresses = (0..).map(|number| phone_addresses(number, ranges));
    let networks = slices.iter().map(|slice| {
        let anchors = of_slice(slice).into_iter().zip(&mut addresses);
        let anchors = anchors.map(|(upf, addresses)| Anchor {
            upf: upf.node,
            gnbs: upf.gnb_ids.clone(),
            weight: upf.weight,
            addresses,
        });
        let network = DataNetwork {
            anchors: anchors.collect(),
            choice,
            types: types.iter().copied().map(ip_session_type).collect(),
            default_qos: DefaultQos {
                // For traffic without special needs (TS 23.501 §5.7.4).
                five_qi: FiveQi::new(9).expect("a valid number"),
                arp: Arp {
                    priority: ArpPriority::new(8).expect("a valid priority"),
                    may_preempt: false,
                    preemptable: true,
                },
            },
            ambr: Ambr {
                downlink: BitRate::new(100_000_000).expect("a valid rate"),
                uplink: BitRate::new(50_000_000).expect("a valid rate"),
            },
            protection,
        };
        (*slice, BTreeMap::from([(internet(), network)]))
    });
    let connected = upfs.iter().filter(|upf| !upf.upfs.is_empty());
    let waypoints = connected.map(|upf| {
        let waypoint = Waypoint {
            gnbs: upf.gnb_ids.clone(),
            slices: upf.slices.clone(),
            upfs: upf.upfs.values().copied().collect(),
        };
        (upf.node, waypoint)
    });
    // Each place has the name of its UPF.
    let places = anchors.iter().map(|upf| (Dnai(upf.name.clone()), upf.node));
    Smf::new(smf::Config {
        name: pfcp::NodeId::Ipv4(address),
        address,
        upfs: upfs.iter().map(|upf| upf.node).collect(),
        waypoints: waypoints.collect(),
        places: places.collect(),
        udm: UDM,
        pcf,
        networks: networks.collect(),
        prefixes: PREFIXES,
        epoch,
    })
    .expect("each slice and UPF has addresses of its own")
}

/// Which packets to this host a step has leave elsewhere, and where, for the PCF.
pub(crate) fn steering_rule(split: &TrafficSplit, server: Host) -> SteeringRule {
    let addresses: Vec<IpAddr> = match server {
        Host::One(address) => vec![address],
        Host::Either { ipv4, ipv6 } => vec![ipv4.into(), ipv6.into()],
    };
    let ports = split.ports.map(|(first, last)| {
        if first == last {
            format!(" {first}")
        } else {
            format!(" {first}-{last}")
        }
    });
    let ports = ports.unwrap_or_default();
    let flow = |address: IpAddr| {
        let protocol = match split.protocol {
            None => "ip".to_owned(),
            Some(Protocol::Icmp) if address.is_ipv6() => ICMP_V6.to_string(),
            Some(Protocol::Icmp) => ICMP.to_string(),
            Some(Protocol::Tcp) => TCP.to_string(),
            Some(Protocol::Udp) => UDP.to_string(),
        };
        format!("permit out {protocol} from {address}{ports} to assigned")
    };
    SteeringRule {
        flows: addresses.into_iter().map(flow).collect(),
        place: Dnai(split.through.to_string()),
    }
}

/// One of so many ranges of addresses for phones, all different. They are in 10.0.0.0/9, without
/// the first and the last of each range, which could mean the network and all of its hosts.
///
/// They do not get larger if there are few, so that a scenario with one UPF has the same whatever
/// its slices are.
fn phone_addresses(number: u32, ranges: usize) -> AddressRange {
    let bits = ALL_PHONES_BITS - ranges.next_power_of_two().ilog2();
    let bits = bits.min(MAX_PHONE_BITS);
    let first = Ipv4Addr::new(10, 0, 0, 0).to_bits() + (number << bits);
    let last = first + (1 << bits) - 1;
    let range = AddressRange::new((first + 1).into(), (last - 1).into());
    range.expect("the last address is higher than the first")
}

pub(crate) fn upf(
    place: UpfPlace,
    servers: &[Server],
    checks_senders: bool,
    smf: NodeId,
    epoch: Timestamp,
) -> upf::Config {
    let reached = servers.iter().filter(|it| place.servers.contains(&it.node));
    let parts = reached.map(|server| {
        let part = upf::DataNetwork {
            // The SMF names a data network by its DNN.
            name: NetworkInstance(INTERNET.into()),
            // Alone, it stands for everything.
            hosts: (servers.len() > 1).then(|| server.addresses()),
        };
        (server.node, part)
    });
    upf::Config {
        name: pfcp::NodeId::Ipv4(place.address),
        n4_address: place.address,
        n3_address: place.address,
        smfs: [smf].into(),
        data_networks: parts.collect(),
        gnbs: place.gnbs,
        upfs: place.upfs,
        checks_senders,
        // Neither restarts during a run.
        silence_after_start: Duration::ZERO,
        epoch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scenario can have 16 slices. The addresses of gNBs start at 10.128.0.1.
    #[test]
    fn slices_share_the_addresses_below_those_of_gnbs() {
        let range = |first: [u8; 4], last: [u8; 4]| AddressRange::new(first.into(), last.into());
        for (slice, range) in [
            (0, range([10, 0, 0, 1], [10, 7, 255, 254])),
            (1, range([10, 8, 0, 1], [10, 15, 255, 254])),
            (15, range([10, 120, 0, 1], [10, 127, 255, 254])),
        ] {
            assert_eq!(Ok(phone_addresses(slice, 16)), range);
            assert_eq!(Ok(phone_addresses(slice, 1)), range);
        }
    }

    /// As many as a scenario can have.
    #[test]
    fn all_slices_and_upfs_have_room() {
        let range = |first: [u8; 4], last: [u8; 4]| AddressRange::new(first.into(), last.into());
        let first = range([10, 0, 0, 1], [10, 3, 255, 254]);
        assert_eq!(Ok(phone_addresses(0, 17)), first);
        let last = range([10, 127, 248, 1], [10, 127, 255, 254]);
        assert_eq!(Ok(phone_addresses(4095, 4096)), last);
    }
}
