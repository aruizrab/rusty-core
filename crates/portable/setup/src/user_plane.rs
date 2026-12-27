//! What a scenario and a configuration leave open about data sessions: the only data network, and how the SMF
//! and the UPF are configured for it.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_amf::SmfChoice;
use rusty_core_codec::{
    pfcp::{self, NetworkInstance, Timestamp},
    sbi::nudm::{Allowed, DefaultQos, SessionData},
    session::{Ambr, Arp, ArpPriority, BitRate, FiveQi, SessionType, SscMode},
};
use rusty_core_node::NodeId;
use rusty_core_smf::{self as smf, AddressRange, DataNetwork, Smf};
use rusty_core_types::{Dnn, SmallMap, Snssai};
use rusty_core_upf::{self as upf, Gnbs};

/// The name of the data network, for people and in signaling.
pub(crate) const INTERNET: &str = "internet";
/// The host in it that answers pings, from a range for documentation (IETF RFC 5737).
pub(crate) const HOST: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
/// Private, and apart from the addresses of gNBs and phones, which are in 10.0.0.0/8.
const N4_ADDRESS_OF_SMF: Ipv4Addr = Ipv4Addr::new(172, 16, 0, 1);

/// The address of the SMF for a UPF at this one. N4 stays inside the process, so it only has to
/// be another.
pub(crate) fn n4_address_of_smf(upf: Ipv4Addr) -> Ipv4Addr {
    if upf == N4_ADDRESS_OF_SMF {
        Ipv4Addr::new(172, 16, 0, 2)
    } else {
        N4_ADDRESS_OF_SMF
    }
}
/// The address of the UPF in a simulation, on N3 and N4.
pub(crate) const UPF_ADDRESS: Ipv4Addr = Ipv4Addr::new(172, 16, 0, 2);

/// A simulation begins on 1 January 1970, as in a capture.
pub(crate) const EPOCH: Timestamp = Timestamp::from_unix(0);
/// The bits of an address that phones in one slice have for themselves. That leaves room
/// for 16 slices, as many as a scenario can have, below the addresses of gNBs.
const PHONE_BITS: u32 = 19;

fn internet() -> Dnn {
    INTERNET.parse().expect("a valid name")
}

/// Every slice has the same SMF.
pub(crate) fn smf_choices(slices: &[Snssai], smf: NodeId) -> BTreeMap<Snssai, SmfChoice> {
    let choice = |slice: &Snssai| {
        let default_dnn = internet();
        (*slice, SmfChoice { smf, default_dnn })
    };
    slices.iter().map(choice).collect()
}

/// What a subscriber may do in every slice: open IPv4 sessions with the data network, on
/// the terms of the operator.
pub(crate) fn data_networks(slices: &[Snssai]) -> SmallMap<Snssai, SmallMap<Dnn, SessionData>> {
    let data = SessionData {
        types: Allowed {
            default: SessionType::Ipv4,
            other: Vec::new(),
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

/// `address` is the one on N4.
pub(crate) fn smf(
    slices: &[Snssai],
    address: Ipv4Addr,
    upf: NodeId,
    udm: NodeId,
    pcf: Option<NodeId>,
    inactivity_timer: Option<Duration>,
    epoch: Timestamp,
) -> Smf {
    let networks = slices.iter().zip(0..).map(|(slice, number)| {
        let network = DataNetwork {
            upf,
            addresses: phone_addresses(number),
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
        };
        (*slice, BTreeMap::from([(internet(), network)]))
    });
    Smf::new(smf::Config {
        name: pfcp::NodeId::Ipv4(address),
        address,
        upfs: [upf].into(),
        udm,
        pcf,
        networks: networks.collect(),
        inactivity_timer,
        epoch,
    })
    .expect("each slice has addresses of its own")
}

/// The addresses for phones in the slice with this position, all different. They are in
/// 10.0.0.0/9, without the first and the last of each range, which could mean the network
/// and all of its hosts.
fn phone_addresses(slice: u32) -> AddressRange {
    let first = Ipv4Addr::new(10, 0, 0, 0).to_bits() + (slice << PHONE_BITS);
    let last = first + (1 << PHONE_BITS) - 1;
    let range = AddressRange::new((first + 1).into(), (last - 1).into());
    range.expect("the last address is higher than the first")
}

pub(crate) fn upf(
    gnbs: Gnbs,
    checks_senders: bool,
    address: Ipv4Addr,
    smf: NodeId,
    data_network: NodeId,
    epoch: Timestamp,
) -> upf::Config {
    upf::Config {
        name: pfcp::NodeId::Ipv4(address),
        n4_address: address,
        n3_address: address,
        smfs: [smf].into(),
        gnbs,
        checks_senders,
        // The SMF names a data network by its DNN.
        data_networks: [(data_network, NetworkInstance(INTERNET.into()))].into(),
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
            assert_eq!(Ok(phone_addresses(slice)), range);
        }
    }
}
