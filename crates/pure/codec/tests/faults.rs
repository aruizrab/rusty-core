//! What a receiver answers to a faulty message (TS 38.413 §10, TS 24.501 §7).

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{octets, samples};
use rusty_core_codec::{
    MAX_MESSAGE_LEN,
    nas::{self, DecodeError, GmmCause, Side, sm},
    ngap::{
        AmfUeNgapId, BearerForwarding, BearerId, Cause, CauseMisc, CauseProtocol, ConnectionIds,
        Criticality, CriticalityDiagnostics, EncodeError, Fault, HandoverCommandTransfer,
        IeDiagnostics, IeError, KGnb, Kind, Message, NasPdu, NgReset, PathNotSwitchedTransfer,
        RanUeNgapId, ResetType, SessionItem, SetupFailureTransfer, SetupRequestTransfer,
        SetupResponseTransfer, Transfer, TransferError, TriggeringMessage, readable_without_keys,
        without_keys,
    },
    session::{BitRate, FiveQi},
};
use rusty_core_types::{PduSessionId, Qfi};

/// An NGAP message out of its elements, each with its number, criticality (0 for
/// reject, 1 for ignore, 2 for notify) and value.
fn ngap(start: [u8; 3], elements: &[(u16, u8, &str)]) -> Vec<u8> {
    let mut body = vec![0];
    body.extend(u16::try_from(elements.len()).unwrap().to_be_bytes());
    for (id, criticality, value) in elements {
        let value = octets(value);
        body.extend(id.to_be_bytes());
        body.extend([criticality << 6, u8::try_from(value.len()).unwrap()]);
        body.extend(value);
    }
    let mut message = start.to_vec();
    assert!(body.len() < 128);
    message.push(u8::try_from(body.len()).unwrap());
    message.extend(body);
    message
}

/// First octets of an initiating message with the criticality of its procedure.
const DOWNLINK: [u8; 3] = [0, 4, 0x40];
const SETUP: [u8; 3] = [0, 21, 0];
const CONTEXT: [u8; 3] = [0, 14, 0];
const CHANGE: [u8; 3] = [0, 40, 0];
const REQUIRED: [u8; 3] = [0, 12, 0];
const REQUEST: [u8; 3] = [0, 13, 0];

const AMF_ID: (u16, u8, &str) = (10, 0, "0002");
const RAN_ID: (u16, u8, &str) = (85, 0, "0001");
const NAS: (u16, u8, &str) = (38, 0, "03 7E0043");

const REJECT: Cause = Cause::Protocol(CauseProtocol::AbstractSyntaxErrorReject);

fn element(id: u16, criticality: Criticality, error: IeError) -> IeDiagnostics {
    IeDiagnostics {
        criticality,
        id,
        error,
    }
}

#[test]
fn valid_message() {
    let received = Message::decode(&ngap(DOWNLINK, &[AMF_ID, RAN_ID, NAS])).unwrap();
    assert!(matches!(received.message, Message::DownlinkNasTransport(_)));
    assert_eq!(received.ignored, None);
}

#[test]
fn unknown_element() {
    let unknown = |criticality| ngap(DOWNLINK, &[AMF_ID, RAN_ID, NAS, (999, criticality, "00")]);

    let error = Message::decode(&unknown(0)).unwrap_err();
    let expected = element(999, Criticality::Reject, IeError::NotUnderstood);
    assert_eq!(error.elements(), [expected]);
    assert_eq!(error.cause(), Some(REJECT));
    // The answer names the phone, so that the sender can tell what failed.
    let Some(Message::ErrorIndication(answer)) = error.answer() else {
        panic!("{error:?}");
    };
    assert_eq!(answer.amf_ue_id.unwrap().get(), 2);
    assert_eq!(answer.ran_ue_id.unwrap().0, 1);
    let diagnostics = CriticalityDiagnostics {
        procedure_code: Some(4),
        triggering_message: Some(TriggeringMessage::Initiating),
        procedure_criticality: Some(Criticality::Ignore),
        elements: vec![expected],
    };
    assert_eq!(answer.diagnostics, Some(diagnostics.clone()));

    assert_eq!(Message::decode(&unknown(1)).unwrap().ignored, None);

    let notified = Message::decode(&unknown(2)).unwrap().ignored;
    let expected = element(999, Criticality::Notify, IeError::NotUnderstood);
    assert_eq!(
        notified,
        Some(CriticalityDiagnostics {
            elements: vec![expected],
            ..diagnostics
        })
    );
}

#[test]
fn missing_element() {
    let error = Message::decode(&ngap(DOWNLINK, &[AMF_ID, RAN_ID])).unwrap_err();
    assert_eq!(error.fault(), Fault::Elements);
    assert_eq!(error.cause(), Some(REJECT));
    let missing = element(38, Criticality::Reject, IeError::Missing);
    assert_eq!(error.elements(), [missing]);

    // The answer of a procedure that has a failure message is that message.
    let error = Message::decode(&ngap(SETUP, &[])).unwrap_err();
    let Some(Message::NgSetupFailure(answer)) = error.answer() else {
        panic!("{error:?}");
    };
    assert_eq!(answer.cause, Some(REJECT));
    assert_eq!(answer.diagnostics.unwrap().elements, error.elements());

    let error = Message::decode(&ngap(CONTEXT, &[AMF_ID, RAN_ID])).unwrap_err();
    assert!(matches!(
        error.answer(),
        Some(Message::InitialContextSetupFailure(_))
    ));
    let error = Message::decode(&ngap(CHANGE, &[AMF_ID, RAN_ID, (999, 0, "00")])).unwrap_err();
    let Some(Message::UeContextModificationFailure(answer)) = error.answer() else {
        panic!("{error:?}");
    };
    assert_eq!(answer.cause, Some(REJECT));
    assert_eq!(answer.diagnostics.unwrap().elements, error.elements());
    let error = Message::decode(&ngap(REQUIRED, &[AMF_ID, RAN_ID])).unwrap_err();
    let Some(Message::HandoverPreparationFailure(answer)) = error.answer() else {
        panic!("{error:?}");
    };
    assert_eq!(answer.cause, Some(REJECT));
    assert_eq!(answer.diagnostics.unwrap().elements, error.elements());
    let error = Message::decode(&ngap(REQUEST, &[AMF_ID])).unwrap_err();
    let Some(Message::HandoverFailure(answer)) = error.answer() else {
        panic!("{error:?}");
    };
    assert_eq!(answer.cause, Some(REJECT));
    assert_eq!(answer.diagnostics.unwrap().elements, error.elements());

    // These messages need the numbers of the phone.
    for (procedure, ids) in [
        (CONTEXT, &[AMF_ID][..]),
        (REQUIRED, &[AMF_ID]),
        (REQUIRED, &[RAN_ID]),
        (REQUEST, &[]),
    ] {
        let error = Message::decode(&ngap(procedure, ids)).unwrap_err();
        assert!(matches!(error.answer(), Some(Message::ErrorIndication(_))));
    }
}

/// The failure lists the sessions (TS 38.413 §9.2.3.10), and the number of the AMF has another
/// identifier in the request (§9.2.3.8).
#[test]
fn a_path_switch_request_that_is_not_understood() {
    const SWITCH: [u8; 3] = [0, 25, 0];
    const SOURCE_AMF_ID: (u16, u8, &str) = (100, 0, "0002");
    // The sessions 5 and 6, each with one octet for the SMF.
    const SESSIONS: (u16, u8, &str) = (76, 0, "01 0005 01AA 0006 01BB");
    const UNKNOWN: (u16, u8, &str) = (999, 0, "00");

    let whole = [RAN_ID, SOURCE_AMF_ID, SESSIONS, UNKNOWN];
    let error = Message::decode(&ngap(SWITCH, &whole)).unwrap_err();
    let unknown = element(999, Criticality::Reject, IeError::NotUnderstood);
    assert_eq!(error.elements(), [unknown]);
    let Some(Message::PathSwitchRequestFailure(answer)) = error.answer() else {
        panic!("{error:?}");
    };
    assert_eq!((answer.amf_ue_id.get(), answer.ran_ue_id.0), (2, 1));
    let transfer = PathNotSwitchedTransfer { cause: REJECT }.encode().unwrap();
    let released = [5, 6].map(|number| SessionItem {
        session: PduSessionId::new(number).unwrap(),
        transfer: transfer.clone(),
    });
    assert_eq!(answer.released.as_deref(), Some(&released[..]));
    assert_eq!(answer.diagnostics.as_ref().unwrap().elements, [unknown]);
    Message::from(answer).encode().unwrap();

    // Without what the failure needs, an Error Indication names the phone as far as possible.
    for (elements, amf, ran) in [
        (&[RAN_ID, SOURCE_AMF_ID, UNKNOWN][..], Some(2), Some(1)),
        (&[RAN_ID, SESSIONS, UNKNOWN], None, Some(1)),
        (&[SOURCE_AMF_ID, SESSIONS, UNKNOWN], Some(2), None),
        // Another message calls the number of the AMF so.
        (&[RAN_ID, AMF_ID, SESSIONS], None, Some(1)),
    ] {
        let error = Message::decode(&ngap(SWITCH, elements)).unwrap_err();
        let Some(Message::ErrorIndication(answer)) = error.answer() else {
            panic!("{error:?}");
        };
        let ids = (answer.amf_ue_id.map(AmfUeNgapId::get), answer.ran_ue_id);
        assert_eq!(ids, (amf, ran.map(RanUeNgapId)), "{elements:?}");
        assert_eq!(answer.cause, Some(REJECT));
    }

    // The answers to a Path Switch Request have the usual identifier. A list of security
    // capabilities (119) without octets is no encoding.
    let answer = [AMF_ID, RAN_ID, (119, 0, "")];
    let error = Message::decode(&ngap([0x20, 25, 0], &answer)).unwrap_err();
    let Some(Message::ErrorIndication(answer)) = error.answer() else {
        panic!("{error:?}");
    };
    let ids = (answer.amf_ue_id.map(AmfUeNgapId::get), answer.ran_ue_id);
    assert_eq!(ids, (Some(2), Some(RanUeNgapId(1))));

    // In another message, the numbers of these elements mean nothing.
    let error = Message::decode(&ngap(DOWNLINK, &[RAN_ID, SOURCE_AMF_ID])).unwrap_err();
    let Some(Message::ErrorIndication(answer)) = error.answer() else {
        panic!("{error:?}");
    };
    assert_eq!(answer.amf_ue_id, None);
}

/// The receiver carries on without a mandatory element whose criticality is
/// "ignore".
#[test]
fn missing_element_to_ignore() {
    let failure = Message::decode(&ngap([0x40, 21, 0], &[])).unwrap();
    let Message::NgSetupFailure(failure) = failure.message else {
        panic!("{failure:?}");
    };
    assert_eq!(failure.cause, None);
    assert!(Message::from(failure).encode().is_err());
}

/// An NG Reset has no message that refuses it, and names no phone outside its list.
#[test]
fn a_reset_that_is_not_understood() {
    let cause = (15, 1, "0000");
    for (reset, error) in [
        ("80 0000 00 01 00", IeError::NotUnderstood), // Neither everything nor a list.
        ("2000", IeError::NotUnderstood),             // More than everything.
    ] {
        let message = ngap([0, 20, 0], &[cause, (88, 0, reset)]);
        let failure = Message::decode(&message).unwrap_err();
        let expected = element(88, Criticality::Reject, error);
        assert_eq!(failure.elements(), [expected], "{reset}");
        let Some(Message::ErrorIndication(answer)) = failure.answer() else {
            panic!("{failure:?}");
        };
        assert_eq!((answer.amf_ue_id, answer.ran_ue_id), (None, None));
        assert_eq!(answer.cause, Some(REJECT));
    }
    // A list needs at least one item, and at most 65,536.
    for reset in ["40 00", "40 C5"] {
        let message = ngap([0, 20, 0], &[cause, (88, 0, reset)]);
        let failure = Message::decode(&message).unwrap_err();
        assert_eq!(failure.fault(), Fault::Malformed, "{reset}");
    }
}

#[test]
fn elements_out_of_order_or_repeated() {
    for elements in [[RAN_ID, AMF_ID, NAS, NAS], [AMF_ID, RAN_ID, NAS, NAS]] {
        let error = Message::decode(&ngap(DOWNLINK, &elements)).unwrap_err();
        assert_eq!(error.fault(), Fault::FalselyConstructed);
        assert_eq!(
            error.cause(),
            Some(Cause::Protocol(
                CauseProtocol::AbstractSyntaxErrorFalselyConstructedMessage
            ))
        );
        assert!(matches!(error.answer(), Some(Message::ErrorIndication(_))));
    }
}

#[test]
fn unknown_procedure() {
    let cause = |criticality: u8| {
        let error = Message::decode(&ngap([0, 200, criticality << 6], &[])).unwrap_err();
        assert_eq!(error.fault(), Fault::UnknownProcedure);
        assert_eq!(error.answer().is_some(), error.cause().is_some());
        error.cause()
    };
    let notify = CauseProtocol::AbstractSyntaxErrorIgnoreAndNotify;
    assert_eq!(cause(0), Some(REJECT));
    assert_eq!(cause(1), None);
    assert_eq!(cause(2), Some(Cause::Protocol(notify)));

    // The answer names the phone if the message does (§8.7.5.2).
    let message = ngap([0, 200, 0], &[AMF_ID, RAN_ID]);
    let error = Message::decode(&message).unwrap_err();
    let Some(Message::ErrorIndication(answer)) = error.answer() else {
        panic!("{error:?}");
    };
    assert_eq!(answer.amf_ue_id.unwrap().get(), 2);
    assert_eq!(answer.ran_ue_id.unwrap().0, 1);
}

#[test]
fn malformed_ngap() {
    let syntax = Some(Cause::Protocol(CauseProtocol::TransferSyntaxError));
    // The NAS message claims to be longer than its element.
    let element = ngap(DOWNLINK, &[AMF_ID, RAN_ID, (38, 0, "05 7E0043")]);
    let mut trailing = ngap(DOWNLINK, &[AMF_ID, RAN_ID, NAS]);
    trailing.push(0);
    for message in [vec![], vec![0], element, trailing] {
        let error = Message::decode(&message).unwrap_err();
        assert_eq!(error.fault(), Fault::Malformed, "{message:02x?}");
        assert_eq!(error.cause(), syntax);
        assert!(matches!(error.answer(), Some(Message::ErrorIndication(_))));
    }

    let error = Message::decode(&vec![0; MAX_MESSAGE_LEN + 1]).unwrap_err();
    assert_eq!(error.fault(), Fault::TooLong);
}

/// Otherwise two nodes could answer each other forever (TS 38.413 §10.5).
#[test]
fn no_answer_to_an_answer() {
    let indication = [0, 9, 0x40];
    for elements in [
        &[(10, 1, "05")][..],                // Malformed.
        &[(999, 0, "00")],                   // Not understood.
        &[(85, 1, "0001"), (10, 1, "0002")], // Out of order.
    ] {
        let error = Message::decode(&ngap(indication, elements)).unwrap_err();
        assert_eq!(error.answer(), None, "{error:?}");
    }
    // Cut off after the procedure.
    assert_eq!(Message::decode(&indication).unwrap_err().answer(), None);
    // An NG Setup Response without its elements.
    let response = ngap([0x20, 21, 0], &[]);
    let error = Message::decode(&response).unwrap_err();
    assert_eq!(error.answer(), None);
    // The same, cut off. That is a transfer syntax error, which §10.2 answers
    // whatever the message was.
    let error = Message::decode(&response[..4]).unwrap_err();
    assert!(matches!(error.answer(), Some(Message::ErrorIndication(_))));
}

/// Every answer can be sent, whatever was wrong.
#[test]
fn answers_can_be_encoded() {
    for message in samples::ngap() {
        let sample = message.encode().unwrap();
        for place in 0..sample.len() {
            let mut damaged = sample.clone();
            damaged[place] ^= 0x55;
            for damaged in [&damaged[..], &sample[..place]] {
                if let Some(answer) = Message::decode(damaged).err().and_then(|e| e.answer()) {
                    let octets = answer.encode().unwrap();
                    assert_eq!(Message::decode(&octets).unwrap().message, answer);
                }
            }
        }
    }
}

#[test]
fn nas_faults() {
    use DecodeError as E;
    for (message, error, cause) in [
        ("", E::TooShort, None),
        ("7E00", E::TooShort, None),
        ("2E0101C1", E::WrongEnvelope, None), // Session management.
        ("7E01 01020304 05 7E0043", E::WrongEnvelope, None), // Still protected.
        ("7E0F43", E::WrongEnvelope, None),   // Reserved security header type.
        (
            "7E00FF",
            E::UnknownType(0xFF),
            Some(GmmCause::MessageTypeNotImplemented),
        ),
        // Known, but not implemented: a Service Reject.
        (
            "7E006509",
            E::UnknownType(0x65),
            Some(GmmCause::MessageTypeNotImplemented),
        ),
        // A Registration Reject without its cause.
        (
            "7E0044",
            E::InvalidMandatory,
            Some(GmmCause::InvalidMandatoryInformation),
        ),
        // A 5GMM Status without its cause. The specification makes no exception for
        // it, and the answer has no fault, so nobody answers that.
        (
            "7E0064",
            E::InvalidMandatory,
            Some(GmmCause::InvalidMandatoryInformation),
        ),
        // A Registration Complete with an unknown element 0E, which has to be
        // understood because its first four bits are 0.
        (
            "7E0043 0E0100",
            E::InvalidMandatory,
            Some(GmmCause::InvalidMandatoryInformation),
        ),
        // A Registration Request whose SUCI is too short for Profile A. Found by
        // fuzzing.
        (
            "7E004179 000B 01 99F907 F0FF 01 01 5A5A5A",
            E::InvalidMandatory,
            Some(GmmCause::InvalidMandatoryInformation),
        ),
        // An Authentication Request without RAND and AUTN.
        (
            "7E005600020000",
            E::Conditional,
            Some(GmmCause::ConditionalIeError),
        ),
        // A failure to synchronize without AUTS.
        (
            "7E005915",
            E::Conditional,
            Some(GmmCause::ConditionalIeError),
        ),
        // A phone that leaves access 0, which is reserved, and one that is told to.
        (
            "7E004508 000BF299F907010040FC982B93",
            E::InvalidMandatory,
            Some(GmmCause::InvalidMandatoryInformation),
        ),
        (
            "7E004704",
            E::InvalidMandatory,
            Some(GmmCause::InvalidMandatoryInformation),
        ),
        // A Security Mode Command with the reserved algorithm 8.
        (
            "7E005D820002F070",
            E::InvalidMandatory,
            Some(GmmCause::InvalidMandatoryInformation),
        ),
        // A Registration Request with an IMEI, which only an Identity Response may carry here.
        (
            "7E004179 0008 4B09515042000032",
            E::UnsupportedIdentity,
            Some(GmmCause::ProtocolErrorUnspecified),
        ),
        // An Identity Response with a MAC address.
        (
            "7E005C 0007 06010203040506",
            E::UnsupportedIdentity,
            Some(GmmCause::ProtocolErrorUnspecified),
        ),
        // A session message that does not name the session, and one for session 0.
        (
            "7E006701 0004 2E0101D1",
            E::Conditional,
            Some(GmmCause::ConditionalIeError),
        ),
        (
            "7E006701 0004 2E0101D1 1200",
            E::Conditional,
            Some(GmmCause::ConditionalIeError),
        ),
        // A policy for the phone.
        (
            "7E006805 0001 00",
            E::UnsupportedPayload,
            Some(GmmCause::ProtocolErrorUnspecified),
        ),
    ] {
        assert_eq!(
            nas::Message::decode(&octets(message)),
            Err(error),
            "{message}"
        );
        assert_eq!(error.cause(), cause, "{message}");
        let answer = cause.map(|cause| nas::GmmStatus { cause }.into());
        assert_eq!(error.answer(), answer, "{message}");
    }
    let long = vec![0x7E; MAX_MESSAGE_LEN + 1];
    assert_eq!(nas::Message::decode(&long), Err(E::TooLong));
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table with one entry per fault")]
fn session_message_faults() {
    use sm::{Fault as F, SmCause};
    let invalid = SmCause::InvalidMandatoryInformation;
    let (qos, filter) = (
        SmCause::SyntacticalQosError,
        SmCause::SyntacticalPacketFilterError,
    );
    let semantics = SmCause::SemanticQosError;
    // Too much is wrong to tell anybody.
    for (message, fault) in [
        ("", F::TooShort),
        ("2E0501", F::TooShort),
        ("7E0043", F::WrongProtocol),
        ("2E05FFC1FFFF", F::ReservedTransaction),
        ("2E1001C1FFFF", F::ReservedSession),
    ] {
        let error = sm::Message::decode(&octets(message)).unwrap_err();
        assert_eq!(error.fault(), fault, "{message}");
        for side in [Side::Phone, Side::Network] {
            assert_eq!(error.cause(side), None, "{message}");
            assert_eq!(error.answer(side), None, "{message}");
        }
    }
    for (message, fault, body) in [
        // The type with which the network refuses a change that a phone asked for.
        (
            "2E0501CA",
            F::UnknownType(0xCA),
            sm::Status {
                cause: SmCause::MessageTypeNotImplemented,
            }
            .into(),
        ),
        // The same, with an unknown element that must be understood.
        (
            "2E0501CA 00",
            F::UnknownType(0xCA),
            sm::Status {
                cause: SmCause::MessageTypeNotImplemented,
            }
            .into(),
        ),
        // Without a mandatory element. Each kind has its own answer.
        (
            "2E0501C1",
            F::InvalidMandatory,
            sm::EstablishmentReject::new(invalid).into(),
        ),
        (
            "2E0501C2",
            F::InvalidMandatory,
            sm::ReleaseRequest {
                cause: Some(invalid),
            }
            .into(),
        ),
        (
            "2E0501C3",
            F::InvalidMandatory,
            sm::Status { cause: invalid }.into(),
        ),
        (
            "2E0501D3",
            F::InvalidMandatory,
            sm::ReleaseComplete {
                cause: Some(invalid),
            }
            .into(),
        ),
        // An element 0E that must be understood, because its first four bits are 0.
        (
            "2E0501D1 0E0100",
            F::InvalidMandatory,
            sm::ReleaseReject { cause: invalid }.into(),
        ),
        // Rules: for flow 0, one that changes another rule, and one that is cut off.
        (
            "2E0501C2 11 0009 01 0006 31 31 01 01 FF 00 06 060001 060001",
            F::Qos,
            sm::ReleaseRequest { cause: Some(qos) }.into(),
        ),
        (
            "2E0501C2 11 0009 01 0006 71 31 01 01 FF 01 06 060001 060001",
            F::QosSemantics,
            sm::ReleaseRequest {
                cause: Some(semantics),
            }
            .into(),
        ),
        (
            "2E0501C2 11 0009 01 0007 31 31 01 01 FF 01 06 060001 060001",
            F::Qos,
            sm::ReleaseRequest { cause: Some(qos) }.into(),
        ),
        // One without a filter in a session of IPv4 packets, and one with a filter in a
        // session of unstructured data.
        (
            "2E0501C2 11 0006 01 0003 30 FF 01 06 060001 060001",
            F::Qos,
            sm::ReleaseRequest { cause: Some(qos) }.into(),
        ),
        (
            "2E0501C2 14 0009 01 0006 31 31 01 01 FF 01 06 060001 060001",
            F::Qos,
            sm::ReleaseRequest { cause: Some(qos) }.into(),
        ),
        // None that is the default one.
        (
            "2E0501C2 11 0009 01 0006 21 31 01 01 FF 01 06 060001 060001",
            F::QosSemantics,
            sm::ReleaseRequest {
                cause: Some(semantics),
            }
            .into(),
        ),
        // Two default rules, two with one precedence, and two with one number.
        (
            "2E0501C2 11 0012 010006313101010101 020006313101010201 06 060001 060001",
            F::QosSemantics,
            sm::ReleaseRequest {
                cause: Some(semantics),
            }
            .into(),
        ),
        (
            "2E0501C2 11 0012 010006313101010101 020006213101010101 06 060001 060001",
            F::QosSemantics,
            sm::ReleaseRequest {
                cause: Some(semantics),
            }
            .into(),
        ),
        (
            "2E0501C2 11 0012 010006313101010101 010006213101010201 06 060001 060001",
            F::QosSemantics,
            sm::ReleaseRequest {
                cause: Some(semantics),
            }
            .into(),
        ),
        // Two in a session of unstructured data, also if the second has a filter.
        (
            "2E0501C2 14 000F 010003300101 0200062131010102 01 06 060001 060001",
            F::QosSemantics,
            sm::ReleaseRequest {
                cause: Some(semantics),
            }
            .into(),
        ),
        (
            "2E0501C2 14 000C 010003300101 020003200201 06 060001 060001",
            F::QosSemantics,
            sm::ReleaseRequest {
                cause: Some(semantics),
            }
            .into(),
        ),
        // A filter with the unknown component FF.
        (
            "2E0501C2 11 0009 01 0006 31 31 01 FF FF 01 06 060001 060001",
            F::PacketFilter,
            sm::ReleaseRequest {
                cause: Some(filter),
            }
            .into(),
        ),
        // One that deletes a rule, and a description of a flow without the default rule in a
        // session of unstructured data.
        (
            "2E0501C2 11 0004 01 0001 40 06 060001 060001",
            F::QosSemantics,
            sm::ReleaseRequest {
                cause: Some(semantics),
            }
            .into(),
        ),
        (
            "2E0501C2 14 0006 01 0003 30 FF 09 06 060001 060001 79 0006 05 20 41 01 01 09",
            F::QosSemantics,
            sm::ReleaseRequest {
                cause: Some(semantics),
            }
            .into(),
        ),
        // A flow description that deletes the flow.
        (
            "2E0501C2 11 0009 01 0006 31 31 01 01 FF 01 06 060001 060001 79 0003 014000",
            F::QosSemantics,
            sm::ReleaseRequest {
                cause: Some(semantics),
            }
            .into(),
        ),
        // Flows that lack a guaranteed rate: 5QI 1 without any, 5QI 1 with those that are
        // guaranteed but not the maximum, 5QI 128 with one of four, and flow 1 without a
        // description or with one that has no 5QI.
        (
            "2E0501C2 11 0009 01 0006 31 31 01 01 FF 05 06 060001 060001 79 0006 05 20 41 01 01 01",
            F::Qos,
            sm::ReleaseRequest { cause: Some(qos) }.into(),
        ),
        (
            "2E0501C2 11 0009 01 0006 31 31 01 01 FF 05 06 060001 060001 79 0010 05 20 43 01 01 01 02 03 01 0001 03 03 01 0001",
            F::Qos,
            sm::ReleaseRequest { cause: Some(qos) }.into(),
        ),
        (
            "2E0501C2 11 0009 01 0006 31 31 01 01 FF 05 06 060001 060001 79 000B 05 20 42 01 01 80 05 03 01 0001",
            F::Qos,
            sm::ReleaseRequest { cause: Some(qos) }.into(),
        ),
        (
            "2E0501C2 11 0009 01 0006 31 31 01 01 FF 01 06 060001 060001",
            F::Qos,
            sm::ReleaseRequest { cause: Some(qos) }.into(),
        ),
        (
            "2E0501C2 11 0009 01 0006 31 31 01 01 FF 01 06 060001 060001 79 0007 01 20 41 06 02 07D0",
            F::Qos,
            sm::ReleaseRequest { cause: Some(qos) }.into(),
        ),
    ] {
        let error = sm::Message::decode(&octets(message)).unwrap_err();
        assert_eq!(error.fault(), fault, "{message}");
        let answer = sm::Message {
            session: Some("5".parse().unwrap()),
            transaction: sm::Transaction::new(1),
            body,
        };
        // For whoever gets a message that only it can send, the type does not exist
        // (TS 24.501 §7.4).
        let (receiver, sender) = match octets(message)[3] {
            0xC1 | 0xD1 => (Side::Network, Side::Phone),
            _ => (Side::Phone, Side::Network),
        };
        assert_eq!(error.answer(receiver), Some(answer.clone()), "{message}");
        let cause = SmCause::MessageTypeNotImplemented;
        assert_eq!(error.cause(sender), Some(cause), "{message}");
        let status = sm::Message {
            body: sm::Status { cause }.into(),
            ..answer.clone()
        };
        assert_eq!(error.answer(sender), Some(status), "{message}");
        answer.encode().unwrap();
    }
    let mut long = octets("2E0501C1FFFF");
    long.resize(65_536, 0x2F);
    let error = sm::Message::decode(&long).unwrap_err();
    assert_eq!(error.fault(), F::TooLong);
}

/// The transaction, the session and the type come before the content, in this order
/// (TS 24.501 §7.1). The content of each message is faulty.
#[test]
fn the_header_of_a_session_message_comes_first() {
    use sm::SmCause as Cause;
    let status = |cause| Some(sm::Body::from(sm::Status { cause }));
    let (transaction, unknown) = (Cause::InvalidPtiValue, Cause::MessageTypeNotImplemented);
    let content = Cause::InvalidMandatoryInformation;
    let reject = |cause| Some(sm::Body::from(sm::ReleaseReject { cause }));
    // What the phone answers, and what the network does.
    for (message, phone, network) in [
        // Requests of the phone. Without a transaction (TS 24.501 §7.3.1, network, c).
        ("2E0500C1", status(unknown), status(transaction)),
        ("2E0500C9", status(unknown), status(transaction)),
        ("2E0500D1 0E0100", status(unknown), status(transaction)),
        // Without a session. Only some have a rule for it (TS 24.501 §7.3.2, network).
        (
            "2E0001C1",
            None,
            Some(sm::EstablishmentReject::new(content).into()),
        ),
        ("2E0001C9", None, status(unknown)),
        (
            "2E0001D1 0E0100",
            None,
            reject(Cause::InvalidSessionIdentity),
        ),
        // Without both.
        ("2E0000D1 0E0100", None, status(transaction)),
        // Answers of the network. Without a transaction (TS 24.501 §7.3.1, phone, e).
        ("2E0500C2", None, status(unknown)),
        ("2E0500C3", None, status(unknown)),
        ("2E0500CA", None, status(unknown)),
        ("2E0500D2", None, status(unknown)),
        // Without a session (TS 24.501 §7.3.2, phone, a).
        ("2E0001C2", None, status(unknown)),
        ("2E0001D3", None, status(unknown)),
        ("2E0001CB 0E0100", None, status(unknown)),
        ("2E0001D6", None, status(content)),
        // The network starts these, so they can come without a transaction.
        (
            "2E0500D3",
            Some(
                sm::ReleaseComplete {
                    cause: Some(content),
                }
                .into(),
            ),
            status(unknown),
        ),
        ("2E0500CB 0E0100", status(content), status(unknown)),
        // The answers to that.
        ("2E0500CC 0E0100", status(unknown), status(content)),
        ("2E0500CD", status(unknown), status(content)),
        ("2E0500D6", status(content), status(content)),
        // An authentication has none (TS 24.501 §7.3.1, phone, d, and network, b).
        ("2E0501C5", status(transaction), status(unknown)),
        ("2E0501C6", status(unknown), status(transaction)),
        ("2E0501C7", status(transaction), status(unknown)),
        ("2E0500C5", status(unknown), status(unknown)),
        ("2E0500C6", status(unknown), status(unknown)),
        // A type for the other side (TS 24.501 §7.4).
        (
            "2E0501C1",
            status(unknown),
            Some(sm::EstablishmentReject::new(content).into()),
        ),
        ("2E0501C3", status(content), status(unknown)),
    ] {
        let octets = octets(message);
        let error = sm::Message::decode(&octets).unwrap_err();
        for (side, body) in [(Side::Phone, phone), (Side::Network, network)] {
            assert_eq!(
                error.cause(side).is_some(),
                body.is_some(),
                "{message}, {side:?}"
            );
            let answer = body.map(|body| sm::Message {
                session: rusty_core_types::PduSessionId::new(octets[1]).ok(),
                transaction: sm::Transaction::new(octets[2]),
                body,
            });
            assert_eq!(error.answer(side), answer, "{message}, {side:?}");
        }
    }
}

/// What a phone and an SMF have to forgive.
#[test]
fn flows_of_a_session() {
    let decode = |message: &str| match sm::Message::decode(&octets(message)).unwrap().body {
        sm::Body::EstablishmentAccept(accept) => accept,
        body => panic!("{body:?}"),
    };
    // Two descriptions of flow 5. The later one counts.
    let accept = decode(
        "2E0501C2 11 0009 01 0006 31 31 01 01 FF 05 06 060001 060001
         79 000C 05 20 41 01 01 09 05 20 41 01 01 08",
    );
    let description = |flow, five_qi| sm::FlowDescription {
        flow: Qfi::new(flow).unwrap(),
        five_qi: FiveQi::new(five_qi).unwrap(),
        rates: None,
    };
    assert_eq!(accept.flows, [description(5, 8)]);

    // What a phone would refuse cannot be sent: a flow twice, one without the
    // rate that it needs, flow 0, and a rule for flow 1 without a description.
    let encode = |flow, flows: &[sm::FlowDescription]| {
        let mut accept = accept.clone();
        accept.qos_rules[0].flow = Qfi::new(flow).unwrap();
        accept.flows = flows.to_vec();
        sm::Message {
            session: Some(PduSessionId::new(1).unwrap()),
            transaction: None,
            body: accept.into(),
        }
        .encode()
    };
    let invalid = Err(sm::EncodeError::Invalid("flows"));
    assert_eq!(encode(5, &[description(5, 9), description(5, 8)]), invalid);
    assert_eq!(encode(5, &[description(5, 1)]), invalid);
    assert_eq!(encode(5, &[description(0, 9)]), invalid);
    assert_eq!(encode(1, &[]), invalid);
    assert!(encode(1, &[description(1, 9)]).is_ok());
    assert!(encode(5, &[]).is_ok());
}

#[test]
fn session_message_tolerance() {
    let body = |message| sm::Message::decode(&octets(message)).unwrap().body;
    // Causes that are not in use mean something else to each side (TS 24.501 §9.11.4.2).
    let cause = sm::SmCause::RequestRejectedUnspecified;
    let reject = sm::EstablishmentReject::new(cause);
    assert_eq!(body("2E0501C3 FF"), reject.into());
    let cause = Some(sm::SmCause::ProtocolErrorUnspecified);
    assert_eq!(body("2E0501D1 59FF"), sm::ReleaseRequest { cause }.into());
    // An unknown element that need not be understood, and an address of type 0, which
    // is optional.
    assert_eq!(
        body("2E0501D1 2F0100"),
        sm::ReleaseRequest::default().into()
    );
    let accept = "2E0501C2 11 0009 01 0006 31 31 01 01 FF 09 06 060001 060001";
    let sm::Body::EstablishmentAccept(accept) = body(&format!("{accept} 29 01 00")) else {
        panic!("another message");
    };
    assert_eq!(accept.address, None);
    assert_eq!(accept.ambr.uplink.get(), 1_000_000);
}

/// More than any value of ours can say, up to 65,535 times 256 Pbit/s.
#[test]
fn a_rate_beyond_the_limit_stands_for_the_highest() {
    let accept = "2E0501C2 11 0009 01 0006 31 31 01 01 FF 09 06 19FFFF 060001";
    let Ok(sm::Message {
        body: sm::Body::EstablishmentAccept(accept),
        ..
    }) = sm::Message::decode(&octets(accept))
    else {
        panic!("refused");
    };
    assert_eq!(accept.ambr.downlink, BitRate::MAX);
}

#[test]
fn a_session_message_that_cannot_be_said() {
    let accept = samples::sm()
        .into_iter()
        .find_map(|message| match message.body {
            sm::Body::EstablishmentAccept(accept) => Some(accept),
            _ => None,
        });
    let accept = accept.unwrap();
    let encode = |change: fn(&mut sm::EstablishmentAccept)| {
        let mut body = accept.clone();
        change(&mut body);
        let message = sm::Message {
            session: None,
            transaction: None,
            body: body.into(),
        };
        message.encode()
    };
    assert!(encode(|_| ()).is_ok());
    let invalid = |field| Err(nas::EncodeError::Invalid(field));
    // 1 bit/s, and 1,000,001 kbit/s.
    assert_eq!(
        encode(|accept| accept.ambr.uplink = BitRate::new(1).unwrap()),
        invalid("ambr")
    );
    assert_eq!(
        encode(|accept| accept.ambr.uplink = BitRate::new(1_000_001_000).unwrap()),
        invalid("ambr")
    );
    assert_eq!(
        encode(|accept| accept.qos_rules.clear()),
        invalid("qos_rules")
    );
    assert_eq!(
        encode(|accept| accept.qos_rules[0].id = 0),
        invalid("qos_rules")
    );
    // Not a component of a filter, and one that is cut off.
    for components in [&[0xFF][..], &[0x30], &[]] {
        let mut accept = accept.clone();
        accept.qos_rules[0].filters[0].matches = sm::Matches::Components(components.into());
        let message = sm::Message {
            session: None,
            transaction: None,
            body: accept.into(),
        };
        assert_eq!(message.encode(), invalid("qos_rules"));
    }
}

/// Changes an encoded setup request and reads it.
fn setup_request(change: impl FnOnce(&mut Vec<u8>)) -> Result<SetupRequestTransfer, TransferError> {
    let Transfer(mut octets) = samples::setup_request_transfer().encode().unwrap();
    change(&mut octets);
    SetupRequestTransfer::decode(&octets)
}

#[test]
fn transfer_faults() {
    assert!(setup_request(|_| ()).is_ok());
    // Element 139, the tunnel, becomes 907, which is unknown and must be understood.
    let error = setup_request(|octets| {
        let place = octets.windows(3).position(|part| part == [0, 139, 0]);
        octets[place.unwrap()] = 3;
    })
    .unwrap_err();
    assert_eq!(error.fault(), Fault::Elements);
    assert_eq!(error.cause(), REJECT);
    let expected = [
        element(907, Criticality::Reject, IeError::NotUnderstood),
        element(139, Criticality::Reject, IeError::Missing),
    ];
    for element in expected {
        assert!(error.elements().contains(&element), "{error:?}");
    }
    // The answer can be sent, and names them.
    let failure = error.setup_failure();
    let Transfer(octets) = failure.encode().unwrap();
    assert_eq!(SetupFailureTransfer::decode(&octets), Ok(failure.clone()));
    assert_eq!(failure.diagnostics.unwrap().elements, error.elements());

    let cut = setup_request(|octets| octets.truncate(20)).unwrap_err();
    assert_eq!(cut.fault(), Fault::Malformed);
    assert_eq!(
        cut.cause(),
        Cause::Protocol(CauseProtocol::TransferSyntaxError)
    );
    assert_eq!(cut.setup_failure().diagnostics, None);
    let trailing = setup_request(|octets| octets.push(0)).unwrap_err();
    assert_eq!(trailing.fault(), Fault::Malformed);
    let long = SetupResponseTransfer::decode(&vec![0; MAX_MESSAGE_LEN + 1]).unwrap_err();
    assert_eq!(long.fault(), Fault::TooLong);

    // No flow at all.
    let mut request = samples::setup_request_transfer();
    request.flows.clear();
    assert!(request.encode().is_err());
}

/// What a receiver has to forgive.
#[test]
fn nas_tolerance() {
    let complete = Ok(nas::RegistrationComplete.into());
    // An unknown element that need not be understood (TS 24.501 §7.6.1).
    assert_eq!(nas::Message::decode(&octets("7E0043 2F0100")), complete);
    // Numbered, but not specified, so the message is valid (TS 24.501 §9.11.3.34).
    let command = nas::Message::decode(&octets("7E005D420002F070"));
    let Ok(nas::Message::SecurityModeCommand(command)) = command else {
        panic!("{command:?}");
    };
    assert_eq!(command.ciphering, nas::Algorithm::Number4);
    assert_eq!(command.integrity, nas::Algorithm::Aes);
    // Values that are not in use (TS 24.501 §9.11.3.3, §9.11.3.2).
    let request = nas::IdentityRequest {
        identity: nas::IdentityType::Suci,
    };
    assert_eq!(
        nas::Message::decode(&octets("7E005B00")),
        Ok(request.into())
    );
    let status = nas::GmmStatus {
        cause: GmmCause::ProtocolErrorUnspecified,
    };
    assert_eq!(nas::Message::decode(&octets("7E0064FF")), Ok(status.into()));
    // The same for the type and the result of a registration (TS 24.501 §9.11.3.7, §9.11.3.6).
    let request = |kind| octets(&format!("7E00417{kind} 000D0199F907F0FF00000000000010"));
    let initial = nas::Message::decode(&request(1));
    assert!(initial.is_ok(), "{initial:?}");
    assert_eq!(nas::Message::decode(&request(0)), initial);
    let accept = |result| octets(&format!("7E0042010{result}"));
    let three_gpp = nas::Message::decode(&accept(1));
    assert!(three_gpp.is_ok(), "{three_gpp:?}");
    for unused in [0, 4, 5, 6] {
        assert_eq!(nas::Message::decode(&accept(unused)), three_gpp, "{unused}");
    }
    assert!(nas::Message::decode(&accept(7)).is_err(), "reserved");
}

/// Keys, answers and identities stay out of logs.
#[test]
fn debug_hides_secrets() {
    let ngap = format!("{:?}", samples::ngap());
    let nas = format!("{:?}", samples::nas());
    assert!(ngap.contains("KGnb(..)") && !ngap.contains("51, 51"));
    assert!(ngap.contains("NasPdu(3 octets)"));
    assert!(nas.contains("AuthenticationResponse(..)"));
    assert!(nas.contains("NasContainer(3 octets)"));
    assert!(ngap.contains("Transfer(1 octets)"));
    // The subscriber number of a SUCI that is not concealed.
    assert!(nas.contains("Null(Msin(<redacted>))") && !nas.contains("0000000001"));
}

/// The rest has to stay as it is, because a capture is made of these octets.
#[test]
fn an_encoded_message_without_keys_differs_only_in_the_key() {
    // The radio message can have keys too, and nothing here can read it.
    let mut hidden = samples::source_container();
    hidden.rrc = NasPdu(vec![0; hidden.rrc.0.len()]);
    let hidden = hidden.encode().unwrap();
    let mut with_key = 0;
    for message in samples::ngap() {
        let octets = message.encode().unwrap();
        let mut expected = message;
        match &mut expected {
            Message::InitialContextSetupRequest(request) => {
                request.key = KGnb::from_bytes([0; 32]);
                with_key += 1;
            }
            Message::HandoverRequest(request) => {
                request.security_context.next_hop = KGnb::from_bytes([0; 32]);
                request.container = hidden.clone();
                with_key += 1;
            }
            Message::HandoverRequired(request) => request.container = hidden.clone(),
            Message::PathSwitchRequestAcknowledge(answer) => {
                answer.security_context.next_hop = KGnb::from_bytes([0; 32]);
                with_key += 1;
            }
            _ => {}
        }
        let kind = Kind {
            name: expected.name(),
            is_ue_associated: expected.is_ue_associated(),
        };
        let expected = expected.encode().unwrap();
        assert_eq!(without_keys(&octets), expected);
        assert_eq!(readable_without_keys(&octets), Some((expected, kind)));
    }
    assert_eq!(with_key, 3);
}

/// What comes before the radio message in the container can have the same octets.
#[test]
fn only_the_radio_message_of_a_container_becomes_zero() {
    let is_required = |message: &Message| matches!(message, Message::HandoverRequired(_));
    let with = |container: Transfer| {
        let mut message = samples::ngap().into_iter().find(is_required).unwrap();
        if let Message::HandoverRequired(request) = &mut message {
            request.container = container;
        }
        message.encode().unwrap()
    };
    let radio_messages = [
        vec![],
        vec![0x40],
        vec![1],
        vec![0x40, 2],
        vec![0, 2],
        vec![2, 2],
        vec![0x80; 128],
        vec![0xBF; 0x3F00],
    ];
    for rrc in radio_messages {
        let mut container = samples::source_container();
        container.rrc = NasPdu(rrc.clone());
        let octets = with(container.encode().unwrap());
        container.rrc = NasPdu(vec![0; rrc.len()]);
        let hidden = with(container.encode().unwrap());
        assert!(without_keys(&octets) == hidden, "{:?}", rrc.first());
    }

    // A length of 1 in two octets, the second of which looks like the message.
    let mut container = samples::source_container();
    container.rrc = NasPdu(vec![1]);
    let mut octets = container.encode().unwrap().0;
    octets.insert(1, 0x80);
    let hidden = with(Transfer(vec![0; octets.len()]));
    assert_eq!(without_keys(&with(Transfer(octets))), hidden);
}

/// TS 38.413 §9.3.1.53 leaves room for more bearers in a later release.
#[test]
fn bearers_have_numbers_from_1_to_32() {
    for (number, is_fine) in [(0, false), (1, true), (32, true), (33, false)] {
        assert_eq!(BearerId::try_from(number).is_ok(), is_fine, "{number}");
    }
    let transfer = HandoverCommandTransfer {
        forwarding: None,
        flows: vec![],
        bearers: vec![BearerForwarding {
            id: 2.try_into().unwrap(),
            downlink: None,
            uplink: None,
        }],
    };
    let Transfer(octets) = transfer.encode().unwrap();
    // 5 bits say that only the bearers follow, 5 their count, and 4 that this one has no tunnel.
    // Its number has a bit that says that it is not a later one, and 5 more.
    assert_eq!(octets, [0b0001_0000, 0b0000_0000, 0b0001_0000]);
    let mut later = octets;
    later.truncate(2);
    later[1] |= 0b0000_0010;
    for (number, is_later) in [(33, true), (2, false)] {
        let later = [&later[..], &[1, number]].concat();
        // The other side can also use the longer way for a number that is known.
        let error = HandoverCommandTransfer::decode(&later).err();
        let fault = error.map(|error| error.fault());
        assert_eq!(fault, is_later.then_some(Fault::Elements));
    }

    let too_many = HandoverCommandTransfer {
        bearers: vec![transfer.bearers[0]; 33],
        ..transfer
    };
    assert!(too_many.encode().is_err());
}

/// Nobody can say where the keys are in a container that cannot be read.
#[test]
fn nothing_of_an_unreadable_container_is_left() {
    let is_required = |message: &Message| matches!(message, Message::HandoverRequired(_));
    let mut message = samples::ngap().into_iter().find(is_required).unwrap();
    let mut with = |container: Vec<u8>| {
        if let Message::HandoverRequired(request) = &mut message {
            request.container = container.into();
        }
        message.encode().unwrap()
    };
    // Some are also elsewhere in the message, such as its procedure code. The last one is so long
    // that it is encoded in several parts.
    for container in [
        vec![],
        vec![0x0C],
        vec![0x65],
        vec![0x40],
        vec![0xAB; 50],
        vec![0xAB; 40_000],
    ] {
        let hidden = with(vec![0; container.len()]);
        assert!(
            without_keys(&with(container.clone())) == hidden,
            "{:?}",
            container.first()
        );
    }
}

/// It would not fit in the place of the old one.
#[test]
fn nothing_is_left_if_a_container_is_encoded_in_a_longer_way() {
    let is_required = |message: &Message| matches!(message, Message::HandoverRequired(_));
    let mut message = samples::ngap().into_iter().find(is_required).unwrap();
    if let Message::HandoverRequired(request) = &mut message {
        // So short that each length takes one octet.
        let mut container = samples::source_container();
        container.sessions.clear();
        request.container = container.encode().unwrap();
    }
    let Message::HandoverRequired(request) = &message else {
        panic!("{message:?}");
    };
    let container = &request.container.0;
    let mut octets = message.encode().unwrap();
    // It is the last element. Before it are its length, that of the element and that of all.
    let place = octets.len() - container.len();
    assert_eq!(usize::from(octets[place - 1]), container.len());
    octets.insert(place - 1, 0x80);
    octets[place - 2] += 1;
    octets[3] += 1;
    assert!(octets[place - 2] < 0x80 && octets[3] < 0x80);
    assert_eq!(Message::decode(&octets).unwrap().message, message);
    assert_eq!(without_keys(&octets), vec![0; octets.len()]);
}

/// A key that is encoded in two parts is not where it is expected.
#[test]
fn nothing_is_left_if_a_key_is_not_in_one_piece() {
    let is_request = |message: &Message| matches!(message, Message::HandoverRequest(_));
    let message = samples::ngap().into_iter().find(is_request).unwrap();
    let Message::HandoverRequest(request) = &message else {
        panic!("{message:?}");
    };
    let key = request.security_context.next_hop.as_bytes();
    let octets = message.encode().unwrap();
    let is_key = |octets: &[u8]| octets == key;
    // The elements follow after choice, procedure and criticality, and a length of two octets.
    assert_eq!(octets[3] & 0xC0, 0x80);
    let place = octets.windows(32).position(is_key).unwrap() - 5 + 16;
    // An element that nobody knows comes first and moves half of the key behind the first 16,384
    // octets, which are the most in one part (X.691 §11.9.3.8).
    let long = 0x4000 - place - 5;
    let mut elements = octets[5..8].to_vec();
    elements[2] += 1;
    elements.extend([0xFD, 0xE8, 0x40]);
    elements.extend(u16::try_from(long | 0x8000).unwrap().to_be_bytes());
    elements.extend(vec![0xAB; long]);
    elements.extend(&octets[8..]);
    let (first, second) = elements.split_at(0x4000);
    assert!((0x80..0x4000).contains(&second.len()));
    let mut octets = octets[..3].to_vec();
    octets.push(0xC1);
    octets.extend(first);
    octets.extend(u16::try_from(second.len() | 0x8000).unwrap().to_be_bytes());
    octets.extend(second);
    assert!(!octets.windows(32).any(is_key));
    let decoded = Message::decode(&octets).unwrap().message;
    assert_eq!(decoded, message);
    assert_eq!(without_keys(&octets), vec![0; octets.len()]);
}

#[test]
fn nothing_of_an_unreadable_message_is_left() {
    for message in samples::ngap() {
        let mut octets = message.encode().unwrap();
        octets.pop();
        assert_eq!(without_keys(&octets), vec![0; octets.len()]);
        assert_eq!(readable_without_keys(&octets), None);
    }
    assert_eq!(without_keys(&[]), Vec::<u8>::new());
}

/// The length of a message is limited, so that not every list that TS 38.413 allows fits.
#[test]
fn a_reset_can_name_as_many_connections_as_fit() {
    let reset = |count: u32| {
        let ids = (0..count).map(|number| ConnectionIds::Pair {
            amf: AmfUeNgapId::try_from(u64::from(number)).unwrap(),
            ran: number.into(),
        });
        Message::from(NgReset {
            cause: Some(Cause::Misc(CauseMisc::Unspecified)),
            reset: ResetType::Connections(ids.collect()),
        })
    };
    let largest = reset(21_900);
    let octets = largest.encode().unwrap();
    assert_eq!(Message::decode(&octets).unwrap().message, largest);
    assert_eq!(reset(65_536).encode(), Err(EncodeError::TooLong));
}
