//! Messages that change a session: what a phone and a gNB have to refuse, to forgive and to
//! work out.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{octets, samples};
use rusty_core_codec::{
    nas::{
        Side,
        sm::{
            self, Fault, FlowChange, FlowDescription, Message, ModificationCommand,
            ModificationCommandReject, SmCause, Status,
        },
    },
    ngap,
    session::{FiveQi, SessionType},
};
use rusty_core_types::Qfi;

fn flow(number: u8) -> Qfi {
    Qfi::new(number).unwrap()
}

fn description(number: u8, five_qi: u8) -> FlowDescription {
    FlowDescription {
        flow: flow(number),
        five_qi: FiveQi::new(five_qi).unwrap(),
    }
}

fn command(message: &str) -> Result<ModificationCommand, sm::DecodeError> {
    let message = Message::decode(&octets(message))?;
    let sm::Body::ModificationCommand(command) = message.body else {
        panic!("{message:?}");
    };
    Ok(command)
}

fn flows(changes: &[FlowChange]) -> ModificationCommand {
    ModificationCommand {
        flows: changes.to_vec(),
        ..ModificationCommand::default()
    }
}

/// TS 24.501 §9.11.4.12.
#[test]
fn what_a_command_says_about_flows() {
    use FlowChange::{Create, Delete, Keep, Modify};
    for (change, expected) in [
        // With and without a 5QI. Without one, the number of the flow is the 5QI.
        ("0005 05 20 41 010108", vec![Create(description(5, 8))]),
        ("0006 05 20 41 06020001", vec![Create(description(5, 5))]),
        ("0006 05 60 41 010108", vec![Modify(description(5, 8))]),
        ("0007 05 60 41 06020001", vec![Modify(description(5, 5))]),
        // Added to what the phone knows. Nothing else than the 5QI matters.
        ("0006 05 60 01 010108", vec![Modify(description(5, 8))]),
        ("0007 05 60 01 06020001", vec![Keep(flow(5))]),
        ("0003 05 40 00", vec![Delete(flow(5))]),
        // In the order of the message, and also twice.
        (
            "000F 05 40 00 05 20 41 010108 05 60 41 010107",
            vec![
                Delete(flow(5)),
                Create(description(5, 8)),
                Modify(description(5, 7)),
            ],
        ),
    ] {
        let length = octets(change).len() - 2;
        let change = format!("{length:04X} {}", &change[5..]);
        let command = command(&format!("2E0500CB 79 {change}"));
        assert_eq!(command, Ok(flows(&expected)), "{change}");
    }
}

/// TS 24.501 §6.3.2.4.
#[test]
fn a_phone_refuses_faulty_commands() {
    let (syntax, rules) = (SmCause::SyntacticalQosError, SmCause::InsufficientResources);
    for (message, fault, cause) in [
        // Flow 0 in each operation, a reserved operation, a 5QI with a guaranteed rate, and
        // guaranteed rates.
        ("79 0006 00 20 41 010108", Fault::Qos, syntax),
        ("79 0006 00 60 41 010108", Fault::Qos, syntax),
        ("79 0003 00 40 00", Fault::Qos, syntax),
        ("79 0006 05 80 41 010108", Fault::Qos, syntax),
        ("79 0006 05 20 41 010101", Fault::Qos, syntax),
        ("79 0006 05 60 01 010101", Fault::Qos, syntax),
        ("79 0008 05 20 41 0203010001", Fault::Qos, syntax),
        // Any change of the rules.
        ("7A 0004 02 0001 40", Fault::RuleChange, rules),
        (
            "7A 0009 01 0006 31 31 01 01 FF 09",
            Fault::RuleChange,
            rules,
        ),
    ] {
        for transaction in ["00", "01"] {
            let error = command(&format!("2E05{transaction}CB {message}")).unwrap_err();
            assert!(error.is_modification_command());
            assert!(error.to_string().starts_with("session message "), "{error}");
            assert_eq!(error.fault(), fault, "{message}");
            assert_eq!(error.cause(Side::Phone), Some(cause), "{message}");
            let ends = (transaction == "01").then_some(sm::Procedure::Modification);
            assert_eq!(error.ends(Side::Phone), ends, "{message}");
            let answer = error.answer(Side::Phone).unwrap();
            let reject = ModificationCommandReject { cause };
            assert_eq!(answer.body, reject.into(), "{message}");
            assert_eq!(
                answer.encode().unwrap()[..3],
                octets("2E0500")[..2]
                    .iter()
                    .copied()
                    .chain(octets(transaction))
                    .collect::<Vec<_>>()[..]
            );
        }
    }
    // An unknown element that must be understood. No clause has a reject for that.
    let error = command("2E0500CB 0E0100").unwrap_err();
    let cause = SmCause::InvalidMandatoryInformation;
    let status = Status { cause }.into();
    assert_eq!(error.answer(Side::Phone).unwrap().body, status);
    // The end of a session, without its cause.
    let error = command("2E0500D3").unwrap_err();
    assert!(!error.is_modification_command());
}

/// TS 24.501 §7.7.1.
#[test]
fn a_faulty_rate_counts_as_absent() {
    let none = Ok(ModificationCommand::default());
    assert_eq!(command("2E0500CB 2A 05 0600010600"), none);
    assert_ne!(command("2E0500CB 2A 06 060001060001"), none);
}

/// An SMF gets more than these messages say here (TS 24.501 §8.3.10 and §8.3.11).
#[test]
fn the_answers_of_a_phone() {
    let body = |message| Message::decode(&octets(message)).unwrap().body;
    let complete = sm::Body::from(sm::ModificationComplete);
    // The cause is one of a phone of an early release.
    for message in ["2E0500CC", "2E0500CC 591A", "2E0500CC 7B0004 80000D00"] {
        assert_eq!(body(message), complete, "{message}");
        assert!(complete.is_for(Side::Network) && !complete.is_for(Side::Phone));
    }
    // Causes that are not in use (TS 24.501 §9.11.4.2).
    let cause = SmCause::ProtocolErrorUnspecified;
    let reject = sm::Body::from(ModificationCommandReject { cause });
    assert_eq!(body("2E0500CD FF"), reject);
    assert!(reject.is_for(Side::Network) && !reject.is_for(Side::Phone));
}

#[test]
fn a_command_that_cannot_be_said() {
    let encode = |changes: &[FlowChange]| {
        let message = Message {
            session: None,
            transaction: None,
            body: flows(changes).into(),
        };
        message.encode()
    };
    let invalid = Err(sm::EncodeError::Invalid("flows"));
    assert!(encode(&[FlowChange::Create(description(5, 9))]).is_ok());
    assert_eq!(encode(&[FlowChange::Create(description(5, 1))]), invalid);
    assert_eq!(encode(&[FlowChange::Modify(description(0, 9))]), invalid);
    assert_eq!(encode(&[FlowChange::Delete(flow(0))]), invalid);
}

/// TS 24.501 §6.3.2.4 a and b.
#[test]
fn a_phone_works_out_the_new_flows() {
    use FlowChange::{Create, Delete, Keep, Modify};
    // The default rule is for this flow.
    let rules = |flow| {
        let accept = samples::sm()
            .into_iter()
            .find_map(|message| match message.body {
                sm::Body::EstablishmentAccept(accept) => Some(accept),
                _ => None,
            });
        let mut rules = accept.unwrap().qos_rules;
        rules.retain(|rule| rule.default);
        rules[0].flow = flow;
        rules
    };
    let change = |of, before: &[FlowDescription], changes: &[FlowChange]| {
        flows(changes).change(&rules(flow(of)), before, SessionType::Ipv4)
    };
    let (first, second) = (description(1, 9), description(2, 7));
    let before = [first, second];
    for (changes, expected) in [
        (vec![], vec![first, second]),
        (
            vec![Modify(description(1, 8))],
            vec![description(1, 8), second],
        ),
        // Case 12: the later description counts.
        (
            vec![Create(description(1, 8))],
            vec![description(1, 8), second],
        ),
        (
            vec![Create(description(3, 8))],
            vec![first, second, description(3, 8)],
        ),
        (vec![Keep(flow(2))], vec![first, second]),
        (vec![Delete(flow(2))], vec![first]),
        // Case 14: it is gone already.
        (vec![Delete(flow(4))], vec![first, second]),
        (
            vec![
                Delete(flow(1)),
                Create(description(1, 6)),
                Modify(description(1, 5)),
            ],
            vec![second, description(1, 5)],
        ),
    ] {
        assert_eq!(change(1, &before, &changes), Ok(expected), "{changes:?}");
    }
    // Case 13.
    let semantic = Err(SmCause::SemanticQosError);
    assert_eq!(change(1, &before, &[Modify(description(3, 8))]), semantic);
    assert_eq!(change(1, &before, &[Keep(flow(3))]), semantic);
    assert_eq!(
        change(1, &before, &[Delete(flow(1)), Modify(first)]),
        semantic
    );
    // Case 7 B: 5QI 1 needs a guaranteed rate, 5QI 5 does not.
    let syntactical = Err(SmCause::SyntacticalQosError);
    assert_eq!(change(1, &before, &[Delete(flow(1))]), syntactical);
    assert_eq!(
        change(5, &[description(5, 9)], &[Delete(flow(5))]),
        Ok(vec![])
    );
    // A deviation from case 16 (issue #158): a session of unstructured data has one flow.
    let unstructured = |new| {
        let changes = flows(&[Create(new)]);
        changes.change(&rules(flow(1)), &[first], SessionType::Unstructured)
    };
    assert_eq!(unstructured(second), semantic);
    assert_eq!(unstructured(description(1, 8)), Ok(vec![description(1, 8)]));
}

/// What a gNB cannot do yet, it has to refuse (TS 38.413 §9.3.4.3).
#[test]
fn a_gnb_refuses_what_it_does_not_understand() {
    use ngap::{Fault, ModifyRequestTransfer};
    let ngap::Transfer(sent) = samples::modify_request_transfer().encode().unwrap();
    // Element 135, the flows, becomes 137, which are flows to release.
    let place = sent.windows(3).position(|part| part == [0, 135, 0]);
    let mut other = sent.clone();
    other[place.unwrap() + 1] = 137;
    let error = ModifyRequestTransfer::decode(&other).unwrap_err();
    assert_eq!(error.fault(), Fault::Elements);
    assert_eq!(error.elements()[0].id, 137);
    assert!(error.setup_failure().encode().is_ok());

    let long = vec![0; rusty_core_codec::MAX_MESSAGE_LEN + 1];
    let error = ModifyRequestTransfer::decode(&long).unwrap_err();
    assert_eq!(error.fault(), Fault::TooLong);

    // The other tunnels in the answer of a gNB: down, up and further ones.
    for tunnels in [0b0100_0000, 0b0010_0000, 0b0000_1000, 0b0110_1000] {
        let error = ngap::ModifyResponseTransfer::decode(&[tunnels, 0]).unwrap_err();
        assert_eq!(error.fault(), Fault::Elements, "{tunnels:b}");
    }

    let mut many = samples::modify_request_transfer();
    many.flows = vec![many.flows[0]; 65];
    assert!(many.encode().is_err());
}
