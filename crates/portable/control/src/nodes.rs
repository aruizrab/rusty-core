//! The state of the nodes of a run.

use rusty_core_codec::nas::sm::PduAddress;
use rusty_core_node::NodeId;
use rusty_core_setup::{AnyNode, Simulation};
use rusty_core_types::collections::BTreeSet;
use rusty_core_ue::{DataSession, Phone};

use crate::words::Words;
use crate::{Error, v1alpha1 as api};

const DEFAULT_PAGE: u32 = 100;
const MAX_PAGE: u32 = 1000;
/// Also in `control.proto`. There are far fewer.
const MAX_KINDS: usize = 1000;

pub(crate) fn list(
    simulation: &Simulation,
    request: api::ListNodesRequest,
) -> Result<api::ListNodesResponse, Error> {
    if request.kinds.len() > MAX_KINDS {
        let message = format!("this asks for more than {MAX_KINDS} kinds of nodes");
        return Err(Error::invalid(message));
    }
    let kinds: BTreeSet<_> = request.kinds.into_iter().collect();
    for &kind in &kinds {
        if matches!(
            api::NodeKind::try_from(kind),
            Err(_) | Ok(api::NodeKind::Unspecified)
        ) {
            return Err(Error::invalid(format!("there is no kind {kind} of nodes")));
        }
    }
    let names = Words::new("name of a node", request.names)?;
    let size = match request.page_size {
        0 => DEFAULT_PAGE,
        size => size.min(MAX_PAGE),
    };
    // The number of the first node of the page. Nodes are in the order of their numbers, so new
    // ones do not make a page skip or repeat others.
    let start: u64 = match request.page_token.as_str() {
        "" => 0,
        token => token.parse().map_err(|_| {
            let message = format!("{token:?} is not a `next_page_token` of an earlier answer");
            Error::invalid(message)
        })?,
    };
    let is_wanted = |id: &NodeId, node: &AnyNode| {
        (kinds.is_empty() || kinds.contains(&kind(node).into()))
            && names.have(Some(&name(simulation, *id)))
    };
    let nodes = simulation.sim.nodes();
    let nodes = nodes.skip_while(|(id, _)| id.as_u64() < start);
    let mut nodes = nodes.filter(|(id, node)| is_wanted(id, node));
    let page = nodes.by_ref().take(size as usize);
    let page = page.map(|(id, node)| describe(simulation, id, node));
    Ok(api::ListNodesResponse {
        nodes: page.collect(),
        next_page_token: nodes
            .next()
            .map_or_else(String::new, |(id, _)| id.as_u64().to_string()),
        time_ns: simulation.sim.now().as_nanos(),
    })
}

const fn kind(node: &AnyNode) -> api::NodeKind {
    match node {
        AnyNode::Amf(_) => api::NodeKind::Amf,
        AnyNode::Ausf(_) => api::NodeKind::Ausf,
        AnyNode::Udm(_) => api::NodeKind::Udm,
        AnyNode::Nssf(_) => api::NodeKind::Nssf,
        AnyNode::Pcf(_) => api::NodeKind::Pcf,
        AnyNode::Eir(_) => api::NodeKind::Eir,
        AnyNode::Nsacf(_) => api::NodeKind::Nsacf,
        AnyNode::Smf(_) => api::NodeKind::Smf,
        AnyNode::Upf(_) => api::NodeKind::Upf,
        AnyNode::DataNetwork(_) => api::NodeKind::DataNetwork,
        AnyNode::Gnb(_) => api::NodeKind::Gnb,
        AnyNode::Phone(_) => api::NodeKind::Phone,
    }
}

fn describe(simulation: &Simulation, id: NodeId, node: &AnyNode) -> api::Node {
    let address = simulation.addresses.get(&id);
    let state = match node {
        AnyNode::Amf(amf) => Some(api::node::State::Amf(api::AmfState {
            registered_phones: number(amf.registered_phones()),
            connected_phones: number(amf.connected_phones()),
        })),
        AnyNode::Upf(upf) => Some(api::node::State::Upf(api::UpfState {
            data_sessions: number(upf.sessions().count()),
        })),
        AnyNode::Gnb(_) if simulation.sim.is_off(id) => {
            Some(api::node::State::Gnb(api::GnbState::default()))
        }
        AnyNode::Gnb(gnb) => Some(api::node::State::Gnb(api::GnbState {
            ready: gnb.is_ready(),
            phones: number(gnb.known_phones()),
        })),
        AnyNode::Phone(phone) => Some(api::node::State::Phone(phone_state(simulation, phone))),
        AnyNode::Ausf(_)
        | AnyNode::Udm(_)
        | AnyNode::Nssf(_)
        | AnyNode::Pcf(_)
        | AnyNode::Eir(_)
        | AnyNode::Nsacf(_)
        | AnyNode::Smf(_)
        | AnyNode::DataNetwork(_) => None,
    };
    api::Node {
        name: name(simulation, id),
        kind: kind(node).into(),
        address: address.map_or_else(String::new, ToString::to_string),
        state,
    }
}

fn phone_state(simulation: &Simulation, phone: &Phone) -> api::PhoneState {
    let traffic = phone.traffic();
    let sessions = phone.data_sessions();
    api::PhoneState {
        registered: phone.is_registered(),
        gnb: name(simulation, phone.gnb()),
        data_sessions: sessions
            .map(|(number, session)| api::DataSession {
                number: number.get().into(),
                address: address(session),
                data_network: session
                    .dnn
                    .as_ref()
                    .map_or_else(String::new, ToString::to_string),
            })
            .collect(),
        answered_pings: phone.answered_pings(),
        sent_packets: traffic.sent.packets,
        received_packets: traffic.received.packets,
    }
}

/// The core only gives out IPv4 so far, and an identifier alone is not an IPv6 address.
fn address(session: &DataSession) -> String {
    match session.address {
        Some(PduAddress::V4(address) | PduAddress::V4v6(address, _)) => address.to_string(),
        Some(PduAddress::V6(_)) | None => String::new(),
    }
}

/// As in the events.
fn name(simulation: &Simulation, id: NodeId) -> String {
    let name = simulation.names.get(&id);
    name.cloned().unwrap_or_else(|| id.to_string())
}

/// There are never nearly as many.
pub(crate) fn number(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}
