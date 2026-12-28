//! What the UPF, the gNB and the phone are told about a session. It has one flow, for all
//! packets.

use alloc::{boxed::Box, format, string::String, vec, vec::Vec};

use rusty_core_codec::{
    icmp::ICMP_V6,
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
    router::ALL_ROUTERS,
    session::{Ambr, SessionType, SscMode},
};
use rusty_core_types::{Dnn, Qfi, Snssai, Teid};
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
/// What a phone asks routers comes before that.
const QUESTIONS_PRECEDENCE: u32 = 1;

/// So do packets that take a short way.
const SPLIT_PRECEDENCE: u32 = 100;

/// Packets from the phone.
const UPLINK: (PdrId, FarId) = (PdrId(1), FarId(1));
/// Packets to the phone.
const DOWNLINK: (PdrId, FarId) = (PdrId(2), FarId(2));
/// Packets from the old gNB of the phone to the new one.
const RELAY: (PdrId, FarId) = (PdrId(3), FarId(3));
/// What a phone asks all routers, for the SMF.
const QUESTIONS: (PdrId, FarId) = (PdrId(4), FarId(4));
/// The answers of the SMF, which go where all packets to the phone go.
const ANSWERS: (PdrId, FarId) = (PdrId(5), DOWNLINK.1);
/// Packets from the phone that leave the network here, although the session goes on to another UPF.
const SHORT_UPLINK: (PdrId, FarId) = (PdrId(6), FarId(6));
/// The answers to them.
const SHORT_DOWNLINK: (PdrId, FarId) = (PdrId(7), DOWNLINK.1);
const LIMITS: QerId = QerId(1);

/// The interface identifier of every phone. Each has a prefix of its own, so no two are on the same
/// link.
pub(crate) const PHONE_INTERFACE: u64 = 2;

/// The rules for the UPF (TS 23.501 §5.8.2.11). It drops packets for the phone until
/// [`PlaneChange::Towards`] says where the gNB is. A phone with IPv6 asks for its prefix, and
/// `questions` is the tunnel of the SMF for that. If there is a `threshold`, it counts the
/// packets of the phone, but not those between the phone and the SMF.
pub(crate) fn user_plane(
    addresses: Addresses,
    dnn: &Dnn,
    terms: &Terms,
    questions: Tunnel,
    threshold: Option<u64>,
) -> NewSession {
    let data_network = data_network(dnn);
    let phone = |direction| {
        vec![PhoneTraffic {
            direction,
            address: PhoneAddress::Given(addresses),
        }]
    };
    let has_ipv6 = addresses.v6().is_some();
    let from_phone = Pdi {
        source: SourceInterface::Access,
        tunnel: Some(LocalTunnel::Choose {
            family: Family::V4,
            // What the phone asks comes in the same tunnel.
            same_as: has_ipv6.then_some(1),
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
    let for_ipv6 = has_ipv6.then(|| of_router(&from_phone, questions));
    let mut rules = NewSession {
        pdn_type: pdn_type(terms.session_type),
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
        qers: vec![limits(terms.ambr)],
        urrs: Vec::new(),
    };
    if let Some(octets) = threshold {
        for pdr in &mut rules.pdrs {
            pdr.urrs.push(MEASURE);
        }
        rules.urrs.push(count_until(octets));
    }
    if let Some((pdrs, far)) = for_ipv6 {
        rules.pdrs.extend(pdrs);
        rules.fars.push(far);
    }
    rules
}

fn data_network(dnn: &Dnn) -> NetworkInstance {
    NetworkInstance(dnn.as_str().as_bytes().to_vec())
}

fn pdr(
    (id, far): (PdrId, FarId),
    detection: Pdi,
    outer_header_removal: Option<OuterHeaderRemoval>,
) -> CreatePdr {
    CreatePdr {
        id,
        precedence: PDR_PRECEDENCE,
        detection,
        outer_header_removal,
        far: Some(far),
        urrs: Vec::new(),
        qers: vec![LIMITS],
        predefined_rules: Vec::new(),
    }
}

/// The rules that connect a phone with the router of its session, which is the SMF: for what it asks
/// in its tunnel, and for the answers.
fn of_router(from_phone: &Pdi, questions: Tunnel) -> ([CreatePdr; 2], CreateFar) {
    let from_smf = Pdi {
        source: SourceInterface::CpFunction,
        tunnel: Some(LocalTunnel::Choose {
            family: Family::V4,
            same_as: None,
        }),
        network: None,
        phone: Vec::new(),
        filters: Vec::new(),
        application: None,
        flows: Vec::new(),
    };
    let to_router = Pdi {
        phone: Vec::new(),
        filters: vec![to_all_routers()],
        ..from_phone.clone()
    };
    let without_header = Some(OuterHeaderRemoval::GtpUdpIpv4);
    let asked = CreatePdr {
        precedence: QUESTIONS_PRECEDENCE,
        // They are signaling, so they do not count for the limits.
        qers: Vec::new(),
        ..pdr(QUESTIONS, to_router, without_header)
    };
    let answered = pdr(ANSWERS, from_smf, without_header);
    let to_smf = CreateFar {
        id: QUESTIONS.1,
        action: ApplyAction::FORW,
        forwarding: Some(ForwardingParameters {
            destination: DestinationInterface::CpFunction,
            network: None,
            outer_header: Some(OuterHeaderCreation(questions)),
            transport_level_marking: None,
        }),
        bar: None,
    };
    ([asked, answered], to_smf)
}

/// Matches `ICMPv6` of the phone to all routers. A filter describes packets to the phone, so the two
/// ends are swapped (TS 29.244 §5.2.1A.2A).
fn to_all_routers() -> SdfFilter {
    filter(format!("permit out {ICMP_V6} from {ALL_ROUTERS} to any"))
}

const fn filter(description: String) -> SdfFilter {
    SdfFilter {
        flow_description: Some(description),
        traffic_class: None,
        security_parameter_index: None,
        flow_label: None,
        id: None,
    }
}

const fn pdn_type(session_type: SessionType) -> PdnType {
    match session_type {
        SessionType::Ipv4 => PdnType::Ipv4,
        SessionType::Ipv6 => PdnType::Ipv6,
        SessionType::Ipv4v6 => PdnType::Ipv4v6,
        SessionType::Ethernet => PdnType::Ethernet,
        SessionType::Unstructured => PdnType::NonIp,
    }
}

/// The rules for a UPF between a gNB and another UPF, which sends packets from the phone on to this
/// tunnel. The other way works like in [`user_plane`]. It neither looks into packets nor limits
/// them: the UPF at the data network does. TS 23.501 §5.7.1.8 leaves that to the SMF. `None` if it
/// cannot use the tunnel.
pub(crate) fn between(onward: ngap::Tunnel, session_type: SessionType) -> Option<NewSession> {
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
        pdn_type: pdn_type(session_type),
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
    })
}

/// Marks packets for the phone with their flow, and limits the rate of the whole session,
/// which has no other flow.
fn limits(ambr: Ambr) -> CreateQer {
    CreateQer {
        id: LIMITS,
        correlation: None,
        gate: GateStatus {
            uplink_open: true,
            downlink_open: true,
        },
        maximum: Some(maximum(ambr)),
        guaranteed: None,
        qfi: Some(FLOW),
        reflective: None,
        paging_policy: None,
        averaging_window: None,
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

/// The tunnel that the UPF at the data network chose for the answers of the SMF.
pub(crate) fn answers_tunnel(created: &[CreatedPdr]) -> Option<Teid> {
    Some(chosen_tunnel(created, ANSWERS.0)?.teid)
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
    /// Send packets for the phone to the gNB, or to the next UPF on the way there. If the second
    /// value is true, tell the gNB before that one that nothing more comes there (TS 23.501
    /// §5.8.2.9.1).
    Towards(Tunnel, bool),
    /// Keep packets for the phone and report them, because no gNB takes them (TS 23.502 §4.2.6,
    /// step 6a).
    TowardsNobody,
    /// The same, but without the packets that wait already (TS 29.244 §8.2.31).
    GiveUpWaiting,
    /// Keep to these limits (TS 23.502 §4.3.3.2, step 12a).
    Limits(Ambr),
    /// Report each time that so many octets were used, or count no more. `is_new` says that nothing is
    /// counted yet.
    Count {
        /// The threshold.
        until: Option<u64>,
        /// Whether the UPF has no rule for this.
        is_new: bool,
    },
    /// Let some packets leave the network.
    Split(Box<ShortWay>),
    /// Send all packets of the phone on again. What comes back from the data network still gets to it.
    EndSplit,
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
        match change {
            PlaneChange::Split(way) => (*way).into(),
            PlaneChange::EndSplit => Self {
                remove_pdrs: vec![RemovePdr { id: SHORT_UPLINK.0 }],
                remove_fars: vec![RemoveFar { id: SHORT_UPLINK.1 }],
                ..Self::default()
            },
            PlaneChange::Towards(gnb, ends_old) => Self {
                update_fars: far(
                    ApplyAction::FORW,
                    Some(UpdateForwardingParameters {
                        destination: Some(DestinationInterface::Access),
                        network: None,
                        outer_header: Some(OuterHeaderCreation(gnb)),
                        transport_level_marking: None,
                        flags: if ends_old {
                            ModificationFlags::SNDEM
                        } else {
                            ModificationFlags::default()
                        },
                    }),
                ),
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
                    id: LIMITS,
                    correlation: None,
                    gate: None,
                    maximum: Some(maximum(ambr)),
                    guaranteed: None,
                    qfi: None,
                    reflective: None,
                    paging_policy: None,
                    averaging_window: None,
                }],
                ..Self::default()
            },
            // The UPF takes the rule from the detection rules too, and says what it has counted
            // (TS 29.244 §5.2.2.3.1).
            PlaneChange::Count { until: None, .. } => Self {
                remove_urrs: vec![RemoveUrr { id: MEASURE }],
                ..Self::default()
            },
            PlaneChange::Count {
                until: Some(octets),
                is_new: true,
            } => Self {
                create_urrs: vec![count_until(octets)],
                update_pdrs: [UPLINK, DOWNLINK]
                    .map(|(id, _)| with_rules(id, vec![MEASURE], Vec::new()))
                    .into(),
                ..Self::default()
            },
            PlaneChange::Count {
                until: Some(octets),
                is_new: false,
            } => Self {
                update_urrs: vec![UpdateUrr {
                    id: MEASURE,
                    method: None,
                    triggers: None,
                    period: None,
                    volume_threshold: Some(total(octets)),
                    volume_quota: None,
                    time_threshold: None,
                    time_quota: None,
                    quota_holding_time: None,
                    inactivity_detection_time: None,
                    information: MeasurementInformation::default(),
                }],
                ..Self::default()
            },
        }
    }
}

/// How a UPF between a gNB and another UPF lets some packets leave the network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ShortWay {
    /// Where the packets of the phone arrive.
    uplink: Tunnel,
    phone: Addresses,
    network: NetworkInstance,
    /// Which packets, as descriptions of those to the phone.
    flows: Vec<String>,
    /// What the session may use, unless the UPF has rules for answers from an earlier split.
    limits: Option<Ambr>,
}

impl ShortWay {
    /// `None` if the UPF cannot use the tunnel.
    pub(crate) fn new(
        uplink: ngap::Tunnel,
        phone: Addresses,
        dnn: &Dnn,
        flows: Vec<String>,
        limits: Option<Ambr>,
    ) -> Option<Self> {
        Some(Self {
            uplink: gnb_tunnel(uplink, [FLOW])?,
            phone,
            network: data_network(dnn),
            flows,
            limits,
        })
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
            limits: ambr,
        } = way;
        let of_phone = |direction| {
            vec![PhoneTraffic {
                direction,
                address: PhoneAddress::Given(phone),
            }]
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
        let leaving = CreatePdr {
            precedence: SPLIT_PRECEDENCE,
            ..pdr(
                SHORT_UPLINK,
                from_phone,
                Some(OuterHeaderRemoval::GtpUdpIpv4),
            )
        };
        let to_phone = Pdi {
            source: SourceInterface::Core,
            tunnel: None,
            network: Some(network.clone()),
            phone: of_phone(Direction::Destination),
            filters: Vec::new(),
            application: None,
            flows: Vec::new(),
        };
        let coming = ambr.map(|_| pdr(SHORT_DOWNLINK, to_phone, None));
        let passed_on = ambr.map(|_| [UPLINK, DOWNLINK]);
        let passed_on = passed_on.into_iter().flatten();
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
            create_qers: ambr.map(limits).into_iter().collect(),
            update_pdrs: passed_on
                .map(|(id, _)| with_rules(id, Vec::new(), vec![LIMITS]))
                .collect(),
            ..Self::default()
        }
    }
}

/// The rule that counts what a session uses.
pub(crate) const MEASURE: UrrId = UrrId(1);

const fn total(octets: u64) -> Volume {
    Volume {
        total: Some(octets),
        uplink: None,
        downlink: None,
    }
}

/// Reports each time that so much was used, in both directions together (TS 29.244 §5.2.2.2).
fn count_until(octets: u64) -> CreateUrr {
    CreateUrr {
        id: MEASURE,
        method: MeasurementMethod::VOLUM,
        triggers: ReportingTriggers::VOLTH,
        period: None,
        volume_threshold: Some(total(octets)),
        volume_quota: None,
        time_threshold: None,
        time_quota: None,
        quota_holding_time: None,
        inactivity_detection_time: None,
        information: MeasurementInformation::default(),
    }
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
    addresses: Addresses,
    slice: Snssai,
    dnn: Dnn,
) -> EstablishmentAccept {
    let interface = PHONE_INTERFACE.to_be_bytes();
    EstablishmentAccept {
        session_type: terms.session_type,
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
        address: Some(match addresses {
            Addresses::V4(address) => PduAddress::V4(address),
            Addresses::V6(_) => PduAddress::V6(interface),
            Addresses::Both(address, _) => PduAddress::V4v6(address, interface),
        }),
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
        session_type: terms.session_type,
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

#[cfg(test)]
mod tests {
    use core::net::Ipv4Addr;

    use super::*;

    #[test]
    fn a_upf_on_the_way_learns_the_type_of_the_session_too() {
        for (session_type, expected) in [
            (SessionType::Ipv4, PdnType::Ipv4),
            (SessionType::Ipv6, PdnType::Ipv6),
            (SessionType::Ipv4v6, PdnType::Ipv4v6),
        ] {
            let onward = ngap::Tunnel {
                address: TunnelAddress::V4(Ipv4Addr::new(192, 0, 2, 4)),
                teid: Teid(1),
            };
            let rules = between(onward, session_type).unwrap();
            assert_eq!(rules.pdn_type, expected);
            // Only the UPF at the data network counts.
            assert!(rules.urrs.is_empty() && rules.pdrs.iter().all(|pdr| pdr.urrs.is_empty()));
        }
    }
}
