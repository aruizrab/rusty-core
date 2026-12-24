//! One message of every kind with every field set, and some with few.

use rusty_core_codec::{nas, ngap};
use rusty_core_types::{GnbId, Guami, Guti, STmsi, Snssai, Tac, Tai, Tmsi};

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

/// Every NGAP message, in the order of their definitions.
#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
pub(crate) fn ngap() -> Vec<ngap::Message> {
    let amf_ue_id = ngap::AmfUeNgapId::try_from(0xFF_0000_0001).unwrap();
    let ran_ue_id = ngap::RanUeNgapId(0x8000_0001);
    let nas = ngap::NasPdu(vec![0x7E, 0x00, 0x43]);
    let s_tmsi = STmsi::new(0x3FF, 1, Tmsi(0x0102_0304)).unwrap();
    vec![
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
            nas: Some(nas),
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
        ngap::UeContextReleaseRequest {
            amf_ue_id,
            ran_ue_id,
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
            diagnostics: Some(diagnostics()),
        }
        .into(),
        ngap::ErrorIndication {
            amf_ue_id: Some(amf_ue_id),
            ran_ue_id: Some(ran_ue_id),
            cause: Some(ngap::Cause::Protocol(ngap::CauseProtocol::SemanticError)),
            diagnostics: Some(diagnostics()),
            s_tmsi: Some(s_tmsi),
        }
        .into(),
    ]
}

fn suci(text: &str) -> nas::MobileIdentity {
    nas::MobileIdentity::Suci(text.parse().unwrap())
}

fn capability() -> nas::UeSecurityCapability {
    nas::UeSecurityCapability::nr(0xF0, 0x70).with_eutra(0xE0, 0x60)
}

/// Every NAS message, in the order of their definitions. Some are there twice.
pub(crate) fn nas() -> Vec<nas::Message> {
    let key_set = nas::KeySet::native(3).unwrap();
    let container = nas::NasContainer(vec![0x7E, 0x00, 0x43]);
    let guti: Guti = "5g-guti-9997001004100000001".parse().unwrap();
    vec![
        nas::RegistrationRequest {
            kind: nas::RegistrationKind::Initial,
            follow_on: true,
            key_set: None,
            identity: suci("suci-0-999-70-0-0-0-0000000001"),
            security_capability: Some(capability()),
            requested_slices: Some(slices()),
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
            container: Some(container.clone()),
        }
        .into(),
        nas::RegistrationAccept {
            access: nas::AccessType::ThreeGpp,
            guti: Some(guti),
            tracking_areas: Some(vec![tai("999-70", 1), tai("999-70", 0x01_0203)]),
            allowed_slices: Some(slices()),
            periodic_update_timer: Some(nas::Timer::Seconds(540)),
        }
        .into(),
        nas::RegistrationAccept {
            access: nas::AccessType::Both,
            guti: None,
            tracking_areas: Some(vec![tai("999-70", 1), tai("001-001", 2)]),
            allowed_slices: None,
            periodic_update_timer: Some(nas::Timer::Deactivated),
        }
        .into(),
        nas::RegistrationComplete.into(),
        nas::RegistrationReject {
            cause: nas::GmmCause::PlmnNotAllowed,
        }
        .into(),
        nas::AuthenticationRequest {
            key_set,
            abba: vec![0, 0],
            rand: RAND,
            autn: AUTN,
        }
        .into(),
        nas::AuthenticationResponse { res_star: RAND }.into(),
        nas::AuthenticationReject.into(),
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
        nas::GmmStatus {
            cause: nas::GmmCause::MessageNotCompatible,
        }
        .into(),
    ]
}
