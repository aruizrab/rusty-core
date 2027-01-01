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
            self, Direction, Fault, FlowChange, FlowDescription, FlowParameters, Matches, Message,
            ModificationCommand, ModificationCommandReject, NotChanged, PacketFilter, QosRule,
            RuleChange, SmCause, Status,
        },
    },
    ngap,
    session::{BitRate, FiveQi, FlowRates, PacketsOf, SessionType},
    traffic::Ipv4Header,
};
use rusty_core_types::Qfi;

fn flow(number: u8) -> Qfi {
    Qfi::new(number).unwrap()
}

fn description(number: u8, five_qi: u8) -> FlowDescription {
    FlowDescription {
        flow: flow(number),
        five_qi: FiveQi::new(five_qi).unwrap(),
        rates: None,
    }
}

/// Guaranteed are 1 and 2 kbit/s down and up, and at most 3 and 4.
fn rates() -> FlowRates {
    let kbps = |rate: u64| BitRate::new(rate * 1000).unwrap();
    FlowRates {
        guaranteed_downlink: kbps(1),
        guaranteed_uplink: kbps(2),
        maximum_downlink: kbps(3),
        maximum_uplink: kbps(4),
    }
}

fn guaranteed(number: u8, five_qi: u8) -> FlowDescription {
    FlowDescription {
        rates: Some(rates()),
        ..description(number, five_qi)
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

fn only_flows(
    changed: Result<(Vec<QosRule>, Vec<FlowDescription>), NotChanged>,
) -> Result<Vec<FlowDescription>, NotChanged> {
    changed.map(|(_, flows)| flows)
}

/// TS 24.501 §9.11.4.12.
#[test]
fn what_a_command_says_about_flows() {
    use FlowChange::{Create, Delete, Extend, Modify};
    let extend = |five_qi| {
        let five_qi = FiveQi::new(five_qi);
        Extend(
            flow(5),
            FlowParameters {
                five_qi,
                ..FlowParameters::default()
            },
        )
    };
    for (change, expected) in [
        // With and without a 5QI. Without one, the number of the flow is the 5QI.
        ("0005 05 20 41 010108", vec![Create(description(5, 8))]),
        ("0006 05 20 41 06020001", vec![Create(description(5, 5))]),
        ("0006 05 60 41 010108", vec![Modify(description(5, 8))]),
        ("0007 05 60 41 06020001", vec![Modify(description(5, 5))]),
        // Added to what the phone knows.
        ("0006 05 60 01 010108", vec![extend(8)]),
        (
            "0007 05 60 01 06020001",
            vec![Extend(flow(5), FlowParameters::default())],
        ),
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

/// Which flows have a guaranteed rate, and what they need for it (TS 24.501 §6.3.2.4 b, case 8, and
/// §9.11.4.12, TS 23.501 table 5.7.4-1).
#[test]
fn flows_with_a_guaranteed_rate() {
    // One flow with this 5QI and the parameters whose bit is set.
    let create = |five_qi: u8, given: u8| {
        let all = ["0203010002", "0303010001", "0403010004", "0503010003"];
        let given = (0..4)
            .filter(|bit| given >> bit & 1 == 1)
            .map(|bit| all[bit]);
        let given: Vec<_> = given.collect();
        let count = 0x41 + given.len();
        let content = format!("05 20 {count:02X} 0101{five_qi:02X} {}", given.concat());
        let length = octets(&content).len();
        command(&format!("2E0500CB 79 {length:04X} {content}"))
    };
    let lacks_rate = |result: Result<ModificationCommand, _>| {
        let changes = result.unwrap().flows;
        assert!(matches!(changes[..], [FlowChange::Incomplete(of, _)] if of == flow(5)));
    };
    for five_qi in 1..=254 {
        let number = FiveQi::new(five_qi).unwrap();
        // The last number is for those that the table does not have, or has no values for.
        let is_known = number.has_guaranteed_rate() || number.has_no_guaranteed_rate();
        assert_eq!(
            number.priority_level().get() < 127,
            is_known && five_qi != 75
        );
        let is = |description| Ok(flows(&[FlowChange::Create(description)]));
        let (without, with) = (description(5, five_qi), guaranteed(5, five_qi));
        for some in 1..0b1111 {
            if number.has_no_guaranteed_rate() {
                assert_eq!(create(five_qi, some), is(without));
            } else {
                lacks_rate(create(five_qi, some));
            }
        }
        match (
            number.has_guaranteed_rate(),
            number.has_no_guaranteed_rate(),
        ) {
            (true, false) => {
                lacks_rate(create(five_qi, 0));
                assert_eq!(create(five_qi, 0b1111), is(with));
            }
            (false, true) => {
                assert_eq!(create(five_qi, 0), is(without));
                assert_eq!(create(five_qi, 0b1111), is(without));
            }
            (false, false) => {
                assert_eq!(create(five_qi, 0), is(without));
                assert_eq!(create(five_qi, 0b1111), is(with));
            }
            (true, true) => panic!("5QI {five_qi} cannot be both"),
        }
    }
    // The most that a message can say is more than we can: 65535 times 256 Pbit/s.
    let command =
        command("2E0500CB 79 001A 05 20 45 010101 020319FFFF 030319FFFF 040319FFFF 050319FFFF");
    let [FlowChange::Create(described)] = command.unwrap().flows[..] else {
        panic!("another change");
    };
    assert_eq!(described.rates.unwrap().maximum_uplink, BitRate::MAX);
}

/// The parameters that a command gives replace the earlier ones, and the others stay
/// (TS 24.501 §9.11.4.12).
#[test]
fn a_command_can_change_one_rate() {
    let message = "2E0500CB 79 0008 01 60 01 0403010009";
    let command = command(message).unwrap();
    let kbps = |rate: u64| BitRate::new(rate * 1000).unwrap();
    let parameters = FlowParameters {
        maximum_uplink: Some(kbps(9)),
        ..FlowParameters::default()
    };
    let change = FlowChange::Extend(flow(1), parameters);
    assert_eq!(command, flows(&[change]));
    let sent = Message {
        session: Message::decode(&octets(message)).unwrap().session,
        transaction: None,
        body: command.clone().into(),
    };
    assert_eq!(sent.encode().unwrap(), octets(message));

    let apply = |command: &ModificationCommand, before| {
        let flows = [description(2, 7), before];
        only_flows(command.change(&[], &flows, SessionType::Ipv4))
    };
    let expected = FlowDescription {
        rates: Some(FlowRates {
            maximum_uplink: kbps(9),
            ..rates()
        }),
        ..guaranteed(1, 1)
    };
    let changed = apply(&command, guaranteed(1, 1));
    assert_eq!(changed, Ok(vec![description(2, 7), expected]));
    // 5QI 9 has no use for it, and 5QI 128 lacks the others.
    let unchanged = vec![description(2, 7), description(1, 9)];
    assert_eq!(apply(&command, description(1, 9)), Ok(unchanged));
    let lacks_rate = Err(NotChanged::Refused(SmCause::SyntacticalQosError));
    assert_eq!(apply(&command, description(1, 128)), lacks_rate);
    // Case 13: there is no such flow.
    let unknown = apply(&command, description(3, 9));
    let semantic = NotChanged::Refused(SmCause::SemanticQosError);
    assert_eq!(unknown, Err(semantic));

    // Another 5QI keeps the rates, if it has any.
    let to = |five_qi| {
        let parameters = FlowParameters {
            five_qi: FiveQi::new(five_qi),
            ..FlowParameters::default()
        };
        let command = flows(&[FlowChange::Extend(flow(1), parameters)]);
        let changed = apply(&command, guaranteed(1, 1));
        changed.unwrap()[1]
    };
    assert_eq!(to(2), guaranteed(1, 2));
    assert_eq!(to(9), description(1, 9));
    // Both maximums become 0, one after the other.
    let zero = |parameters| flows(&[FlowChange::Extend(flow(1), parameters)]);
    let commands = [
        FlowParameters {
            maximum_uplink: Some(kbps(0)),
            ..FlowParameters::default()
        },
        FlowParameters {
            maximum_downlink: Some(kbps(0)),
            ..FlowParameters::default()
        },
    ];
    let [first, second] = commands.map(zero);
    let changed = apply(&first, guaranteed(1, 1)).unwrap();
    assert_eq!(apply(&second, changed[1]), lacks_rate);
}

/// TS 24.501 §6.3.2.4.
#[test]
fn a_phone_refuses_faulty_commands() {
    let (syntax, rules) = (SmCause::SyntacticalQosError, SmCause::InsufficientResources);
    for (message, fault, cause) in [
        // Flow 0 in each operation, a reserved operation, and a flow that may send nothing.
        ("79 0006 00 20 41 010108", Fault::Qos, syntax),
        ("79 0006 00 60 41 010108", Fault::Qos, syntax),
        ("79 0003 00 40 00", Fault::Qos, syntax),
        ("79 0006 05 80 41 010108", Fault::Qos, syntax),
        (
            "79 001A 05 20 45 010101 0203010001 0303010001 0403010000 0503010000",
            Fault::Qos,
            syntax,
        ),
        // Each change of a rule that stays: filters are added, replaced and deleted, and none of it.
        (
            "7A 0009 01 0006 61 31 01 01 FF 09",
            Fault::RuleChange,
            rules,
        ),
        (
            "7A 0009 01 0006 81 31 01 01 FF 09",
            Fault::RuleChange,
            rules,
        ),
        ("7A 0007 01 0004 A1 01 FF 09", Fault::RuleChange, rules),
        ("7A 0006 01 0003 C0 FF 09", Fault::RuleChange, rules),
        // Rule 0, a reserved operation, and one that is deleted with filters.
        ("7A 0004 00 0001 40", Fault::Qos, syntax),
        ("7A 0006 01 0003 E0 FF 09", Fault::Qos, syntax),
        ("7A 0005 02 0002 41 01", Fault::Qos, syntax),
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
    // Rates for a 5QI that has none, a rate that is no multiple of 1 kbit/s, and no maximum.
    assert!(encode(&[FlowChange::Create(guaranteed(5, 1))]).is_ok());
    assert_eq!(encode(&[FlowChange::Create(guaranteed(5, 9))]), invalid);
    for wrong in [
        FlowRates {
            guaranteed_uplink: BitRate::new(1500).unwrap(),
            ..rates()
        },
        FlowRates {
            maximum_downlink: BitRate::new(0).unwrap(),
            maximum_uplink: BitRate::new(0).unwrap(),
            ..rates()
        },
    ] {
        let description = FlowDescription {
            rates: Some(wrong),
            ..description(5, 1)
        };
        assert_eq!(encode(&[FlowChange::Modify(description)]), invalid);
    }
    assert_eq!(encode(&[FlowChange::Modify(description(0, 9))]), invalid);
    assert_eq!(encode(&[FlowChange::Delete(flow(0))]), invalid);
    // Only a description that lacks a rate is incomplete.
    let incomplete = |number| FlowChange::Incomplete(flow(number), FlowParameters::default());
    assert!(encode(&[incomplete(1)]).is_ok());
    assert_eq!(encode(&[incomplete(5)]), invalid);
}

/// TS 24.501 §6.3.2.4 a and b.
#[test]
fn a_phone_works_out_the_new_flows() {
    use FlowChange::{Create, Delete, Modify};
    let keep = |number| FlowChange::Extend(flow(number), FlowParameters::default());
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
        only_flows(flows(changes).change(&rules(flow(of)), before, SessionType::Ipv4))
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
        (vec![keep(2)], vec![first, second]),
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
    let semantic = Err(NotChanged::Refused(SmCause::SemanticQosError));
    assert_eq!(change(1, &before, &[Modify(description(3, 8))]), semantic);
    assert_eq!(change(1, &before, &[keep(3)]), semantic);
    assert_eq!(
        change(1, &before, &[Delete(flow(1)), Modify(first)]),
        semantic
    );
    // Case 7 B: 5QI 1 needs a guaranteed rate, 5QI 5 does not.
    let syntactical = Err(NotChanged::Refused(SmCause::SyntacticalQosError));
    assert_eq!(change(1, &before, &[Delete(flow(1))]), syntactical);
    assert_eq!(
        change(5, &[description(5, 9)], &[Delete(flow(5))]),
        Ok(vec![])
    );
    // Case 8: without its rates, the flow of the default rule ends the session. For another flow the
    // phone refuses the command, also next to a valid description, which deviates (issue #158).
    let released = Err(NotChanged::Released(SmCause::SyntacticalQosError));
    let voice = FlowParameters {
        five_qi: FiveQi::new(1),
        ..FlowParameters::default()
    };
    for (of, expected) in [(1, released), (2, syntactical)] {
        for wrong in [
            FlowChange::Incomplete(flow(of), voice),
            FlowChange::Extend(flow(of), voice),
        ] {
            assert_eq!(change(1, &before, &[wrong]), expected);
            let valid = Create(description(3, 8));
            assert_eq!(change(1, &before, &[valid, wrong]), expected);
        }
    }
    // A deviation from case 16 (issue #158): a session of unstructured data has one flow.
    let unstructured = |new| {
        let changes = flows(&[Create(new)]);
        only_flows(changes.change(&rules(flow(1)), &[first], SessionType::Unstructured))
    };
    assert_eq!(unstructured(second), semantic);
    assert_eq!(unstructured(description(1, 8)), Ok(vec![description(1, 8)]));
}

fn rule(id: u8, precedence: u8, matches: Matches) -> QosRule {
    QosRule {
        id,
        default: false,
        filters: vec![PacketFilter {
            id: 0,
            direction: Direction::Both,
            matches,
        }],
        precedence,
        flow: flow(id),
    }
}

/// TS 24.501 §9.11.4.13.
#[test]
fn what_a_command_says_about_rules() {
    let udp = Matches::Components(vec![0x30, 17]);
    let message = "2E0500CB 7A 0010 02 0007 21 30 02 3011 09 02 03 0001 40";
    let message = message.replace("7A 0010", "7A 000E");
    let rules = vec![RuleChange::Create(rule(2, 9, udp)), RuleChange::Delete(3)];
    let expected = ModificationCommand {
        rules,
        ..ModificationCommand::default()
    };
    assert_eq!(command(&message), Ok(expected));
}

fn port(port: u8) -> Matches {
    Matches::Components(vec![0x50, 0, port])
}

fn web() -> QosRule {
    rule(6, 11, port(80))
}

/// The default rule and another one, which a phone has already.
fn known_rules() -> [QosRule; 2] {
    let usual = QosRule {
        default: true,
        ..rule(1, 255, Matches::All)
    };
    [usual, rule(5, 10, port(53))]
}

/// What rules it has after these changes.
fn new_rules(changes: &[RuleChange]) -> Result<Vec<QosRule>, NotChanged> {
    let command = ModificationCommand {
        rules: changes.to_vec(),
        ..ModificationCommand::default()
    };
    // The numbers of the flows 1 and 2 stand for guaranteed rates.
    let flows = [description(1, 9)];
    let result = command.change(&known_rules(), &flows, SessionType::Ipv4);
    result.map(|(rules, _)| rules)
}

/// TS 24.501 §6.3.2.4 a.
#[test]
fn a_phone_works_out_the_new_rules() {
    use RuleChange::{Create, Delete};
    let ([usual, dns], web) = (known_rules(), web());
    let other = rule(5, 12, port(80));
    for (changes, expected) in [
        (vec![], vec![&usual, &dns]),
        (vec![Create(web.clone())], vec![&usual, &dns, &web]),
        // Case 7: the later rule counts.
        (vec![Create(other.clone())], vec![&usual, &other]),
        (vec![Delete(5)], vec![&usual]),
        // Case 11: it is gone already.
        (vec![Delete(9)], vec![&usual, &dns]),
        // One after the other, so that a precedence can be used again.
        (
            vec![Delete(5), Create(rule(6, 10, port(80)))],
            vec![
                &usual,
                &QosRule {
                    precedence: 10,
                    ..web.clone()
                },
            ],
        ),
    ] {
        let expected = expected.into_iter().cloned().collect();
        assert_eq!(new_rules(&changes), Ok(expected), "{changes:?}");
    }
}

/// TS 24.501 §6.3.2.4 a and b.
#[test]
fn a_phone_refuses_rules_that_do_not_fit() {
    use RuleChange::{Create, Delete};
    let ([usual, _], web) = (known_rules(), web());
    let semantic = Err(NotChanged::Refused(SmCause::SemanticQosError));
    let syntactical = Err(NotChanged::Refused(SmCause::SyntacticalQosError));
    let released = Err(NotChanged::Released(SmCause::SemanticQosError));
    for (changes, expected) in [
        // Cases 3 and 7: another default rule, also in place of the one that there is.
        (
            vec![Create(QosRule {
                default: true,
                ..web.clone()
            })],
            semantic.clone(),
        ),
        (
            vec![Create(QosRule {
                precedence: 9,
                ..usual.clone()
            })],
            semantic.clone(),
        ),
        (
            vec![Create(QosRule {
                id: 1,
                ..web.clone()
            })],
            semantic.clone(),
        ),
        // Case 4.
        (vec![Delete(1)], released.clone()),
        // Case 5, with the default rule and, deviating (issue #158), with another one.
        (
            vec![Create(QosRule {
                precedence: 255,
                ..web.clone()
            })],
            released,
        ),
        (
            vec![Create(QosRule {
                precedence: 10,
                ..web.clone()
            })],
            semantic.clone(),
        ),
        // Case 18.
        (vec![Create(rule(6, 11, Matches::All))], semantic.clone()),
        // Case 1 of b.
        (
            vec![Create(QosRule {
                filters: vec![],
                ..web.clone()
            })],
            syntactical.clone(),
        ),
        // Case 7 A of b: the 5QI of flow 1 needs a rate, and nothing says it.
        (
            vec![Create(QosRule {
                flow: flow(2),
                ..web.clone()
            })],
            syntactical,
        ),
    ] {
        assert_eq!(new_rules(&changes), expected, "{changes:?}");
    }
    // Case 10, deviating (issue #158).
    let command = ModificationCommand {
        rules: vec![Create(web)],
        ..ModificationCommand::default()
    };
    let changed = command.change(&[usual], &[description(1, 9)], SessionType::Unstructured);
    assert_eq!(changed, Err(NotChanged::Refused(SmCause::SemanticQosError)));
}

/// The phone, the UPF and whoever writes the filters have to mean the same packets.
#[test]
fn a_phone_finds_the_packets_of_a_filter() {
    let packet = Ipv4Header {
        traffic_class: 0xB9,
        protocol: 17,
        source: [10, 0, 0, 2].into(),
        destination: [192, 0, 2, 7].into(),
        ports: Some((40_000, 53)),
    };
    for (components, expected) in [
        (&[0x30, 17][..], true),
        (&[0x30, 6], false),
        (&[0x10, 192, 0, 2, 0, 255, 255, 255, 0], true),
        (&[0x10, 192, 0, 3, 0, 255, 255, 255, 0], false),
        (&[0x10, 10, 0, 0, 2, 255, 255, 255, 255], false),
        (&[0x11, 10, 0, 0, 2, 255, 255, 255, 255], true),
        (&[0x11, 10, 0, 0, 3, 255, 255, 255, 255], false),
        (&[0x40, 0x9C, 0x40], true),
        (&[0x40, 0, 53], false),
        (&[0x41, 0x9C, 0x3F, 0x9C, 0x40], true),
        (&[0x41, 0x9C, 0x41, 0x9C, 0x50], false),
        (&[0x50, 0, 53], true),
        (&[0x50, 0x9C, 0x40], false),
        (&[0x51, 0, 53, 0, 60], true),
        (&[0x51, 0, 1, 0, 52], false),
        (&[0x70, 0xB8, 0xFC], true),
        (&[0x70, 0xB8, 0xFF], false),
        // All of them have to fit.
        (&[0x30, 17, 0x50, 0, 53], true),
        (&[0x30, 17, 0x50, 0, 54], false),
        (&[0x30, 6, 0x50, 0, 53], false),
        // An IPv6 flow label, and components that end too early.
        (&[0x80, 0, 0, 0], false),
        (&[0x50, 0], false),
        (&[0x10, 192], false),
    ] {
        let matches = Matches::Components(components.to_vec());
        assert_eq!(matches.fit_from_phone(&packet), expected, "{components:X?}");
    }
    assert!(Matches::All.fit_from_phone(&packet));
    // Without ports, as in a ping, no port fits.
    let ping = Ipv4Header {
        ports: None,
        ..packet
    };
    assert!(!Matches::Components(vec![0x50, 0, 53]).fit_from_phone(&ping));

    let everything = PacketsOf::default();
    assert_eq!(
        everything.description(),
        "permit out ip from any to assigned"
    );
    assert_eq!(Matches::from(everything), Matches::All);
    let one = PacketsOf {
        protocol: Some(17),
        remote: Some(packet.destination),
        remote_port: Some(53),
        phone_port: Some(40_000),
    };
    let expected = "permit out 17 from 192.0.2.7 53 to assigned 40000";
    assert_eq!(one.description(), expected);
    assert!(Matches::from(one).fit_from_phone(&packet));
    for other in [
        PacketsOf {
            protocol: Some(6),
            ..one
        },
        PacketsOf {
            remote: Some(packet.source),
            ..one
        },
        PacketsOf {
            remote_port: Some(54),
            ..one
        },
        PacketsOf {
            phone_port: Some(53),
            ..one
        },
    ] {
        assert!(!Matches::from(other).fit_from_phone(&packet), "{other:?}");
    }
}

/// What a gNB cannot do yet, it has to refuse (TS 38.413 §9.3.4.3).
#[test]
fn a_gnb_refuses_what_it_does_not_understand() {
    use ngap::{Fault, ModifyRequestTransfer};
    let ngap::Transfer(sent) = samples::modify_request_transfer().encode().unwrap();
    // Element 137, the flows to release, becomes 140, which is a tunnel to move.
    let place = sent.windows(3).position(|part| part == [0, 137, 0]);
    let mut other = sent.clone();
    other[place.unwrap() + 1] = 140;
    let error = ModifyRequestTransfer::decode(&other).unwrap_err();
    assert_eq!(error.fault(), Fault::Elements);
    assert_eq!(error.elements()[0].id, 140);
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
    let mut many = samples::modify_request_transfer();
    many.released = vec![many.released[0]; 65];
    assert!(many.encode().is_err());
}
