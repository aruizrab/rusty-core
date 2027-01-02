//! The functions of the core, one of each, for a simulation and for a core in real time.

use std::time::Duration;

use std::net::Ipv4Addr;
use std::num::NonZeroU8;

use rusty_core_amf::{self as amf, Amf};
use rusty_core_ausf::{self as ausf, Ausf};
use rusty_core_codec::{
    pfcp::Timestamp,
    sbi::{OwnOverload, TELL_OTHERS},
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_data_network::{self as data_network, DataNetwork};
use rusty_core_eir::{self as eir, Eir};
use rusty_core_node::NodeId;
use rusty_core_nsacf::{self as nsacf, Nsacf};
use rusty_core_nssf::{self as nssf, Nssf};
use rusty_core_pcf::{Allowance, FlowsOfPhones, Pcf};
use rusty_core_scenario::UserTraffic;
use rusty_core_smf::{self as smf, UpfChoice};
use rusty_core_types::{
    AmfId, Gather as _, GnbId, Guami, Imei, Plmn, ServingNetworkName, Snssai, Supi,
    collections::{BTreeMap, BTreeSet},
};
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
pub(crate) const NSACF: NodeId = NodeId::new(10, 0);

pub(crate) const AMF_NAME: &str = "amf";
pub(crate) const AUSF_NAME: &str = "ausf";
pub(crate) const UDM_NAME: &str = "udm";
pub(crate) const SMF_NAME: &str = "smf";
pub(crate) const UPF_NAME: &str = "upf";
pub(crate) const NSSF_NAME: &str = "nssf";
pub(crate) const PCF_NAME: &str = "pcf";
pub(crate) const EIR_NAME: &str = "eir";
pub(crate) const NSACF_NAME: &str = "nsacf";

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
    /// Which streams the PCF gives flows of their own.
    pub(crate) flows: FlowsOfPhones,
    /// The devices that may not use the network, if there is a register that knows them.
    pub(crate) prohibited_devices: Option<BTreeSet<Imei>>,
    /// How many phones and sessions slices take. Without any, no function counts them.
    pub(crate) slice_limits: Vec<(Snssai, nsacf::Limits)>,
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
    pub(crate) defenses: Defenses,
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

/// What functions do while they are full. Without a time, they do not do it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Defenses {
    /// For how long the AMF turns phones away.
    pub(crate) amf_back_off: Option<Duration>,
    /// How long the AMF waits before it asks the gNBs to turn away more or fewer of them.
    pub(crate) ask_gnbs: Option<Duration>,
    /// How long phones wait before they ask for a data session again that the SMF refuses.
    pub(crate) smf_back_off: Option<Duration>,
    /// How long functions wait before they tell others to ask for less or more, by their names. Those that are not here
    /// wait as long as usual. With zero, they tell nobody.
    pub(crate) tell_others: BTreeMap<String, Duration>,
}

impl Defenses {
    /// Lets a function tell others how much it has to do.
    fn tell_others(&self, nodes: &mut [(NodeId, String, AnyNode)]) {
        for (_, name, node) in nodes {
            let every = self.tell_others.get(name).copied();
            if let Some(overload) = node.overload() {
                *overload = OwnOverload::new(every.or(Some(TELL_OTHERS)));
            }
        }
    }
}

impl Core<'_> {
    /// The functions with their names, in the order in which they start.
    pub(crate) fn nodes(self) -> Result<Vec<(NodeId, String, AnyNode)>, SetupError> {
        let Self {
            plmn,
            slices,
            has_nssf,
            has_pcf,
            flows,
            prohibited_devices,
            slice_limits,
            ciphering,
            periodic_update,
            session_inactivity_timer,
            rest,
            subscribers,
            allowances,
            home_network_keys,
            allowed_gnbs,
            limits,
            defenses,
            checks_senders,
            enforces_rates,
            upfs,
            upf_choice,
            user_traffic,
            servers,
            smf_address,
            epoch,
        } = self;
        let counts_phones = limited(&slice_limits, |limits| limits.phones.is_some());
        let counts_sessions = limited(&slice_limits, |limits| limits.sessions.is_some());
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
            nsacf: counts_phones.map(|slices| amf::NsacfChoice {
                nsacf: NSACF,
                slices,
            }),
            pcf: has_pcf.then_some(PCF),
            smfs: user_plane::smf_choices(slices, SMF, &upfs),
            limits,
            rest,
            back_off: defenses.amf_back_off,
            ask_gnbs: defenses.ask_gnbs,
        })?;
        let ausf = Ausf::new(ausf::Config {
            udm: UDM,
            serving_networks: std::iter::once(ServingNetworkName::from(plmn)).gather(),
        });
        let udm = Udm::new(subscribers, home_network_keys);
        let sessions = counts_sessions.map(|slices| smf::NsacfChoice {
            nsacf: NSACF,
            slices,
        });
        let times = [session_inactivity_timer, defenses.smf_back_off];
        let smf = user_plane::smf(
            slices,
            smf_address,
            &upfs,
            upf_choice,
            (has_pcf.then_some(PCF), sessions),
            (user_plane::protection(user_traffic), times),
            epoch,
        );
        // Only simulated phones say what to send. Strangers could ask for more than there is time for.
        let hosts = hosts(&servers, &upfs, !checks_senders);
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
            nodes.push(nssf(plmn, slices));
        }
        if has_pcf {
            nodes.push(pcf(allowances, flows));
        }
        nodes.extend(prohibited_devices.map(eir));
        nodes.extend(nsacf(slice_limits));
        defenses.tell_others(&mut nodes);
        Ok(nodes)
    }
}

/// The function that chooses slices.
fn nssf(plmn: Plmn, slices: &[Snssai]) -> (NodeId, String, AnyNode) {
    let nssf = Nssf::new(nssf::Config {
        plmn,
        slices: slices.iter().copied().gather(),
    });
    (NSSF, NSSF_NAME.to_owned(), AnyNode::Nssf(Box::new(nssf)))
}

/// The function that decides about data sessions, with what it knows about phones.
fn pcf(allowances: Vec<(Supi, Allowance)>, flows: FlowsOfPhones) -> (NodeId, String, AnyNode) {
    let mut pcf = Pcf::with_allowances(allowances);
    pcf.know_flows(flows);
    (PCF, PCF_NAME.to_owned(), AnyNode::Pcf(Box::new(pcf)))
}

/// The register of these devices, which are not allowed.
fn eir(prohibited: BTreeSet<Imei>) -> (NodeId, String, AnyNode) {
    let eir = Eir::new(eir::Config { prohibited });
    (EIR, EIR_NAME.to_owned(), AnyNode::Eir(Box::new(eir)))
}

/// The function that counts who uses these slices, if there are any.
fn nsacf(slices: Vec<(Snssai, nsacf::Limits)>) -> Option<(NodeId, String, AnyNode)> {
    if slices.is_empty() {
        return None;
    }
    let nsacf = Nsacf::new(nsacf::Config { slices });
    let nsacf = AnyNode::Nsacf(Box::new(nsacf));
    Some((NSACF, NSACF_NAME.to_owned(), nsacf))
}

/// The slices with such a limit, if there are any.
fn limited(
    limits: &[(Snssai, nsacf::Limits)],
    is_limited: fn(&nsacf::Limits) -> bool,
) -> Option<BTreeSet<Snssai>> {
    let limited = limits.iter().filter(|(_, limits)| is_limited(limits));
    let limited: BTreeSet<_> = limited.map(|(slice, _)| *slice).gather();
    (!limited.is_empty()).then_some(limited)
}

/// The servers in the data network. `takes_orders` says whether phones can tell them what to send.
fn hosts(
    servers: &[Server],
    upfs: &[UpfPlace],
    takes_orders: bool,
) -> Vec<(NodeId, String, AnyNode)> {
    let hosts = servers.iter().map(|server| {
        let host = DataNetwork::new(data_network::Config {
            // Each UPF knows itself which servers it reaches.
            upfs: upfs.iter().map(|upf| upf.node).gather(),
            host: server.address,
            takes_orders,
        });
        let host = AnyNode::DataNetwork(Box::new(host));
        (server.node, server.name.clone(), host)
    });
    hosts.collect()
}
