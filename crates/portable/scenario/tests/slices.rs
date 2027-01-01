//! Tests of slices that go away against `scenarios/slice-outages.yaml`.

use std::time::Duration;

use rusty_core_scenario::{Anchor, Problem, Scenario, Span, Step, What, Withdrawal};
use rusty_core_types::collections::BTreeSet;

const EXAMPLE: &str = include_str!("../../../../scenarios/slice-outages.yaml");

/// The example without its own steps for the NSSF, and with these steps instead, one on each line.
fn with(steps: &[&str]) -> String {
    let lines = EXAMPLE
        .lines()
        .filter(|line| !line.contains("do: withdraw_slice"));
    let yaml = lines.collect::<Vec<_>>().join("\n");
    let numbers = 1..;
    let steps = numbers.zip(steps);
    let steps: Vec<_> = steps
        .map(|(number, step)| format!("\n  s{number}: {{who: nssf, do: withdraw_slice, {step}}}"))
        .collect();
    let steps = steps.concat();
    let own = "\ntimeline:";
    assert!(yaml.contains(own), "a timeline");
    yaml.replacen(own, &format!("{own}{steps}"), 1) + "\n"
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

/// What each step with a name like this says.
fn withdrawal<'a>(scenario: &'a Scenario, name: &str) -> (&'a Step, &'a Withdrawal) {
    let step = &scenario.timeline[name];
    let What::WithdrawSlice(withdrawal) = &step.what else {
        panic!("{step:?}")
    };
    (step, withdrawal)
}

#[test]
fn reads_what_goes_away() {
    let scenario = Scenario::parse(EXAMPLE).unwrap();
    assert!(scenario.network.nssf.is_some());
    let seconds = Duration::from_secs;

    let (step, withdrawal) = self::withdrawal(&scenario, "no-slice-3");
    assert_eq!(step.start.from, Anchor::At(Span::fixed(Duration::ZERO)));
    assert_eq!(step.lasts, None);
    assert!(!step.fault);
    assert_eq!(withdrawal.slice, "3".parse().unwrap());
    let areas = BTreeSet::from(["000002".parse().unwrap()]);
    assert_eq!(withdrawal.tracking_areas, Some(areas));

    let (step, withdrawal) = self::withdrawal(&scenario, "no-slice-2");
    assert_eq!(step.start.from, Anchor::At(Span::fixed(seconds(3))));
    assert_eq!(step.lasts, Some(Span::fixed(seconds(4))));
    assert_eq!(withdrawal.slice, "2".parse().unwrap());
    assert_eq!(withdrawal.tracking_areas, None);
}

#[test]
fn steps_that_do_not_meet_are_fine() {
    for steps in [
        &[][..],
        &["slice: 2, at: 1s, for: 2s", "slice: 2, at: 3s"],
        &["slice: 2, at: 3s", "slice: 2, at: 1s, for: 2s"],
        &["slice: 2, at: 1s", "slice: 3, at: 1s"],
        &[
            "slice: 2, at: 1s, tracking_areas: [\"000001\"]",
            "slice: 2, at: 1s, tracking_areas: [\"000002\"]",
        ],
        // While it is away already.
        &["slice: 2, at: 1s, for: 3s", "slice: 2, at: 3s"],
        &[
            "slice: 2, at: 1s, tracking_areas: [\"000001\"]",
            "slice: 2, at: 3s",
        ],
        // Until the end of the run and longer.
        &["slice: 2, at: 3s, for: 10s"],
    ] {
        assert!(Scenario::parse(&with(steps)).is_ok(), "{steps:?}");
    }
}

#[test]
fn rejects_steps_that_make_no_sense() {
    for (steps, word, message) in [
        (&["slice: 9, at: 1s"][..], "9", "the network has no slice 9"),
        (
            &["at: 1s"],
            "withdraw_slice",
            "this step needs the key `slice`",
        ),
        (
            &["slice: 2, at: 10s"],
            "10s",
            "this step never happens, because the run stops first",
        ),
        (
            &["slice: 2, at: 3s, for: 0s"],
            "0s",
            "`for` has to be more than zero",
        ),
        (
            &["slice: 2, at: 3s, uplink: 1Mbps"],
            "1Mbps",
            "`uplink` only belongs to `change_policy` and `change_limits`",
        ),
        (
            &["slice: 2, at: 3s, tracking_areas: []"],
            "[]",
            "for all areas, leave out the key `tracking_areas`",
        ),
        (
            &["slice: 2, at: 3s, tracking_areas: [\"000009\"]"],
            "\"000009\"",
            "no gNB is in tracking area 000009",
        ),
        (
            &["slice: 2, at: 3s, tracking_areas: [\"000001\", \"000001\"]"],
            "\"000001\"]",
            "tracking area 000001 is already on line 41",
        ),
    ] {
        rejects(&with(steps), word, message);
    }
}

#[test]
fn only_an_nssf_that_is_there_can_do_it() {
    let step = "slice: 2, at: 3s";
    rejects(
        &with(&[step]).replace("who: nssf", "who: amf"),
        "amf",
        "only `nssf` can do this",
    );
    rejects(
        &with(&[step]).replace("  nssf: {}\n", ""),
        "nssf",
        "the network has no nssf, so add `nssf: {}` to `network`",
    );
}

#[test]
fn the_hash_covers_the_nssf() {
    let texts = [
        with(&[]).replace("  nssf: {}\n", ""),
        with(&[]),
        with(&["slice: 2, at: 1s"]),
        with(&["slice: 2, at: 1s, for: 1s"]),
        with(&["slice: 2, at: 1s, tracking_areas: [\"000001\"]"]),
    ];
    let hash = |yaml: &String| Scenario::parse(yaml).unwrap().hash();
    let hashes: BTreeSet<_> = texts.iter().map(hash).collect();
    assert_eq!(hashes.len(), texts.len());
}

#[test]
fn other_steps_can_strike_an_nssf_that_is_there() {
    let restart = "\n  a: {at: 1s, do: restart, who: nssf}";
    let drop = "\n  a: {at: 1s, do: drop, who: {interface: sbi, to: nssf}}";
    let add = |yaml: &str, step| yaml.replacen("\ntimeline:", &format!("\ntimeline:{step}"), 1);
    let without = with(&[]).replace("  nssf: {}\n", "");
    for (step, message) in [
        (
            restart,
            "nssf is no gNB or core function, so it cannot restart",
        ),
        (drop, "there is no node named nssf"),
    ] {
        assert!(Scenario::parse(&add(EXAMPLE, step)).is_ok(), "{step}");
        rejects(&add(&without, step), "nssf", message);
    }
}

/// There is only one NSSF, so there are no moments of many for `each_after`.
#[test]
fn a_withdrawal_comes_after_another_as_a_whole() {
    let first = "slice: 1, at: 1s, for: 5s";
    rejects(
        &with(&[first, "slice: 2, each_after: s1, for: 1s"]),
        "s1",
        "`each_after` is for steps of many, each at a moment of their own, so use `after` here",
    );
    let after = with(&[first, "slice: 2, after: s1, for: 1s"]);
    assert!(Scenario::parse(&after).is_ok());
}
