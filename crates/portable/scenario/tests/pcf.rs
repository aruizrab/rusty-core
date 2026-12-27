//! Tests of the key `pcf` against `scenarios/policy-changes.yaml`.

use std::time::Duration;

use rusty_core_codec::session::{BitRate, FiveQi};
use rusty_core_scenario::{FaultKind, Problem, Scenario};

const EXAMPLE: &str = include_str!("../../../../scenarios/policy-changes.yaml");

/// The example with this section, on one line.
fn with(pcf: &str) -> String {
    let (before, rest) = EXAMPLE.split_once("  pcf:\n").expect("a PCF");
    let (_, after) = rest.split_once("\ngnbs:").expect("a section `gnbs`");
    format!("{before}  pcf: {pcf}\n\ngnbs:{after}")
}

fn changes(changes: &str) -> String {
    with(&format!("{{changes: [{changes}]}}"))
}

/// Expects one problem, at the word that is given.
fn rejects(yaml: &str, word: &str, message: &str) {
    let problems = Scenario::parse(yaml).expect_err(message);
    let [
        Problem {
            line,
            column,
            message: found,
        },
    ] = &problems[..]
    else {
        panic!("{message}: {problems:?}")
    };
    let line = usize::try_from(*line).expect("a line number") - 1;
    let column = usize::try_from(*column).expect("a column number") - 1;
    let text = yaml.lines().nth(line).unwrap_or_default();
    let at = text.get(column..).unwrap_or_default();
    assert!(at.starts_with(word), "{message}: points at {at:?}");
    assert_eq!(found, message);
}

#[test]
fn reads_changes() {
    let pcf = Scenario::parse(EXAMPLE).unwrap().network.pcf.unwrap();
    let [change] = &pcf.changes[..] else {
        panic!("unexpected {pcf:?}");
    };
    assert_eq!(change.slice, "2".parse().unwrap());
    let millis = Duration::from_millis;
    let times = (change.from, change.until);
    assert_eq!(times, (millis(3500), Some(millis(7500))));
    assert_eq!(change.uplink, BitRate::new(1_000_000));
    assert_eq!(change.downlink, BitRate::new(5_000_000));
    assert_eq!(change.five_qi, FiveQi::new(8));
    assert_eq!(
        Scenario::parse(&with("{}"))
            .unwrap()
            .network
            .pcf
            .unwrap()
            .changes,
        []
    );
}

#[test]
fn sorts_changes_by_time() {
    let text = "{slice: 2, from: 3s, five_qi: 5}, {slice: 1, from: 2s, five_qi: 80}";
    let pcf = Scenario::parse(&changes(text))
        .unwrap()
        .network
        .pcf
        .unwrap();
    let numbers: Vec<_> = pcf.changes.iter().map(|change| change.five_qi).collect();
    assert_eq!(numbers, [FiveQi::new(80), FiveQi::new(5)]);
    assert_eq!(pcf.changes[0].uplink, None);
}

#[test]
fn reads_rates() {
    for (text, rate) in [
        ("1kbps", 1_000),
        ("65535kbps", 65_535_000),
        ("10Mbps", 10_000_000),
        ("3Gbps", 3_000_000_000),
        ("4Tbps", 4_000_000_000_000),
    ] {
        let yaml = changes(&format!("{{slice: 2, from: 1s, uplink: {text}}}"));
        let pcf = Scenario::parse(&yaml).unwrap().network.pcf.unwrap();
        assert_eq!(pcf.changes[0].uplink, BitRate::new(rate), "{text}");
    }
}

#[test]
fn rejects_rates_that_nobody_can_say() {
    let hint =
        "expected a whole number above zero and a unit (kbps, Mbps, Gbps, Tbps), such as 10Mbps";
    for text in [
        "0Mbps", "05Mbps", "Mbps", "5", "5bps", "5mbps", "1.5Mbps", "-1Mbps", "5 Mbps",
    ] {
        let yaml = changes(&format!("{{slice: 2, from: 1s, uplink: '{text}'}}"));
        let message = format!("invalid rate {text:?}, {hint}");
        rejects(&yaml, &format!("'{text}"), &message);
    }
    for text in ["65536kbps", "99999999999999999999Mbps"] {
        let yaml = changes(&format!("{{slice: 2, from: 1s, uplink: {text}}}"));
        let message = format!("the number in {text:?} is above 65535, so use a larger unit");
        rejects(&yaml, text, &message);
    }
    for text in ["5Tbps", "65535Tbps"] {
        let yaml = changes(&format!("{{slice: 2, from: 1s, uplink: {text}}}"));
        rejects(&yaml, text, &format!("rate {text:?} is above 4Tbps"));
    }
}

#[test]
fn rejects_changes_that_make_no_sense() {
    let known = "5, 6, 7, 8, 9, 10, 69, 70, 79, 80";
    let guaranteed =
        |number| format!("no 5QI {number} without a guaranteed rate, expected one of {known}");
    let twice = "slice 2 has another change at that time already, on line 14";
    let nothing = "this changes nothing, so add `uplink`, `downlink` or `five_qi`";
    for (text, word, message) in [
        (
            "{slice: 9, from: 1s, five_qi: 5}",
            "9",
            "the network has no slice 9",
        ),
        ("{slice: 2, from: 1s}", "2", nothing),
        ("{slice: 2, from: 1s, five_qi: 1}", "1}", &guaranteed(1)),
        ("{slice: 2, from: 1s, five_qi: 11}", "11", &guaranteed(11)),
        (
            "{slice: 2, from: 10s, five_qi: 5}",
            "10s",
            "this change never happens, because the run stops first",
        ),
        (
            "{slice: 2, from: 2s, until: 2s, five_qi: 5}",
            "2s, five",
            "`until` has to be later than `from`",
        ),
        (
            "{slice: 2, from: 2s, until: 10s, five_qi: 5}",
            "10s",
            "the run stops first, so leave out the key `until`",
        ),
        (
            "{slice: 2, from: 1s, five_qi: 5}, {slice: 2, from: 2s, uplink: 1Mbps}",
            "2, from: 2s",
            twice,
        ),
        (
            "{slice: 2, from: 2s, five_qi: 5}, {slice: 2, from: 1s, until: 3s, five_qi: 6}",
            "2, from: 1s",
            twice,
        ),
    ] {
        rejects(&changes(text), word, message);
    }
}

#[test]
fn changes_that_do_not_meet_are_fine() {
    for text in [
        "",
        "{slice: 2, from: 1s, until: 3s, five_qi: 5}, {slice: 2, from: 3s, five_qi: 6}",
        "{slice: 2, from: 3s, five_qi: 5}, {slice: 2, from: 1s, until: 3s, five_qi: 6}",
        "{slice: 2, from: 1s, five_qi: 5}, {slice: 1, from: 1s, five_qi: 6}",
    ] {
        assert!(Scenario::parse(&changes(text)).is_ok(), "{text}");
    }
}

fn limits(limits: &str) -> String {
    with(&format!("{{phone_limits: [{limits}]}}"))
}

#[test]
fn reads_and_sorts_limits_of_phones() {
    let text = "{from: 3s, downlink: 2Mbps}, {from: 1s, until: 3s, uplink: 1Mbps}";
    let pcf = Scenario::parse(&limits(text)).unwrap().network.pcf.unwrap();
    assert_eq!(pcf.changes, []);
    let limits = pcf.phone_limits.iter().map(|limit| {
        let times = (limit.from.as_secs(), limit.until.map(|it| it.as_secs()));
        (times, limit.uplink, limit.downlink)
    });
    let expected = [
        ((1, Some(3)), BitRate::new(1_000_000), None),
        ((3, None), None, BitRate::new(2_000_000)),
    ];
    assert_eq!(limits.collect::<Vec<_>>(), expected);
}

#[test]
fn rejects_limits_that_make_no_sense() {
    let twice = "there is another limit at that time already, on line 14";
    for (text, word, message) in [
        (
            "{from: 1s}",
            "1s",
            "this limits nothing, so add `uplink` or `downlink`",
        ),
        (
            "{from: 10s, uplink: 1Mbps}",
            "10s",
            "this limit never happens, because the run stops first",
        ),
        (
            "{from: 2s, until: 2s, uplink: 1Mbps}",
            "2s, uplink",
            "`until` has to be later than `from`",
        ),
        (
            "{from: 1s, uplink: 1Mbps}, {from: 2s, downlink: 1Mbps}",
            "2s, down",
            twice,
        ),
        (
            "{from: 2s, uplink: 1Mbps}, {from: 1s, until: 3s, downlink: 1Mbps}",
            "1s, until",
            twice,
        ),
    ] {
        rejects(&limits(text), word, message);
    }
}

/// A fault can only name a PCF that is there.
#[test]
fn faults_can_name_the_pcf() {
    let faults = "\nfaults:\n  again: {at: 3s, do: restart, node: pcf}\n  \
                  lost: {at: 3s, do: drop, interface: sbi, from: pcf}\n";
    let scenario = Scenario::parse(&format!("{EXAMPLE}{faults}")).unwrap();
    let restart = &scenario.faults["again"];
    assert!(matches!(&restart.kind, FaultKind::Restart(node) if node.as_str() == "pcf"));
    let (before, rest) = EXAMPLE.split_once("  pcf:\n").unwrap();
    let (_, after) = rest.split_once("\ngnbs:").unwrap();
    let without = format!("{before}\ngnbs:{after}{faults}");
    assert_eq!(Scenario::parse(&without).unwrap_err().len(), 2);
}

#[test]
fn the_hash_covers_the_pcf() {
    let hash = |yaml: &str| Scenario::parse(yaml).unwrap().hash();
    let without = with("{}").replace("  pcf: {}\n", "");
    let texts = [
        without,
        with("{}"),
        changes("{slice: 2, from: 1s, five_qi: 5}"),
        changes("{slice: 2, from: 1s, until: 2s, five_qi: 5}"),
        changes("{slice: 2, from: 1s, uplink: 1Mbps}"),
        changes("{slice: 2, from: 1s, downlink: 1Mbps}"),
        limits("{from: 1s, downlink: 1Mbps}"),
        limits("{from: 1s, uplink: 1Mbps}"),
        limits("{from: 1s, until: 2s, uplink: 1Mbps}"),
    ];
    let mut hashes: Vec<_> = texts.iter().map(|yaml| hash(yaml)).collect();
    hashes.sort();
    hashes.dedup();
    assert_eq!(hashes.len(), texts.len());
}
