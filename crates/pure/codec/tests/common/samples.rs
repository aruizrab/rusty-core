//! One message of every kind with every field set, and some with few.

use core::num::NonZeroU16;

use rusty_core_codec::{
    eap,
    nas::{self, sm},
    ngap, rrc,
    sbi::Challenge,
    session::{
        Ambr, Arp, ArpPriority, BitRate, CheckedRate, CheckedRates, FiveQi, FlowRates,
        PriorityLevel, Protected, Protection, SecurityPolicy, SessionType, SliceRate, SliceRates,
        SscMode, TrafficProtection,
    },
    xnap,
};
use rusty_core_types::{
    GnbId, Guami, Guti, PduSessionId, Qfi, STmsi, Snssai, Tac, Tai, Teid, Tmsi,
};

pub(crate) const RAND: [u8; 16] = [0x11; 16];
pub(crate) const AUTN: [u8; 16] = [0x22; 16];
pub(crate) const KEY: [u8; 32] = [0x33; 32];

fn guami() -> Guami {
    "999-70-010041".parse().unwrap()
}

fn tai(plmn: &str, code: u32) -> Tai {
    Tai {
        plmn: plmn.parse().unwrap(),
        tac: Tac::new(code).unwrap(),
    }
}

/// Slices for an extended list, with different times to wait.
fn full_slices() -> Vec<nas::RefusedSlice> {
    let full = |back_off| nas::SliceRefusal::TooManyPhones { back_off };
    let seconds = |seconds| full(Some(nas::Timer::Seconds(seconds)));
    let others = [seconds(40), seconds(40), seconds(62), full(None)];
    let others = (1..).zip(others).map(|(sd, reason)| nas::RefusedSlice {
        // Wireshark has a name for this type.
        slice: Snssai::new(4, Some(rusty_core_types::Sd::new(sd).unwrap())),
        reason,
    });
    refused_slices().into_iter().chain(others).collect()
}

/// One for each reason.
fn refused_slices() -> Vec<nas::RefusedSlice> {
    let [first, second] = slices()[..] else {
        panic!("there are two slices");
    };
    let refused = [
        (first, nas::SliceRefusal::NotInNetwork),
        (second, nas::SliceRefusal::NotInArea),
        (Snssai::new(3, None), nas::SliceRefusal::NotAuthenticated),
    ];
    refused
        .map(|(slice, reason)| nas::RefusedSlice { slice, reason })
        .to_vec()
}

fn slices() -> Vec<Snssai> {
    let detailed = Snssai::new(2, Some(rusty_core_types::Sd::new(0x00_AB_CD).unwrap()));
    vec![Snssai::new(1, None), detailed]
}

fn plmns() -> Vec<ngap::PlmnSupport> {
    let support = |plmn: &str| ngap::PlmnSupport {
        plmn: plmn.parse().unwrap(),
        slices: slices(),
    };
    vec![support("999-70"), support("001-001")]
}

fn name(text: &str) -> ngap::NodeName {
    text.try_into().unwrap()
}

fn location() -> ngap::UserLocation {
    let gnb = GnbId::new(0x12_3456, 24).unwrap();
    ngap::UserLocation {
        cell_plmn: "999-70".parse().unwrap(),
        cell: ngap::CellIdentity::new(gnb, 0x789).unwrap(),
        tai: tai("001-001", 0x01_0203),
        time_stamp: Some(0x0405_0607),
    }
}

fn diagnostics() -> ngap::CriticalityDiagnostics {
    ngap::CriticalityDiagnostics {
        procedure_code: Some(21),
        triggering_message: Some(ngap::TriggeringMessage::SuccessfulOutcome),
        procedure_criticality: Some(ngap::Criticality::Notify),
        elements: vec![
            ngap::IeDiagnostics {
                criticality: ngap::Criticality::Reject,
                id: 27,
                error: ngap::IeError::NotUnderstood,
            },
            ngap::IeDiagnostics {
                criticality: ngap::Criticality::Notify,
                id: 121,
                error: ngap::IeError::Missing,
            },
        ],
    }
}

fn ambr() -> Ambr {
    let rate = |rate| BitRate::new(rate).unwrap();
    Ambr {
        downlink: rate(1_000_000_000),
        uplink: rate(500_000),
    }
}

fn flow(number: u8) -> Qfi {
    Qfi::new(number).unwrap()
}

fn described(number: u8, five_qi: u8) -> sm::FlowDescription {
    sm::FlowDescription {
        flow: flow(number),
        five_qi: FiveQi::new(five_qi).unwrap(),
        rates: None,
    }
}

/// Rates that are all different.
pub(crate) fn flow_rates() -> FlowRates {
    let kbps = |rate: u64| BitRate::new(rate * 1000).unwrap();
    FlowRates {
        guaranteed_downlink: kbps(64),
        guaranteed_uplink: kbps(65),
        maximum_downlink: kbps(128),
        maximum_uplink: kbps(129),
    }
}

/// Every part of a setup request, with every field set.
/// Each value is another one.
pub(crate) fn security_policy() -> SecurityPolicy {
    SecurityPolicy {
        wanted: TrafficProtection {
            integrity: Protection::Preferred,
            ciphering: Protection::NotNeeded,
        },
        rates: Some(CheckedRates {
            uplink: CheckedRate::Full,
            downlink: CheckedRate::Kbps64,
        }),
    }
}

pub(crate) const PROTECTED: Protected = Protected {
    integrity: true,
    ciphering: false,
};

pub(crate) fn setup_request_transfer() -> ngap::SetupRequestTransfer {
    let arp = |level, may_preempt, preemptable| Arp {
        priority: ArpPriority::new(level).unwrap(),
        may_preempt,
        preemptable,
    };
    let five_qi = |number| FiveQi::new(number).unwrap();
    ngap::SetupRequestTransfer {
        security: Some(security_policy()),
        ambr: Some(ambr()),
        uplink: ngap::Tunnel {
            address: ngap::TunnelAddress::Both(
                "192.0.2.1".parse().unwrap(),
                "2001:db8::1".parse().unwrap(),
            ),
            teid: Teid(0x0102_0304),
        },
        session_type: SessionType::Ipv4v6,
        flows: vec![
            ngap::QosFlow {
                priority: None,
                id: flow(1),
                five_qi: five_qi(9),
                rates: None,
                notifies: false,
                arp: arp(15, false, true),
            },
            ngap::QosFlow {
                priority: PriorityLevel::new(127),
                id: flow(63),
                five_qi: five_qi(254),
                rates: Some(flow_rates()),
                notifies: true,
                arp: arp(1, true, false),
            },
        ],
    }
}

pub(crate) fn setup_response_transfer() -> ngap::SetupResponseTransfer {
    ngap::SetupResponseTransfer {
        protected: Some(PROTECTED),
        downlink: ngap::Tunnel {
            address: ngap::TunnelAddress::V4("192.0.2.2".parse().unwrap()),
            teid: Teid(0xFFFF_FFFF),
        },
        flows: vec![flow(1), flow(2)],
        failed_flows: vec![(
            flow(63),
            ngap::Cause::RadioNetwork(ngap::CauseRadioNetwork::NotSupported5qiValue),
        )],
    }
}

pub(crate) fn setup_failure_transfer() -> ngap::SetupFailureTransfer {
    ngap::SetupFailureTransfer {
        cause: ngap::Cause::Transport(ngap::CauseTransport::TransportResourceUnavailable),
        diagnostics: Some(diagnostics()),
    }
}

pub(crate) fn modify_request_transfer() -> ngap::ModifyRequestTransfer {
    ngap::ModifyRequestTransfer {
        ambr: Some(ambr()),
        flows: setup_request_transfer().flows,
        released: vec![(
            flow(3),
            ngap::Cause::RadioNetwork(ngap::CauseRadioNetwork::Unspecified),
        )],
    }
}

pub(crate) fn modify_response_transfer() -> ngap::ModifyResponseTransfer {
    ngap::ModifyResponseTransfer {
        flows: vec![flow(1), flow(2)],
        failed_flows: setup_response_transfer().failed_flows,
    }
}

pub(crate) fn notify_transfer() -> ngap::NotifyTransfer {
    ngap::NotifyTransfer {
        kept: vec![(flow(1), false), (flow(2), true)],
        released: setup_response_transfer().failed_flows,
    }
}

pub(crate) fn release_command_transfer() -> ngap::ReleaseCommandTransfer {
    ngap::ReleaseCommandTransfer {
        cause: ngap::Cause::Nas(ngap::CauseNas::NormalRelease),
    }
}

pub(crate) fn handover_required_transfer() -> ngap::HandoverRequiredTransfer {
    ngap::HandoverRequiredTransfer {
        has_direct_path: true,
    }
}

pub(crate) fn handover_accepted_transfer() -> ngap::HandoverAcceptedTransfer {
    ngap::HandoverAcceptedTransfer {
        protected: Some(PROTECTED),
        downlink: setup_response_transfer().downlink,
        forwarding: Some(setup_request_transfer().uplink),
        flows: vec![moved(1, true), moved(2, false)],
        failed_flows: setup_response_transfer().failed_flows,
        bearers: bearer_forwarding(),
    }
}

fn bearer(id: u8) -> ngap::BearerId {
    id.try_into().unwrap()
}

fn bearer_forwarding() -> Vec<ngap::BearerForwarding> {
    let tunnel = Some(setup_response_transfer().downlink);
    vec![
        ngap::BearerForwarding {
            id: bearer(1),
            downlink: tunnel,
            uplink: Some(setup_request_transfer().uplink),
        },
        ngap::BearerForwarding {
            id: bearer(2),
            downlink: tunnel,
            uplink: None,
        },
        ngap::BearerForwarding {
            id: bearer(32),
            downlink: None,
            uplink: tunnel,
        },
    ]
}

pub(crate) fn handover_command_transfer() -> ngap::HandoverCommandTransfer {
    ngap::HandoverCommandTransfer {
        forwarding: Some(setup_request_transfer().uplink),
        flows: vec![flow(1), flow(63)],
        bearers: bearer_forwarding(),
    }
}

pub(crate) fn handover_refused_transfer() -> ngap::HandoverRefusedTransfer {
    ngap::HandoverRefusedTransfer {
        cause: ngap::Cause::RadioNetwork(ngap::CauseRadioNetwork::Unspecified),
    }
}

pub(crate) fn path_switch_transfer() -> ngap::PathSwitchTransfer {
    ngap::PathSwitchTransfer {
        security: Some((security_policy(), PROTECTED)),
        downlink: setup_response_transfer().downlink,
        flows: vec![flow(1), flow(63)],
    }
}

pub(crate) fn path_switched_transfer() -> ngap::PathSwitchedTransfer {
    ngap::PathSwitchedTransfer {
        security: Some(SecurityPolicy {
            wanted: TrafficProtection::default(),
            rates: Some(CheckedRates::default()),
        }),
        uplink: Some(setup_request_transfer().uplink),
    }
}

pub(crate) fn modify_indication_transfer() -> ngap::ModifyIndicationTransfer {
    ngap::ModifyIndicationTransfer {
        downlink: setup_response_transfer().downlink,
        flows: vec![flow(1), flow(63)],
    }
}

pub(crate) fn modify_confirm_transfer() -> ngap::ModifyConfirmTransfer {
    ngap::ModifyConfirmTransfer {
        flows: vec![flow(1), flow(63)],
        uplink: setup_request_transfer().uplink,
        failed_flows: setup_response_transfer().failed_flows,
    }
}

pub(crate) fn path_not_switched_transfer() -> ngap::PathNotSwitchedTransfer {
    ngap::PathNotSwitchedTransfer {
        cause: ngap::Cause::RadioNetwork(ngap::CauseRadioNetwork::Unspecified),
    }
}

pub(crate) fn source_container() -> ngap::SourceContainer {
    let here = location();
    let cell = ngap::GlobalCell {
        plmn: here.cell_plmn,
        cell: here.cell,
    };
    ngap::SourceContainer {
        rrc: ngap::NasPdu(rrc::handover_preparation(false).to_vec()),
        sessions: vec![
            ngap::SessionToMove {
                session: session(5),
                flows: vec![moved(1, true), moved(2, false)],
                bearers: vec![
                    ngap::BearerToMove {
                        id: bearer(1),
                        flows: vec![flow(1), flow(2)],
                    },
                    ngap::BearerToMove {
                        id: bearer(32),
                        flows: vec![flow(2)],
                    },
                ],
            },
            ngap::SessionToMove {
                session: session(15),
                flows: vec![moved(63, false)],
                bearers: vec![],
            },
        ],
        target: cell,
        history: vec![
            ngap::VisitedCell {
                cell,
                size: ngap::CellSize::Large,
                seconds: ngap::VisitedCell::MAX_SECONDS,
            },
            ngap::VisitedCell {
                cell,
                size: ngap::CellSize::VerySmall,
                seconds: 0,
            },
        ],
    }
}

/// Of two bearers: see `bearer_status` in `differential.rs`.
pub(crate) fn bearer_status() -> ngap::BearerStatus {
    ngap::BearerStatus(vec![
        2, 0, 32, 15, 255, 0, 1, 0, 15, 160, 1, 0, 0, 7, 0, 0, 31, 65, 0, 3, 255, 255, 63, 255, 64,
        0, 0, 1,
    ])
}

pub(crate) fn target_container() -> ngap::TargetContainer {
    let command = rrc::HandoverCommand {
        identity: 0x1234,
        chaining_count: 3.try_into().unwrap(),
        has_new_key: false,
    };
    ngap::TargetContainer {
        rrc: ngap::NasPdu(command.encode().to_vec()),
    }
}

fn moved(number: u8, is_forwarded: bool) -> ngap::FlowToMove {
    ngap::FlowToMove {
        id: flow(number),
        is_forwarded,
    }
}

fn session(id: u8) -> PduSessionId {
    PduSessionId::new(id).unwrap()
}

fn item(id: u8, transfer: ngap::Transfer) -> ngap::SessionItem {
    ngap::SessionItem {
        session: session(id),
        transfer,
    }
}

const fn capabilities() -> ngap::UeSecurityCapabilities {
    ngap::UeSecurityCapabilities {
        nr_encryption: 0xE000,
        nr_integrity: 0x6000,
        eutra_encryption: 0x8000,
        eutra_integrity: 0x4000,
    }
}

/// The messages about a handover, in the order of their definitions.
#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
fn handover(amf_ue_id: ngap::AmfUeNgapId, ran_ue_id: ngap::RanUeNgapId) -> Vec<ngap::Message> {
    use ngap::CauseRadioNetwork as Reason;
    let cause = |reason| Some(ngap::Cause::RadioNetwork(reason));
    let not_switched = || path_not_switched_transfer().encode().unwrap();
    vec![
        ngap::HandoverRequired {
            amf_ue_id,
            ran_ue_id,
            handover_type: ngap::HandoverType::Within5g,
            cause: cause(Reason::HandoverDesirableForRadioReason),
            target: ngap::HandoverTarget {
                gnb: ngap::GlobalGnbId {
                    plmn: "999-70".parse().unwrap(),
                    gnb: GnbId::new(0x2A_BCDE, 22).unwrap(),
                },
                tai: tai("001-001", 0x01_0203),
            },
            has_direct_path: true,
            sessions: vec![item(5, handover_required_transfer().encode().unwrap())],
            container: source_container().encode().unwrap(),
        }
        .into(),
        ngap::HandoverCommand {
            amf_ue_id,
            ran_ue_id,
            handover_type: ngap::HandoverType::Within5g,
            moving: Some(vec![item(5, handover_command_transfer().encode().unwrap())]),
            released: Some(vec![item(
                15,
                handover_refused_transfer().encode().unwrap(),
            )]),
            container: target_container().encode().unwrap(),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::HandoverPreparationFailure {
            amf_ue_id,
            ran_ue_id,
            cause: cause(Reason::Unspecified),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::HandoverRequest {
            amf_ue_id,
            handover_type: ngap::HandoverType::Within5g,
            cause: cause(Reason::HandoverDesirableForRadioReason),
            ue_ambr: ambr(),
            security_capabilities: capabilities(),
            security_context: ngap::SecurityContext {
                chaining_count: 5.try_into().unwrap(),
                next_hop: ngap::KGnb::from_bytes(KEY),
            },
            has_new_key: true,
            nas: Some(ngap::NasPdu(vec![1, 2, 3, 4, 5, 6, 7])),
            sessions: vec![ngap::SessionToTakeOver {
                session: session(5),
                slice: slices()[1],
                transfer: setup_request_transfer().encode().unwrap(),
            }],
            allowed_slices: slices(),
            container: source_container().encode().unwrap(),
            guami: "999-70-010041".parse().unwrap(),
            assistance: Some(assistance()),
            reports: Some(ngap::InactiveReports::OnceConnected),
            slice_rates: Some(slice_rates()),
        }
        .into(),
        ngap::HandoverRequestAcknowledge {
            amf_ue_id,
            ran_ue_id,
            admitted: Some(vec![item(
                5,
                handover_accepted_transfer().encode().unwrap(),
            )]),
            failed: Some(vec![item(15, setup_failure_transfer().encode().unwrap())]),
            container: target_container().encode().unwrap(),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::HandoverFailure {
            amf_ue_id,
            cause: cause(Reason::Unspecified),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::HandoverNotify {
            amf_ue_id,
            ran_ue_id,
            location: Some(location()),
        }
        .into(),
        ngap::UplinkRanStatusTransfer {
            amf_ue_id,
            ran_ue_id,
            status: bearer_status(),
        }
        .into(),
        ngap::DownlinkRanStatusTransfer {
            amf_ue_id,
            ran_ue_id,
            status: bearer_status(),
        }
        .into(),
        ngap::HandoverCancel {
            amf_ue_id,
            ran_ue_id,
            cause: cause(Reason::Unspecified),
        }
        .into(),
        ngap::HandoverCancelAcknowledge {
            amf_ue_id,
            ran_ue_id,
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::PduSessionResourceModifyIndication {
            amf_ue_id,
            ran_ue_id,
            sessions: vec![item(5, modify_indication_transfer().encode().unwrap())],
            location: Some(location()),
        }
        .into(),
        ngap::PduSessionResourceModifyConfirm {
            amf_ue_id,
            ran_ue_id,
            modified: Some(vec![item(5, modify_confirm_transfer().encode().unwrap())]),
            failed: Some(vec![item(15, not_switched())]),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::PathSwitchRequest {
            ran_ue_id,
            amf_ue_id,
            location: Some(location()),
            security_capabilities: Some(capabilities()),
            sessions: vec![item(5, path_switch_transfer().encode().unwrap())],
            failed: Some(vec![item(15, not_switched())]),
        }
        .into(),
        ngap::PathSwitchRequestAcknowledge {
            amf_ue_id,
            ran_ue_id,
            security_capabilities: Some(capabilities()),
            security_context: ngap::SecurityContext {
                chaining_count: 5.try_into().unwrap(),
                next_hop: ngap::KGnb::from_bytes(KEY),
            },
            has_new_key: true,
            switched: Some(vec![item(5, path_switched_transfer().encode().unwrap())]),
            released: Some(vec![item(15, not_switched())]),
            allowed_slices: slices(),
            diagnostics: Some(diagnostics()),
            assistance: Some(assistance()),
            reports: Some(ngap::InactiveReports::Each),
        }
        .into(),
        ngap::PathSwitchRequestFailure {
            amf_ue_id,
            ran_ue_id,
            released: Some(vec![item(15, not_switched())]),
            diagnostics: Some(diagnostics()),
        }
        .into(),
    ]
}

/// Every NGAP message, in the order of their definitions.
#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
pub(crate) fn ngap() -> Vec<ngap::Message> {
    let amf_ue_id = ngap::AmfUeNgapId::try_from(0xFF_0000_0001).unwrap();
    let ran_ue_id = ngap::RanUeNgapId(0x8000_0001);
    let nas = ngap::NasPdu(vec![0x7E, 0x00, 0x43]);
    let s_tmsi = STmsi::new(0x3FF, 1, Tmsi(0x0102_0304)).unwrap();
    let connections = vec![
        ngap::ConnectionIds::Pair {
            amf: amf_ue_id,
            ran: ran_ue_id,
        },
        ngap::ConnectionIds::Amf(amf_ue_id),
        ngap::ConnectionIds::Ran(ran_ue_id),
    ];
    let mut messages = vec![
        ngap::NgSetupRequest {
            gnb: ngap::GlobalGnbId {
                plmn: "999-70".parse().unwrap(),
                gnb: GnbId::new(0x2A_BCDE, 22).unwrap(),
            },
            name: Some(name("gNB (1)")),
            tracking_areas: vec![ngap::SupportedTa {
                tac: Tac::new(0x01_0203).unwrap(),
                plmns: plmns(),
            }],
            default_paging_drx: Some(ngap::PagingDrx::V128),
        }
        .into(),
        ngap::NgSetupResponse {
            name: name("amf.example"),
            served_guamis: vec![
                ngap::ServedGuami {
                    guami: guami(),
                    backup_amf: Some(name("spare")),
                },
                ngap::ServedGuami {
                    guami: "001-001-FF7FC0".parse().unwrap(),
                    backup_amf: None,
                },
            ],
            relative_capacity: Some(254),
            plmns: plmns(),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::NgSetupFailure {
            cause: Some(ngap::Cause::Misc(ngap::CauseMisc::UnknownPlmnOrSnpn)),
            time_to_wait: Some(ngap::TimeToWait::Seconds20),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::InitialUeMessage {
            ran_ue_id,
            nas: nas.clone(),
            location: location(),
            establishment_cause: Some(ngap::RrcEstablishmentCause::NotAvailable),
            s_tmsi: Some(s_tmsi),
            context_requested: true,
            allowed_slices: Some(slices()),
        }
        .into(),
        ngap::DownlinkNasTransport {
            amf_ue_id,
            ran_ue_id,
            nas: nas.clone(),
            allowed_slices: Some(slices()),
        }
        .into(),
        ngap::UplinkNasTransport {
            amf_ue_id,
            ran_ue_id,
            nas: nas.clone(),
            location: Some(location()),
        }
        .into(),
        ngap::OverloadStart {
            response: Some(ngap::OverloadResponse(
                ngap::OverloadAction::RejectSignalling,
            )),
            reduction: ngap::LoadReduction::new(75),
        }
        .into(),
        ngap::OverloadStop {}.into(),
        ngap::NasNonDeliveryIndication {
            amf_ue_id,
            ran_ue_id,
            nas: Some(nas.clone()),
            cause: Some(ngap::Cause::RadioNetwork(
                ngap::CauseRadioNetwork::XnHandoverTriggered,
            )),
        }
        .into(),
        ngap::InitialContextSetupRequest {
            amf_ue_id,
            ran_ue_id,
            guami: guami(),
            allowed_slices: slices(),
            security_capabilities: ngap::UeSecurityCapabilities {
                nr_encryption: 0xE000,
                nr_integrity: 0x6000,
                eutra_encryption: 0x8000,
                eutra_integrity: 0x4000,
            },
            key: ngap::KGnb::from_bytes(KEY),
            nas: Some(nas.clone()),
            assistance: Some(assistance()),
            reports: Some(ngap::InactiveReports::Each),
            slice_rates: Some(slice_rates()),
        }
        .into(),
        ngap::InitialContextSetupResponse {
            amf_ue_id,
            ran_ue_id,
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::InitialContextSetupFailure {
            amf_ue_id,
            ran_ue_id,
            cause: Some(ngap::Cause::RadioNetwork(
                ngap::CauseRadioNetwork::RadioResourcesNotAvailable,
            )),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::UeContextModificationRequest {
            amf_ue_id,
            ran_ue_id,
            ue_ambr: Some(ambr()),
            assistance: Some(assistance()),
            reports: Some(ngap::InactiveReports::Stop),
        }
        .into(),
        ngap::UeContextModificationResponse {
            amf_ue_id,
            ran_ue_id,
            state: Some(ngap::RrcState::Connected),
            location: Some(location()),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::UeContextModificationFailure {
            amf_ue_id,
            ran_ue_id,
            cause: Some(ngap::Cause::RadioNetwork(
                ngap::CauseRadioNetwork::RadioResourcesNotAvailable,
            )),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::RrcInactiveTransitionReport {
            amf_ue_id,
            ran_ue_id,
            state: Some(ngap::RrcState::Inactive),
            location: Some(location()),
        }
        .into(),
        ngap::UeContextReleaseRequest {
            amf_ue_id,
            ran_ue_id,
            sessions: Some([5, 15].map(session).map(ngap::ListedSession).into()),
            cause: Some(ngap::Cause::RadioNetwork(
                ngap::CauseRadioNetwork::RadioConnectionWithUeLost,
            )),
        }
        .into(),
        ngap::UeContextReleaseCommand {
            ue_ids: ngap::UeNgapIds::Pair {
                amf: amf_ue_id,
                ran: ran_ue_id,
            },
            cause: Some(ngap::Cause::Nas(ngap::CauseNas::UeNotInPlmnServingArea)),
        }
        .into(),
        ngap::UeContextReleaseComplete {
            amf_ue_id,
            ran_ue_id,
            location: Some(location()),
            sessions: Some([5, 15].map(session).map(ngap::ListedSession).into()),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::PduSessionResourceSetupRequest {
            amf_ue_id,
            ran_ue_id,
            nas: Some(nas.clone()),
            sessions: vec![
                ngap::SessionToSetUp {
                    session: session(5),
                    nas: Some(nas.clone()),
                    slice: slices()[1],
                    transfer: setup_request_transfer().encode().unwrap(),
                },
                ngap::SessionToSetUp {
                    session: session(15),
                    nas: None,
                    slice: slices()[0],
                    transfer: setup_request_transfer().encode().unwrap(),
                },
            ],
            ue_ambr: Some(ambr()),
        }
        .into(),
        ngap::PduSessionResourceSetupResponse {
            amf_ue_id,
            ran_ue_id,
            set_up: Some(vec![item(5, setup_response_transfer().encode().unwrap())]),
            failed: Some(vec![item(15, setup_failure_transfer().encode().unwrap())]),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::PduSessionResourceModifyRequest {
            amf_ue_id,
            ran_ue_id,
            sessions: vec![
                ngap::SessionToModify {
                    session: session(5),
                    nas: Some(nas.clone()),
                    transfer: modify_request_transfer().encode().unwrap(),
                },
                ngap::SessionToModify {
                    session: session(15),
                    nas: None,
                    transfer: modify_request_transfer().encode().unwrap(),
                },
            ],
        }
        .into(),
        ngap::PduSessionResourceModifyResponse {
            amf_ue_id,
            ran_ue_id,
            modified: Some(vec![item(5, modify_response_transfer().encode().unwrap())]),
            failed: Some(vec![item(15, setup_failure_transfer().encode().unwrap())]),
            location: Some(location()),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::PduSessionResourceReleaseCommand {
            amf_ue_id,
            ran_ue_id,
            nas: Some(nas),
            sessions: vec![item(5, release_command_transfer().encode().unwrap())],
        }
        .into(),
        ngap::PduSessionResourceReleaseResponse {
            amf_ue_id,
            ran_ue_id,
            released: Some(vec![item(
                5,
                ngap::ReleaseResponseTransfer.encode().unwrap(),
            )]),
            location: Some(location()),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::PduSessionResourceNotify {
            amf_ue_id,
            ran_ue_id,
            notified: Some(vec![item(6, notify_transfer().encode().unwrap())]),
            released: Some(vec![item(5, release_command_transfer().encode().unwrap())]),
            location: Some(location()),
        }
        .into(),
        ngap::NgReset {
            cause: Some(ngap::Cause::Misc(ngap::CauseMisc::HardwareFailure)),
            reset: ngap::ResetType::All,
        }
        .into(),
        ngap::NgReset {
            cause: Some(ngap::Cause::Misc(ngap::CauseMisc::OmIntervention)),
            reset: ngap::ResetType::Connections(connections.clone()),
        }
        .into(),
        ngap::NgResetAcknowledge {
            connections: Some(connections),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::Paging {
            identity: ngap::PagingIdentity(s_tmsi),
            drx: Some(ngap::PagingDrx::V64),
            tracking_areas: ngap::PagingAreas(vec![tai("999-70", 1), tai("001-001", 0x01_0203)]),
        }
        .into(),
    ];
    messages.extend(handover(amf_ue_id, ran_ue_id));
    messages.push(
        ngap::ErrorIndication {
            amf_ue_id: Some(amf_ue_id),
            ran_ue_id: Some(ran_ue_id),
            cause: Some(ngap::Cause::Protocol(ngap::CauseProtocol::SemanticError)),
            diagnostics: Some(diagnostics()),
            s_tmsi: Some(s_tmsi),
        }
        .into(),
    );
    messages
}

fn suci(text: &str) -> nas::MobileIdentity {
    nas::MobileIdentity::Suci(text.parse().unwrap())
}

fn capability() -> nas::UeSecurityCapability {
    nas::UeSecurityCapability::nr(0xF0, 0x70).with_eutra(0xE0, 0x60)
}

/// Every session message, in the order of their definitions. Some are there twice.
#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
pub(crate) fn sm() -> Vec<sm::Message> {
    let filter = |id, direction, matches| sm::PacketFilter {
        id,
        direction,
        matches,
    };
    // UDP to port 53 (TS 24.501 table 9.11.4.13.1).
    let dns = sm::Matches::Components(vec![0x30, 17, 0x50, 0, 53]);
    let new_rule = sm::QosRule {
        id: 4,
        default: false,
        filters: vec![filter(0, sm::Direction::Both, dns.clone())],
        precedence: 9,
        flow: flow(2),
    };
    let rules = vec![
        sm::QosRule {
            id: 1,
            default: true,
            filters: vec![filter(1, sm::Direction::Both, sm::Matches::All)],
            precedence: 255,
            flow: flow(1),
        },
        sm::QosRule {
            id: 2,
            default: false,
            filters: vec![
                filter(0, sm::Direction::Uplink, dns.clone()),
                filter(15, sm::Direction::Downlink, dns),
            ],
            precedence: 0,
            flow: flow(63),
        },
    ];
    let accept = sm::EstablishmentAccept {
        session_type: SessionType::Ipv4,
        ssc_mode: SscMode::Mode1,
        qos_rules: rules,
        ambr: ambr(),
        cause: Some(sm::SmCause::OnlyIpv4Allowed),
        address: Some(sm::PduAddress::V4("10.0.0.1".parse().unwrap())),
        slice: Some(slices()[1]),
        flows: vec![
            described(1, 9),
            sm::FlowDescription {
                rates: Some(flow_rates()),
                ..described(63, 1)
            },
        ],
        dnn: Some("internet".parse().unwrap()),
    };
    let from_phone: Vec<sm::Body> = vec![
        sm::EstablishmentRequest::default().into(),
        sm::EstablishmentRequest {
            integrity_rates: sm::IntegrityRates {
                uplink: sm::IntegrityRate::Kbps64,
                downlink: sm::IntegrityRate::Null,
            },
            session_type: Some(SessionType::Ipv4v6),
            ssc_mode: Some(SscMode::Mode3),
        }
        .into(),
    ];
    let bodies = from_phone.into_iter().chain([
        accept.clone().into(),
        sm::EstablishmentAccept {
            session_type: SessionType::Ipv6,
            address: Some(sm::PduAddress::V6([1, 2, 3, 4, 5, 6, 7, 8])),
            cause: None,
            qos_rules: vec![sm::QosRule {
                flow: flow(9),
                ..accept.qos_rules[0].clone()
            }],
            flows: vec![],
            ..accept.clone()
        }
        .into(),
        sm::EstablishmentAccept {
            session_type: SessionType::Ipv4v6,
            address: Some(sm::PduAddress::V4v6(
                "10.0.0.1".parse().unwrap(),
                [1, 2, 3, 4, 5, 6, 7, 8],
            )),
            ..accept
        }
        .into(),
        sm::EstablishmentReject {
            cause: sm::SmCause::NotSupportedSscMode,
            back_off: Some(nas::Timer::Seconds(60)),
            allowed_ssc_modes: Some(sm::SscModes {
                mode_1: true,
                mode_2: false,
                mode_3: true,
            }),
        }
        .into(),
        sm::EstablishmentReject::new(sm::SmCause::InsufficientResources).into(),
        sm::ModificationCommand {
            cause: Some(sm::SmCause::RegularDeactivation),
            ambr: Some(ambr()),
            rules: vec![sm::RuleChange::Create(new_rule), sm::RuleChange::Delete(3)],
            flows: vec![
                sm::FlowChange::Create(described(2, 7)),
                sm::FlowChange::Modify(described(1, 8)),
                sm::FlowChange::Delete(flow(3)),
                sm::FlowChange::Incomplete(flow(1), sm::FlowParameters::default()),
                sm::FlowChange::Extend(
                    flow(4),
                    sm::FlowParameters {
                        guaranteed_uplink: Some(flow_rates().guaranteed_uplink),
                        ..sm::FlowParameters::default()
                    },
                ),
            ],
        }
        .into(),
        sm::ModificationCommand::default().into(),
        sm::ModificationComplete.into(),
        sm::ModificationCommandReject {
            cause: sm::SmCause::SemanticQosError,
        }
        .into(),
        sm::ReleaseRequest {
            cause: Some(sm::SmCause::RegularDeactivation),
        }
        .into(),
        sm::ReleaseRequest::default().into(),
        sm::ReleaseReject {
            cause: sm::SmCause::RequestRejectedUnspecified,
        }
        .into(),
        sm::ReleaseCommand {
            cause: sm::SmCause::RegularDeactivation,
            back_off: Some(nas::Timer::Deactivated),
        }
        .into(),
        sm::ReleaseComplete {
            cause: Some(sm::SmCause::ProtocolErrorUnspecified),
        }
        .into(),
        sm::ReleaseComplete::default().into(),
        sm::Status {
            cause: sm::SmCause::MessageTypeNotImplemented,
        }
        .into(),
    ]);
    let message = |body| sm::Message {
        session: Some(session(5)),
        transaction: sm::Transaction::new(1),
        body,
    };
    bodies.map(message).collect()
}

/// Every NAS message, in the order of their definitions. Some are there twice.
#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
pub(crate) fn nas() -> Vec<nas::Message> {
    let key_set = nas::KeySet::native(3).unwrap();
    let container = nas::NasContainer(vec![0x7E, 0x00, 0x43]);
    let request = nas::NasContainer(sm()[0].encode().unwrap());
    let guti: Guti = "5g-guti-9997001004100000001".parse().unwrap();
    let service_request = nas::ServiceRequest {
        key_set: None,
        kind: nas::ServiceType::Signalling,
        identity: guti.s_tmsi(),
        uplink_data: None,
        sessions: None,
        container: None,
    };
    let whole_request = nas::Message::from(service_request.clone())
        .encode()
        .unwrap();
    vec![
        nas::RegistrationRequest {
            kind: nas::RegistrationKind::Initial,
            follow_on: true,
            key_set: None,
            identity: suci("suci-0-999-70-0-0-0-0000000001"),
            security_capability: Some(capability()),
            requested_slices: Some(slices()),
            reads_extended_refusals: false,
            sessions: None,
            container: None,
        }
        .into(),
        nas::RegistrationRequest {
            kind: nas::RegistrationKind::MobilityUpdate,
            follow_on: false,
            key_set: Some(key_set),
            identity: nas::MobileIdentity::Guti(guti),
            security_capability: Some(nas::UeSecurityCapability::nr(0xF0, 0x70)),
            requested_slices: None,
            reads_extended_refusals: true,
            sessions: Some([1, 15].map(session).into()),
            container: Some(container.clone()),
        }
        .into(),
        nas::RegistrationAccept {
            access: nas::AccessType::ThreeGpp,
            guti: Some(guti),
            tracking_areas: Some(vec![tai("999-70", 1), tai("999-70", 0x01_0203)]),
            allowed_slices: Some(slices()),
            refused_slices: refused_slices(),
            extended_refusals: false,
            sessions: Some([5].map(session).into()),
            periodic_update_timer: Some(nas::Timer::Seconds(540)),
        }
        .into(),
        nas::RegistrationAccept {
            access: nas::AccessType::Both,
            guti: None,
            tracking_areas: Some(vec![tai("999-70", 1), tai("001-001", 2)]),
            allowed_slices: None,
            refused_slices: vec![],
            extended_refusals: false,
            sessions: None,
            periodic_update_timer: Some(nas::Timer::Deactivated),
        }
        .into(),
        nas::RegistrationComplete.into(),
        nas::RegistrationReject::new(nas::GmmCause::PlmnNotAllowed).into(),
        nas::RegistrationReject {
            cause: nas::GmmCause::NoNetworkSlicesAvailable,
            refused_slices: refused_slices(),
            extended_refusals: false,
            wait: None,
        }
        .into(),
        nas::RegistrationReject {
            cause: nas::GmmCause::NoNetworkSlicesAvailable,
            refused_slices: full_slices(),
            extended_refusals: true,
            wait: None,
        }
        .into(),
        nas::RegistrationReject {
            wait: NonZeroU16::new(20),
            ..nas::RegistrationReject::new(nas::GmmCause::Congestion)
        }
        .into(),
        nas::ConfigurationUpdateCommand {
            acknowledge: true,
            register: false,
            tracking_areas: Some(vec![tai("999-70", 2)]),
            allowed_slices: Some(vec![Snssai::new(1, None)]),
            refused_slices: refused_slices(),
            extended_refusals: false,
        }
        .into(),
        nas::ConfigurationUpdateCommand {
            acknowledge: true,
            register: true,
            ..nas::ConfigurationUpdateCommand::default()
        }
        .into(),
        nas::ConfigurationUpdateComplete.into(),
        nas::DeregistrationRequest {
            switch_off: true,
            access: nas::AccessType::ThreeGpp,
            key_set: Some(key_set),
            identity: nas::MobileIdentity::Guti(guti),
        }
        .into(),
        nas::DeregistrationRequest {
            switch_off: false,
            access: nas::AccessType::Both,
            key_set: None,
            identity: suci("suci-0-999-70-0-0-0-0000000001"),
        }
        .into(),
        nas::DeregistrationAccept.into(),
        nas::NetworkDeregistrationRequest {
            register_again: true,
            access: nas::AccessType::ThreeGpp,
            cause: None,
            wait: None,
        }
        .into(),
        nas::NetworkDeregistrationRequest {
            register_again: false,
            access: nas::AccessType::NonThreeGpp,
            cause: Some(nas::GmmCause::ServicesNotAllowed),
            wait: None,
        }
        .into(),
        nas::NetworkDeregistrationRequest {
            register_again: false,
            access: nas::AccessType::ThreeGpp,
            cause: Some(nas::GmmCause::Congestion),
            wait: NonZeroU16::new(15 * 60),
        }
        .into(),
        nas::NetworkDeregistrationAccept.into(),
        nas::AuthenticationRequest {
            key_set,
            abba: vec![0, 0],
            challenge: nas::AuthenticationChallenge::FiveGAka(Challenge {
                rand: RAND,
                autn: AUTN,
            }),
        }
        .into(),
        nas::AuthenticationRequest {
            key_set,
            abba: vec![0, 0],
            challenge: nas::AuthenticationChallenge::Eap(eap::failure_notification(7)),
        }
        .into(),
        nas::AuthenticationResponse::ResStar(RAND).into(),
        nas::AuthenticationResponse::Eap(eap::notification_response(7)).into(),
        nas::AuthenticationReject { eap: None }.into(),
        nas::AuthenticationReject {
            eap: Some(eap::failure(7)),
        }
        .into(),
        nas::AuthenticationFailure {
            cause: nas::GmmCause::SynchronizationFailure,
            auts: Some([0x44; 14]),
        }
        .into(),
        nas::AuthenticationFailure {
            cause: nas::GmmCause::MacFailure,
            auts: None,
        }
        .into(),
        nas::IdentityRequest {
            identity: nas::IdentityType::Suci,
        }
        .into(),
        nas::IdentityResponse {
            // Profile A: a public key, 5 octets and a tag of 8.
            identity: Some(suci(&format!(
                "suci-0-001-001-0012-1-254-{}",
                "5a".repeat(45)
            ))),
        }
        .into(),
        nas::IdentityResponse { identity: None }.into(),
        nas::SecurityModeCommand {
            ciphering: nas::Algorithm::Null,
            integrity: nas::Algorithm::Aes,
            key_set,
            replayed_capability: capability(),
            resend_request: true,
            eap: Some(nas::EapSuccess {
                packet: eap::success(7),
                abba: vec![0, 0],
            }),
        }
        .into(),
        nas::SecurityModeComplete {
            container: Some(container),
        }
        .into(),
        nas::SecurityModeReject {
            cause: nas::GmmCause::UeSecurityCapabilitiesMismatch,
        }
        .into(),
        nas::ServiceRequest {
            key_set: Some(key_set),
            kind: nas::ServiceType::Data,
            identity: guti.s_tmsi(),
            uplink_data: Some([5].map(session).into()),
            sessions: Some([5, 15].map(session).into()),
            container: Some(nas::NasContainer(whole_request)),
        }
        .into(),
        service_request.into(),
        nas::ServiceAccept {
            sessions: Some([1, 7, 8].map(session).into()),
            not_reactivated: Some([8].map(session).into()),
        }
        .into(),
        nas::ServiceAccept::default().into(),
        nas::ServiceReject {
            cause: nas::GmmCause::ImplicitlyDeregistered,
            sessions: Some([].into()),
            wait: None,
        }
        .into(),
        nas::ServiceReject {
            cause: nas::GmmCause::Congestion,
            sessions: None,
            wait: NonZeroU16::new(186 * 60),
        }
        .into(),
        nas::GmmStatus {
            cause: nas::GmmCause::MessageNotCompatible,
        }
        .into(),
        nas::UlNasTransport {
            session: session(5),
            payload: request.clone(),
            request: Some(nas::RequestType::Initial),
            slice: Some(slices()[1]),
            dnn: Some("internet".parse().unwrap()),
        }
        .into(),
        nas::DlNasTransport {
            session: session(5),
            payload: request,
            cause: Some(nas::GmmCause::PayloadWasNotForwarded),
            back_off: Some(nas::Timer::Seconds(60)),
        }
        .into(),
    ]
}

/// For both slices.
fn slice_rates() -> SliceRates {
    let rates = slices().into_iter().map(|slice| SliceRate {
        slice,
        most: ambr(),
    });
    SliceRates::new(rates).unwrap()
}

fn xnap_handover_request() -> xnap::HandoverRequest {
    let ngap::SourceContainer {
        rrc,
        target,
        history,
        ..
    } = source_container();
    let ngap::SetupRequestTransfer {
        ambr: session_ambr,
        uplink,
        session_type,
        flows,
        security,
    } = setup_request_transfer();
    let first = xnap::SessionToSetUp {
        security,
        session: session(5),
        slice: slices()[1],
        ambr: session_ambr,
        uplink,
        session_type,
        flows,
        forwarding: vec![flow(1), flow(63)],
    };
    let second = xnap::SessionToSetUp {
        session: session(15),
        slice: slices()[0],
        ambr: None,
        security: None,
        forwarding: Vec::new(),
        ..first.clone()
    };
    xnap::HandoverRequest {
        source_id: xnap::UeXnapId(1),
        cause: xnap::Cause::RadioNetwork(xnap::CauseRadioNetwork::HandoverDesirableForRadioReasons),
        target,
        guami: guami(),
        context: xnap::UeContext {
            amf_ue_id: 2.try_into().unwrap(),
            amf_address: ngap::TunnelAddress::V4("192.0.2.3".parse().unwrap()),
            security_capabilities: capabilities(),
            key: ngap::KGnb::from_bytes(KEY),
            chaining_count: 5.try_into().unwrap(),
            ambr: ambr(),
            sessions: vec![first, second],
            rrc: rrc.0.into(),
            slice_rates: Some(slice_rates()),
        },
        history: Some(xnap::History(history)),
    }
}

/// The messages about one phone, and the error.
fn xnap_about_a_phone() -> Vec<xnap::Message> {
    use xnap::{Cause, CauseMisc, CauseProtocol, CauseRadioNetwork, CauseTransport, UeXnapId};
    let source_id = UeXnapId(1);
    let target_id = UeXnapId(u32::MAX);
    let command = rrc::HandoverCommand {
        identity: 0x1234,
        chaining_count: 5.try_into().unwrap(),
        has_new_key: false,
    };
    vec![
        xnap_handover_request().into(),
        xnap::HandoverRequestAcknowledge {
            source_id,
            target_id,
            admitted: Some(vec![xnap::AdmittedSession {
                session: session(5),
                flows: vec![flow(1), flow(2)],
                failed_flows: vec![
                    (flow(3), None),
                    (
                        flow(63),
                        Some(Cause::Transport(CauseTransport::Unspecified)),
                    ),
                ],
                forwarding: Some(xnap::Forwarding {
                    flows: vec![flow(1), flow(2)],
                    downlink: Some(setup_request_transfer().uplink),
                }),
            }]),
            not_admitted: Some(vec![
                refused(1, None),
                refused(
                    15,
                    Some(Cause::Misc(
                        CauseMisc::NotEnoughUserPlaneProcessingResources,
                    )),
                ),
            ]),
            container: Some(command.encode().to_vec().into()),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::HandoverPreparationFailure {
            source_id,
            cause: Some(Cause::Protocol(CauseProtocol::SemanticError)),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::HandoverCancel {
            source_id,
            target_id: Some(target_id),
            // The last cause, which comes after the extension marker.
            cause: Some(Cause::RadioNetwork(
                CauseRadioNetwork::ScgDeactivationFailureDueToDataTransmission,
            )),
        }
        .into(),
        xnap::UeContextRelease {
            source_id,
            target_id,
        }
        .into(),
        xnap::ErrorIndication {
            source_id: Some(source_id),
            target_id: Some(target_id),
            cause: Some(Cause::RadioNetwork(CauseRadioNetwork::UnknownLocalUeId)),
            diagnostics: Some(diagnostics()),
        }
        .into(),
    ]
}

/// The messages about a phone that rested.
fn xnap_about_a_rested_phone() -> Vec<xnap::Message> {
    use xnap::{Cause, CauseRadioNetwork, UeXnapId};
    let (source_id, target_id) = (UeXnapId(u32::MAX), UeXnapId(1));
    let identity = rrc::InactiveRnti::new(0xABCDE, 0x12345);
    let cell = |number| ngap::CellIdentity::new(GnbId::new(7, 24).unwrap(), number).unwrap();
    vec![
        xnap::RetrieveUeContextRequest {
            target_id,
            phone: xnap::RestedPhone {
                identity,
                c_rnti: rrc::c_rnti(1),
                pci: 1007,
            },
            code: xnap::ResumeCode([0x12, 0x34]),
            cell: xnap::AnyCell(cell(1)),
        }
        .into(),
        xnap::RetrieveUeContextResponse {
            target_id,
            source_id,
            guami: guami(),
            context: xnap::RestedContext(xnap_handover_request().context),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::RetrieveUeContextFailure {
            target_id,
            cause: Some(Cause::RadioNetwork(CauseRadioNetwork::UeContextIdNotKnown)),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::XnUAddressIndication {
            target_id,
            source_id,
            sessions: vec![
                xnap::AddressForSession {
                    session: session(5),
                    forwarding: Some(xnap::Forwarding {
                        flows: vec![flow(1), flow(2)],
                        downlink: Some(setup_request_transfer().uplink),
                    }),
                },
                xnap::AddressForSession {
                    session: session(15),
                    forwarding: None,
                },
            ],
        }
        .into(),
        xnap::RanPaging {
            index: assistance().index,
            phone: Some(xnap::CalledPhone(identity)),
            drx: Some(ngap::PagingDrx::V128),
            area: xnap::CalledArea {
                plmn: "999-70".parse().unwrap(),
                cells: vec![cell(1), cell(0xFFF)],
            },
        }
        .into(),
    ]
}

/// The numbers that the first and the second gNB of a phone give it.
const SECOND_IDS: (xnap::UeXnapId, xnap::UeXnapId) = (xnap::UeXnapId(1), xnap::UeXnapId(u32::MAX));

const NO_RESOURCES: Option<xnap::Cause> = Some(xnap::Cause::RadioNetwork(
    xnap::CauseRadioNetwork::NoRadioResourcesAvailableInTargetCell,
));

fn sessions_to_add() -> Vec<xnap::SessionToAdd> {
    let sessions = xnap_handover_request().context.sessions;
    sessions.into_iter().map(xnap::SessionToAdd).collect()
}

fn added_session() -> xnap::AddedSession {
    let tunnel = setup_request_transfer().uplink;
    xnap::AddedSession {
        protected: Some(PROTECTED),
        session: session(5),
        downlink: tunnel,
        forwarding: Some(xnap::Forwarding {
            flows: vec![flow(1)],
            downlink: Some(tunnel),
        }),
        failed_flows: vec![(flow(63), None)],
    }
}

/// Where the packets of a session go that the second gNB gives back.
fn forwarded() -> Vec<xnap::SessionForwarding> {
    let forwarding = added_session().forwarding.unwrap();
    vec![xnap::SessionForwarding {
        session: session(5),
        forwarding,
    }]
}

fn refused(number: u8, cause: Option<xnap::Cause>) -> xnap::RefusedSession {
    xnap::RefusedSession {
        session: session(number),
        cause,
    }
}

fn second_gnb_command() -> ngap::Transfer {
    let command = rrc::SecondGnbCommand { identity: 0x1234 };
    command.encode().to_vec().into()
}

/// How a phone gets a second gNB.
fn xnap_addition() -> Vec<xnap::Message> {
    use xnap::{Cause, CauseRadioNetwork};
    let (first_id, second_id) = SECOND_IDS;
    vec![
        xnap::SNodeAdditionRequest {
            first_id,
            algorithms: xnap::Algorithms(capabilities()),
            key: ngap::KGnb::from_bytes(KEY),
            ambr: ambr(),
            sessions: sessions_to_add(),
            container: rrc::SECOND_GNB_REQUEST.to_vec().into(),
            bearers: xnap::Bearers((1..=32).collect()),
        }
        .into(),
        xnap::SNodeAdditionRequestAcknowledge {
            first_id,
            second_id,
            added: Some(vec![added_session()]),
            not_added: Some(xnap::NotAdded(vec![
                refused(1, None),
                refused(15, NO_RESOURCES),
            ])),
            container: second_gnb_command(),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::SNodeAdditionRequestReject {
            first_id,
            second_id,
            cause: NO_RESOURCES,
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::SNodeReconfigurationComplete {
            first_id,
            second_id,
            outcome: Some(xnap::Outcome::Applied(Some(
                rrc::SECOND_GNB_COMPLETE.to_vec().into(),
            ))),
        }
        .into(),
        xnap::SNodeReconfigurationComplete {
            first_id,
            second_id,
            outcome: Some(xnap::Outcome::Rejected(Cause::RadioNetwork(
                CauseRadioNetwork::RadioConnectionWithUeLost,
            ))),
        }
        .into(),
    ]
}

/// How a second gNB does more or less.
fn xnap_modification() -> Vec<xnap::Message> {
    use xnap::{Cause, CauseRadioNetwork};
    let (first_id, second_id) = SECOND_IDS;
    vec![
        xnap::SNodeModificationRequest {
            first_id,
            second_id,
            cause: Some(Cause::RadioNetwork(CauseRadioNetwork::Unspecified)),
            change: Some(xnap::PhoneChange {
                key: Some(ngap::KGnb::from_bytes(KEY)),
                ambr: Some(ambr()),
                to_add: sessions_to_add(),
                to_change: vec![xnap::SessionToChange {
                    session: session(1),
                    ambr: setup_request_transfer().ambr,
                    uplink: Some(setup_request_transfer().uplink),
                    flows: setup_request_transfer().flows,
                    released: vec![Qfi::new(9).unwrap(), Qfi::new(63).unwrap()],
                }],
                to_release: vec![refused(2, NO_RESOURCES), refused(3, None)],
            }),
        }
        .into(),
        xnap::SNodeModificationRequestAcknowledge {
            first_id,
            second_id,
            changed: Some(xnap::Changed {
                added: vec![added_session()],
                changed: vec![session(1)],
                released: vec![session(2), session(3)],
            }),
            not_changed: Some(xnap::NotChanged(vec![session(15)])),
            container: Some(second_gnb_command()),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::SNodeModificationRequestReject {
            first_id,
            second_id,
            cause: NO_RESOURCES,
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::SNodeModificationRequired {
            first_id,
            second_id,
            cause: NO_RESOURCES,
            released: Some(xnap::ReleasedSessions(vec![session(5), session(15)])),
        }
        .into(),
        xnap::SNodeModificationConfirm {
            first_id,
            second_id,
            released: Some(xnap::AfterModification(forwarded())),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::SNodeModificationRefuse {
            first_id,
            second_id,
            cause: NO_RESOURCES,
            diagnostics: Some(diagnostics()),
        }
        .into(),
    ]
}

/// How a second gNB stops, or a third one takes its place.
fn xnap_end_of_second() -> Vec<xnap::Message> {
    let (first_id, second_id) = SECOND_IDS;
    vec![
        xnap::SNodeReleaseRequest {
            first_id,
            second_id: Some(second_id),
            cause: NO_RESOURCES,
        }
        .into(),
        xnap::SNodeReleaseRequestAcknowledge {
            first_id,
            second_id: Some(second_id),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::SNodeReleaseRequired {
            first_id,
            second_id,
            cause: NO_RESOURCES,
        }
        .into(),
        xnap::SNodeReleaseConfirm {
            first_id,
            second_id,
            released: Some(xnap::AfterRelease(forwarded())),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::SNodeChangeRequired {
            first_id,
            second_id,
            target: xnap::Sender(ngap::GlobalGnbId {
                plmn: "999-70".parse().unwrap(),
                gnb: GnbId::new(3, 24).unwrap(),
            }),
            cause: NO_RESOURCES,
            container: second_gnb_command(),
        }
        .into(),
        xnap::SNodeChangeConfirm {
            first_id,
            second_id,
            moved: Some(xnap::AfterChange(vec![
                xnap::ChangedSession {
                    session: session(5),
                    forwarding: added_session().forwarding,
                },
                xnap::ChangedSession {
                    session: session(6),
                    forwarding: None,
                },
            ])),
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::SNodeChangeRefuse {
            first_id,
            second_id,
            cause: NO_RESOURCES,
            diagnostics: Some(diagnostics()),
        }
        .into(),
        xnap::ActivityNotification {
            first_id,
            second_id,
            activity: Some(xnap::Activity::Reactivated),
        }
        .into(),
    ]
}

/// One message of every kind between gNBs, with every field set.
pub(crate) fn xnap() -> Vec<xnap::Message> {
    let sender = |number| {
        xnap::Sender(ngap::GlobalGnbId {
            plmn: "999-70".parse().unwrap(),
            gnb: GnbId::new(number, 24).unwrap(),
        })
    };
    let areas = || {
        let area = |code| ngap::SupportedTa {
            tac: Tac::new(code).unwrap(),
            plmns: plmns(),
        };
        xnap::TrackingAreas(vec![area(1), area(0x01_0203)])
    };
    let region = |plmn: &str, region| xnap::AmfRegion {
        plmn: plmn.parse().unwrap(),
        region,
    };
    let regions = || vec![region("999-70", 1), region("001-001", 255)];
    let mut messages = vec![
        xnap::XnSetupRequest {
            gnb: sender(1),
            tracking_areas: areas(),
            amf_regions: regions(),
        }
        .into(),
        xnap::XnSetupResponse {
            gnb: sender(2),
            tracking_areas: areas(),
            diagnostics: Some(diagnostics()),
            amf_regions: Some(regions()),
        }
        .into(),
        xnap::XnSetupFailure {
            cause: Some(xnap::Cause::Misc(xnap::CauseMisc::OmIntervention)),
            time_to_wait: Some(ngap::TimeToWait::Seconds10),
            diagnostics: Some(diagnostics()),
        }
        .into(),
    ];
    messages.extend(xnap_about_a_phone());
    messages.extend(xnap_about_a_rested_phone());
    messages.extend(xnap_addition());
    messages.extend(xnap_modification());
    messages.extend(xnap_end_of_second());
    messages
}

fn assistance() -> ngap::InactiveAssistance {
    ngap::InactiveAssistance {
        index: STmsi::new(0x3FF, 1, Tmsi(0x0102_0304)).unwrap().into(),
        drx: Some(ngap::PagingDrx::V64),
        periodic_update: ngap::PeriodicUpdate::Seconds(3600),
        areas: vec![location().tai],
    }
}
