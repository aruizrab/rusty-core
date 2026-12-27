//! Tests of the section `faults` against `scenarios/two-groups.yaml`.

use std::{collections::BTreeMap, time::Duration};

use rusty_core_scenario::{
    Fault, FaultInterface, FaultKind, MessageEffect, Name, Problem, Scenario, json_schema,
};
use serde_json::Value;

const EXAMPLE: &str = include_str!("../../../../scenarios/two-groups.yaml");

/// The example with these faults, one on each line, in the last lines of the file.
fn written(faults: &[&str]) -> String {
    let faults = faults.iter().map(|fault| format!("\n  {fault}"));
    format!("{EXAMPLE}\nfaults:{}\n", faults.collect::<String>())
}

fn faults(faults: &[&str]) -> BTreeMap<Name, Fault> {
    let scenario = Scenario::parse(&written(faults));
    scenario.expect("a valid scenario").faults
}

fn name(text: &str) -> Name {
    text.parse().expect("a valid name")
}

/// Expects one problem with this fault, at the word that is given.
fn rejects(fault: &str, word: &str, message: &str) {
    let yaml = written(&[&format!("a: {{{fault}}}")]);
    let problems = Scenario::parse(&yaml).expect_err(fault);
    let [
        Problem {
            line,
            column,
            message: found,
        },
    ] = &problems[..]
    else {
        panic!("{fault}: {problems:?}")
    };
    let line = usize::try_from(*line).expect("a line number") - 1;
    let column = usize::try_from(*column).expect("a column number") - 1;
    let text = yaml.lines().nth(line).unwrap_or_default();
    let at = text.get(column..).unwrap_or_default();
    assert!(at.starts_with(word), "{fault}: points at {at:?}");
    assert_eq!(found, message, "{fault}");
}

#[test]
fn reads_faults_in_messages() {
    let found = faults(&[
        "a: {at: 1s, do: drop, interface: n2}",
        "b: {at: 2s, do: delay, by: 5ms, interface: radio, from: sensors-7, to: gnb-1, \
         for: 3s, chance: \"5%\", skip: 3, count: 4}",
        "c: {at: 2s, do: change, interface: n6, from: internet, for: 1000s}",
        "d: {at: 0s, do: duplicate, interface: sbi, from: amf, to: ausf}",
        "e: {at: 0s, do: duplicate, by: 1s, interface: n4}",
    ]);
    let messages = |fault: &str| match &found[fault].kind {
        FaultKind::Messages(messages) => messages.clone(),
        other => panic!("{fault}: {other:?}"),
    };
    let stop = Scenario::parse(EXAMPLE).unwrap().stop.at;

    assert_eq!(found["a"].at, Duration::from_secs(1));
    let a = messages("a");
    assert_eq!(a.effect, MessageEffect::Drop);
    assert_eq!(a.interface, FaultInterface::N2);
    assert_eq!((a.from, a.to), (None, None));
    assert_eq!(
        (a.until, a.chance, a.skip, a.count),
        (stop, 100, None, None)
    );

    let b = messages("b");
    assert_eq!(b.effect, MessageEffect::Delay(Duration::from_millis(5)));
    assert_eq!(b.interface, FaultInterface::Radio);
    assert_eq!(b.from, Some(name("sensors-7")));
    assert_eq!(b.to, Some(name("gnb-1")));
    let until = Duration::from_secs(5);
    assert_eq!((b.until, b.chance), (until, 5));
    assert_eq!((b.skip, b.count), (Some(3), Some(4)));

    let c = messages("c");
    assert_eq!(c.effect, MessageEffect::Change);
    // Nothing happens after the end of the run.
    assert_eq!(c.until, stop);

    let effect = MessageEffect::Duplicate(Duration::ZERO);
    assert_eq!(messages("d").effect, effect);
    let effect = MessageEffect::Duplicate(Duration::from_secs(1));
    assert_eq!(messages("e").effect, effect);
}

#[test]
fn reads_faults_of_nodes() {
    let found = faults(&[
        "a: {at: 1s, do: restart, node: upf}",
        "b: {at: 1s, do: restart, node: gnb-1}",
        "c: {at: 1s, do: disconnect, node: gnb-1}",
    ]);
    let kinds: Vec<_> = found.into_values().map(|fault| fault.kind).collect();
    let expected = [
        FaultKind::Restart(name("upf")),
        FaultKind::Restart(name("gnb-1")),
        FaultKind::Disconnect(name("gnb-1")),
    ];
    assert_eq!(kinds, expected);
}

#[test]
fn rejects_keys_that_are_missing_or_mean_nothing() {
    for (fault, word, message) in [
        (
            "at: 1s, do: drop",
            "drop",
            "this fault needs the key `interface`",
        ),
        (
            "at: 1s, do: delay, interface: n2",
            "delay",
            "this fault needs the key `by`",
        ),
        (
            "at: 1s, do: restart",
            "restart",
            "this fault needs the key `node`",
        ),
        (
            "at: 1s, do: drop, interface: n2, by: 1s",
            "1s",
            "`by` only belongs to `delay` and `duplicate`",
        ),
        (
            "at: 1s, do: drop, interface: n2, node: amf",
            "amf",
            "`node` only belongs to `restart` and `disconnect`",
        ),
        (
            "at: 1s, do: restart, node: amf, interface: n2",
            "n2",
            "`interface` only belongs to `drop`, `delay`, `change` and `duplicate`",
        ),
        (
            "at: 1s, do: restart, node: amf, from: smf",
            "smf",
            "`from` only belongs to `drop`, `delay`, `change` and `duplicate`",
        ),
        (
            "at: 1s, do: restart, node: amf, to: smf",
            "smf",
            "`to` only belongs to `drop`, `delay`, `change` and `duplicate`",
        ),
        (
            "at: 1s, do: disconnect, node: gnb-1, for: 7s",
            "7s",
            "`for` only belongs to `drop`, `delay`, `change` and `duplicate`",
        ),
        (
            "at: 1s, do: disconnect, node: gnb-1, chance: 5%",
            "5%",
            "`chance` only belongs to `drop`, `delay`, `change` and `duplicate`",
        ),
        (
            "at: 1s, do: disconnect, node: gnb-1, count: 9",
            "9",
            "`count` only belongs to `drop`, `delay`, `change` and `duplicate`",
        ),
    ] {
        rejects(fault, word, message);
    }
}

#[test]
fn rejects_faults_that_never_happen() {
    rejects(
        "at: 1000s, do: restart, node: amf",
        "1000s",
        "this fault never happens, because the run stops first",
    );
    for (key, zero) in [
        ("for", "0s"),
        ("chance", "0%"),
        ("count", "0"),
        ("by", "0s"),
    ] {
        let by = if key == "by" { "" } else { ", by: 1s" };
        rejects(
            &format!("at: 1s, do: delay, interface: n2, {key}: {zero}{by}"),
            zero,
            &format!("`{key}` has to be more than zero, or nothing happens"),
        );
    }
    rejects(
        "at: 1s, do: drop, interface: n2, skip: 0",
        "0",
        "`skip` has to be more than zero. Leave it out to let none pass",
    );
}

#[test]
fn rejects_nodes_that_cannot_be_concerned() {
    for (fault, word, message) in [
        (
            "at: 1s, do: disconnect, node: gnb-9",
            "gnb-9",
            "there is no gNB named gnb-9",
        ),
        (
            "at: 1s, do: disconnect, node: amf",
            "amf",
            "there is no gNB named amf",
        ),
        (
            "at: 1s, do: restart, node: sensors-1",
            "sensors-1",
            "sensors-1 is no gNB or core function, so it cannot restart",
        ),
        (
            "at: 1s, do: restart, node: internet",
            "internet",
            "internet is no gNB or core function, so it cannot restart",
        ),
        (
            "at: 1s, do: drop, interface: n2, from: gnb-9",
            "gnb-9",
            "there is no node named gnb-9",
        ),
        (
            "at: 1s, do: drop, interface: n2, to: upf",
            "upf",
            "upf is not on this interface",
        ),
        (
            "at: 1s, do: drop, interface: n4, from: smf, to: smf",
            "smf}",
            "no message goes from such a node to another one here",
        ),
        (
            "at: 1s, do: change, interface: sbi",
            "change",
            "messages on `sbi` have no octets that could change yet",
        ),
    ] {
        rejects(fault, word, message);
    }
}

#[test]
fn every_interface_has_its_ends() {
    for (interface, one, other) in [
        ("radio", "sensors-1", "gnb-1"),
        ("n2", "gnb-1", "amf"),
        ("n3", "gnb-1", "upf"),
        ("n4", "smf", "upf"),
        ("n6", "upf", "internet"),
        ("sbi", "udm", "smf"),
    ] {
        for (from, to) in [(one, other), (other, one)] {
            faults(&[&format!(
                "a: {{at: 1s, do: drop, interface: {interface}, from: {from}, to: {to}}}"
            )]);
        }
    }
}

#[test]
fn hash_covers_faults() {
    let hash = |faults: &[&str]| Scenario::parse(&written(faults)).unwrap().hash();
    let fault = "a: {at: 1s, do: drop, interface: n2}";
    let hashes = [
        Scenario::parse(EXAMPLE).unwrap().hash(),
        hash(&[fault]),
        hash(&["b: {at: 1s, do: drop, interface: n2}"]),
        hash(&["a: {at: 2s, do: drop, interface: n2}"]),
        hash(&["a: {at: 1s, do: change, interface: n2}"]),
        hash(&["a: {at: 1s, do: drop, interface: n3}"]),
        hash(&["a: {at: 1s, do: drop, interface: n2, from: amf}"]),
        hash(&["a: {at: 1s, do: drop, interface: n2, to: amf}"]),
        hash(&["a: {at: 1s, do: drop, interface: n2, for: 1s}"]),
        hash(&["a: {at: 1s, do: drop, interface: n2, chance: 9%}"]),
        hash(&["a: {at: 1s, do: drop, interface: n2, count: 1}"]),
        hash(&["a: {at: 1s, do: restart, node: amf}"]),
        hash(&["a: {at: 1s, do: restart, node: gnb-1}"]),
        hash(&["a: {at: 1s, do: disconnect, node: gnb-1}"]),
    ];
    for (index, one) in hashes.iter().enumerate() {
        assert!(!hashes[..index].contains(one), "{index}");
    }

    let spelled_out = "a: {chance: 100%, at: 1000ms, interface: n2, do: drop}";
    assert_eq!(hash(&[spelled_out]), hash(&[fault]));
    let copy = "a: {at: 1s, do: duplicate, interface: n2}";
    let spelled_out = "a: {at: 1s, do: duplicate, interface: n2, by: 0s}";
    assert_eq!(hash(&[spelled_out]), hash(&[copy]));
}

/// A tool may write the defaults of the schema into a file.
#[test]
fn the_default_in_the_schema_is_real() {
    let schema: Value = serde_json::from_str(&json_schema()).unwrap();
    let properties = schema["$defs"]["FaultFile"]["properties"].as_object();
    let defaults: Vec<_> = properties
        .expect("the keys of a fault")
        .iter()
        .filter_map(|(key, value)| Some((key.as_str(), value.get("default")?.as_str()?)))
        .collect();
    assert_eq!(defaults, [("chance", "100%")]);
}
