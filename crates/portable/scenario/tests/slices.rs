//! Tests of slices that go away against `scenarios/slice-outages.yaml`.

use std::num::NonZeroU32;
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
            "`uplink` only belongs to `change_limits`",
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

/// The example whose network has this as `nsacf`.
fn with_nsacf(nsacf: &str) -> String {
    let yaml = include_str!("../../../../scenarios/full-slice.yaml");
    let limits = "  nsacf:\n    slices:\n      \"2\": {phones: 6, sessions: 8}\n";
    assert!(yaml.contains(limits));
    yaml.replace(limits, &format!("  nsacf: {nsacf}\n"))
}

#[test]
fn a_slice_can_have_limits() {
    let limits = |yaml: &str| {
        let scenario = Scenario::parse(yaml).unwrap();
        let slices = scenario.network.nsacf.unwrap().slices.into_iter();
        let slices = slices.map(|(slice, limits)| {
            let limits = [limits.phones, limits.sessions].map(|limit| limit.map(NonZeroU32::get));
            (slice.to_string(), limits)
        });
        slices.collect::<Vec<_>>()
    };
    assert_eq!(
        limits(&with_nsacf(
            "{slices: {\"2\": {phones: 1}, \"1\": {phones: 4000000000, sessions: 3}}}"
        )),
        [
            ("1".to_owned(), [Some(4_000_000_000), Some(3)]),
            ("2".to_owned(), [Some(1), None]),
        ]
    );
}

#[test]
fn rejects_limits_of_slices_that_cannot_be() {
    for (nsacf, expected) in [
        ("{}", "missing field `slices`"),
        ("{slices: {}}", "`slices` needs at least one slice"),
        (
            "{slices: {\"3\": {phones: 1}}}",
            "the network has no slice 3",
        ),
        (
            "{slices: {\"2\": {}}}",
            "the limit of slice 2 needs `phones`, `sessions` or both",
        ),
        (
            "{slices: {\"2\": {phones: 1}, \"02\": {phones: 1}}}",
            "the limit of slice 2 is already on line",
        ),
        ("{slices: {\"2\": {phones: 0}}}", "nonzero"),
        ("{slices: {\"2\": {phones: -1}}}", ""),
        ("{slices: {\"2\": {sessions: 5000000000}}}", ""),
        ("{slices: {\"2\": {sessions: null}}}", ""),
        ("{slices: {\"2\": {phone: 1}}}", "unknown field `phone`"),
    ] {
        let problems = Scenario::parse(&with_nsacf(nsacf)).expect_err(nsacf);
        println!("{nsacf}: {}", problems[0]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].message.contains(expected), "{}", problems[0]);
    }
    // Nobody but the function can have its name then.
    let named = with_nsacf("{slices: {\"2\": {phones: 1}}}").replace("cameras", "nsacf");
    let problems = Scenario::parse(&named).expect_err("a name of its own");
    println!("{}", problems[0]);
}

/// These phones never get their default slice (TS 24.501 §5.5.1.2.4).
#[test]
fn a_hint_says_who_has_to_ask_for_a_counted_slice() {
    let requested = "    requested_slices: [\"2\"]\n";
    let hints = |nsacf: &str, keys: &str| {
        let yaml = with_nsacf(nsacf);
        assert!(yaml.contains(requested));
        let (_, hints) = Scenario::parse_with_hints(&yaml.replace(requested, keys)).unwrap();
        let hints = hints.into_iter().map(|hint| hint.message);
        hints
            .filter(|hint| hint.contains("ask for it"))
            .collect::<Vec<_>>()
    };
    let limited = "{slices: {\"1\": {phones: 1}}}";
    let [hint] = &hints(limited, "")[..] else {
        panic!("not one hint");
    };
    assert!(hint.contains("requested_slices: [\"1\"]"), "{hint}");
    // The network does not have this one, so they get their default slice.
    let unknown = "    requested_slices: [\"3\"]\n";
    assert_eq!(hints(limited, unknown), std::slice::from_ref(hint));
    assert_eq!(hints(limited, requested), Vec::<String>::new());
    assert_eq!(hints(limited, "    slice: \"2\"\n"), Vec::<String>::new());
    assert_eq!(
        hints("{slices: {\"1\": {sessions: 1}}}", ""),
        Vec::<String>::new()
    );
}
