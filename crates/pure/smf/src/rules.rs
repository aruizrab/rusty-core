//! What the UPF, the gNB and the phone are told about a session. It has one flow, for all
//! packets.

use alloc::{boxed::Box, string::String, vec, vec::Vec};
use core::net::Ipv4Addr;

use rusty_core_codec::{
    nas::sm::{
        self as nas, EstablishmentAccept, FlowChange, FlowDescription, Matches,
        ModificationCommand, PacketFilter, PduAddress, QosRule,
    },
    ngap::{
        self, ModifyRequestTransfer, QosFlow, SetupRequestTransfer, SetupResponseTransfer,
        TunnelAddress,
    },
    pfcp::{
        Addresses, ApplyAction, BitRates, CreateFar, CreatePdr, CreateQer, CreateUrr, CreatedPdr,
        DestinationInterface, Direction, Family, FarId, ForwardingParameters, GateStatus,
        LocalTunnel, MeasurementInformation, MeasurementMethod, ModificationFlags, NetworkInstance,
        OuterHeaderCreation, OuterHeaderRemoval, Pdi, PdnType, PdrId, PhoneAddress, PhoneTraffic,
        QerId, RemoveFar, RemovePdr, RemoveUrr, ReportingTriggers, SdfFilter,
        SessionModificationRequest, SourceInterface, Tunnel, UpdateFar, UpdateForwardingParameters,
        UpdatePdr, UpdateQer, UpdateUrr, UrrId, Volume,
    },
    sbi::npcf::Monitoring,
    session::{Ambr, SessionType, SscMode},
};
use rusty_core_types::{Dnn, Qfi, Snssai};
use serde::{Deserialize, Serialize};

use crate::{NewSession, policy::Terms};

/// The only flow of a session.
const FLOW: Qfi = match Qfi::new(1) {
    Ok(flow) => flow,
    Err(_) => panic!("1 is a flow number"),
};

/// Precedence of the rule for the phone. The default rule must have the highest value if it
/// matches all packets (TS 24.501 §6.2.5.1.1.2).
const RULE_PRECEDENCE: u8 = 255;
/// Precedence of the detection rules in the UPF. Each direction has only one for all packets, and the
/// others come before it.
const PDR_PRECEDENCE: u32 = 255;

/// So do packets that take a short way.
const SPLIT_PRECEDENCE: u32 = 100;

/// Packets from the phone.
const UPLINK: (PdrId, FarId) = (PdrId(1), FarId(1));
/// Packets to the phone.
const DOWNLINK: (PdrId, FarId) = (PdrId(2), FarId(2));
/// Packets from the old gNB of the phone to the new one.
const RELAY: (PdrId, FarId) = (PdrId(3), FarId(3));
/// Packets from the phone that leave the network here, although the session goes on to another UPF.
const SHORT_UPLINK: (PdrId, FarId) = (PdrId(4), FarId(4));
/// The answers to them.
const SHORT_DOWNLINK: (PdrId, FarId) = (PdrId(5), DOWNLINK.1);
const LIMITS: QerId = QerId(1);

/// The rules for the UPF (TS 23.501 §5.8.2.11). It drops packets for the phone until
/// [`PlaneChange::Towards`] says where the gNB is. If there is a `monitoring`, it counts the
/// packets of the phone, and unless `is_open`, none pass.
pub(crate) fn user_plane(
    address: Ipv4Addr,
    dnn: &Dnn,
    ambr: Ambr,
    is_open: bool,
    monitoring: Option<Monitoring>,
) -> NewSession {
    let data_network = data_network(dnn);
    let phone = |direction| {
        vec![PhoneTraffic {
            direction,
            address: PhoneAddress::Given(Addresses::V4(address)),
        }]
    };
    let pdr = |(id, far), detection, outer_header_removal| CreatePdr {
        id,
        precedence: PDR_PRECEDENCE,
        detection,
        outer_header_removal,
        far: Some(far),
        urrs: monitoring.map(urr).into_iter().collect(),
        qers: vec![LIMITS],
        predefined_rules: Vec::new(),
    };
    let from_phone = Pdi {
        source: SourceInterface::Access,
        tunnel: Some(LocalTunnel::Choose {
            family: Family::V4,
            same_as: None,
        }),
        network: None,
        // Another source address would be forged.
        phone: phone(Direction::Source),
        filters: Vec::new(),
        application: None,
        flows: vec![FLOW],
    };
    let to_phone = Pdi {
        source: SourceInterface::Core,
        tunnel: None,
        network: Some(data_network.clone()),
        phone: phone(Direction::Destination),
        filters: Vec::new(),
        application: None,
        flows: Vec::new(),
    };
    NewSession {
        pdn_type: PdnType::Ipv4,
        pdrs: vec![
            pdr(UPLINK, from_phone, Some(OuterHeaderRemoval::GtpUdpIpv4)),
            pdr(DOWNLINK, to_phone, None),
        ],
        fars: vec![
            CreateFar {
                id: UPLINK.1,
                action: ApplyAction::FORW,
                forwarding: Some(ForwardingParameters {
                    destination: DestinationInterface::Core,
                    network: Some(data_network),
                    outer_header: None,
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
        qers: vec![limits(ambr, is_open)],
        urrs: monitoring.map(count_until).into_iter().collect(),
        is_watched: true,
    }
}

fn data_network(dnn: &Dnn) -> NetworkInstance {
    NetworkInstance(dnn.as_str().as_bytes().to_vec())
}

/// The rules for a UPF between a gNB and another UPF, which sends packets from the phone on to this
/// tunnel. The other way works like in [`user_plane`]. It neither looks into packets nor limits
/// them: the UPF at the data network does. TS 23.501 §5.7.1.8 leaves that to the SMF. `None` if it cannot use the tunnel.
pub(crate) fn between(onward: ngap::Tunnel) -> Option<NewSession> {
    let onward = gnb_tunnel(onward, [FLOW])?;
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
            flows: vec![FLOW],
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

/// Marks packets for the phone with their flow, and limits the rate of the whole session,
/// which has no other flow.
fn limits(ambr: Ambr, is_open: bool) -> CreateQer {
    CreateQer {
        id: LIMITS,
        correlation: None,
        gate: gates(is_open),
        maximum: Some(maximum(ambr)),
        guaranteed: None,
        qfi: Some(FLOW),
        reflective: None,
        paging_policy: None,
        averaging_window: None,
    }
}

/// Changes nothing about them.
const SAME_LIMITS: UpdateQer = UpdateQer {
    id: LIMITS,
    correlation: None,
    gate: None,
    maximum: None,
    guaranteed: None,
    qfi: None,
    reflective: None,
    paging_policy: None,
    averaging_window: None,
};

/// Lets all pass, or nothing in either direction (TS 29.244 §5.4.3).
const fn gates(is_open: bool) -> GateStatus {
    GateStatus {
        uplink_open: is_open,
        downlink_open: is_open,
    }
}

fn maximum(ambr: Ambr) -> BitRates {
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
    gnb_tunnel(chosen_tunnel(created, DOWNLINK.0)?, [FLOW])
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
/// flow of the session.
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
    /// Send packets for the phone to the gNB. If the second value is true, tell the gNB before that one that nothing more comes there (TS 23.501 §5.8.2.9.1).
    Towards(Tunnel, bool),
    /// Send packets for the phone to the next UPF on the way to the gNB.
    TowardsUpf(Tunnel),
    /// Keep packets for the phone and report them, because no gNB takes them (TS 23.502 §4.2.6,
    /// step 6a).
    TowardsNobody,
    /// The same, but without the packets that wait already (TS 29.244 §8.2.31).
    GiveUpWaiting,
    /// Keep to these limits (TS 23.502 §4.3.3.2, step 12a).
    Limits(Ambr),
    /// Let packets pass, or none.
    Gates {
        /// Whether they pass.
        is_open: bool,
    },
    /// Count something else, or nothing any more.
    Count {
        /// The key of what is counted so far.
        before: Option<u32>,
        /// What to count from now on.
        after: Option<Monitoring>,
        /// Which packets.
        of: Counted,
    },
    /// Go on as before, but report again after a while without packets (TS 29.244 §5.11.2).
    WatchAgain,
    /// Let some packets leave the network.
    Split(Box<ShortWay>),
    /// Send all packets of the phone on again. What comes back from the data network still gets to it.
    EndSplit,
}

/// The packets that a UPF counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Counted {
    /// All, because it is the last one of the session.
    All,
    /// Those that take a short way.
    Short,
    /// Only what still comes back after a short way has ended.
    LateAnswers,
}

impl Counted {
    const fn rules(self) -> &'static [PdrId] {
        match self {
            Self::All => &[UPLINK.0, DOWNLINK.0],
            Self::Short => &[SHORT_UPLINK.0, SHORT_DOWNLINK.0],
            Self::LateAnswers => &[SHORT_DOWNLINK.0],
        }
    }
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
            PlaneChange::Split(way) => (*way).into(),
            PlaneChange::EndSplit => Self {
                remove_pdrs: vec![RemovePdr { id: SHORT_UPLINK.0 }],
                remove_fars: vec![RemoveFar { id: SHORT_UPLINK.1 }],
                ..Self::default()
            },
            PlaneChange::TowardsNobody => Self {
                update_fars: keep(),
                ..Self::default()
            },
            PlaneChange::GiveUpWaiting => Self {
                flags: ModificationFlags::DROBU,
                update_fars: keep(),
                ..Self::default()
            },
            PlaneChange::Limits(ambr) => Self {
                update_qers: vec![UpdateQer {
                    maximum: Some(maximum(ambr)),
                    ..SAME_LIMITS
                }],
                ..Self::default()
            },
            PlaneChange::Gates { is_open } => Self {
                update_qers: vec![UpdateQer {
                    gate: Some(gates(is_open)),
                    ..SAME_LIMITS
                }],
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
            PlaneChange::Count { before, after, of } => Self {
                remove_urrs: before
                    .map(|key| RemoveUrr { id: UrrId(key) })
                    .into_iter()
                    .collect(),
                create_urrs: after.map(count_until).into_iter().collect(),
                update_pdrs: after.map_or_default(|after| {
                    let rules = of.rules().iter();
                    rules.map(|&id| counted(id, urr(after))).collect()
                }),
                ..Self::default()
            },
            // The time comes with every change that needs it.
            PlaneChange::WatchAgain => Self::default(),
        }
    }
}

/// A description of packets to the phone, for a detection rule (TS 29.244 §5.2.1A.2A).
const fn filter(description: String) -> SdfFilter {
    SdfFilter {
        flow_description: Some(description),
        traffic_class: None,
        security_parameter_index: None,
        flow_label: None,
        id: None,
    }
}

/// The rule that counts what a session uses under a key.
const fn urr(monitoring: Monitoring) -> UrrId {
    UrrId(monitoring.key)
}

/// How a UPF between a gNB and another UPF lets some packets leave the network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ShortWay {
    /// Where the packets of the phone arrive.
    uplink: Tunnel,
    phone: Ipv4Addr,
    network: NetworkInstance,
    /// Which packets, as descriptions of those to the phone.
    flows: Vec<String>,
    /// What the session may use, and whether packets pass at all, unless the UPF has rules for this
    /// from an earlier split.
    limits: Option<(Ambr, bool)>,
    /// How they are counted, if at all.
    monitoring: Option<Monitoring>,
}

impl ShortWay {
    /// `None` if the UPF cannot use the tunnel.
    pub(crate) fn new(
        uplink: ngap::Tunnel,
        phone: Ipv4Addr,
        dnn: &Dnn,
        flows: Vec<String>,
        limits: Option<(Ambr, bool)>,
    ) -> Option<Self> {
        Some(Self {
            uplink: gnb_tunnel(uplink, [FLOW])?,
            phone,
            network: data_network(dnn),
            flows,
            limits,
            monitoring: None,
        })
    }

    /// The UPF counts these packets. It has the rule for that already, unless this
    /// [`is_first`](Self::is_first).
    pub(crate) const fn count(&mut self, monitoring: Option<Monitoring>) {
        self.monitoring = monitoring;
    }

    /// Whether the UPF has no rules yet for answers.
    pub(crate) const fn is_first(&self) -> bool {
        self.limits.is_some()
    }
}

/// The UPF limits the whole session then, also what it passes on (TS 23.501 §5.7.1.8).
impl From<ShortWay> for SessionModificationRequest {
    fn from(way: ShortWay) -> Self {
        let ShortWay {
            uplink,
            phone,
            network,
            flows,
            limits,
            monitoring,
        } = way;
        let is_first = limits.is_some();
        let new_rule = monitoring.filter(|_| is_first);
        let of_phone = |direction| {
            vec![PhoneTraffic {
                direction,
                address: PhoneAddress::Given(Addresses::V4(phone)),
            }]
        };
        let pdr = |(id, far), precedence, detection, outer_header_removal| CreatePdr {
            id,
            precedence,
            detection,
            outer_header_removal,
            far: Some(far),
            urrs: monitoring.map(urr).into_iter().collect(),
            qers: vec![LIMITS],
            predefined_rules: Vec::new(),
        };
        let from_phone = Pdi {
            source: SourceInterface::Access,
            tunnel: Some(LocalTunnel::Given(uplink)),
            network: None,
            phone: of_phone(Direction::Source),
            filters: flows.into_iter().map(filter).collect(),
            application: None,
            flows: vec![FLOW],
        };
        let without_tunnel = Some(OuterHeaderRemoval::GtpUdpIpv4);
        let leaving = pdr(SHORT_UPLINK, SPLIT_PRECEDENCE, from_phone, without_tunnel);
        let to_phone = Pdi {
            source: SourceInterface::Core,
            tunnel: None,
            network: Some(network.clone()),
            phone: of_phone(Direction::Destination),
            filters: Vec::new(),
            application: None,
            flows: Vec::new(),
        };
        let coming = is_first.then(|| pdr(SHORT_DOWNLINK, PDR_PRECEDENCE, to_phone, None));
        let passed_on = is_first.then_some([UPLINK, DOWNLINK]).into_iter().flatten();
        Self {
            create_pdrs: [leaving].into_iter().chain(coming).collect(),
            create_fars: vec![CreateFar {
                id: SHORT_UPLINK.1,
                action: ApplyAction::FORW,
                forwarding: Some(ForwardingParameters {
                    destination: DestinationInterface::Core,
                    network: Some(network),
                    outer_header: None,
                    transport_level_marking: None,
                }),
                bar: None,
            }],
            create_qers: limits
                .map(|(ambr, is_open)| self::limits(ambr, is_open))
                .into_iter()
                .collect(),
            create_urrs: new_rule.map(count_until).into_iter().collect(),
            update_pdrs: passed_on
                .map(|(id, _)| with_rules(id, Vec::new(), vec![LIMITS]))
                .collect(),
            ..Self::default()
        }
    }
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
    with_rules(id, vec![urr], Vec::new())
}

/// Has the UPF apply these rules too to what fits this detection rule.
fn with_rules(id: PdrId, urrs: Vec<UrrId>, qers: Vec<QerId>) -> UpdatePdr {
    UpdatePdr {
        id,
        outer_header_removal: None,
        precedence: None,
        detection: None,
        far: None,
        urrs,
        qers,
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
    EstablishmentAccept {
        session_type: SessionType::Ipv4,
        ssc_mode: SscMode::Mode1,
        qos_rules: vec![QosRule {
            id: 1,
            default: true,
            filters: vec![PacketFilter {
                id: 0,
                direction: nas::Direction::Both,
                matches: Matches::All,
            }],
            precedence: RULE_PRECEDENCE,
            flow: FLOW,
        }],
        ambr: terms.ambr,
        cause: terms.cause,
        address: Some(PduAddress::V4(address)),
        slice: Some(slice),
        // The number of the flow is not its 5QI.
        flows: vec![description(terms)],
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
        flows: vec![flow(terms)],
    }
}

const fn flow(terms: &Terms) -> QosFlow {
    QosFlow {
        id: FLOW,
        five_qi: terms.qos.five_qi,
        rates: None,
        arp: terms.qos.arp,
    }
}

/// The same for a change of the session (TS 38.413 §9.3.4.3).
pub(crate) fn modify_request(terms: &Terms) -> ModifyRequestTransfer {
    ModifyRequestTransfer {
        ambr: Some(terms.ambr),
        flows: vec![flow(terms)],
    }
}

/// What the phone is told about a change (TS 24.501 §6.3.2.2). It says all that can change, so
/// that it does not matter what the phone knew before.
pub(crate) fn modification_command(terms: &Terms) -> ModificationCommand {
    ModificationCommand {
        cause: None,
        ambr: Some(terms.ambr),
        flows: vec![FlowChange::Modify(description(terms))],
    }
}
