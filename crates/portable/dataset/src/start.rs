//! What there is when a recording starts in the middle of a run.

use std::net::Ipv4Addr;

use rusty_core_amf::OnN2;
use rusty_core_codec::nas::sm::PduAddress;
use rusty_core_codec::pfcp::Seid;
use rusty_core_gnb::{Gnb, OverTwo, Tunnels};
use rusty_core_node::NodeId;
use rusty_core_scenario::Scenario;
use rusty_core_setup::{Antenna, AnyNode, Simulation, places};
use rusty_core_smf::InUpf;
use rusty_core_types::{
    Gather as _, PduSessionId, Supi, Teid,
    collections::{BTreeMap, BTreeSet},
};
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
    second_gnbs: Vec<SecondGnb>,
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
    /// Whether it failed and has not started again, so that it has nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    off: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    weakened: Option<Weakened>,
}

/// A gNB whose signal is weaker than usual, in hundredths of a dB.
#[derive(Serialize)]
struct Weakened {
    now: u16,
    /// What it goes to, and how much longer that takes.
    by: u16,
    over_ns: u128,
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
    /// What the old and the new gNB call the phone on Xn, while it goes from one to the other.
    #[serde(skip_serializing_if = "Option::is_none")]
    source_ue_xnap_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_ue_xnap_id: Option<u32>,
    /// None if only the AMF has the connection.
    data_sessions: Vec<OnN3>,
}

/// What two gNBs have for a phone that uses both, is about to, or did until just now.
#[derive(Serialize)]
struct SecondGnb {
    gnb: String,
    first_gnb: String,
    /// Unless neither of them knows who it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    phone: Option<String>,
    /// What the first and the second gNB call the phone on Xn (TS 38.423 §9.2.3.16).
    first_ue_xnap_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    second_ue_xnap_id: Option<u32>,
    /// Those that the second gNB has.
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

/// What an SMF, a UPF or the AMF has for a data session.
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
    /// What the SMF calls it on N11, or has called it if only the AMF still has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<u64>,
    /// At the UPF that sends to the gNB.
    #[serde(skip_serializing_if = "Option::is_none")]
    n4: Option<OnN4>,
    /// At the UPFs behind that one, up to the one at the data network.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    n4_behind: Vec<OnN4>,
}

/// What a data session is called on N4.
#[derive(Serialize)]
struct OnN4 {
    upf: String,
    smf_seid: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    upf_seid: Option<u64>,
    /// The tunnels in which the UPF gets packets for it.
    upf_teids: BTreeSet<Teid>,
    /// Those in which it can send packets to gNBs. A gNB can have forgotten its end.
    to_gnbs: Vec<ToGnb>,
    /// Those to other UPFs, in both directions.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    to_upfs: Vec<ToUpf>,
}

#[derive(Serialize)]
struct ToGnb {
    gnb: String,
    gnb_teid: Teid,
}

#[derive(Serialize)]
struct ToUpf {
    upf: String,
    upf_teid: Teid,
}

/// The tunnel of a data session at a gNB, with the TEID of each end.
#[derive(Serialize)]
struct OnN3 {
    number: PduSessionId,
    gnb_teid: Teid,
    upf_teid: Teid,
    /// Where the old gNB of the phone sends what it still gets.
    #[serde(skip_serializing_if = "Option::is_none")]
    from_gnb_teid: Option<Teid>,
}

/// A gNB passes on what still comes for a session that another gNB has now.
#[derive(Serialize)]
struct PassedOn {
    gnb: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    phone: Option<String>,
    gnb_teid: Teid,
    to: String,
    to_teid: Teid,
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
        let mut antennas = places(scenario).antennas;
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
                    AnyNode::Gnb(gnb) => Some(gnb.is_ready() && !simulation.sim.is_off(id)),
                    _ => None,
                },
                off: simulation.sim.is_off(id),
                weakened: simulation.weakness(id).map(|(now, by, over)| Weakened {
                    now,
                    by,
                    over_ns: over.as_nanos(),
                }),
            });
        }
        let by_supi: BTreeMap<_, _> = (simulation.sim.nodes())
            .filter_map(|(id, node)| match node {
                AnyNode::Phone(phone) => Some((phone.supi(), id)),
                _ => None,
            })
            .gather();
        Self {
            format: FORMAT,
            moment,
            nodes,
            phones,
            connections: connections(simulation, &by_supi),
            second_gnbs: second_gnbs(simulation),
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
    for (id, gnb) in gnbs(simulation) {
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
                source_ue_xnap_id: it.on_xn.map(|(source, _)| source.0),
                target_ue_xnap_id: it.on_xn.and_then(|(_, target)| Some(target?.0)),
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
        source_ue_xnap_id: None,
        target_ue_xnap_id: None,
        data_sessions: Vec::new(),
    }));
    connections
}

/// Those that are on. The others have nothing any more.
fn gnbs(simulation: &Simulation) -> impl Iterator<Item = (NodeId, &Gnb)> {
    let nodes = simulation.sim.nodes();
    nodes.filter_map(|(id, node)| match node {
        AnyNode::Gnb(gnb) if !simulation.sim.is_off(id) => Some((id, &**gnb)),
        _ => None,
    })
}

/// What the first gNBs know, and what the second ones do. One can have let go already what the other still has.
fn second_gnbs(simulation: &Simulation) -> Vec<SecondGnb> {
    let mut all = BTreeMap::new();
    for (first, gnb) in gnbs(simulation) {
        let phones = gnb.as_first();
        all.extend(phones.map(|it| ((first, it.other, it.first_id), (it, Vec::new()))));
    }
    for (second, gnb) in gnbs(simulation) {
        for (id, mut it) in gnb.as_second() {
            let key = (it.other, second, it.first_id);
            // The phone may not be there yet.
            it.phone = it.phone.or_else(|| all.get(&key)?.0.phone);
            all.insert(key, (it, gnb.tunnels(id).map(on_n3).collect()));
        }
    }
    let of_phone = |((first, second, _), (it, data_sessions)): (_, (OverTwo, _))| SecondGnb {
        gnb: name(simulation, second),
        first_gnb: name(simulation, first),
        phone: it.phone.map(|phone| name(simulation, phone)),
        first_ue_xnap_id: it.first_id.0,
        second_ue_xnap_id: it.second_id.map(|id| id.0),
        data_sessions,
    };
    all.into_iter().map(of_phone).collect()
}

fn on_n3(tunnels: Tunnels) -> OnN3 {
    OnN3 {
        number: tunnels.session,
        gnb_teid: tunnels.downlink,
        upf_teid: tunnels.uplink,
        from_gnb_teid: tunnels.from_gnb,
    }
}

fn passed_on(simulation: &Simulation) -> Vec<PassedOn> {
    let mut all = Vec::new();
    for (id, gnb) in gnbs(simulation) {
        all.extend(gnb.passed_on().map(|it| PassedOn {
            gnb: name(simulation, id),
            phone: it.phone.map(|phone| name(simulation, phone)),
            gnb_teid: it.tunnel,
            to: name(simulation, it.to),
            to_teid: it.next,
        }));
    }
    all
}

/// The sessions of UPFs, each with the address of its phone, by the UPF, the SMF, and what that one calls it.
type AtUpfs = BTreeMap<(NodeId, NodeId, Seid), (Option<Ipv4Addr>, OnN4)>;

fn at_upfs(simulation: &Simulation) -> AtUpfs {
    let by_address: BTreeMap<_, _> = (simulation.addresses.iter())
        .map(|(&id, &address)| (address, id))
        .gather();
    let mut sessions = AtUpfs::new();
    for (id, node) in simulation.sim.nodes() {
        let AnyNode::Upf(upf) = node else {
            continue;
        };
        for (Seid(seid), session) in upf.sessions() {
            let rules = session.rules();
            let (mut to_gnbs, mut to_upfs) = (Vec::new(), Vec::new());
            for (address, teid) in rules.onward_tunnels() {
                let Some(&next) = by_address.get(&address) else {
                    continue;
                };
                let name = name(simulation, next);
                if matches!(simulation.sim.node(next), Some(AnyNode::Upf(_))) {
                    to_upfs.push(ToUpf {
                        upf: name,
                        upf_teid: teid,
                    });
                } else {
                    to_gnbs.push(ToGnb {
                        gnb: name,
                        gnb_teid: teid,
                    });
                }
            }
            let on_n4 = OnN4 {
                upf: name(simulation, id),
                smf_seid: session.remote().0,
                upf_seid: Some(seid),
                upf_teids: rules.tunnels(),
                to_gnbs,
                to_upfs,
            };
            let address = rules.phones().first().copied();
            sessions.insert((id, session.smf(), session.remote()), (address, on_n4));
        }
    }
    sessions
}

/// What the SMFs have, then what only a UPF has, and then what only the AMF thinks that an SMF has.
fn network_sessions(
    simulation: &Simulation,
    by_supi: &BTreeMap<Supi, NodeId>,
) -> Vec<NetworkSession> {
    let name = |id| name(simulation, id);
    let phone = |supi| by_supi.get(&supi).copied().map(name);
    let mut at_upfs = at_upfs(simulation);
    let mut sessions = Vec::new();
    let mut contexts = BTreeSet::new();
    for (id, node) in simulation.sim.nodes() {
        let AnyNode::Smf(smf) = node else {
            continue;
        };
        for it in smf.known_sessions() {
            contexts.extend(it.context.map(|context| (id, context)));
            let mut on_n4 = it.in_upfs.into_iter().map(|it| {
                let at_upf = at_upfs.remove(&(it.upf, id, it.local));
                at_upf.map_or_else(|| only_at_smf(name(it.upf), it), |(_, on_n4)| on_n4)
            });
            sessions.push(NetworkSession {
                phone: phone(it.supi),
                number: Some(it.session),
                address: it.address,
                data_network: Some(it.data_network.to_string()),
                slice: Some(it.slice.to_string()),
                smf: name(id),
                context: it.context.map(|context| context.0),
                n4: on_n4.next(),
                n4_behind: on_n4.collect(),
            });
        }
    }
    let forgotten_by_smf = at_upfs
        .into_iter()
        .map(|((_, smf, _), (address, n4))| NetworkSession {
            phone: None,
            number: None,
            address,
            data_network: None,
            slice: None,
            smf: name(smf),
            context: None,
            n4: Some(n4),
            n4_behind: Vec::new(),
        });
    sessions.extend(forgotten_by_smf);
    for (_, node) in simulation.sim.nodes() {
        if let AnyNode::Amf(amf) = node {
            let others = amf
                .session_contexts()
                .filter(|it| !contexts.contains(&(it.3, it.4)));
            sessions.extend(
                others.map(|(supi, number, slice, smf, context)| NetworkSession {
                    phone: phone(supi),
                    number: Some(number),
                    address: None,
                    data_network: None,
                    slice: Some(slice.to_string()),
                    smf: name(smf),
                    context: Some(context.0),
                    n4: None,
                    n4_behind: Vec::new(),
                }),
            );
        }
    }
    sessions
}

/// The UPF has not got it yet, or has deleted it already.
fn only_at_smf(upf: String, session: InUpf) -> OnN4 {
    OnN4 {
        upf,
        smf_seid: session.local.0,
        upf_seid: session.remote.map(|Seid(seid)| seid),
        upf_teids: BTreeSet::new(),
        to_gnbs: Vec::new(),
        to_upfs: Vec::new(),
    }
}

fn phone_now(
    id: NodeId,
    phone: &Phone,
    simulation: &Simulation,
    mut gutis: BTreeSet<String>,
) -> PhoneNow {
    gutis.extend(phone.temporary_identity().map(|guti| guti.to_string()));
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
