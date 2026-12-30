//! What there is when a recording starts in the middle of a run.

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

use rusty_core_amf::OnN2;
use rusty_core_codec::nas::sm::PduAddress;
use rusty_core_codec::pfcp::Seid;
use rusty_core_gnb::Tunnels;
use rusty_core_node::NodeId;
use rusty_core_scenario::Scenario;
use rusty_core_setup::{Antenna, AnyNode, Simulation, antennas};
use rusty_core_types::{PduSessionId, Supi};
use rusty_core_ue::Phone;
use serde::Serialize;

use crate::manifest::Moment;
use crate::node_name;

/// Version of the file.
const FORMAT: u32 = 1;

/// The content of `start.json`: each thing that has a number in messages, as each node that has it knows it.
/// They can disagree, and one can still have what the others have already let go. `docs/datasets.md`
/// describes it.
#[derive(Serialize)]
pub(crate) struct Start {
    format: u32,
    #[serde(flatten)]
    moment: Moment,
    /// Everything but phones.
    nodes: Vec<OtherNode>,
    phones: Vec<PhoneNow>,
    /// Those of all gNBs and the AMF, so a phone can have two while it changes its gNB.
    connections: Vec<Connection>,
    passed_on: Vec<PassedOn>,
    network_sessions: Vec<NetworkSession>,
}

#[derive(Serialize)]
struct OtherNode {
    node: String,
    /// What `data` in the event tables calls it, as in a `started` row.
    number: NodeId,
    /// On N3 or N4.
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<Ipv4Addr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    antenna: Option<Antenna>,
    /// Whether the AMF accepted it. Only of a gNB.
    #[serde(skip_serializing_if = "Option::is_none")]
    ready: Option<bool>,
}

#[derive(Serialize)]
struct PhoneNow {
    node: String,
    number: NodeId,
    supi: Supi,
    /// The temporary identities that it or the AMF uses for it.
    gutis: BTreeSet<String>,
    /// What the phone thinks.
    registered: bool,
    /// Whether it is gone, so that it hears nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    vanished: bool,
    /// The gNB that it is connected to or on its way to, or that it used last.
    gnb: String,
    data_sessions: Vec<Session>,
}

/// What a gNB or the AMF has for a phone, which can be gone or on its way.
#[derive(Serialize)]
struct Connection {
    gnb: String,
    /// Unless neither the gNB nor the AMF knows who it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    phone: Option<String>,
    /// What the gNB and the AMF call the phone on N2 (TS 38.413 §9.3.3).
    #[serde(skip_serializing_if = "Option::is_none")]
    ran_ue_ngap_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    amf_ue_ngap_id: Option<u64>,
    /// None if only the AMF has the connection.
    data_sessions: Vec<OnN3>,
}

/// A data session as its phone knows it.
#[derive(Serialize)]
struct Session {
    number: PduSessionId,
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<Ipv4Addr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    data_network: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slice: Option<String>,
}

/// What the SMF, a UPF or both have for a data session.
#[derive(Serialize)]
struct NetworkSession {
    #[serde(skip_serializing_if = "Option::is_none")]
    phone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    number: Option<PduSessionId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<Ipv4Addr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    data_network: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slice: Option<String>,
    smf: String,
    /// What the SMF calls it on N11, while the session goes on.
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    n4: Option<OnN4>,
}

/// What a data session is called on N4.
#[derive(Serialize)]
struct OnN4 {
    upf: String,
    smf_seid: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    upf_seid: Option<u64>,
    /// The tunnels in which the UPF gets packets for it.
    upf_teids: BTreeSet<u32>,
}

/// A session of a UPF: what the UPF calls it, the address of its phone and its tunnels.
struct AtUpf {
    seid: u64,
    address: Option<Ipv4Addr>,
    teids: BTreeSet<u32>,
}

/// The tunnel of a data session at a gNB, with the TEID of each end.
#[derive(Serialize)]
struct OnN3 {
    number: PduSessionId,
    gnb_teid: u32,
    upf_teid: u32,
    /// Where the old gNB of the phone sends what it still gets.
    #[serde(skip_serializing_if = "Option::is_none")]
    from_gnb_teid: Option<u32>,
}

/// An old gNB passes on what still comes for a phone that has left.
#[derive(Serialize)]
struct PassedOn {
    gnb: String,
    phone: String,
    gnb_teid: u32,
    to: String,
    to_teid: u32,
}

impl Start {
    /// `scenario` is the one that the simulation started with.
    pub(crate) fn new(scenario: &Scenario, simulation: &Simulation, moment: Moment) -> Self {
        let mut gutis = BTreeMap::<Supi, BTreeSet<String>>::new();
        for (_, node) in simulation.sim.nodes() {
            if let AnyNode::Amf(amf) = node {
                for (supi, guti) in amf.temporary_identities() {
                    gutis.entry(supi).or_default().insert(guti.to_string());
                }
            }
        }
        let mut antennas = antennas(scenario);
        let mut nodes = Vec::new();
        let mut phones = Vec::new();
        for (id, node) in simulation.sim.nodes() {
            if let AnyNode::Phone(phone) = node {
                let gutis = gutis.remove(&phone.supi()).unwrap_or_default();
                phones.push(phone_now(id, phone, simulation, gutis));
                continue;
            }
            nodes.push(OtherNode {
                node: name(simulation, id),
                number: id,
                address: simulation.addresses.get(&id).copied(),
                antenna: antennas.remove(&id),
                ready: match node {
                    AnyNode::Gnb(gnb) => Some(gnb.is_ready()),
                    _ => None,
                },
            });
        }
        let by_supi: BTreeMap<_, _> = (simulation.sim.nodes())
            .filter_map(|(id, node)| match node {
                AnyNode::Phone(phone) => Some((phone.supi(), id)),
                _ => None,
            })
            .collect();
        Self {
            format: FORMAT,
            moment,
            nodes,
            phones,
            connections: connections(simulation, &by_supi),
            passed_on: passed_on(simulation),
            network_sessions: network_sessions(simulation, &by_supi),
        }
    }
}

fn name(simulation: &Simulation, id: NodeId) -> String {
    node_name(&simulation.names, id).into_owned()
}

/// What the gNBs have, and then what only the AMF has.
fn connections(simulation: &Simulation, by_supi: &BTreeMap<Supi, NodeId>) -> Vec<Connection> {
    let mut at_amf = BTreeMap::new();
    for (_, node) in simulation.sim.nodes() {
        if let AnyNode::Amf(amf) = node {
            at_amf.extend(amf.connections().map(|it| (it.amf_id, it)));
        }
    }
    let phone_of = |amf_id| by_supi.get(&at_amf.get(&amf_id)?.supi?).copied();
    let name = |id| name(simulation, id);
    let mut at_gnbs = BTreeSet::new();
    let mut connections = Vec::new();
    for (id, node) in simulation.sim.nodes() {
        let AnyNode::Gnb(gnb) = node else {
            continue;
        };
        for it in gnb.connections() {
            // The gNB does not know at first what the AMF calls it.
            let amf_id = it.amf_id.or_else(|| {
                let same = |other: &&OnN2| other.gnb == id && other.ran_id == Some(it.ran_id);
                at_amf.values().find(same).map(|other| other.amf_id)
            });
            at_gnbs.extend(amf_id.map(|amf_id| (id, amf_id)));
            // Nor who is on its way or was there.
            let phone = it.phone.or_else(|| phone_of(amf_id?));
            connections.push(Connection {
                gnb: name(id),
                phone: phone.map(name),
                ran_ue_ngap_id: Some(it.ran_id.0),
                amf_ue_ngap_id: amf_id.map(u64::from),
                data_sessions: gnb.tunnels(it.ran_id).map(on_n3).collect(),
            });
        }
    }
    let others = at_amf
        .values()
        .filter(|it| !at_gnbs.contains(&(it.gnb, it.amf_id)));
    connections.extend(others.map(|it| Connection {
        gnb: name(it.gnb),
        phone: phone_of(it.amf_id).map(name),
        ran_ue_ngap_id: it.ran_id.map(|id| id.0),
        amf_ue_ngap_id: Some(it.amf_id.into()),
        data_sessions: Vec::new(),
    }));
    connections
}

fn on_n3(tunnels: Tunnels) -> OnN3 {
    OnN3 {
        number: tunnels.session,
        gnb_teid: tunnels.downlink.0,
        upf_teid: tunnels.uplink.0,
        from_gnb_teid: tunnels.from_gnb.map(|teid| teid.0),
    }
}

fn passed_on(simulation: &Simulation) -> Vec<PassedOn> {
    let mut all = Vec::new();
    for (id, node) in simulation.sim.nodes() {
        if let AnyNode::Gnb(gnb) = node {
            all.extend(gnb.passed_on().map(|it| PassedOn {
                gnb: name(simulation, id),
                phone: name(simulation, it.phone),
                gnb_teid: it.tunnel.0,
                to: name(simulation, it.to),
                to_teid: it.next.0,
            }));
        }
    }
    all
}

/// What the SMFs have, and then what only a UPF has.
fn network_sessions(
    simulation: &Simulation,
    by_supi: &BTreeMap<Supi, NodeId>,
) -> Vec<NetworkSession> {
    // By the UPF, the SMF, and what that one calls it.
    let mut at_upfs = BTreeMap::new();
    for (id, node) in simulation.sim.nodes() {
        if let AnyNode::Upf(upf) = node {
            at_upfs.extend(upf.sessions().map(|(Seid(seid), session)| {
                let at_upf = AtUpf {
                    seid,
                    address: session.rules().phones().first().copied(),
                    teids: session
                        .rules()
                        .tunnels()
                        .iter()
                        .map(|teid| teid.0)
                        .collect(),
                };
                ((id, session.smf(), session.remote()), at_upf)
            }));
        }
    }
    let mut sessions = Vec::new();
    for (id, node) in simulation.sim.nodes() {
        let AnyNode::Smf(smf) = node else {
            continue;
        };
        sessions.extend(smf.known_sessions().map(|it| NetworkSession {
            phone: (by_supi.get(&it.supi)).map(|&id| name(simulation, id)),
            number: Some(it.session),
            address: it.in_upf.map(|it| it.address),
            data_network: Some(it.data_network.to_string()),
            slice: Some(it.slice.to_string()),
            smf: name(simulation, id),
            context: it.context.map(|context| context.0),
            n4: it.in_upf.map(|it| {
                let at_upf = at_upfs.remove(&(it.upf, id, it.local));
                let known_by_smf = it.remote.map(|Seid(seid)| seid);
                OnN4 {
                    upf: name(simulation, it.upf),
                    smf_seid: it.local.0,
                    upf_seid: at_upf.as_ref().map(|it| it.seid).or(known_by_smf),
                    upf_teids: at_upf.map_or_else(BTreeSet::new, |it| it.teids),
                }
            }),
        }));
    }
    sessions.extend(
        at_upfs
            .into_iter()
            .map(|((upf, smf, local), it)| NetworkSession {
                phone: None,
                number: None,
                address: it.address,
                data_network: None,
                slice: None,
                smf: name(simulation, smf),
                context: None,
                n4: Some(OnN4 {
                    upf: name(simulation, upf),
                    smf_seid: local.0,
                    upf_seid: Some(it.seid),
                    upf_teids: it.teids,
                }),
            }),
    );
    sessions
}

fn phone_now(
    id: NodeId,
    phone: &Phone,
    simulation: &Simulation,
    mut gutis: BTreeSet<String>,
) -> PhoneNow {
    gutis.extend(phone.guti().map(|guti| guti.to_string()));
    let sessions = phone.data_sessions().map(|(number, session)| Session {
        number,
        address: match session.address {
            Some(PduAddress::V4(address) | PduAddress::V4v6(address, _)) => Some(address),
            Some(PduAddress::V6(_)) | None => None,
        },
        data_network: session.dnn.as_ref().map(ToString::to_string),
        slice: session.slice.map(|slice| slice.to_string()),
    });
    PhoneNow {
        node: name(simulation, id),
        number: id,
        supi: phone.supi(),
        gutis,
        registered: phone.is_registered(),
        vanished: phone.has_vanished(),
        gnb: name(simulation, phone.gnb()),
        data_sessions: sessions.collect(),
    }
}
