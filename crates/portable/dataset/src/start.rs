//! What there is when a recording starts in the middle of a run.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use rusty_core_codec::nas::sm::PduAddress;
use rusty_core_codec::pfcp::Seid;
use rusty_core_node::NodeId;
use rusty_core_scenario::Scenario;
use rusty_core_setup::{Antenna, AnyNode, Simulation, antennas};
use rusty_core_smf::InUpf;
use rusty_core_types::{PduSessionId, Supi};
use rusty_core_ue::Phone;
use serde::Serialize;

use crate::manifest::Moment;
use crate::node_name;

/// Version of the file.
const FORMAT: u32 = 1;

/// The content of `start.json`: the nodes, the connections of phones and their data sessions, with
/// the numbers that messages call them by. `docs/datasets.md` describes it.
#[derive(Serialize)]
pub(crate) struct Start {
    format: u32,
    #[serde(flatten)]
    moment: Moment,
    /// Everything but phones.
    nodes: Vec<OtherNode>,
    phones: Vec<PhoneNow>,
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
    /// What the phone thinks.
    registered: bool,
    /// Whether it is gone, so that it hears nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    vanished: bool,
    /// The gNB that it is connected to, or that it used last.
    gnb: String,
    /// Only if it is connected.
    #[serde(skip_serializing_if = "Option::is_none")]
    connection: Option<Connection>,
    data_sessions: Vec<Session>,
}

/// What the gNB and the AMF call the phone on N2 (TS 38.413 §9.3.3).
#[derive(Serialize)]
struct Connection {
    ran_ue_ngap_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    amf_ue_ngap_id: Option<u64>,
}

#[derive(Serialize)]
struct Session {
    number: PduSessionId,
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<Ipv4Addr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    data_network: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slice: Option<String>,
    /// Whether only the network has it, because the phone does not know of it yet, or never learned
    /// of it or of its end.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    only_in_network: bool,
    /// What it is called on N4.
    #[serde(skip_serializing_if = "Option::is_none")]
    n4: Option<InN4>,
    /// Its tunnel on N3, only while the phone is connected.
    #[serde(skip_serializing_if = "Option::is_none")]
    n3: Option<OnN3>,
}

#[derive(Serialize)]
struct InN4 {
    upf: String,
    smf_seid: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    upf_seid: Option<u64>,
}

/// Which TEID each end has.
#[derive(Serialize)]
struct OnN3 {
    gnb_teid: u32,
    upf_teid: u32,
}

impl Start {
    /// `scenario` is the one that the simulation started with.
    pub(crate) fn new(scenario: &Scenario, simulation: &Simulation, moment: Moment) -> Self {
        let name = |id| node_name(&simulation.names, id).into_owned();
        let mut in_upfs = BTreeMap::<Supi, Vec<InUpf<'_>>>::new();
        for (_, node) in simulation.sim.nodes() {
            if let AnyNode::Smf(smf) = node {
                for session in smf.sessions_in_upfs() {
                    in_upfs.entry(session.supi).or_default().push(session);
                }
            }
        }
        let mut antennas = antennas(scenario);
        let mut start = Self {
            format: FORMAT,
            moment,
            nodes: Vec::new(),
            phones: Vec::new(),
        };
        for (id, node) in simulation.sim.nodes() {
            if let AnyNode::Phone(phone) = node {
                let in_upfs = in_upfs.remove(&phone.supi()).unwrap_or_default();
                let phone = phone_now(id, phone, simulation, in_upfs);
                start.phones.push(phone);
                continue;
            }
            start.nodes.push(OtherNode {
                node: name(id),
                number: id,
                address: simulation.addresses.get(&id).copied(),
                antenna: antennas.remove(&id),
                ready: match node {
                    AnyNode::Gnb(gnb) => Some(gnb.is_ready()),
                    _ => None,
                },
            });
        }
        start
    }
}

fn phone_now(
    id: NodeId,
    phone: &Phone,
    simulation: &Simulation,
    mut in_upfs: Vec<InUpf<'_>>,
) -> PhoneNow {
    let name = |id| node_name(&simulation.names, id).into_owned();
    let gnb = match simulation.sim.node(phone.gnb()) {
        Some(AnyNode::Gnb(gnb)) => Some(gnb),
        _ => None,
    };
    let numbers = gnb.and_then(|gnb| gnb.numbers(id));
    let tunnels = gnb.into_iter().flat_map(|gnb| gnb.data_sessions(id));
    let mut tunnels: BTreeMap<_, _> = tunnels
        .map(|(number, session)| {
            let on_n3 = OnN3 {
                gnb_teid: session.downlink.0,
                upf_teid: session.uplink.teid.0,
            };
            (number, on_n3)
        })
        .collect();
    let in_n4 = |it: &InUpf<'_>| InN4 {
        upf: name(it.upf),
        smf_seid: it.local.0,
        upf_seid: it.remote.map(|Seid(seid)| seid),
    };
    let sessions = phone.data_sessions().map(|(number, session)| Session {
        number,
        address: match session.address {
            Some(PduAddress::V4(address) | PduAddress::V4v6(address, _)) => Some(address),
            Some(PduAddress::V6(_)) | None => None,
        },
        data_network: session.dnn.as_ref().map(ToString::to_string),
        slice: session.slice.map(|slice| slice.to_string()),
        only_in_network: false,
        // The newest, if an old one with this number has not ended everywhere.
        n4: (in_upfs.iter().rposition(|it| it.session == number))
            .map(|at| in_n4(&in_upfs.remove(at))),
        n3: tunnels.remove(&number),
    });
    let mut sessions: Vec<_> = sessions.collect();
    let others = in_upfs.iter().map(|it| Session {
        number: it.session,
        address: Some(it.address),
        data_network: Some(it.data_network.to_string()),
        slice: Some(it.slice.to_string()),
        only_in_network: true,
        n4: Some(in_n4(it)),
        n3: tunnels.remove(&it.session),
    });
    sessions.extend(others);
    sessions.sort_by_key(|session| session.number);
    PhoneNow {
        node: name(id),
        number: id,
        supi: phone.supi(),
        registered: phone.is_registered(),
        vanished: phone.has_vanished(),
        gnb: name(phone.gnb()),
        data_sessions: sessions,
        connection: numbers.map(|(ran, amf)| Connection {
            ran_ue_ngap_id: ran.0,
            amf_ue_ngap_id: amf.map(u64::from),
        }),
    }
}
