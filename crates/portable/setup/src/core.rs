//! The functions of the core, one of each, for a simulation and for a core in real time.

use std::time::Duration;

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::num::NonZeroU8;

use rusty_core_amf::{self as amf, Amf};
use rusty_core_ausf::{self as ausf, Ausf};
use rusty_core_chf::{self as chf, Chf};
use rusty_core_codec::pfcp::Timestamp;
use rusty_core_crypto::NasAlgorithm;
use rusty_core_data_network::{self as data_network, DataNetwork};
use rusty_core_eir::{self as eir, Eir};
use rusty_core_node::NodeId;
use rusty_core_nssf::{self as nssf, Nssf};
use rusty_core_pcf::{Allowance, Pcf};
use rusty_core_scenario::UserTraffic;
use rusty_core_smf::UpfChoice;
use rusty_core_types::{AmfId, GnbId, Guami, Imei, Plmn, Snssai, Supi};
use rusty_core_udm::{HomeNetworkKey, Subscriber, Udm};
use rusty_core_upf::Upf;

use crate::{
    AnyNode, SetupError,
    user_plane::{self, Server, UpfPlace},
};

/// Where gNBs outside send their messages for N2.
pub const AMF: NodeId = NodeId::new(1, 0);
pub(crate) const AUSF: NodeId = NodeId::new(2, 0);
pub(crate) const UDM: NodeId = NodeId::new(3, 0);
pub(crate) const SMF: NodeId = NodeId::new(4, 0);
/// Where gNBs outside send their packets on N3. A simulation can have more of them, which are the next
/// ones of the group.
pub const UPF: NodeId = NodeId::new(5, 0);
/// The host in the data network that is always there. Phones that reach real networks do it here. The
/// other servers of a simulation are the next ones of the group.
pub const INTERNET: NodeId = NodeId::new(6, 0);

/// Not every core has it.
pub(crate) const NSSF: NodeId = NodeId::new(7, 0);
/// Not every core has it.
pub(crate) const PCF: NodeId = NodeId::new(8, 0);
/// Not every core has it.
pub(crate) const EIR: NodeId = NodeId::new(9, 0);
/// Not every core has it.
pub(crate) const CHF: NodeId = NodeId::new(12, 0);

pub(crate) const AMF_NAME: &str = "amf";
pub(crate) const AUSF_NAME: &str = "ausf";
pub(crate) const UDM_NAME: &str = "udm";
pub(crate) const SMF_NAME: &str = "smf";
pub(crate) const UPF_NAME: &str = "upf";
pub(crate) const NSSF_NAME: &str = "nssf";
pub(crate) const PCF_NAME: &str = "pcf";
pub(crate) const EIR_NAME: &str = "eir";
pub(crate) const CHF_NAME: &str = "chf";

/// What differs between the cores of two runs.
#[expect(
    clippy::struct_excessive_bools,
    reason = "what a core has and does, which is independent"
)]
pub(crate) struct Core<'a> {
    pub(crate) plmn: Plmn,
    pub(crate) slices: &'a [Snssai],
    /// Whether an NSSF decides which slices a phone gets.
    pub(crate) has_nssf: bool,
    /// Whether a PCF decides what data sessions may do.
    pub(crate) has_pcf: bool,
    /// What the CHF goes by, if there is one.
    pub(crate) charging: Option<chf::Config>,
    /// The devices that may not use the network, if there is a register that knows them.
    pub(crate) prohibited_devices: Option<BTreeSet<Imei>>,
    pub(crate) ciphering: NasAlgorithm,
    /// How often phones say that they are still there, if not as often as usual.
    pub(crate) periodic_update: Option<Duration>,
    /// After how long without a packet a data session gives its radio back, if at all.
    pub(crate) session_inactivity_timer: Option<Duration>,
    /// Whether gNBs may let phones rest.
    pub(crate) rest: amf::Rest,
    pub(crate) subscribers: BTreeMap<Supi, Subscriber>,
    /// How much data the contracts of phones include, for those that include some.
    pub(crate) allowances: Vec<(Supi, Allowance)>,
    pub(crate) home_network_keys: BTreeMap<NonZeroU8, HomeNetworkKey>,
    /// The gNBs that may attach, or all.
    pub(crate) allowed_gnbs: Option<BTreeSet<GnbId>>,
    /// What strangers can use up in the AMF.
    pub(crate) limits: Option<amf::Limits>,
    /// Whether there can be strangers on N3.
    pub(crate) checks_senders: bool,
    /// Whether UPFs drop what is above the rates that the core tells them.
    pub(crate) enforces_rates: bool,
    /// At least one, in the order of their nodes.
    pub(crate) upfs: Vec<UpfPlace>,
    /// What decides which of them a session gets.
    pub(crate) upf_choice: UpfChoice,
    /// How gNBs have to protect the packets of phones.
    pub(crate) user_traffic: UserTraffic,
    /// In the data network.
    pub(crate) servers: Vec<Server>,
    /// On N4.
    pub(crate) smf_address: Ipv4Addr,
    /// The date at time zero.
    pub(crate) epoch: Timestamp,
}

impl Core<'_> {
    /// The functions with their names, in the order in which they start.
    pub(crate) fn nodes(self) -> Result<Vec<(NodeId, String, AnyNode)>, SetupError> {
        let Self {
            plmn,
            slices,
            has_nssf,
            has_pcf,
            charging,
            prohibited_devices,
            ciphering,
            periodic_update,
            session_inactivity_timer,
            rest,
            subscribers,
            allowances,
            home_network_keys,
            allowed_gnbs,
            limits,
            checks_senders,
            enforces_rates,
            upfs,
            upf_choice,
            user_traffic,
            servers,
            smf_address,
            epoch,
        } = self;
        let amf = Amf::new(amf::Config {
            name: AMF_NAME.try_into()?,
            guami: Guami {
                plmn,
                amf: AmfId::new(1, 1, 1)?,
            },
            slices: slices.to_vec(),
            gnbs: allowed_gnbs,
            ciphering,
            periodic_update: periodic_update.unwrap_or(amf::PERIODIC_UPDATE),
            ausf: AUSF,
            udm: UDM,
            nssf: has_nssf.then_some(NSSF),
            eir: prohibited_devices.is_some().then_some(EIR),
            pcf: has_pcf.then_some(PCF),
            smfs: user_plane::smf_choices(slices, SMF, &upfs),
            limits,
            rest,
        })?;
        let ausf = Ausf::new(ausf::Config {
            udm: UDM,
            serving_networks: BTreeSet::from([plmn.into()]),
        });
        let udm = Udm::new(subscribers, home_network_keys);
        let smf = user_plane::smf(
            slices,
            smf_address,
            &upfs,
            upf_choice,
            [has_pcf.then_some(PCF), charging.as_ref().map(|_| CHF)],
            (
                user_plane::protection(user_traffic),
                session_inactivity_timer,
            ),
            epoch,
        );
        let hosts = servers.iter().map(|server| {
            let host = DataNetwork::new(data_network::Config {
                // Each UPF knows itself which servers it reaches.
                upfs: upfs.iter().map(|upf| upf.node).collect(),
                host: server.address,
                // Only simulated phones send any. Strangers could ask for more than there is time for.
                takes_orders: !checks_senders,
            });
            let host = AnyNode::DataNetwork(Box::new(host));
            (server.node, server.name.clone(), host)
        });
        let hosts: Vec<_> = hosts.collect();
        let upfs = upfs.into_iter().map(|place| {
            let (node, name) = (place.node, place.name.clone());
            let does = (checks_senders, enforces_rates);
            let upf = Upf::new(user_plane::upf(place, &servers, does, SMF, epoch));
            (node, name, AnyNode::Upf(Box::new(upf)))
        });
        let mut nodes = vec![
            (AMF, AMF_NAME.to_owned(), AnyNode::Amf(Box::new(amf))),
            (AUSF, AUSF_NAME.to_owned(), AnyNode::Ausf(Box::new(ausf))),
            (UDM, UDM_NAME.to_owned(), AnyNode::Udm(Box::new(udm))),
            (SMF, SMF_NAME.to_owned(), AnyNode::Smf(Box::new(smf))),
        ];
        nodes.extend(upfs);
        nodes.extend(hosts);
        if has_nssf {
            let nssf = Nssf::new(nssf::Config {
                plmn,
                slices: slices.iter().copied().collect(),
            });
            nodes.push((NSSF, NSSF_NAME.to_owned(), AnyNode::Nssf(Box::new(nssf))));
        }
        nodes.extend(policy_and_charging(has_pcf.then_some(allowances), charging));
        if let Some(prohibited) = prohibited_devices {
            let eir = Eir::new(eir::Config { prohibited });
            nodes.push((EIR, EIR_NAME.to_owned(), AnyNode::Eir(Box::new(eir))));
        }
        Ok(nodes)
    }
}

/// The PCF, if there are allowances, also for nobody, and the CHF, if there is something to charge by.
fn policy_and_charging(
    allowances: Option<Vec<(Supi, Allowance)>>,
    charging: Option<chf::Config>,
) -> impl Iterator<Item = (NodeId, String, AnyNode)> {
    let pcf = allowances.map(|allowances| {
        let paying = charging.iter().flat_map(|charging| charging.phones.keys());
        let pcf = Pcf::with_allowances(allowances).with_paying(paying.copied());
        (PCF, PCF_NAME.to_owned(), AnyNode::Pcf(Box::new(pcf)))
    });
    let chf = charging.map(|charging| {
        let chf = AnyNode::Chf(Box::new(Chf::new(charging)));
        (CHF, CHF_NAME.to_owned(), chf)
    });
    pcf.into_iter().chain(chf)
}
