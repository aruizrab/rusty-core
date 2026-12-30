//! The messages between gNBs (TS 38.423), and what a receiver answers to a faulty one.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{any::xnap_message, octets, samples};
use proptest::prelude::*;
use rusty_core_codec::{
    MAX_MESSAGE_LEN,
    ngap::{IeDiagnostics, IeError, KGnb},
    xnap::{
        AdmittedSession, Cause, CauseProtocol, Criticality, DecodeError, EncodeError,
        ErrorIndication, Fault, Forwarding, HandoverRequest, HandoverRequestAcknowledge, Message,
        UeXnapId, XnSetupRequest, without_keys,
    },
};
use rusty_core_types::{PduSessionId, Qfi};

const REJECT: Cause = Cause::Protocol(CauseProtocol::AbstractSyntaxErrorReject);

/// The answer to a message in hexadecimal digits, and the fault.
fn answer(digits: &str) -> (DecodeError, Option<Message>) {
    let error = Message::decode(&octets(digits)).unwrap_err();
    let answer = error.answer();
    if let Some(answer) = &answer {
        let octets = answer.encode().unwrap();
        assert_eq!(Message::decode(&octets).unwrap().message, *answer);
    }
    (error, answer)
}

/// Decodes any octets. What was accepted has to survive a round trip.
fn read(octets: &[u8]) {
    match Message::decode(octets) {
        Ok(received) => match received.message.encode() {
            Ok(again) => {
                assert_eq!(Message::decode(&again).unwrap().message, received.message);
            }
            // A receiver may do without some mandatory elements.
            Err(error) => assert!(matches!(error, EncodeError::Missing(_)), "{error}"),
        },
        Err(error) => {
            if let Some(answer) = error.answer() {
                answer.encode().unwrap();
            }
        }
    }
}

fn handover_request() -> HandoverRequest {
    let mut messages = samples::xnap().into_iter();
    let found = messages.find_map(|message| match message {
        Message::HandoverRequest(request) => Some(request),
        _ => None,
    });
    found.unwrap()
}

#[test]
fn samples_survive_a_round_trip() {
    let samples = samples::xnap();
    for message in &samples {
        let received = Message::decode(&message.encode().unwrap()).unwrap();
        assert_eq!(received.message, *message);
        assert_eq!(received.ignored, None);
    }
    let about_none: Vec<_> = (samples.iter())
        .filter(|message| !message.is_ue_associated())
        .map(Message::name)
        .collect();
    assert_eq!(
        about_none,
        ["XnSetupRequest", "XnSetupResponse", "XnSetupFailure"]
    );
}

#[test]
fn damaged_samples() {
    for message in samples::xnap() {
        let octets = message.encode().unwrap();
        for place in 0..octets.len() {
            read(&octets[..place]);
            for change in [0x01, 0x08, 0x40, 0x80, 0xFF] {
                let mut octets = octets.clone();
                octets[place] ^= change;
                read(&octets);
            }
        }
    }
}

proptest! {
    #[test]
    fn any_message(message in xnap_message()) {
        let received = Message::decode(&message.encode().unwrap()).unwrap();
        prop_assert_eq!(received.message, message);
        prop_assert_eq!(received.ignored, None);
    }

    /// Octets with the right start get further than any others.
    #[test]
    fn any_octets(
        kind in 0..3_u8,
        procedure in prop::sample::select(vec![0_u8, 2, 6, 17, 21]),
        rest in prop::collection::vec(any::<u8>(), 0..100),
    ) {
        read(&rest);
        let length = u8::try_from(rest.len()).unwrap();
        read(&[&[kind << 5, procedure, 0, length], &rest[..]].concat());
    }
}

/// By hand from the ASN.1 of §9.3.4 and §9.3.7: the procedure 6 with the criticality reject, and
/// two elements with the numbers 73 and 79 and values of one octet each.
#[test]
fn a_message_octet_by_octet() {
    let release = octets("0006000F 000002 0049000200 01 004F000200 02");
    let Message::UeContextRelease(message) = Message::decode(&release).unwrap().message else {
        panic!("another message");
    };
    assert_eq!(message.source_id, UeXnapId(1));
    assert_eq!(message.target_id, UeXnapId(2));
    assert_eq!(Message::from(message).encode().unwrap(), release);
}

/// `XnAP` has the bit of algorithm 1 in the second place and not in the first (§9.2.3.49).
#[test]
fn algorithms_are_one_bit_further_than_in_ngap() {
    let mut request = handover_request();
    let algorithms = &mut request.context.security_capabilities;
    algorithms.nr_encryption = 0b1010_0000_0000_0001;
    algorithms.nr_integrity = 0b0110_0000_0000_0000;
    algorithms.eutra_encryption = 0b1111_1110_0000_0000;
    algorithms.eutra_integrity = 0;
    let octets = Message::from(request).encode().unwrap();
    // Four times 17 bits, of which the first says that 16 follow.
    let expected = [
        0b1101_0000_0000_0000,
        0b0011_0000_0000_0000,
        0b0111_1111_0000_0000,
        0,
    ];
    let expected = (expected.iter()).fold(0_u128, |all, bits| all << 17 | bits);
    let found = (octets.windows(16)).any(|window| {
        let window = u128::from_be_bytes(window.try_into().unwrap());
        (0..=60).any(|shift| window >> shift & ((1 << 68) - 1) == expected)
    });
    assert!(found);
}

/// The old gNB may offer its tunnel, to forward packets, and what it knows about the bearers. The
/// new one only needs the second (§8.2.1.2). Wireshark reads these octets without a note.
#[test]
fn an_offer_to_forward_packets_is_read() {
    let octets = octets(
        "00000080DA000006004900020001000700020040004E00090099F9071234567890000F00070099F9 \
     07010041005300808E000207C0C00002030E00030002000080003333333333333333333333333333 \
     333333333333333333333333333333333333A1803B9ACA002007A120002C0F00213EC00002012001 \
     0DB80000000000000000000000010102030409F0C000020120010DB8000000000000000000000001 \
     0102030420FF04010000091E21F80000FE028800080400080AC004100010000058401C100C0099F9 \
     071234567891800FFF000C0099F9071234567890000000",
    );
    let mut expected = handover_request();
    expected.context.sessions.remove(0);
    // These octets say no guaranteed rate for the flow with 5QI 254, which it may lack.
    expected.context.sessions[0].flows[1].rates = None;
    expected.context.sessions[0].forwarding = vec![Qfi::new(1).unwrap()];
    let received = Message::decode(&octets).unwrap();
    assert_eq!(received.message, expected.into());
    assert_eq!(received.ignored, None);
}

/// Tunnels for what the phone sent and for a bearer answer offers that were not made, so the old gNB
/// does not use them (§9.2.1.16). Wireshark reads these octets without a note.
#[test]
fn only_the_tunnel_of_the_whole_session_is_read() {
    let octets = octets(
        "20000041000004004940020001004F40020002002A4028000005100013000101F0C0000201000000 \
     01030003E0C00002010000000201F0C000020100000003004D40020101",
    );
    let received = Message::decode(&octets).unwrap();
    assert_eq!(received.ignored, None);
    let Message::HandoverRequestAcknowledge(answer) = received.message else {
        panic!("another message");
    };
    let flows = vec![Qfi::new(1).unwrap()];
    let expected = AdmittedSession {
        session: PduSessionId::new(5).unwrap(),
        flows: flows.clone(),
        failed_flows: Vec::new(),
        forwarding: Some(Forwarding {
            flows,
            downlink: None,
        }),
    };
    assert_eq!(answer.admitted, Some(vec![expected]));
}

/// The priority of a flow counts from 0, and can be extended (§9.2.3.7).
#[test]
fn a_flow_with_an_unknown_priority_is_not_understood() {
    let request = handover_request();
    let mut octets = Message::from(request).encode().unwrap();
    // 5QI 254, then the priority 1 in the five bits after the two that start its SEQUENCE.
    let place = (octets.windows(2)).position(|pair| pair == [254, 0b0000_0010]);
    octets[place.unwrap() + 1] = 0;
    let error = Message::decode(&octets).unwrap_err();
    assert_eq!(error.fault(), Fault::Elements);
    assert_eq!(error.elements()[0].id, 83);
    assert_eq!(error.elements()[0].error, IeError::NotUnderstood);
    assert!(matches!(
        error.answer(),
        Some(Message::HandoverPreparationFailure(_))
    ));
}

#[test]
fn a_request_without_its_elements_is_refused() {
    let missing = |id| IeDiagnostics {
        criticality: Criticality::Reject,
        id,
        error: IeError::Missing,
    };
    let (error, reply) = answer("00110003 000000");
    assert_eq!(error.elements(), [missing(14), missing(75), missing(4)]);
    let Some(Message::XnSetupFailure(failure)) = reply else {
        panic!("{error}");
    };
    assert_eq!(failure.cause, Some(REJECT));
    assert_eq!(failure.diagnostics.unwrap().elements, error.elements());

    // Only the number of the phone.
    let (error, reply) = answer("00000009 000001 0049000200 01");
    let Some(Message::HandoverPreparationFailure(failure)) = reply else {
        panic!("{error}");
    };
    assert_eq!(failure.source_id, UeXnapId(1));
    assert_eq!(failure.cause, Some(REJECT));

    // Without that number, nothing says which handover failed.
    let (error, reply) = answer("00000003 000000");
    let Some(Message::ErrorIndication(failure)) = reply else {
        panic!("{error}");
    };
    assert_eq!((failure.source_id, failure.target_id), (None, None));
    assert_eq!(failure.diagnostics.unwrap().elements, error.elements());
}

/// The release of a phone has no answer of its own.
#[test]
fn a_faulty_release_gets_an_error_indication() {
    let (error, reply) = answer("00060009 000001 004F000200 02");
    assert_eq!(error.fault(), Fault::Elements);
    let Some(Message::ErrorIndication(ErrorIndication {
        source_id: None,
        target_id: Some(UeXnapId(2)),
        cause: Some(REJECT),
        diagnostics: Some(diagnostics),
    })) = reply
    else {
        panic!("{reply:?}");
    };
    assert_eq!(diagnostics.procedure_code, Some(6));
    let text = "XnAP message misses elements, or has some that are not understood \
                (procedure 6, element 73 is missing)";
    assert_eq!(error.to_string(), text);
}

#[test]
fn some_faults_get_no_answer() {
    // Elements out of order in an Error Indication, and nothing in an answer.
    for (digits, fault) in [
        (
            "0015400F 000002 001B400200 02 001D400200 01",
            Fault::FalselyConstructed,
        ),
        ("20000003 000000", Fault::Elements),
    ] {
        let (error, reply) = answer(digits);
        assert_eq!(error.fault(), fault);
        assert_eq!(reply, None, "{digits}");
    }
    // A procedure that is to be ignored if it is not known, unlike one to be rejected.
    assert_eq!(answer("00FF4003 000000").1, None);
    let (error, reply) = answer("00FF0003 000000");
    assert_eq!(error.fault(), Fault::UnknownProcedure);
    assert!(matches!(reply, Some(Message::ErrorIndication(_))));
}

#[test]
fn what_cannot_be_read_at_all() {
    let error = Message::decode(&vec![0; MAX_MESSAGE_LEN + 1]).unwrap_err();
    assert_eq!(error.fault(), Fault::TooLong);
    let (error, reply) = answer("00");
    assert_eq!(error.fault(), Fault::Malformed);
    let Some(Message::ErrorIndication(ErrorIndication { cause, .. })) = reply else {
        panic!("{error}");
    };
    let malformed = Cause::Protocol(CauseProtocol::TransferSyntaxError);
    assert_eq!(cause, Some(malformed));
}

#[test]
fn what_cannot_be_sent() {
    let mut request = handover_request();
    request.history = None;
    let missing = Message::from(request.clone()).encode();
    assert_eq!(missing, Err(EncodeError::Missing("history")));
    // The specification has no room for a phone without sessions.
    request.context.sessions.clear();
    let invalid = Message::from(request).encode();
    assert_eq!(invalid, Err(EncodeError::Invalid("context")));
}

/// A receiver goes on without what it can do without.
#[test]
fn an_answer_with_the_numbers_alone_is_accepted() {
    let digits = "2000000F 000002 0049400200 01 004F400200 02";
    let received = Message::decode(&octets(digits)).unwrap();
    assert_eq!(received.ignored, None);
    let expected = HandoverRequestAcknowledge {
        source_id: UeXnapId(1),
        target_id: UeXnapId(2),
        admitted: None,
        not_admitted: None,
        container: None,
        diagnostics: None,
    };
    assert_eq!(received.message, expected.into());
}

/// The key must not get into logs.
#[test]
fn debug_does_not_show_the_key() {
    let text = format!("{:?}", handover_request());
    assert!(text.contains("KGnb(..)"));
    assert!(!text.contains("51, 51"), "{text}");
}

#[test]
fn procedure_codes() {
    assert_eq!(HandoverRequest::PROCEDURE_CODE, 0);
    assert_eq!(XnSetupRequest::PROCEDURE_CODE, 17);
}

#[test]
fn only_what_can_have_a_key_becomes_zero() {
    for message in samples::xnap() {
        let octets = message.encode().unwrap();
        let expected = match message {
            Message::HandoverRequest(mut request) => {
                request.context.key = KGnb::from_bytes([0; 32]);
                request.context.rrc.0.fill(0);
                Message::from(request).encode().unwrap()
            }
            _ => octets.clone(),
        };
        assert_eq!(without_keys(&octets), expected);
        // What cannot be read may have a key anywhere.
        let cut = &octets[..octets.len() - 1];
        assert_eq!(without_keys(cut), vec![0; cut.len()]);
    }
}
