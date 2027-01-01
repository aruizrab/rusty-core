//! Tests of the scenario format against `scenarios/one-phone.yaml`.

use std::time::Duration;

use regex_lite::Regex;
use rusty_core_scenario::{
    Action, Anchor, Interface, MisbehaviorKind, Name, Protection, Scenario, SessionType,
    Subscription, TableFormat, What, json_schema,
};
use rusty_core_types::{Dnn, PduSessionId, collections::BTreeSet};
use serde_json::Value;

const EXAMPLE: &str = include_str!("../../../../scenarios/one-phone.yaml");

/// The example with one piece of text, which must exist, replaced.
fn edited(from: &str, to: &str) -> String {
    assert!(
        EXAMPLE.contains(from),
        "the example does not contain {from:?}"
    );
    EXAMPLE.replacen(from, to, 1)
}

/// Expects exactly these problems, given as the line and a part of the message.
fn rejects(yaml: &str, expected: &[(&str, &str)]) {
    let problems = Scenario::parse(yaml).expect_err("the scenario should be rejected");
    let lines: Vec<_> = yaml.lines().collect();
    let found: Vec<_> = problems.iter().map(ToString::to_string).collect();
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for (problem, (line, message)) in problems.iter().zip(expected) {
        let index = usize::try_from(problem.line).expect("a line number") - 1;
        let text = lines.get(index).copied().unwrap_or_default().trim();
        assert!(text.starts_with(line), "{problem} points at {text:?}");
        assert!(problem.message.contains(message), "{problem}");
    }
}

/// What the steps are that phones do, in the order of their names: when, who and what.
fn steps(scenario: &Scenario) -> Vec<(Duration, String, Action)> {
    let steps = scenario.timeline.values();
    let steps = steps.map(|step| match &step.what {
        What::Phones { who, action } => {
            let [name] = &who.of[..] else {
                panic!("{who:?} is not one name")
            };
            let Anchor::At(at) = step.start.from else {
                panic!("{:?} is no time", step.start)
            };
            (at.from, name.to_string(), action.clone())
        }
        other => panic!("{other:?}"),
    });
    steps.collect()
}

#[test]
fn reads_the_example() {
    let scenario = Scenario::parse(EXAMPLE).unwrap();

    assert_eq!(scenario.seed, 1);
    assert_eq!(scenario.network.plmn.to_string(), "999-70");
    assert_eq!(scenario.gnbs["gnb-1"].id.to_string(), "000001/24");
    let phone = &scenario.phones["phone-1"];
    assert_eq!(phone.supi.to_string(), "imsi-999700000000001");
    assert_eq!(phone.gnb.as_str(), "gnb-1");
    assert_eq!(phone.subscription, Subscription::Valid);
    let names: Vec<_> = scenario.timeline.keys().map(Name::as_str).collect();
    assert_eq!(names, ["join", "leave"]);
    let phone = || "phone-1".to_owned();
    let expected = [
        (Duration::from_secs(1), phone(), Action::Register),
        (Duration::from_secs(6), phone(), Action::Deregister),
    ];
    assert_eq!(steps(&scenario), expected);
    assert_eq!(scenario.capture.interfaces, [Interface::N1, Interface::N2]);
    assert!(scenario.capture.export_keys);
    assert_eq!(scenario.stop.at.as_secs(), 10);
}

#[test]
fn a_listed_phone_can_ask_for_slices() {
    let ask = |slices| {
        edited(
            "    gnb: gnb-1",
            &format!("    gnb: gnb-1\n    requested_slices: {slices}"),
        )
    };
    let scenario = Scenario::parse(&ask("[2-0000FF, \"1\"]")).unwrap();
    let expected = ["1", "2-0000FF"].map(|slice| slice.parse().unwrap());
    assert_eq!(scenario.phones["phone-1"].requested_slices, expected);
    rejects(&ask("[]"), &[("requested_slices:", "leave out the key")]);
}

#[test]
fn rejects_what_it_does_not_understand() {
    let cases = [
        (
            "    gnb: gnb-1",
            "    gmb: gnb-1",
            "gmb:",
            "unknown field `gmb`",
        ),
        (
            "stop:",
            "accidents: []\nstop:",
            "accidents:",
            "unknown field `accidents`",
        ),
        (
            "do: register",
            "do: explode",
            "do: explode",
            "unknown variant `explode`",
        ),
        (
            "seed: 1",
            "seed: 1\nseed: 2",
            "seed: 2",
            "duplicate mapping key `seed`",
        ),
        ("seed: 1", "seed: -1", "seed:", "expected u64"),
        (
            "seed: 1",
            "seed: 007",
            "seed:",
            "expected a whole number, but this is 007",
        ),
        (
            "seed: 1",
            "seed: 18446744073709551616",
            "seed:",
            "expected a whole number, but this is 18446744073709551616",
        ),
        ("seed: 1", "seed: 1.5", "seed:", "expected a whole number"),
        ("seed: 1", "seed: one", "seed:", "expected a whole number"),
        (
            "timeline:\n",
            "timeline:\n  null: {at: 1s, who: phone-1, do: register}\n",
            "null:",
            "null is not allowed here",
        ),
        ("seed: 1", "seed: 010", "seed:", "expected a whole number"),
        (
            "export_keys: true",
            "export_keys: yes",
            "export_keys:",
            "expected a boolean",
        ),
        (
            "at: 1s",
            "at: 1",
            "at:",
            "expected a whole number and a unit",
        ),
        (
            "at: 1s",
            "at: 1.5s",
            "at:",
            "expected a whole number and a unit",
        ),
        ("at: 1s", "at: 99999999999h", "at:", "too long"),
        ("  gnb-1:", "  gNB_1:", "gNB_1:", "invalid name"),
        ("plmn: 999-70", "plmn: 99-70", "plmn:", ""),
        (
            "supi: imsi-999700000000001",
            "supi: imsi-9997x",
            "supi:",
            "",
        ),
        ("area: \"000001\"", "area: 1", "tracking_area:", ""),
        ("[\"1\"]", "[256]", "slices:", "S-NSSAI"),
        ("000001/24", "000001", "id:", "gNB"),
        ("[\"1\"]", "[1-12]", "slices:", "S-NSSAI"),
        ("    do: register\n", "", "at: 1s", "missing field `do`"),
        (
            "  at: 10s",
            "  at: 10s\n---\nseed: 1",
            "seed: 1",
            "multiple",
        ),
    ];
    for (from, to, line, message) in cases {
        rejects(&edited(from, to), &[(line, message)]);
    }
}

#[test]
fn rejects_a_missing_section() {
    let problems = Scenario::parse(&edited("seed: 1\n", "")).unwrap_err();
    assert_eq!(problems[0].message, "missing field `seed`");
}

#[test]
fn rejects_contradictions() {
    let cases = [
        ("\"000001\"", "fffffe", "tracking_area:", "reserved"),
        ("format: 2", "format: 3", "format:", "not supported"),
        (
            "gnb: gnb-1",
            "gnb: gnb-2",
            "gnb: gnb-2",
            "no gNB named gnb-2",
        ),
        (
            "6s\n    who: phone-1",
            "6s\n    who: phone-2",
            "who: phone-2",
            "no phone or group named phone-2",
        ),
        (
            "supi: imsi-99970",
            "supi: imsi-00101",
            "supi:",
            "does not belong to network 999-70",
        ),
        ("at: 6s", "at: 10s", "at: 10s", "never happens"),
        (
            "at: 6s",
            "at: 999ms",
            "do: deregister",
            "no registration left",
        ),
        (
            "[\"1\"]",
            "[1, 1-FFFFFF]",
            "slices:",
            "slice 1 is already on line 10",
        ),
        ("[n1, n2]", "[n2, n2]", "interfaces:", "already on line"),
        ("[\"1\"]", "[]", "slices:", "at least one slice"),
        (
            "[\"1\"]",
            "[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17]",
            "slices:",
            "at most 16 slices",
        ),
        (
            "phones:",
            "  gnb-2: {id: 000001/24, tracking_area: 000001}\nphones:",
            "gnb-2:",
            "already used on line 14",
        ),
        (
            "timeline:",
            "  a: {supi: imsi-999700000000001, gnb: gnb-1}\ntimeline:",
            "a:",
            "already used on line 19",
        ),
    ];
    for (from, to, line, message) in cases {
        rejects(&edited(from, to), &[(line, message)]);
    }
}

/// The example with these actions as its timeline, one second apart.
fn timeline(actions: &[&str]) -> String {
    let (before, rest) = EXAMPLE.split_once("timeline:").expect("a timeline");
    let (_, after) = rest.split_once("capture:").expect("a capture section");
    let steps = actions.iter().enumerate();
    let steps: Vec<_> = steps
        .map(|(at, action)| format!("  s{at}: {{at: {at}s, who: phone-1, do: {action}}}"))
        .collect();
    let steps = steps.join("\n");
    let empty = if actions.is_empty() { " {}" } else { "" };
    format!("{before}timeline:{empty}\n{steps}\ncapture:{after}")
}

#[test]
fn rejects_ending_a_registration_that_does_not_exist() {
    let (on, off) = ("register", "deregister");
    let (power, network) = ("switch_off", "network_deregister");
    // The actions, and the position of the one that cannot happen.
    for (actions, wrong) in [
        (&[off][..], 0),
        (&[power], 0),
        (&[network], 0),
        (&[on, off, off], 2),
        (&[on, power, off], 2),
        (&[on, off, power], 2),
        (&[on, network, network], 2),
        (&[on, power, network, off], 3),
        (&[on, off, on, off, off], 4),
    ] {
        let line = format!("s{wrong}: ");
        rejects(&timeline(actions), &[(&line, "no registration left")]);
    }
    // Registering again, and both sides ending a registration at once.
    for actions in [
        &[on, on, off][..],
        &[on, off, on, power, on],
        &[on, off, network],
        &[on, network, power],
        &[on, network, on, network],
    ] {
        assert!(Scenario::parse(&timeline(actions)).is_ok(), "{actions:?}");
    }
}

/// The steps of a timeline with these actions.
fn actions(actions: &[&str]) -> Vec<Action> {
    let scenario = Scenario::parse(&timeline(actions)).expect("a valid scenario");
    let steps = steps(&scenario).into_iter();
    steps.map(|(_, _, action)| action).collect()
}

/// An attacker need not be registered.
#[test]
fn reads_misbehavior_at_any_time() {
    let steps = actions(&[
        "replay, times: 7, every: 20ms",
        "register",
        "flood",
        "malformed, every: 1ms, times: 9",
        "wrong_keys, every: 1s",
        "take_over, every: 100ms, times: 3",
    ]);
    let found: Vec<_> = steps
        .iter()
        .filter_map(|step| match step {
            Action::Misbehave(it) => Some((it.how, it.times, it.every.as_millis())),
            _ => None,
        })
        .collect();
    let expected = [
        (MisbehaviorKind::Replay, Some(7), 20),
        (MisbehaviorKind::Flood, Some(1), 100),
        (MisbehaviorKind::Malformed, Some(9), 1),
        // Until the run stops.
        (MisbehaviorKind::WrongKeys, None, 1000),
        (MisbehaviorKind::TakeOver, Some(3), 100),
    ];
    assert_eq!(found, expected);
}

#[test]
fn rejects_wrong_details_of_misbehavior() {
    for (step, message) in [
        ("register, times: 2", "`times` needs the key `every`"),
        (
            "flood, every: 1s, times: 0",
            "`times` has to be more than zero",
        ),
        ("flood, every: 0s", "`every` has to be more than zero"),
        ("flood, times: 2", "`times` needs the key `every`"),
        ("flood, count: 2", "`count` only belongs to `drop`"),
        ("flood, session: 1", "`session` only belongs to"),
    ] {
        rejects(&timeline(&[step]), &[("s0: ", message)]);
    }
}

#[test]
fn hash_covers_misbehavior() {
    let hash = |step| Scenario::parse(&timeline(&[step])).unwrap().hash();
    let flood = hash("flood");
    for other in [
        "malformed",
        "flood, every: 1s, times: 2",
        "flood, every: 1s",
    ] {
        assert_ne!(hash(other), flood, "{other}");
    }
}

#[test]
fn reads_data_sessions() {
    let session = |number| PduSessionId::new(number).unwrap();
    let steps = actions(&[
        "register",
        "open_session",
        "open_session, session: 15, session_type: ipv4v6, dnn: Internet.example",
        "close_session, session: 15",
        "close_session",
        "network_close_session, session: 15",
        "network_close_session",
    ]);
    let [
        Action::Register,
        Action::OpenSession(first),
        Action::OpenSession(second),
        Action::CloseSession(closed_first),
        Action::CloseSession(closed_second),
        Action::NetworkCloseSession(released_first),
        Action::NetworkCloseSession(released_second),
    ] = &steps[..]
    else {
        panic!("{steps:?}")
    };
    assert_eq!(first.session, session(1));
    assert_eq!(first.session_type, SessionType::Ipv4);
    assert_eq!(first.dnn, None);
    assert_eq!(second.session, session(15));
    assert_eq!(second.session_type, SessionType::Ipv4v6);
    assert_eq!(second.dnn, Some("Internet.example".parse().unwrap()));
    let numbers = [&session(15), &session(1)];
    assert_eq!([closed_first, closed_second], numbers);
    assert_eq!([released_first, released_second], numbers);

    for (word, session_type) in [
        ("ipv4", SessionType::Ipv4),
        ("ipv6", SessionType::Ipv6),
        ("ethernet", SessionType::Ethernet),
        ("unstructured", SessionType::Unstructured),
    ] {
        let open = format!("open_session, session_type: {word}");
        let steps = actions(&["register", &open]);
        assert!(
            matches!(&steps[1], Action::OpenSession(open) if open.session_type == session_type),
            "{steps:?}"
        );
    }
}

#[test]
fn rejects_wrong_details_of_a_data_session() {
    let long = format!("open_session, dnn: {}", ["a"; 51].join("."));
    let long_label = format!("open_session, dnn: {}", "a".repeat(64));
    for (step, message) in [
        ("open_session, session: 0", "PDU"),
        ("open_session, session: 16", "PDU"),
        ("open_session, session:", ""),
        ("open_session, session: null", ""),
        ("open_session, session_type: ipv5", "unknown variant `ipv5`"),
        ("open_session, session_type:", ""),
        ("open_session, dnn: in_ternet", "DNN"),
        ("open_session, dnn: a..b", "DNN"),
        ("open_session, dnn:", "null is not allowed"),
        (&long, "DNN"),
        (&long_label, "DNN"),
        ("register, session: 1", "`session` only belongs to"),
        ("register, session_type: ipv4", "only belongs to `open"),
        ("register, dnn: internet", "`dnn` only belongs to `open"),
        ("close_session, session_type: ipv4", "only belongs to"),
        ("close_session, dnn: internet", "only belongs to"),
        (
            "network_close_session, session_type: ipv4",
            "only belongs to",
        ),
        ("network_close_session, dnn: internet", "only belongs to"),
        ("ping, session: 0", "PDU"),
        ("ping, session_type: ipv4", "only belongs to"),
        ("ping, dnn: internet", "only belongs to"),
    ] {
        let yaml = timeline(&["register", "open_session", step]);
        rejects(&yaml, &[("s2: ", message)]);
    }
}

#[test]
fn rejects_data_sessions_that_cannot_be() {
    let (on, off, power) = ("register", "deregister", "switch_off");
    let (network, open, close) = ("network_deregister", "open_session", "close_session");
    let (open_2, close_2) = ("open_session, session: 2", "close_session, session: 2");
    let release = "network_close_session";
    let not_registered = "is not registered";
    let nothing = "has no session 1 that this step could close";
    for (actions, wrong, message) in [
        (&[open][..], 0, not_registered),
        (&[on, off, open], 2, not_registered),
        (&[on, power, open], 2, not_registered),
        (&[on, close], 1, nothing),
        (&[on, open_2, close], 2, nothing),
        (&[on, open, close_2], 2, "has no session 2"),
        (&[on, open, close, close], 3, nothing),
        (&[on, open, off, close], 3, nothing),
        (&[on, open, on, close], 3, nothing),
        (&[on, release], 1, nothing),
        (&[on, open, release, release], 3, nothing),
        (&[on, open, close, release, close], 4, nothing),
        (&[on, open, off, release], 3, nothing),
        (&[on, open, on, release], 3, nothing),
    ] {
        let line = format!("s{wrong}: ");
        rejects(&timeline(actions), &[(&line, message)]);
    }
    for steps in [
        &[on, open, open_2, close, close_2][..],
        &[on, open, close, open, close],
        &[on, open, on, open],
        // The network may have refused the first request.
        &[on, open, open],
        // Both may end the same session at once.
        &[on, open, close, release],
        &[on, open, release, close, open, release],
        // The phone may not know yet that the network ended the registration.
        &[on, open, network, close, open],
    ] {
        assert_eq!(actions(steps).len(), steps.len());
    }
    // What another phone does is of no use.
    let phone = "phone-2: {gnb: gnb-1, supi: imsi-999700000000002}\n  phone-1:";
    let yaml = timeline(&[on, open, close])
        .replacen("phone-1:", phone, 1)
        .replace(
            "who: phone-1, do: close_session",
            "who: phone-2, do: close_session",
        );
    rejects(&yaml, &[("s2: ", "phone-2 has no session 1")]);
}

#[test]
fn rejects_yaml_that_hides_its_meaning() {
    let merge = edited("    gnb: gnb-1", "    <<: {gnb: gnb-1}");
    rejects(&merge, &[("<<:", "merge")]);
    // Without the check, a tag on text is ignored rather than refused.
    let tag = edited("gnb: gnb-1", "gnb: !include gnb-1");
    rejects(&tag, &[("gnb: !include", "unsupported tag")]);
}

/// Whether a schema allows a fixed set of words.
fn has_words(schema: &Value) -> bool {
    let choices = schema["oneOf"].as_array().into_iter().flatten();
    let mut values = schema["enum"].as_array().into_iter().flatten();
    values.any(Value::is_string)
        || choices
            .into_iter()
            .any(|choice| choice["const"].is_string())
}

/// Every place below `at` where the published schema expects one of a fixed set of
/// words, as a JSON pointer.
fn places_of_words(schema: &Value, at: &str) -> BTreeSet<String> {
    let node = schema.pointer(at).expect("a place in the schema");
    let is_definition = at
        .rsplit_once('/')
        .is_some_and(|(parent, _)| parent == "/$defs");
    let target = node["$ref"].as_str().and_then(|to| to.strip_prefix('#'));
    let target = target.and_then(|to| schema.pointer(to));
    if target.is_some_and(has_words) || (has_words(node) && !is_definition) {
        return BTreeSet::from([at.to_owned()]);
    }
    let keys: Vec<_> = match node {
        Value::Object(map) => map.keys().cloned().collect(),
        Value::Array(list) => (0..list.len()).map(|index| index.to_string()).collect(),
        _ => Vec::new(),
    };
    let keys = keys
        .iter()
        .map(|key| key.replace('~', "~0").replace('/', "~1"));
    keys.flat_map(|key| places_of_words(schema, &format!("{at}/{key}")))
        .collect()
}

/// Where the schema expects a word, how to get a word there in the example, and one of them.
const WORDS: [(&str, &str, &str, &str); 29] = [
    (
        "/$defs/FirstRenewal/anyOf/1",
        "gnbs:\n",
        "  pcf: {}\ncontracts:\n  c: {data: {included: 1GB, renews_every: 1h, \
             first_renewal: WORD, then: stop}}\ngnbs:\n",
        "random",
    ),
    (
        "/$defs/StepFile/properties/session_type",
        "do: deregister",
        "do: open_session\n    session_type: WORD",
        "ipv6",
    ),
    (
        "/$defs/StepFile/properties/do",
        "do: register",
        "do: WORD",
        "register",
    ),
    (
        "/$defs/CaptureFile/properties/interfaces/items",
        "[n1, n2]",
        "[n2, WORD]",
        "n1",
    ),
    (
        "/$defs/CaptureFile/properties/tables/items",
        "capture:",
        "capture:\n  tables: [WORD]",
        "parquet",
    ),
    (
        "/$defs/Security/properties/ciphering",
        "  slices:",
        "  security: {ciphering: WORD}\n  slices:",
        "nea0",
    ),
    (
        "/$defs/Security/properties/concealment",
        "  slices:",
        "  security: {concealment: WORD}\n  slices:",
        "none",
    ),
    (
        "/$defs/UserTraffic/properties/integrity",
        "  slices:",
        "  security: {user_traffic: {integrity: WORD}}\n  slices:",
        "preferred",
    ),
    (
        "/$defs/UserTraffic/properties/ciphering",
        "  slices:",
        "  security: {user_traffic: {ciphering: WORD}}\n  slices:",
        "not_needed",
    ),
    (
        "/$defs/GnbFile/properties/cannot_protect/items",
        "gnb-1:\n",
        "gnb-1:\n    cannot_protect: [WORD]\n",
        "integrity",
    ),
    (
        "/$defs/GnbGroup/properties/cannot_protect/items",
        "timeline:",
        "gnb_groups:\n  masts: {count: 2, first_id: 000101/24, tracking_area: \"000001\", \
             cannot_protect: [WORD]}\ntimeline:",
        "integrity",
    ),
    (
        "/$defs/NetworkFile/properties/upf_choice",
        "  slices:",
        "  upfs: {upf: {}}\n  upf_choice: WORD\n  slices:",
        "weighted",
    ),
    (
        "/$defs/PhoneFile/properties/subscription",
        "supi:",
        "subscription: WORD\n    supi:",
        "unknown",
    ),
    (
        "/$defs/GroupFile/properties/subscription",
        "timeline:",
        "groups:\n  a: {subscription: WORD, count: 1, first_supi: imsi-999700000000002, \
             gnbs: [gnb-1]}\ntimeline:",
        "wrong_key",
    ),
    (
        "/$defs/PhoneFile/properties/authentication",
        "supi:",
        "authentication: WORD\n    supi:",
        "eap_aka_prime",
    ),
    (
        "/$defs/GroupFile/properties/authentication",
        "timeline:",
        "groups:\n  a: {authentication: WORD, count: 1, first_supi: imsi-999700000000002, \
             gnbs: [gnb-1]}\ntimeline:",
        "5g_aka",
    ),
    (
        "/$defs/ProfileFile/properties/subscription",
        "timeline:",
        "profiles:\n  a: {subscription: WORD}\ntimeline:",
        "wrong_key",
    ),
    (
        "/$defs/ChangedPreset/properties/subscription/anyOf/0",
        "timeline:",
        "profiles:\n  a: {preset: simple_phone/1, subscription: WORD}\ntimeline:",
        "wrong_key",
    ),
    (
        "/$defs/ChangedPreset/properties/authentication/anyOf/0",
        "timeline:",
        "profiles:\n  a: {preset: simple_phone/1, authentication: WORD}\ntimeline:",
        "5g_aka",
    ),
    (
        "/$defs/ProfileFile/properties/authentication",
        "timeline:",
        "profiles:\n  a: {authentication: WORD}\ntimeline:",
        "5g_aka",
    ),
    (
        "/$defs/Link/properties/interface",
        "timeline:",
        "timeline:\n  a: {at: 1s, who: {interface: WORD}, do: drop}",
        "sbi",
    ),
    (
        "/$defs/Event/properties/kind",
        "timeline:",
        "timeline:\n  a: {when: {kind: WORD, node: phone-1}, who: amf, do: restart}",
        "received",
    ),
    (
        "/$defs/Event/properties/limit",
        "timeline:",
        "timeline:\n  a: {when: {kind: limit, limit: WORD}, who: amf, do: restart}\n  b: {at: 1s, \
         who: {interface: n2}, do: change_limits, rate: 1Mbps}",
        "n2",
    ),
    (
        "/$defs/Event/properties/interface",
        "timeline:",
        "timeline:\n  a: {when: {kind: sent, interface: WORD}, who: amf, do: restart}",
        "n1",
    ),
    (
        "/$defs/RadioFile/properties/environment",
        "gnbs:\n  gnb-1:",
        "radio: {environment: WORD}\ngnbs:\n  gnb-1:\n    position: {x: 0, y: 0}",
        "urban_micro",
    ),
    (
        "/$defs/Misbehave/properties/do",
        "timeline:",
        "profiles:\n  a: {behaviors: {b: {misbehave: {do: WORD, every: 1s}}}}\ntimeline:",
        "flood",
    ),
    (
        "/$defs/Reaction/properties/like",
        "timeline:",
        "profiles:\n  a: {traffic: {b: {every: 1s, uplink: {size: 1kB}, downlink: {size: 1kB}, \
             on_failure: {like: WORD}}}}\ntimeline:",
        "broken",
    ),
    (
        "/$defs/Reaction/properties/each_try",
        "timeline:",
        "profiles:\n  a: {traffic: {b: {every: 1s, uplink: {size: 1kB}, downlink: {size: 1kB}, \
             on_failure: {like: patient, each_try: WORD}}}}\ntimeline:",
        "reopen_session",
    ),
    (
        "/$defs/MobilityFile/properties/model",
        "gnbs:\n  gnb-1:",
        "radio: {environment: rural_macro}\n\
             groups:\n  a: {count: 1, first_supi: imsi-999700000000002, gnbs: [gnb-1], \
             mobility: {model: WORD}, \
             area: {from: {x: 0, y: 0}, to: {x: 1, y: 1}}}\n\
             gnbs:\n  gnb-1:\n    position: {x: 0, y: 0}",
        "still",
    ),
];

/// The YAML library reads an enum from such maps too, but the schema does not. If the
/// schema gets another set of words, this fails until there is a case for it.
#[test]
fn rejects_a_map_in_place_of_a_word() {
    let schema = serde_json::from_str(&json_schema()).expect("a schema in JSON");
    let mut tested = BTreeSet::from(WORDS.map(|(place, ..)| place.to_owned()));
    for kind in [
        "Rate", "Size", "Delay", "Time", "Phones", "Count", "Packets",
    ] {
        tested.insert(format!("/$defs/{kind}OrNone/anyOf/1"));
        tested.insert(format!("/$defs/Changed{kind}/anyOf/2"));
    }
    tested.insert("/$defs/ChangedRoom/anyOf/2".to_owned());
    tested.insert("/$defs/Then/anyOf/0".to_owned());
    // A map is another way to write it.
    tested.insert("/$defs/OnFailure/anyOf/0".to_owned());
    assert_eq!(places_of_words(&schema, ""), tested);

    for (_, from, to, word) in WORDS {
        let written = |value: &str| edited(from, &to.replace("WORD", value));
        assert!(Scenario::parse(&written(word)).is_ok(), "{word}");
        for nothing in ["", " null", " ~", " {}"] {
            let yaml = written(&format!("{{{word}:{nothing}}}"));
            let problems = Scenario::parse(&yaml).expect_err(&yaml);
            assert_eq!(problems[0].message, "expected string scalar");
        }
    }
    // The word that stands among maps.
    let then = |then: &str| {
        let data = format!(
            "  pcf: {{}}\ncontracts:\n  c: {{data: {{included: 1GB, then: {then}}}}}\ngnbs:\n"
        );
        edited("gnbs:\n", &data)
    };
    assert!(Scenario::parse(&then("stop")).is_ok());
    rejects(
        &then("{stop: }"),
        &[("c:", "unknown field `stop`, expected `slow_down`")],
    );
    // The word of limits, which stands among numbers.
    let cell = |new: &str| format!("limits: {{cell: {{{new}}}}}\ngnbs:");
    let step =
        |new: &str| format!("timeline:\n  a: {{at: 1s, who: gnb-1, do: change_limits, {new}}}");
    for key in ["downlink", "queue", "delay", "phones"] {
        for (from, to) in [
            ("gnbs:", &cell as &dyn Fn(&str) -> String),
            ("timeline:", &step),
        ] {
            assert!(Scenario::parse(&edited(from, &to(&format!("{key}: none")))).is_ok());
            let yaml = edited(from, &to(&format!("{key}: {{none: }}")));
            let problems = Scenario::parse(&yaml).expect_err(&yaml);
            let expected = if key == "delay" {
                // It can be a map with other keys.
                "unknown field `none`, expected one of `from`, `to`, `one_of`, `each_time`, `median`, \
                 `average`, `at_most`"
            } else {
                "invalid type: map, expected a limit or `none`"
            };
            assert_eq!(problems[0].message, expected);
        }
    }
    let block = edited("do: register", "do:\n      register:");
    rejects(&block, &[("register:", "expected string scalar")]);
}

#[test]
fn limits_the_length_of_a_name() {
    for (length, valid) in [(0, false), (1, true), (63, true), (64, false)] {
        let name = "a".repeat(length);
        assert_eq!(name.parse::<Name>().is_ok(), valid, "{length}");
        let yaml = EXAMPLE.replace("gnb-1", &format!("\"{name}\""));
        assert_eq!(Scenario::parse(&yaml).is_ok(), valid, "{length}");
    }
}

#[test]
fn problems_do_not_repeat_identities() {
    for supi in [
        "999700000000001",
        "imsi-99970000000000x",
        "imsi-001010000000001",
    ] {
        let problems = Scenario::parse(&edited("imsi-999700000000001", supi)).unwrap_err();
        assert_eq!(problems.len(), 1);
        let message = &problems[0].message;
        assert!(
            !message.contains(supi) && !message.contains('\n'),
            "{message}"
        );
    }
}

#[test]
fn names_the_column() {
    let position = |yaml: &str| {
        let problems = Scenario::parse(yaml).unwrap_err();
        (problems[0].line, problems[0].column)
    };
    // One error from the parser and one contradiction.
    assert_eq!(position(&edited("seed: 1", "seed: x")), (6, 7));
    assert_eq!(position(&edited("[n1, n2]", "[n2, n2]")), (33, 20));
    // A word is read in two steps, which must not lose the place.
    assert_eq!(position(&edited("do: register", "do: x")), (26, 9));
}

#[test]
fn hash_ignores_the_order_of_slices() {
    let hash = |slices| Scenario::parse(&edited("[\"1\"]", slices)).unwrap().hash();
    assert_eq!(hash("[1, 2-0000AB]"), hash("[2-0000AB, 1]"));
}

#[test]
fn reports_every_contradiction_in_order() {
    let yaml = edited("gnb: gnb-1", "gnb: gnb-2").replace("at: 6s", "at: 60s");
    rejects(
        &yaml,
        &[("gnb: gnb-2", "no gNB"), ("at: 60s", "never happens")],
    );
    // The check finds these two in the opposite order.
    let yaml = edited("gnb: gnb-1", "gnb: gnb-2").replace("[n1, n2]", "[n1, n1]");
    rejects(
        &yaml,
        &[("gnb: gnb-2", "no gNB"), ("interfaces:", "already on line")],
    );
}

#[test]
fn reads_every_unit_of_time() {
    for (text, nanos) in [
        ("0s", 0),
        ("7ns", 7),
        ("7us", 7_000),
        ("7ms", 7_000_000),
        ("7s", 7_000_000_000),
        ("7min", 420_000_000_000),
        ("7h", 25_200_000_000_000),
    ] {
        let yaml = timeline(&[]).replace("at: 10s", &format!("at: {text}"));
        let stop = Scenario::parse(&yaml).unwrap().stop.at;
        assert_eq!(stop.as_nanos(), nanos, "{text}");
    }
}

/// A changed value here means that every published hash changes. Do it only on
/// purpose, and say so in the changelog.
#[test]
fn hash_is_stable() {
    assert_eq!(
        Scenario::parse(EXAMPLE).unwrap().hash(),
        "7d71a64a2fe07f4b98dd575422983f5581ffdfa3948b662b8f1c6439f32e2923"
    );
}

#[test]
fn measurements_have_an_interval() {
    let parse = |every: &str| {
        let yaml = edited("capture:", &format!("capture:\n  measure_every: {every}"));
        Scenario::parse(&yaml)
    };
    let default = Scenario::parse(EXAMPLE).unwrap();
    assert_eq!(default.capture.measure_every, Duration::from_secs(1));
    // To write it down changes nothing.
    assert_eq!(parse("1000ms").unwrap().hash(), default.hash());
    let short = parse("1ms").unwrap();
    assert_eq!(short.capture.measure_every, Duration::from_millis(1));
    assert_ne!(short.hash(), default.hash());

    let yaml = edited("capture:", "capture:\n  measure_every: 999us");
    rejects(&yaml, &[("measure_every:", "has to be at least `1ms`")]);
}

#[test]
fn a_gnb_can_let_quiet_phones_go() {
    let with = |timer: &str| {
        let area = "    tracking_area: \"000001\"";
        edited(area, &format!("{area}\n    inactivity_timer: {timer}"))
    };
    let default = Scenario::parse(EXAMPLE).unwrap();
    assert!(
        default
            .gnbs
            .values()
            .all(|gnb| gnb.inactivity_timer.is_none())
    );
    let short = Scenario::parse(&with("1s")).unwrap();
    let mut timers = short.gnbs.values().map(|gnb| gnb.inactivity_timer);
    assert_eq!(timers.next(), Some(Some(Duration::from_secs(1))));
    assert_ne!(short.hash(), default.hash());
    rejects(
        &with("999ms"),
        &[("inactivity_timer:", "has to be at least `1s`")],
    );
}

#[test]
fn a_gnb_can_let_quiet_phones_rest() {
    let area = "    tracking_area: \"000001\"";
    let with = |keys: &str| edited(area, &format!("{area}\n    {keys}"));
    let default = Scenario::parse(EXAMPLE).unwrap();
    let mut gnbs = default.gnbs.values();
    assert!(gnbs.all(|gnb| gnb.rest_after.is_none()));
    assert!(!default.network.report_rests);
    for keys in [
        "rest_after: 1s",
        "rest_after: 1s\n    inactivity_timer: 1001ms",
    ] {
        let scenario = Scenario::parse(&with(keys)).unwrap();
        let mut rests = scenario.gnbs.values().map(|gnb| gnb.rest_after);
        assert_eq!(rests.next(), Some(Some(Duration::from_secs(1))));
        assert_ne!(scenario.hash(), default.hash());
    }
    let short = with("rest_after: 999ms");
    rejects(&short, &[("rest_after:", "has to be at least `1s`")]);
    let late = with("inactivity_timer: 5s\n    rest_after: 5s");
    let expected = "`rest_after` has to be less than the `inactivity_timer`";
    rejects(&late, &[("rest_after:", expected)]);
}

#[test]
fn a_network_can_know_which_phones_rest() {
    let area = "    tracking_area: \"000001\"";
    let restful = edited(area, &format!("{area}\n    rest_after: 5s"));
    let with = |yaml: &str, reports: bool| {
        let network = format!("network:\n  report_rests: {reports}");
        yaml.replacen("network:", &network, 1)
    };
    let before = Scenario::parse(&restful).unwrap();
    let silent = Scenario::parse(&with(&restful, false)).unwrap();
    assert_eq!(silent.hash(), before.hash());
    let known = Scenario::parse(&with(&restful, true)).unwrap();
    assert!(known.network.report_rests);
    assert_ne!(known.hash(), before.hash());
    // No phone rests.
    assert!(Scenario::parse(&with(EXAMPLE, false)).is_ok());
    let expected = "`report_rests` needs a gNB with `rest_after`";
    rejects(&with(EXAMPLE, true), &[("report_rests:", expected)]);
}

/// Phones can be told only some times (TS 24.008 §10.5.7.4a).
#[test]
fn a_network_says_how_often_phones_say_that_they_are_there() {
    let with = |time: &str| edited("network:", &format!("network:\n  periodic_update: {time}"));
    let default = Scenario::parse(EXAMPLE).unwrap();
    assert_eq!(default.network.periodic_update, None);
    let spelled_out = Scenario::parse(&with("60min")).unwrap();
    assert_eq!(spelled_out.hash(), default.hash());
    for (time, seconds) in [("2s", 2), ("90s", 90), ("9920h", 35_712_000)] {
        let scenario = Scenario::parse(&with(time)).unwrap();
        let expected = Some(Duration::from_secs(seconds));
        assert_eq!(scenario.network.periodic_update, expected);
        assert_ne!(scenario.hash(), default.hash());
    }
    for time in ["0s", "3s", "2500ms", "54min", "9921h"] {
        let expected = ("periodic_update:", "phones cannot be told this time");
        rejects(&with(time), &[expected]);
    }
}

/// The UPF is told whole seconds, and 0 would mean never (TS 29.244 §8.2.83).
#[test]
fn a_network_says_how_long_a_session_may_be_quiet() {
    let with = |time: &str| {
        let network = format!("network:\n  session_inactivity_timer: {time}");
        edited("network:", &network)
    };
    let default = Scenario::parse(EXAMPLE).unwrap();
    assert_eq!(default.network.session_inactivity_timer, None);
    for (time, seconds) in [("1s", 1), ("5min", 300), ("4294967295s", u32::MAX.into())] {
        let scenario = Scenario::parse(&with(time)).unwrap();
        let expected = Some(Duration::from_secs(seconds));
        assert_eq!(scenario.network.session_inactivity_timer, expected);
        assert_ne!(scenario.hash(), default.hash());
    }
    for time in ["0s", "999ms", "1500ms", "4294967296s"] {
        let expected = "`session_inactivity_timer` has to be a number of whole seconds, from `1s` to \
                        `4294967295s`";
        rejects(&with(time), &[("session_inactivity_timer:", expected)]);
    }
}

#[test]
fn a_decrypted_copy_is_not_made_by_default() {
    let default = Scenario::parse(EXAMPLE).unwrap();
    assert!(!default.capture.decrypted_n1);
    let parse = |value| edited("capture:", &format!("capture:\n  decrypted_n1: {value}"));
    let off = Scenario::parse(&parse(false)).unwrap();
    assert_eq!(off.hash(), default.hash());
    let on = Scenario::parse(&parse(true)).unwrap();
    assert!(on.capture.decrypted_n1);
}

#[test]
fn a_scenario_can_get_another_seed() {
    let original = Scenario::parse(EXAMPLE).unwrap();
    for seed in [0, 1, 7, u64::MAX] {
        let (yaml, scenario) = Scenario::parse_with_seed(EXAMPLE, seed).unwrap();
        assert_eq!(scenario.seed, seed);
        assert_eq!(scenario.hash(), original.hash());
        assert_eq!(yaml, edited("seed: 1", &format!("seed: {seed}")));
        assert_eq!(Scenario::parse(&yaml).unwrap(), scenario);
    }
    // Wherever it is and however it is written, only the number changes.
    for (written, expected) in [
        ("seed: 0x1F # Ü", "seed: 5 # Ü"),
        ("# Ünïcode\nseed:   12", "# Ünïcode\nseed:   5"),
        ("\"seed\":\n  3", "\"seed\":\n  5"),
    ] {
        let (yaml, _) = Scenario::parse_with_seed(&edited("seed: 1", written), 5).unwrap();
        assert_eq!(yaml, edited("seed: 1", expected));
    }
    let flow = "{seed: 1, format: 2,";
    let rest = "network: {plmn: 999-70, slices: [1]}, gnbs: {}, phones: {}, timeline: {}, \
                capture: {interfaces: []}, stop: {at: 1s}}";
    let (yaml, _) = Scenario::parse_with_seed(&format!("{flow}{rest}"), 23).unwrap();
    assert_eq!(yaml, format!("{{seed: 23, format: 2,{rest}"));

    let problems = |yaml: &str| Scenario::parse_with_seed(yaml, 5).unwrap_err();
    // Here another number would change more than the seed.
    let shared = edited("seed: 1", "seed: &two 2").replace("format: 2", "format: *two");
    let shared = shared.replacen("format: *two", "", 1) + "\nformat: *two\n";
    let [problem] = &problems(&shared)[..] else {
        panic!("one problem");
    };
    assert!(problem.message.contains("plain number"), "{problem}");
    assert_eq!(problems("seed: 1"), Scenario::parse("seed: 1").unwrap_err());
}

#[test]
fn a_scenario_can_choose_the_formats_of_its_events() {
    let with = |tables: &str| edited("capture:", &format!("capture:\n  tables: {tables}"));
    let default = Scenario::parse(EXAMPLE).unwrap();
    assert_eq!(default.capture.tables, [TableFormat::Parquet]);
    // To write it down changes nothing.
    let spelled_out = Scenario::parse(&with("[parquet]")).unwrap();
    assert_eq!(spelled_out.capture.tables, default.capture.tables);
    assert_eq!(spelled_out.hash(), default.hash());

    let other = Scenario::parse(&with("[jsonl]")).unwrap();
    assert_eq!(other.capture.tables, [TableFormat::Jsonl]);
    // In any order.
    let both = Scenario::parse(&with("[parquet, jsonl]")).unwrap();
    let every = [TableFormat::Jsonl, TableFormat::Parquet];
    assert_eq!(both.capture.tables, every);
    assert_eq!(
        both.hash(),
        Scenario::parse(&with("[jsonl, parquet]")).unwrap().hash()
    );
    assert_ne!(default.hash(), other.hash());
    assert_ne!(default.hash(), both.hash());
    assert_ne!(other.hash(), both.hash());

    rejects(&with("[]"), &[("tables:", "in at least one format")]);
    let twice = with("[parquet, parquet]");
    rejects(&twice, &[("tables:", "this format is already on line")]);
}

#[test]
fn hash_ignores_how_the_file_is_written() {
    let phone = "phone-2: {gnb: gnb-1, supi: imsi-999700000000002}\n  ";
    let hash = |yaml: &str| Scenario::parse(yaml).unwrap().hash();
    let two_phones = edited("phone-1:", &format!("{phone}phone-1:"));

    // The same experiment, written as differently as possible.
    let rewritten = r#"
        {"stop": {"at": "10000ms"},
         "capture": {"export_keys": true, "interfaces": ["n2", "n1"]},
         "timeline": {"leave": {"do": "deregister", "who": "phone-1", "at": "6000000us"},
                      "join": {"do": "register", "who": "phone-1", "at": "1s", "fault": false}},
         "phones": {"phone-1": {"gnb": "gnb-1", "supi": "imsi-999700000000001", "subscription": "valid", "authentication": "5g_aka"},
                    "phone-2": {"gnb": "gnb-1", "supi": "imsi-999700000000002"}},
         "gnbs": {"gnb-1": {"tracking_area": "000001", "id": "000001/24"}}, # A comment.
         "network": {"security": {"ciphering": "nea2"}, "slices": ["1"], "plmn": "999-70"},
         "seed": 7, "format": 2}"#;
    assert_eq!(hash(&two_phones), hash(rewritten));
}

#[test]
fn identifiers_need_no_quotes() {
    let hash = |yaml: &str| Scenario::parse(yaml).unwrap().hash();
    assert_eq!(hash(&edited("[\"1\"]", "[1]")), hash(EXAMPLE));
    assert_eq!(hash(&edited("\"000001\"", "000001")), hash(EXAMPLE));
    // Digits with an `e` look like a number in YAML.
    let area =
        |text| Scenario::parse(&edited("\"000001\"", text)).unwrap().gnbs["gnb-1"].tracking_area;
    assert_eq!(area("0001e2").get(), 0x1e2);
}

/// TS 33.501 §6.6.1. Scenarios from before these keys mean the same as ever.
#[test]
fn user_traffic_is_protected_unless_the_file_says_otherwise() {
    let parse = |yaml: &str| Scenario::parse(yaml).unwrap();
    let original = parse(EXAMPLE);
    let traffic = original.network.security.user_traffic;
    let required = [Protection::Required; 2];
    assert_eq!([traffic.integrity, traffic.ciphering], required);
    assert!(original.gnbs["gnb-1"].cannot_protect.is_empty());
    for (from, to) in [
        ("slices:", "security: {user_traffic: {}}\n  slices:"),
        (
            "slices:",
            "security: {user_traffic: {integrity: required, ciphering: required}}\n  slices:",
        ),
        ("gnb-1:\n", "gnb-1:\n    cannot_protect: []\n"),
    ] {
        assert_eq!(parse(&edited(from, to)).hash(), original.hash(), "{to}");
    }
    let yaml = edited(
        "gnb-1:\n",
        "gnb-1:\n    cannot_protect: [ciphering, integrity]\n",
    );
    assert_eq!(parse(&yaml).gnbs["gnb-1"].cannot_protect.len(), 2);
    let yaml = yaml.replace("integrity]", "ciphering]");
    let problems = Scenario::parse(&yaml).unwrap_err();
    assert!(
        problems[0]
            .message
            .starts_with("this protection is already"),
        "{problems:?}"
    );
}

#[test]
fn hash_changes_with_the_meaning() {
    let original = Scenario::parse(EXAMPLE).unwrap().hash();
    for (from, to) in [
        ("999-70", "999-700"),
        ("[\"1\"]", "[\"2\"]"),
        ("slices:", "security: {ciphering: nea0}\n  slices:"),
        ("slices:", "security: {concealment: none}\n  slices:"),
        (
            "slices:",
            "security: {user_traffic: {ciphering: preferred}}\n  slices:",
        ),
        ("gnb-1:\n", "gnb-1:\n    cannot_protect: [ciphering]\n"),
        ("000001/24", "0000001/25"),
        ("\"000001\"", "\"000002\""),
        ("supi: imsi-999700000000001", "supi: imsi-999700000000002"),
        ("gnb: gnb-1", "gnb: gnb-1\n    subscription: wrong_key"),
        (
            "gnb: gnb-1",
            "gnb: gnb-1\n    authentication: eap_aka_prime",
        ),
        ("at: 1s", "at: 2s"),
        ("do: deregister", "do: switch_off"),
        ("do: deregister", "do: deregister\n    fault: true"),
        ("  leave:", "  exit:"),
        ("[n1, n2]", "[n2]"),
        ("export_keys: true", "export_keys: false"),
        ("capture:", "capture:\n  decrypted_n1: true"),
        ("at: 10s", "at: 11s"),
    ] {
        let changed = Scenario::parse(&edited(from, to)).unwrap().hash();
        assert_ne!(changed, original, "{from} -> {to}");
    }
}

/// Without one, the network does not answer, which a scenario may want to show.
#[test]
fn a_phone_can_ping_with_and_without_a_data_session() {
    let yaml = timeline(&["ping", "register", "open_session", "ping, session: 15"]);
    let scenario = Scenario::parse(&yaml).unwrap();
    let steps = steps(&scenario);
    let session = |step: usize| match &steps[step].2 {
        Action::Ping(ping) => (ping.session.get(), ping.server.is_none()),
        action => panic!("{action:?}"),
    };
    assert_eq!(session(0), (1, true));
    assert_eq!(session(3), (15, true));
}

#[test]
fn captures_the_interfaces_of_the_upf() {
    let yaml = edited("[n1, n2]", "[n4, n3]");
    let interfaces = Scenario::parse(&yaml).unwrap().capture.interfaces;
    assert_eq!(interfaces, [Interface::N3, Interface::N4]);
}

#[test]
fn hash_covers_data_sessions() {
    let hash = |step: &str| {
        let yaml = timeline(&["register", "open_session, session: 2", step]);
        Scenario::parse(&yaml).unwrap().hash()
    };
    let steps = [
        "open_session",
        "open_session, session: 3",
        "open_session, session_type: ipv6",
        "open_session, dnn: internet",
        "open_session, dnn: ims",
        "close_session, session: 2",
        "network_close_session, session: 2",
        "ping, session: 2",
        "ping, session: 3",
    ];
    let hashes: BTreeSet<_> = steps.map(hash).into();
    assert_eq!(hashes.len(), steps.len());
    // Spelling out a default changes nothing.
    let spelled_out = "open_session, session: 1, session_type: ipv4";
    assert_eq!(hash("ping"), hash("ping, session: 1"));
    assert_eq!(hash(spelled_out), hash(steps[0]));
}

#[test]
#[expect(
    clippy::let_underscore_must_use,
    reason = "any result is fine, as long as it is not a panic"
)]
fn broken_files_are_errors_and_not_crashes() {
    for end in 0..EXAMPLE.len() {
        let _ = Scenario::parse(&EXAMPLE[..end]);
        for text in [
            "{", "[", "&a ", "*a", "!", "\t", "- ", ": ", "\u{0}", "é", "|",
        ] {
            let _ = Scenario::parse(&format!("{}{text}{}", &EXAMPLE[..end], &EXAMPLE[end..]));
        }
    }
    assert!(Scenario::parse(&"[".repeat(1_000_000)).is_err());
}

/// Editors use the schema, so it must not allow what the parser refuses.
#[test]
fn the_schema_and_the_parser_agree_on_names_of_data_networks() {
    let schema: Value = serde_json::from_str(&json_schema()).unwrap();
    let text = &schema["$defs"]["DnnText"];
    let pattern = Regex::new(text["pattern"].as_str().unwrap()).unwrap();
    let max = usize::try_from(text["maxLength"].as_u64().unwrap()).unwrap();
    let label = |length| "a".repeat(length);
    for (name, valid) in [
        ("internet".to_owned(), true),
        ("A-1.example".to_owned(), true),
        (label(1), true),
        (label(63), true),
        (label(64), false),
        (format!("{}.{}", label(35), label(63)), true),
        (format!("{}.{}", label(36), label(63)), false),
        (format!("a.{}", label(64)), false),
        (String::new(), false),
        ("a.".to_owned(), false),
        ("a..b".to_owned(), false),
        ("-a".to_owned(), false),
        ("a-".to_owned(), false),
        ("a_b".to_owned(), false),
    ] {
        assert_eq!(name.parse::<Dnn>().is_ok(), valid, "{name}");
        let allowed = name.len() <= max && pattern.is_match(&name);
        assert_eq!(allowed, valid, "{name}");
    }
}

/// A tool may write the defaults of the schema into a file.
#[test]
fn the_defaults_of_a_step_in_the_schema_are_real() {
    let schema: Value = serde_json::from_str(&json_schema()).unwrap();
    let default = |key: &str| &schema["$defs"]["StepFile"]["properties"][key]["default"];
    assert_eq!(default("session"), 1);
    assert_eq!(default("session_type"), "ipv4");
    assert_eq!(default("dnn"), &Value::Null);
    assert_eq!(default("chance"), "100%");
    for key in ["for", "every", "times", "count", "by", "fault"] {
        assert_eq!(default(key), &Value::Null, "{key}");
    }
    let steps = actions(&["register", "open_session, session: 1, session_type: ipv4"]);
    assert_eq!(steps, actions(&["register", "open_session"]));
}

/// To update the file: `cargo run -- schema > docs/scenario.schema.json`.
#[test]
fn published_schema_is_current() {
    let published = include_str!("../../../../docs/scenario.schema.json");
    assert_eq!(json_schema(), published);
}

/// A step names only one of them.
#[test]
fn rejects_two_things_with_the_same_name() {
    let group = |name: &str, count: u32| {
        let group = format!(
            "groups:\n  {name}: {{first_supi: imsi-999700000001001, gnbs: [gnb-1], \
             count: {count}}}\ntimeline:"
        );
        edited("timeline:", &group)
    };
    let gnb = |name: &str| EXAMPLE.replace("gnb-1", name);
    let part = "is the name of a part of every run";
    let both = "something else are both called";
    for (yaml, line, message) in [
        (gnb("amf"), "id:", part),
        (gnb("internet"), "id:", part),
        (gnb("timeline"), "id:", part),
        (gnb("phone-1"), "id:", both),
        (EXAMPLE.replace("phone-1", "upf"), "supi:", part),
        (group("smf", 1), "smf:", part),
        (group("gnb-1", 1), "gnb-1:", both),
        (group("phone-1", 1), "phone-1:", both),
        (group("gnb", 1), "id:", "like a phone in the group gnb"),
    ] {
        // Others can follow from it, such as a step for the wrong one.
        let problems = Scenario::parse(&yaml).expect_err(message);
        let first = &problems[0];
        assert!(first.message.contains(message), "{first}");
        let at = yaml.lines().nth(usize::try_from(first.line).unwrap() - 1);
        assert!(at.unwrap().trim().starts_with(line), "{first}");
    }
    let with_pcf = edited("  slices:", "  pcf: {}\n  slices:").replace("phone-1", "pcf");
    rejects(&with_pcf, &[("supi:", part)]);
    // Without a PCF, the name is free.
    assert!(Scenario::parse(&EXAMPLE.replace("phone-1", "pcf")).is_ok());
}

#[test]
fn knows_how_large_a_file_is_before_checking_it() {
    let size = |yaml: &str| Scenario::size(yaml).expect("a file that can be read");
    let one = size(EXAMPLE);
    assert_eq!(
        (one.phones, one.gnbs, one.faults, one.phone_steps),
        (1, 1, 0, 2)
    );

    // Each of the 20 people registers and opens a session. So do the 4
    // cameras and the 30 meters.
    let traffic = include_str!("../../../../scenarios/traffic.yaml");
    assert_eq!(size(traffic).phone_steps, 54 * 2);
    let more = "timeline:\n  a: {at: 9s, who: people, do: flood}\n  \
                b: {at: 9s, who: people-3, do: register}\n  \
                c: {at: 9s, who: amf, do: restart}\n  \
                d: {at: 9s, who: {interface: n2}, do: drop}\n  \
                e: {at: 9s, who: nobody, do: ping}";
    let more = size(&traffic.replace("timeline:", more));
    assert_eq!(more.phone_steps, 54 * 2 + 20 + 2 + 1);
    assert_eq!(more.faults, 2);
    // Only an answer about a file that makes no sense, but quickly.
    let huge = traffic.replace("count: 20", "count: 4000000000");
    assert_eq!(size(&huge).phone_steps, (4_000_000_000 + 34) * 2);
}

#[test]
fn refuses_devices_that_it_cannot_list() {
    let groups =
        "groups:\n  pair: {first_supi: imsi-999700000001001, gnbs: [gnb-1], count: 2}\ntimeline:";
    for (names, message) in [
        ("nobody", "there is no phone or group called nobody"),
        ("gnb-1", "there is no phone or group called gnb-1"),
        ("pair-2", "pair-2 is a phone of the group pair"),
        ("pair-3", "there is no phone or group called pair-3"),
        ("phone-1, phone-1", "phone-1 is already listed"),
    ] {
        let register = format!("network:\n  eir: {{prohibited: [{names}]}}\n");
        let yaml = edited("timeline:", groups).replace("network:\n", &register);
        let problems = Scenario::parse(&yaml).expect_err(message);
        assert!(problems[0].message.contains(message), "{}", problems[0]);
    }
}
