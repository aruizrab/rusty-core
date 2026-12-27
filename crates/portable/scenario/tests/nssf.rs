//! Tests of the key `nssf` against `scenarios/slice-outages.yaml`.

use std::time::Duration;

use rusty_core_scenario::{FaultKind, Problem, Scenario};

const EXAMPLE: &str = include_str!("../../../../scenarios/slice-outages.yaml");

/// The example with this section, on one line.
fn with(nssf: &str) -> String {
    let (before, rest) = EXAMPLE.split_once("  nssf:\n").expect("an NSSF");
    let (_, after) = rest.split_once("\ngnbs:").expect("a section `gnbs`");
    format!("{before}  nssf: {nssf}\n\ngnbs:{after}")
}

fn outages(outages: &str) -> String {
    with(&format!("{{outages: [{outages}]}}"))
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
fn reads_outages() {
    let scenario = Scenario::parse(EXAMPLE).unwrap();
    let nssf = scenario.network.nssf.unwrap();
    // Sorted by time, whatever the order in the file.
    let [first, second] = &nssf.outages[..] else {
        panic!("unexpected {nssf:?}");
    };
    assert_eq!(first.slice, "3".parse().unwrap());
    assert_eq!((first.from, first.until), (Duration::ZERO, None));
    let areas = first.tracking_areas.as_ref().unwrap();
    assert!(areas.iter().eq(["000002".parse().as_ref().unwrap()]));
    assert_eq!(second.slice, "2".parse().unwrap());
    let seconds = Duration::from_secs;
    assert_eq!((second.from, second.until), (seconds(3), Some(seconds(7))));
    assert_eq!(second.tracking_areas, None);
}

#[test]
fn outages_that_do_not_meet_are_fine() {
    for text in [
        "",
        "{slice: 2, from: 1s, until: 3s}, {slice: 2, from: 3s}",
        "{slice: 2, from: 3s}, {slice: 2, from: 1s, until: 3s}",
        "{slice: 2, from: 1s}, {slice: 3, from: 1s}",
        "{slice: 2, from: 1s, tracking_areas: [\"000001\"]}, \
         {slice: 2, from: 1s, tracking_areas: [\"000002\"]}",
    ] {
        assert!(Scenario::parse(&outages(text)).is_ok(), "{text}");
    }
    let none = Scenario::parse(&with("{}")).unwrap().network.nssf;
    assert_eq!(none.unwrap().outages, []);
}

#[test]
fn rejects_outages_that_make_no_sense() {
    let away = "slice 2 is already away then, because of the outage on line 14";
    for (outage, word, message) in [
        ("{slice: 9, from: 1s}", "9", "the network has no slice 9"),
        (
            "{slice: 2, from: 10s}",
            "10s",
            "this outage never happens, because the run stops first",
        ),
        (
            "{slice: 2, from: 3s, until: 3s}",
            "3s}",
            "`until` has to be later than `from`",
        ),
        (
            "{slice: 2, from: 3s, until: 10s}",
            "10s",
            "the run stops first, so leave out the key `until`",
        ),
        (
            "{slice: 2, from: 3s, tracking_areas: []}",
            "[]",
            "for all areas, leave out the key `tracking_areas`",
        ),
        (
            "{slice: 2, from: 3s, tracking_areas: [\"000009\"]}",
            "\"000009\"",
            "no gNB is in tracking area 000009",
        ),
        (
            "{slice: 2, from: 3s, tracking_areas: [\"000001\", \"000001\"]}",
            "\"000001\"]",
            "tracking area 000001 is already on line 14",
        ),
        (
            "{slice: 2, from: 1s, until: 4s}, {slice: 2, from: 3s}",
            "2, from: 3s",
            away,
        ),
        (
            "{slice: 2, from: 3s}, {slice: 2, from: 1s, until: 4s}",
            "2, from: 1s",
            away,
        ),
        (
            "{slice: 2, from: 1s, tracking_areas: [\"000001\"]}, {slice: 2, from: 3s}",
            "2, from: 3s",
            away,
        ),
    ] {
        rejects(&outages(outage), word, message);
    }
}

#[test]
fn the_hash_covers_the_nssf() {
    let hash = |yaml: &str| Scenario::parse(yaml).unwrap().hash();
    let without = with("{}").replace("  nssf: {}\n", "");
    let texts = [
        without,
        with("{}"),
        outages("{slice: 2, from: 1s}"),
        outages("{slice: 2, from: 1s, until: 2s}"),
        outages("{slice: 2, from: 1s, tracking_areas: [\"000001\"]}"),
    ];
    let mut hashes: Vec<_> = texts.iter().map(|yaml| hash(yaml)).collect();
    hashes.sort();
    hashes.dedup();
    assert_eq!(hashes.len(), texts.len());
}

#[test]
fn faults_can_strike_an_nssf_that_is_there() {
    let restart = "\nfaults: {a: {at: 1s, do: restart, node: nssf}}\n";
    let drop = "\nfaults: {a: {at: 1s, do: drop, interface: sbi, to: nssf}}\n";
    let scenario = Scenario::parse(&format!("{EXAMPLE}{restart}")).unwrap();
    let mut faults = scenario.faults.values();
    assert!(matches!(
        faults.next().map(|fault| &fault.kind),
        Some(FaultKind::Restart { .. })
    ));
    assert!(Scenario::parse(&format!("{EXAMPLE}{drop}")).is_ok());

    let without = with("{}").replace("  nssf: {}\n", "");
    rejects(
        &format!("{without}{restart}"),
        "nssf",
        "nssf is no gNB or core function, so it cannot restart",
    );
    rejects(
        &format!("{without}{drop}"),
        "nssf",
        "there is no node named nssf",
    );
}
