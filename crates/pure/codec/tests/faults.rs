//! What a receiver answers to a faulty message (TS 38.413 §10, TS 24.501 §7).

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{octets, samples};
use rusty_core_codec::{
    MAX_MESSAGE_LEN,
    nas::{self, DecodeError, GmmCause},
    ngap::{
        Cause, CauseProtocol, Criticality, CriticalityDiagnostics, Fault, IeDiagnostics, IeError,
        KGnb, Message, TriggeringMessage, without_keys,
    },
};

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
    // That message needs the numbers of the phone.
    let error = Message::decode(&ngap(CONTEXT, &[AMF_ID])).unwrap_err();
    assert!(matches!(error.answer(), Some(Message::ErrorIndication(_))));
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
            "7E004D09",
            E::UnknownType(0x4D),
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
        // A Security Mode Command with the reserved algorithm 8.
        (
            "7E005D820002F070",
            E::InvalidMandatory,
            Some(GmmCause::InvalidMandatoryInformation),
        ),
        // An Identity Response with an IMEI.
        (
            "7E005C 0008 4B09515042000032",
            E::UnsupportedIdentity,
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
    // The subscriber number of a SUCI that is not concealed.
    assert!(nas.contains("Null(Msin(<redacted>))") && !nas.contains("0000000001"));
}

/// The rest has to stay as it is, because a capture is made of these octets.
#[test]
fn an_encoded_message_without_keys_differs_only_in_the_key() {
    let mut with_key = 0;
    for message in samples::ngap() {
        let octets = message.encode().unwrap();
        let mut expected = message;
        if let Message::InitialContextSetupRequest(request) = &mut expected {
            request.key = KGnb::from_bytes([0; 32]);
            with_key += 1;
        }
        assert_eq!(without_keys(&octets), expected.encode().unwrap());
    }
    assert_eq!(with_key, 1);
}

#[test]
fn nothing_of_an_unreadable_message_is_left() {
    for message in samples::ngap() {
        let mut octets = message.encode().unwrap();
        octets.pop();
        assert_eq!(without_keys(&octets), vec![0; octets.len()]);
    }
    assert_eq!(without_keys(&[]), []);
}
