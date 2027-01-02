//! What the UPF, the gNB and the phone are told about a session. It has an ordinary flow for all
//! packets, except those that have [a flow of their own](crate::flows).

use alloc::{boxed::Box, vec, vec::Vec};
use core::{iter, net::Ipv4Addr};

use rusty_core_codec::{
    nas::sm::{
        self as nas, EstablishmentAccept, FlowChange, FlowDescription, Matches,
        ModificationCommand, PacketFilter, PduAddress, QosRule,
    },
    ngap::{
        self, Cause, CauseNas, ModifyRequestTransfer, QosFlow, SetupRequestTransfer,
        SetupResponseTransfer, Transfer, TunnelAddress,
    },
    pfcp::{
        Addresses, ApplyAction, BitRates, CreateFar, CreatePdr, CreateQer, CreateUrr, CreatedPdr,
        DestinationInterface, Direction, Family, FarId, ForwardingParameters, GateStatus,
        LocalTunnel, MeasurementInformation, MeasurementMethod, ModificationFlags, NetworkInstance,
        OuterHeaderCreation, OuterHeaderRemoval, Pdi, PdnType, PdrId, PhoneAddress, PhoneTraffic,
        QerId, RemoveFar, RemovePdr, RemoveUrr, ReportingTriggers, SessionModificationRequest,
        SourceInterface, Tunnel, UpdateFar, UpdateForwardingParameters, UpdatePdr, UpdateQer,
        UpdateUrr, UrrId, Volume,
    },
    sbi::npcf::Monitoring,
    session::{Ambr, SessionType, SscMode},
};
use rusty_core_types::{Dnn, Qfi, Snssai};
use serde::{Deserialize, Serialize};

use crate::{
    NewSession,
    flows::{Numbers, OtherFlows, Place},
    policy::Terms,
};

/// The ordinary flow of a session.
pub(crate) const FLOW: Qfi = match Qfi::new(1) {
    Ok(flow) => flow,
    Err(_) => panic!("1 is a flow number"),
};

/// Precedence of the rule for the phone. The default rule must have the highest value if it
/// matches all packets (TS 24.501 §6.2.5.1.1.2).
const RULE_PRECEDENCE: u8 = 255;
/// Precedence of the detection rules in the UPF for all packets. Those for some packets have lower
/// values, so they come first.
const PDR_PRECEDENCE: u32 = 255;

/// Packets from the phone.
const UPLINK: (PdrId, FarId) = (PdrId(1), FarId(1));
/// Packets to the phone.
const DOWNLINK: (PdrId, FarId) = (PdrId(2), FarId(2));
/// Packets from the old gNB of the phone to the new one.
const RELAY: (PdrId, FarId) = (PdrId(3), FarId(3));
/// Limits the rate of a session with only one flow, and marks its packets.
const LIMITS: QerId = QerId(1);
/// The two parts of that, for a session with several flows. Flows have the numbers up to 63.
pub(crate) const MARK: QerId = QerId(64);
pub(crate) const SESSION: QerId = QerId(65);

/// The detection rules for all packets.
pub(crate) const fn ordinary_pdrs() -> [PdrId; 2] {
    [UPLINK.0, DOWNLINK.0]
}

const fn traffic_of(address: Ipv4Addr, direction: Direction) -> PhoneTraffic {
    PhoneTraffic {
        direction,
        address: PhoneAddress::Given(Addresses::V4(address)),
    }
}

fn network(dnn: &Dnn) -> NetworkInstance {
    NetworkInstance(dnn.as_str().as_bytes().to_vec())
}

/// Detects packets of a flow from the phone.
pub(crate) fn from_phone(
    id: PdrId,
    (address, tunnel): (Ipv4Addr, LocalTunnel),
    flow: Qfi,
) -> CreatePdr {
    let detection = Pdi {
        source: SourceInterface::Access,
        tunnel: Some(tunnel),
        network: None,
        // Another source address would be forged.
        phone: vec![traffic_of(address, Direction::Source)],
        filters: Vec::new(),
        application: None,
        flows: vec![flow],
    };
    CreatePdr {
        id,
        precedence: PDR_PRECEDENCE,
        detection,
        outer_header_removal: Some(OuterHeaderRemoval::GtpUdpIpv4),
        far: Some(UPLINK.1),
        urrs: Vec::new(),
        qers: Vec::new(),
        predefined_rules: Vec::new(),
    }
}

/// Detects packets for the phone.
pub(crate) fn to_phone(id: PdrId, address: Ipv4Addr, dnn: &Dnn) -> CreatePdr {
    let detection = Pdi {
        source: SourceInterface::Core,
        tunnel: None,
        network: Some(network(dnn)),
        phone: vec![traffic_of(address, Direction::Destination)],
        filters: Vec::new(),
        application: None,
        flows: Vec::new(),
    };
    CreatePdr {
        id,
        precedence: PDR_PRECEDENCE,
        detection,
        outer_header_removal: None,
        far: Some(DOWNLINK.1),
        urrs: Vec::new(),
        qers: Vec::new(),
        predefined_rules: Vec::new(),
    }
}

/// The rules for the UPF (TS 23.501 §5.8.2.11). It keeps packets for the phone until
/// [`PlaneChange::Towards`] says where the gNB is. If there is a `monitoring`, it counts the
/// packets of the phone, and unless `is_open`, none pass.
pub(crate) fn user_plane(
    address: Ipv4Addr,
    dnn: &Dnn,
    terms: &Terms,
    is_open: bool,
    monitoring: Option<Monitoring>,
) -> NewSession {
    let flows = &terms.flows;
    let has_flows = !flows.is_empty();
    // All rules for packets from the phone get the same tunnel.
    let tunnel = LocalTunnel::Choose {
        family: Family::V4,
        same_as: has_flows.then_some(1),
    };
    let mut qers = limits(terms.ambr, has_flows, is_open);
    let mut pdrs = vec![
        from_phone(UPLINK.0, (address, tunnel), FLOW),
        to_phone(DOWNLINK.0, address, dnn),
    ];
    for pdr in &mut pdrs {
        pdr.qers = qers.iter().map(|qer| qer.id).collect();
        pdr.urrs = monitoring.map(urr).into_iter().collect();
    }
    let place = Place {
        address,
        dnn,
        tunnel,
        monitoring,
        is_open,
    };
    let of_flows = place.create(flows);
    pdrs.extend(of_flows.0);
    qers.extend(of_flows.1);
    NewSession {
        pdn_type: PdnType::Ipv4,
        pdrs,
        fars: vec![
            CreateFar {
                id: UPLINK.1,
                action: ApplyAction::FORW,
                forwarding: Some(ForwardingParameters {
                    destination: DestinationInterface::Core,
                    network: Some(network(dnn)),
                    outer_header: None,
                    transport_level_marking: None,
                }),
                bar: None,
            },
            CreateFar {
                id: DOWNLINK.1,
                // The phone can send before the UPF knows the tunnel of the gNB, so answers wait until then (TS 23.502
                // §4.3.2.2.1, step 16a). Nobody has to call the phone for them.
                action: ApplyAction::BUFF,
                forwarding: None,
                bar: None,
            },
        ],
        qers,
        urrs: monitoring.map(count_until).into_iter().collect(),
        is_watched: true,
    }
}

/// The rules for a UPF between a gNB and another UPF, which sends packets from the phone on to this
/// tunnel. The other way works like in [`user_plane`]. It neither looks into packets nor limits
/// them: the UPF at the data network does. TS 23.501 §5.7.1.8 leaves that to the SMF. `None` if
/// it cannot use the tunnel.
pub(crate) fn between(onward: ngap::Tunnel) -> Option<NewSession> {
    let onward = tunnel_to_upf(onward)?;
    let pdr = |(id, far), source| CreatePdr {
        id,
        precedence: PDR_PRECEDENCE,
        detection: Pdi {
            source,
            tunnel: Some(LocalTunnel::Choose {
                family: Family::V4,
                same_as: None,
            }),
            network: None,
            phone: Vec::new(),
            filters: Vec::new(),
            application: None,
            // Any. The packets stay in the flow in which they come.
            flows: Vec::new(),
        },
        outer_header_removal: Some(OuterHeaderRemoval::GtpUdpIpv4),
        far: Some(far),
        urrs: Vec::new(),
        qers: Vec::new(),
        predefined_rules: Vec::new(),
    };
    Some(NewSession {
        pdn_type: PdnType::Ipv4,
        pdrs: vec![
            pdr(UPLINK, SourceInterface::Access),
            pdr(DOWNLINK, SourceInterface::Core),
        ],
        fars: vec![
            CreateFar {
                id: UPLINK.1,
                action: ApplyAction::FORW,
                forwarding: Some(ForwardingParameters {
                    destination: DestinationInterface::Core,
                    network: None,
                    outer_header: Some(OuterHeaderCreation(onward)),
                    transport_level_marking: None,
                }),
                bar: None,
            },
            CreateFar {
                id: DOWNLINK.1,
                action: ApplyAction::DROP,
                forwarding: None,
                bar: None,
            },
        ],
        qers: Vec::new(),
        urrs: Vec::new(),
        // The one at the gNB begins when it hears of the tunnel there.
        is_watched: false,
    })
}

/// Marks packets for the phone with their flow, and lets them pass or not.
pub(crate) const fn mark(id: QerId, flow: Qfi, is_open: bool) -> CreateQer {
    CreateQer {
        id,
        correlation: None,
        gate: gates(is_open),
        maximum: None,
        guaranteed: None,
        qfi: Some(flow),
        reflective: None,
        paging_policy: None,
        averaging_window: None,
    }
}

/// Marks the packets of the ordinary flow, and limits the rate of the whole session.
pub(crate) fn limits(ambr: Ambr, has_flows: bool, is_open: bool) -> Vec<CreateQer> {
    let maximum = Some(bit_rates(ambr));
    if has_flows {
        let session = CreateQer {
            maximum,
            qfi: None,
            ..mark(SESSION, FLOW, is_open)
        };
        // The gate of the session is enough.
        return vec![mark(MARK, FLOW, true), session];
    }
    vec![CreateQer {
        maximum,
        ..mark(LIMITS, FLOW, is_open)
    }]
}

/// The one of these that limits the rate.
pub(crate) const fn limit_of(has_flows: bool) -> QerId {
    if has_flows { SESSION } else { LIMITS }
}

/// Changes nothing about it.
pub(crate) const fn same(id: QerId) -> UpdateQer {
    UpdateQer {
        id,
        correlation: None,
        gate: None,
        maximum: None,
        guaranteed: None,
        qfi: None,
        reflective: None,
        paging_policy: None,
        averaging_window: None,
    }
}

/// Lets all pass, or nothing in either direction (TS 29.244 §5.4.3).
const fn gates(is_open: bool) -> GateStatus {
    GateStatus {
        uplink_open: is_open,
        downlink_open: is_open,
    }
}

pub(crate) fn bit_rates(ambr: Ambr) -> BitRates {
    BitRates {
        uplink: ambr.uplink.get().div_ceil(1000),
        downlink: ambr.downlink.get().div_ceil(1000),
    }
}

/// The tunnel that the UPF chose for packets from the phone.
pub(crate) fn uplink_tunnel(created: &[CreatedPdr]) -> Option<ngap::Tunnel> {
    chosen_tunnel(created, UPLINK.0)
}

/// The tunnel that a UPF with the rules of [`between`] chose for packets to the phone.
pub(crate) fn tunnel_between(created: &[CreatedPdr]) -> Option<Tunnel> {
    tunnel_to_upf(chosen_tunnel(created, DOWNLINK.0)?)
}

/// The same tunnel, for the rules of another UPF. `None` if that cannot use it.
pub(crate) fn tunnel_to_upf(tunnel: ngap::Tunnel) -> Option<Tunnel> {
    gnb_tunnel(tunnel, [FLOW])
}

fn chosen_tunnel(created: &[CreatedPdr], rule: PdrId) -> Option<ngap::Tunnel> {
    let created = created.iter().find(|created| created.id == rule)?;
    let tunnel = created.tunnel?;
    Some(ngap::Tunnel {
        address: TunnelAddress::V4(tunnel.addresses.v4()?),
        teid: tunnel.teid,
    })
}

/// The tunnel that the gNB chose for packets to the phone.
pub(crate) fn downlink_tunnel(response: &SetupResponseTransfer) -> Option<Tunnel> {
    gnb_tunnel(response.downlink, response.flows.iter().copied())
}

/// A tunnel to a gNB for these flows. `None` if the UPF cannot use it, or if it is not for the
/// ordinary flow of the session.
pub(crate) fn gnb_tunnel(
    tunnel: ngap::Tunnel,
    flows: impl IntoIterator<Item = Qfi>,
) -> Option<Tunnel> {
    let ngap::Tunnel { address, teid } = tunnel;
    let (TunnelAddress::V4(address) | TunnelAddress::Both(address, _)) = address else {
        return None;
    };
    let is_for_us = flows.into_iter().any(|flow| flow == FLOW);
    is_for_us.then_some(Tunnel {
        teid,
        addresses: Addresses::V4(address),
    })
}

/// What the UPF has to do in another way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum PlaneChange {
    /// Send packets for the phone to the gNB. If the second value is true, tell the gNB before that
    /// one that nothing more comes there (TS 23.501 §5.8.2.9.1).
    Towards(Tunnel, bool),
    /// Send packets for the phone to the next UPF on the way to the gNB.
    TowardsUpf(Tunnel),
    /// Keep packets for the phone and report them, because no gNB takes them (TS 23.502 §4.2.6,
    /// step 6a).
    TowardsNobody,
    /// The same, but without the packets that wait already (TS 29.244 §8.2.31).
    GiveUpWaiting,
    /// Drop what comes for the phone, and what waits already.
    Drop,
    /// Let packets pass, or none.
    Gates {
        /// The rules with the gates. Each packet has to pass one of them.
        qers: Vec<QerId>,
        /// Whether they pass.
        is_open: bool,
    },
    /// Count something else, or nothing any more.
    Count {
        /// The key of what is counted so far.
        before: Option<u32>,
        /// What to count from now on.
        after: Option<Monitoring>,
        /// The detection rules of the flows besides the ordinary one, which count too.
        of_flows: Vec<PdrId>,
    },
    /// Go on as before, but report again after a while without packets (TS 29.244 §5.11.2).
    WatchAgain,
    /// Keep to these limits (TS 23.502 §4.3.3.2, step 12a). The second value says whether the session
    /// has several flows.
    Limits(Ambr, bool),
    /// Use other flows.
    Flows(Box<OtherFlows>),
}

impl From<PlaneChange> for SessionModificationRequest {
    fn from(change: PlaneChange) -> Self {
        let far = |action, forwarding| {
            vec![UpdateFar {
                id: DOWNLINK.1,
                action: Some(action),
                forwarding,
                bar: None,
            }]
        };
        let keep = || far(ApplyAction::BUFF | ApplyAction::NOCP, None);
        let towards = |tunnel, ends_old| Self {
            update_fars: far(
                ApplyAction::FORW,
                Some(UpdateForwardingParameters {
                    destination: Some(DestinationInterface::Access),
                    network: None,
                    outer_header: Some(OuterHeaderCreation(tunnel)),
                    transport_level_marking: None,
                    flags: if ends_old {
                        ModificationFlags::SNDEM
                    } else {
                        ModificationFlags::default()
                    },
                }),
            ),
            ..Self::default()
        };
        match change {
            PlaneChange::Towards(gnb, ends_old) => towards(gnb, ends_old),
            PlaneChange::TowardsUpf(upf) => towards(upf, false),
            PlaneChange::TowardsNobody => Self {
                update_fars: keep(),
                ..Self::default()
            },
            PlaneChange::GiveUpWaiting => Self {
                flags: ModificationFlags::DROBU,
                update_fars: keep(),
                ..Self::default()
            },
            PlaneChange::Drop => Self {
                flags: ModificationFlags::DROBU,
                update_fars: far(ApplyAction::DROP, None),
                ..Self::default()
            },
            PlaneChange::Flows(flows) => (*flows).into(),
            PlaneChange::Limits(ambr, has_flows) => Self {
                update_qers: vec![UpdateQer {
                    maximum: Some(bit_rates(ambr)),
                    ..same(limit_of(has_flows))
                }],
                ..Self::default()
            },
            PlaneChange::Gates { qers, is_open } => Self {
                update_qers: (qers.into_iter())
                    .map(|id| UpdateQer {
                        gate: Some(gates(is_open)),
                        ..same(id)
                    })
                    .collect(),
                ..Self::default()
            },
            PlaneChange::Count {
                before: Some(key),
                after: Some(after),
                ..
            } if key == after.key => Self {
                update_urrs: vec![UpdateUrr {
                    id: UrrId(key),
                    method: None,
                    triggers: None,
                    period: None,
                    volume_threshold: Some(total(after.threshold)),
                    volume_quota: None,
                    time_threshold: None,
                    time_quota: None,
                    quota_holding_time: None,
                    inactivity_detection_time: None,
                    information: MeasurementInformation::default(),
                }],
                ..Self::default()
            },
            // The UPF takes the old rule from the detection rules too, and says what it has counted
            // (TS 29.244 §5.2.2.3.1).
            PlaneChange::Count {
                before,
                after,
                of_flows,
            } => Self {
                remove_urrs: before
                    .map(|key| RemoveUrr { id: UrrId(key) })
                    .into_iter()
                    .collect(),
                create_urrs: after.map(count_until).into_iter().collect(),
                update_pdrs: after.map_or_default(|after| {
                    (ordinary_pdrs().into_iter().chain(of_flows))
                        .map(|id| counted(id, urr(after)))
                        .collect()
                }),
                ..Self::default()
            },
            // The time comes with every change that needs it.
            PlaneChange::WatchAgain => Self::default(),
        }
    }
}

/// The rule that counts what a session uses under a key.
pub(crate) const fn urr(monitoring: Monitoring) -> UrrId {
    UrrId(monitoring.key)
}

const fn total(octets: u64) -> Volume {
    Volume {
        total: Some(octets),
        uplink: None,
        downlink: None,
    }
}

/// Reports each time that so much was used, in both directions together (TS 29.244 §5.2.2.2).
fn count_until(monitoring: Monitoring) -> CreateUrr {
    CreateUrr {
        id: urr(monitoring),
        method: MeasurementMethod::VOLUM,
        triggers: ReportingTriggers::VOLTH,
        period: None,
        volume_threshold: Some(total(monitoring.threshold)),
        volume_quota: None,
        time_threshold: None,
        time_quota: None,
        quota_holding_time: None,
        inactivity_detection_time: None,
        information: MeasurementInformation::default(),
    }
}

/// Has the UPF count what fits this detection rule.
fn counted(id: PdrId, urr: UrrId) -> UpdatePdr {
    UpdatePdr {
        id,
        outer_header_removal: None,
        precedence: None,
        detection: None,
        far: None,
        urrs: vec![urr],
        qers: Vec::new(),
        activate: Vec::new(),
        deactivate: Vec::new(),
    }
}

/// Has the UPF choose a tunnel for packets that the phone left behind at its old gNB, and send them
/// on to this tunnel of the new one (TS 29.244 §8.2.2). It can replace one from before.
pub(crate) fn relay(there: Tunnel, replaces: bool) -> SessionModificationRequest {
    let old = if replaces {
        end_relay()
    } else {
        SessionModificationRequest::default()
    };
    SessionModificationRequest {
        create_pdrs: vec![CreatePdr {
            id: RELAY.0,
            precedence: PDR_PRECEDENCE,
            detection: Pdi {
                source: SourceInterface::Access,
                tunnel: Some(LocalTunnel::Choose {
                    family: Family::V4,
                    same_as: None,
                }),
                network: None,
                phone: Vec::new(),
                filters: Vec::new(),
                application: None,
                flows: Vec::new(),
            },
            outer_header_removal: Some(OuterHeaderRemoval::GtpUdpIpv4),
            far: Some(RELAY.1),
            urrs: Vec::new(),
            qers: Vec::new(),
            predefined_rules: Vec::new(),
        }],
        create_fars: vec![CreateFar {
            id: RELAY.1,
            action: ApplyAction::FORW,
            forwarding: Some(ForwardingParameters {
                destination: DestinationInterface::Access,
                network: None,
                outer_header: Some(OuterHeaderCreation(there)),
                transport_level_marking: None,
            }),
            bar: None,
        }],
        ..old
    }
}

/// Has the UPF give up that tunnel.
pub(crate) fn end_relay() -> SessionModificationRequest {
    SessionModificationRequest {
        remove_pdrs: vec![RemovePdr { id: RELAY.0 }],
        remove_fars: vec![RemoveFar { id: RELAY.1 }],
        ..SessionModificationRequest::default()
    }
}

/// The tunnel that the UPF chose for packets from the old gNB.
pub(crate) fn relay_tunnel(created: &[CreatedPdr]) -> Option<ngap::Tunnel> {
    chosen_tunnel(created, RELAY.0)
}

/// What the phone is told (TS 24.501 §6.4.1.3).
pub(crate) fn accept(
    terms: &Terms,
    address: Ipv4Addr,
    slice: Snssai,
    dnn: Dnn,
) -> EstablishmentAccept {
    let default = QosRule {
        id: 1,
        default: true,
        filters: vec![PacketFilter {
            id: 0,
            direction: nas::Direction::Both,
            matches: Matches::All,
        }],
        precedence: RULE_PRECEDENCE,
        flow: FLOW,
    };
    // The number of the flow is not its 5QI.
    let ordinary = (default, description(terms));
    let (qos_rules, flows) = iter::once(ordinary).chain(terms.flows.for_phone()).unzip();
    EstablishmentAccept {
        session_type: SessionType::Ipv4,
        ssc_mode: SscMode::Mode1,
        qos_rules,
        ambr: terms.ambr,
        cause: terms.cause,
        address: Some(PduAddress::V4(address)),
        slice: Some(slice),
        flows,
        dnn: Some(dnn),
    }
}

const fn description(terms: &Terms) -> FlowDescription {
    FlowDescription {
        flow: FLOW,
        five_qi: terms.qos.five_qi,
        rates: None,
    }
}

/// What the gNB is told (TS 38.413 §9.3.4.1).
pub(crate) fn setup_request(terms: &Terms, uplink: ngap::Tunnel) -> SetupRequestTransfer {
    SetupRequestTransfer {
        ambr: Some(terms.ambr),
        uplink,
        session_type: SessionType::Ipv4,
        security: Some(terms.security),
        flows: flows(terms),
    }
}

fn flows(terms: &Terms) -> Vec<QosFlow> {
    let ordinary = QosFlow {
        id: FLOW,
        five_qi: terms.qos.five_qi,
        priority: terms.qos.priority,
        rates: None,
        notifies: false,
        arp: terms.qos.arp,
    };
    iter::once(ordinary).chain(terms.flows.for_gnb()).collect()
}

/// The same for a change of the session (TS 38.413 §9.3.4.3), for a gNB that may know the flows
/// that somebody was `told` of.
pub(crate) fn modify_request(terms: &Terms, told: Numbers) -> ModifyRequestTransfer {
    // The policy ended them, which is what TS 38.413 §9.3.1.2 calls normal.
    let cause = Cause::Nas(CauseNas::NormalRelease);
    ModifyRequestTransfer {
        ambr: Some(terms.ambr),
        flows: flows(terms),
        released: terms.flows.gone(told).map(|flow| (flow, cause)).collect(),
    }
}

/// What the phone is told about a change (TS 24.501 §6.3.2.2). It says all that can change, so
/// that it does not matter what the phone knew before, and ends the flows that it was `told` of and
/// that are gone.
pub(crate) fn modification_command(terms: &Terms, told: Numbers) -> ModificationCommand {
    let (rules, of_flows) = terms.flows.changes_for_phone(told);
    let ordinary = FlowChange::Modify(description(terms));
    ModificationCommand {
        cause: None,
        ambr: Some(terms.ambr),
        rules,
        flows: iter::once(ordinary).chain(of_flows).collect(),
    }
}

/// The tunnel of the UPF for packets from the phone, as the gNB was told.
pub(crate) fn tunnel_of(for_gnb: &Transfer) -> Option<Tunnel> {
    let ngap::Tunnel { address, teid } = SetupRequestTransfer::decode(&for_gnb.0).ok()?.uplink;
    let (TunnelAddress::V4(address) | TunnelAddress::Both(address, _)) = address else {
        return None;
    };
    Some(Tunnel {
        teid,
        addresses: Addresses::V4(address),
    })
}
