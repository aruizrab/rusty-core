//! Messages between core functions carry keys, which snapshots need and logs must
//! not show.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_codec::{
    eap,
    nas::NasContainer,
    ngap::Transfer,
    sbi::{
        Challenge, RecoveryTime, Request, RequestId, Response, ResponseTo, Resynchronization,
        namf::{self, N1N2MessageTransfer, NotifyTransferFailure, Transferred},
        nausf::{self, Answer, AuthCtxId, Authentication, Confirm, Confirmation, EapStep, Method},
        nsmf::{
            self, CreateError, CreateSmContext, Error, FromGnb, NotifySmContextStatus,
            ReleaseError, ReleaseSmContext, SmContextCreated, SmContextRef, ToGnb, UpdateError,
            UpdateSmContext, Updated,
        },
        nudm::{
            self, Allowed, AuthData, DefaultQos, DeregisterAmf, DeregisterSmf, EapVector,
            GetSessionData, HomeVector, RegisterSmf, SessionData, Vector,
        },
    },
    session::{Ambr, Arp, ArpPriority, BitRate, FiveQi, SessionType, SscMode},
};
use rusty_core_crypto::key::{CkPrime, HresStar, IkPrime, KAusf, KSeaf, Res, ResStar};
use rusty_core_node::HideKeys;
use serde::{Deserialize, Serialize};

const ID: RequestId = RequestId(1);
const CHALLENGE: Challenge = Challenge {
    rand: [1; 16],
    autn: [2; 16],
};

/// Every key in here consists of the octet 0xAB.
fn messages() -> (Vec<nausf::Message>, Vec<nudm::Message>) {
    let supi = "imsi-999700000000001".parse().unwrap();
    let vector = HomeVector {
        challenge: CHALLENGE,
        xres_star: ResStar::from_bytes([0xab; 16]),
        k_ausf: KAusf::from_bytes([0xab; 32]),
    };
    let eap_vector = EapVector {
        challenge: CHALLENGE,
        xres: Res::from_bytes([0xab; 8]),
        ck_prime: CkPrime::from_bytes([0xab; 16]),
        ik_prime: IkPrime::from_bytes([0xab; 16]),
    };
    let method = Method::FiveGAka {
        challenge: CHALLENGE,
        hxres_star: HresStar::from_bytes([0xab; 16]),
    };
    let authentication = Authentication {
        context: AuthCtxId(5),
        method,
    };
    let confirm = Confirm {
        context: AuthCtxId(5),
        answer: Answer::ResStar(ResStar::from_bytes([0xab; 16])),
    };
    let success = Confirmation::Success {
        k_seaf: KSeaf::from_bytes([0xab; 32]),
        supi: Some(supi),
    };
    let nausf = vec![
        nausf::Message::AuthenticateResponse(Response {
            overload: None,
            id: ID,
            result: Ok(authentication),
        }),
        nausf::Message::Confirm(Request {
            id: ID,
            operation: confirm,
        }),
        nausf::Message::ConfirmResponse(Response {
            overload: None,
            id: ID,
            result: Ok(success),
        }),
        nausf::Message::ContinueEapResponse(Response {
            overload: None,
            id: ID,
            result: Ok(EapStep::Success {
                packet: eap::success(1),
                k_seaf: KSeaf::from_bytes([0xab; 32]),
                supi: Some(supi),
            }),
        }),
    ];
    let nudm = [Vector::FiveGAka(vector), Vector::EapAkaPrime(eap_vector)];
    let nudm = nudm.into_iter().map(|vector| {
        nudm::Message::GenerateAuthDataResponse(Response {
            overload: None,
            id: ID,
            result: Ok(AuthData {
                vector,
                supi: Some(supi),
            }),
        })
    });
    let nudm = nudm.collect();
    (nausf, nudm)
}

fn check<M>(messages: Vec<M>)
where
    M: std::fmt::Debug + PartialEq + HideKeys + Serialize + for<'de> Deserialize<'de>,
{
    for message in messages {
        let shown = format!("{message:?}").to_lowercase();
        // In hexadecimal and decimal, and the subscriber.
        for secret in ["abab", "171", "0000000001"] {
            assert!(!shown.contains(secret), "{shown}");
        }
        let saved = serde_json::to_string(&message).unwrap();
        assert!(saved.contains("abab"), "{saved}");
        assert_eq!(serde_json::from_str::<M>(&saved).unwrap(), message);
        // Only the keys, which are all that is made of this octet, become zeros.
        let without_keys = serde_json::to_string(&message.without_keys()).unwrap();
        assert_eq!(without_keys, saved.replace("ab", "00"));
    }
}

#[test]
fn keys_are_saved_and_can_be_left_out() {
    let (nausf, nudm) = messages();
    check(nausf);
    check(nudm);
}

/// EAP packets cross the radio in the clear, so nothing is left out of them.
#[test]
fn eap_packets_are_saved_and_stay() {
    let context = AuthCtxId(5);
    let packet = eap::failure_notification(1);
    let go_on = |packet| Request {
        id: ID,
        operation: nausf::ContinueEap { context, packet },
    };
    let method = Method::Eap(packet.clone());
    let start = Authentication { context, method };
    let result = Ok(start);
    for message in [
        nausf::Message::AuthenticateResponse(Response {
            overload: None,
            id: ID,
            result,
        }),
        nausf::Message::ContinueEap(go_on(None)),
        nausf::Message::ContinueEap(go_on(Some(packet.clone()))),
        nausf::Message::ContinueEapResponse(go_on(None).respond(Ok(EapStep::Request(packet)))),
        nausf::Message::ContinueEapResponse(go_on(None).respond(Ok(EapStep::Failure(None)))),
    ] {
        let saved = serde_json::to_string(&message).unwrap();
        let read: nausf::Message = serde_json::from_str(&saved).unwrap();
        assert_eq!(read, message);
        assert_eq!(message.without_keys(), message);
    }
}

/// The answer to an update that failed.
fn failed(error: Error, gnb: ToGnb) -> ResponseTo<UpdateSmContext> {
    Response {
        overload: None,
        id: ID,
        result: Err(UpdateError {
            error,
            nas: None,
            gnb: Some(gnb),
            recovery_time: RecoveryTime::ZERO,
        }),
    }
}

/// Everything that an AMF and an SMF ask for a data session.
#[test]
fn session_operations_are_saved_and_have_no_keys() {
    let request = || NasContainer(vec![0x2E, 5, 1, 0xC1, 0xFF, 0xFF]);
    let transfer = || Transfer(vec![0]);
    let context = SmContextRef(7);
    let create = Request {
        id: ID,
        operation: CreateSmContext {
            supi: "imsi-999700000000001".parse().unwrap(),
            guami: "999-70-010041".parse().unwrap(),
            session: "5".parse().unwrap(),
            slice: "1".parse().unwrap(),
            dnn: "internet".parse().unwrap(),
            nas: request(),
            gnb: Some("000001/24".parse().unwrap()),
            has_priority: false,
            recovery_time: RecoveryTime::ZERO,
        },
    };
    let update = |gnb| Request {
        id: ID,
        operation: UpdateSmContext {
            context,
            nas: Some(request()),
            gnb,
            user_plane: Some(nsmf::UserPlaneState::Deactivated),
            handover: Some(nsmf::HandoverState::Preparing),
            location: None,
            release: None,
            after: Some(ID),
        },
    };
    let release = Request {
        id: ID,
        operation: ReleaseSmContext { context },
    };
    let recovery_time = RecoveryTime::ZERO;
    let refusal = CreateError {
        error: Error::DnnNotSupported,
        nas: Some(request()),
        recovery_time,
    };
    let created = SmContextCreated {
        context,
        recovery_time,
    };
    let updated = |gnb| update(None).respond(Ok(Updated { nas: None, gnb }));
    check_without_keys(vec![
        nsmf::Message::CreateSmContextResponse(create.respond(Ok(created))),
        nsmf::Message::CreateSmContextResponse(create.respond(Err(refusal))),
        nsmf::Message::CreateSmContext(create),
        nsmf::Message::UpdateSmContext(update(Some(FromGnb::SetUp(transfer())))),
        nsmf::Message::UpdateSmContext(update(Some(FromGnb::NotSetUp(transfer())))),
        nsmf::Message::UpdateSmContext(update(Some(FromGnb::Released(transfer())))),
        nsmf::Message::UpdateSmContext(update(Some(FromGnb::HandoverRequired(transfer())))),
        nsmf::Message::UpdateSmContext(update(Some(FromGnb::HandoverAccepted(transfer())))),
        nsmf::Message::UpdateSmContext(update(Some(FromGnb::HandoverRefused(transfer())))),
        nsmf::Message::UpdateSmContext(update(Some(FromGnb::PathSwitch(transfer())))),
        nsmf::Message::UpdateSmContext(update(Some(FromGnb::NoPathSwitch(transfer())))),
        nsmf::Message::UpdateSmContext(update(Some(FromGnb::LetGo(transfer())))),
        nsmf::Message::UpdateSmContext(update(Some(FromGnb::MoveTunnel(transfer())))),
        nsmf::Message::UpdateSmContextResponse(updated(None)),
        nsmf::Message::UpdateSmContextResponse(updated(Some(ToGnb::TunnelMoved(transfer())))),
        nsmf::Message::UpdateSmContextResponse(updated(Some(ToGnb::HandOver(transfer())))),
        nsmf::Message::UpdateSmContextResponse(updated(Some(ToGnb::SetUp(transfer())))),
        nsmf::Message::UpdateSmContextResponse(failed(
            Error::ContextNotFound,
            ToGnb::Release(transfer()),
        )),
        nsmf::Message::UpdateSmContextResponse(failed(
            Error::HandoverRefused,
            ToGnb::DoNotHandOver(transfer()),
        )),
        nsmf::Message::ReleaseSmContextResponse(release.respond(Ok(()))),
        nsmf::Message::ReleaseSmContextResponse(release.respond(Err(ReleaseError {
            error: Error::ContextNotFound,
            recovery_time: RecoveryTime::ZERO,
        }))),
        nsmf::Message::ReleaseSmContext(release),
    ]);
}

/// What an SMF asks a UDM.
#[test]
fn questions_about_a_subscription_are_saved_and_have_no_keys() {
    let get = Request {
        id: ID,
        operation: GetSessionData {
            supi: "imsi-999700000000001".parse().unwrap(),
            slice: "1".parse().unwrap(),
            dnn: "internet".parse().unwrap(),
        },
    };
    let rate = BitRate::new(1_000_000).unwrap();
    let data = SessionData {
        types: Allowed {
            default: SessionType::Ipv4,
            other: vec![SessionType::Ipv6],
        },
        ssc_modes: Allowed {
            default: SscMode::Mode1,
            other: vec![],
        },
        default_qos: Some(DefaultQos {
            priority: None,
            five_qi: FiveQi::new(9).unwrap(),
            arp: Arp {
                priority: ArpPriority::new(8).unwrap(),
                may_preempt: false,
                preemptable: true,
            },
        }),
        ambr: Some(Ambr {
            downlink: rate,
            uplink: rate,
        }),
    };
    assert!(data.types.contains(&SessionType::Ipv4) && data.types.contains(&SessionType::Ipv6));
    assert!(!data.types.contains(&SessionType::Ethernet));
    check_without_keys(vec![
        nudm::Message::GetSessionDataResponse(get.respond(Ok(data))),
        nudm::Message::GetSessionDataResponse(get.respond(Err(nudm::Error::DataNotFound))),
        nudm::Message::GetSessionData(get),
    ]);
}

/// Everything that an SMF says about its sessions without being asked.
#[test]
fn what_an_smf_starts_is_saved_and_has_no_keys() {
    let supi = "imsi-999700000000001".parse().unwrap();
    let session = "5".parse().unwrap();
    let slice = "1".parse().unwrap();
    let transfer = |nas, gnb| Request {
        id: ID,
        operation: N1N2MessageTransfer {
            supi,
            session,
            context: SmContextRef(7),
            slice,
            nas,
            gnb,
            skip_if_idle: true,
            notify: Some(SmContextRef(7)),
            recovery_time: RecoveryTime::ZERO,
        },
    };
    let nas = Some(NasContainer(vec![0x2E, 5, 1, 0xC2]));
    let gnb = Some(ToGnb::SetUp(Transfer(vec![0])));
    let both = transfer(nas, gnb);
    check_without_keys(vec![
        namf::Message::N1N2MessageTransferResponse(both.respond(Ok(Transferred::Initiated))),
        namf::Message::N1N2MessageTransferResponse(both.respond(Err(namf::Error::UeNotReachable))),
        namf::Message::N1N2MessageTransfer(both),
        namf::Message::N1N2MessageTransfer(transfer(None, None)),
    ]);

    let not_reached = Request {
        id: ID,
        operation: NotifyTransferFailure {
            context: SmContextRef(7),
        },
    };
    check_without_keys(vec![
        namf::Message::NotifyTransferFailureResponse(not_reached.respond(Ok(()))),
        namf::Message::NotifyTransferFailureResponse(
            not_reached.respond(Err(namf::Error::ContextNotFound)),
        ),
        namf::Message::NotifyTransferFailure(not_reached),
    ]);

    let gone = Request {
        id: ID,
        operation: NotifySmContextStatus {
            supi,
            session,
            context: SmContextRef(7),
        },
    };
    check_without_keys(vec![
        nsmf::Message::NotifySmContextStatusResponse(gone.respond(Ok(()))),
        nsmf::Message::NotifySmContextStatusResponse(gone.respond(Err(Error::ContextNotFound))),
        nsmf::Message::NotifySmContextStatus(gone),
    ]);

    let register = Request {
        id: ID,
        operation: RegisterSmf {
            supi,
            session,
            slice,
            dnn: "internet".parse().unwrap(),
            plmn: "999-70".parse().unwrap(),
            recovery_time: RecoveryTime::ZERO,
        },
    };
    let deregister = Request {
        id: ID,
        operation: DeregisterSmf {
            supi,
            session,
            recovery_time: RecoveryTime::ZERO,
        },
    };
    let guami = "999-70-010041".parse().unwrap();
    let leave = Request {
        id: ID,
        operation: DeregisterAmf {
            supi,
            guami,
            recovery_time: RecoveryTime::ZERO,
        },
    };
    check_without_keys(vec![
        nudm::Message::DeregisterAmfResponse(leave.respond(Err(nudm::Error::InvalidGuami))),
        nudm::Message::DeregisterAmf(leave),
        nudm::Message::RegisterSmfResponse(register.respond(Ok(()))),
        nudm::Message::RegisterSmf(register),
        nudm::Message::DeregisterSmfResponse(deregister.respond(Err(nudm::Error::ContextNotFound))),
        nudm::Message::DeregisterSmf(deregister),
    ]);
}

fn check_without_keys<M>(messages: Vec<M>)
where
    M: std::fmt::Debug + PartialEq + HideKeys + Serialize + for<'de> Deserialize<'de>,
{
    for message in messages {
        assert!(!format!("{message:?}").contains("0000000001"));
        let saved = serde_json::to_string(&message).unwrap();
        assert_eq!(serde_json::from_str::<M>(&saved).unwrap(), message);
        assert_eq!(message.without_keys(), message);
    }
}

/// A snapshot cannot smuggle in a value that does not exist.
#[test]
fn values_out_of_range_are_refused() {
    assert!(serde_json::from_str::<BitRate>("4000000000001").is_err());
    assert!(serde_json::from_str::<FiveQi>("0").is_err());
    assert!(serde_json::from_str::<FiveQi>("255").is_err());
    assert!(serde_json::from_str::<ArpPriority>("0").is_err());
    assert!(serde_json::from_str::<ArpPriority>("16").is_err());
}

#[test]
fn a_challenge_is_shown_as_it_is_sent() {
    let shown = format!("{CHALLENGE:?}");
    let rand = "01010101010101010101010101010101";
    let autn = "02020202020202020202020202020202";
    assert_eq!(shown, format!("Challenge {{ rand: {rand}, autn: {autn} }}"));
}

#[test]
fn a_resynchronization_is_shown_as_it_is_sent() {
    let request = Resynchronization {
        rand: [1; 16],
        auts: [0x0A; 14],
    };
    let rand = "01010101010101010101010101010101";
    let auts = "0a0a0a0a0a0a0a0a0a0a0a0a0a0a";
    let expected = format!("Resynchronization {{ rand: {rand}, auts: {auts} }}");
    assert_eq!(format!("{request:?}"), expected);
}
