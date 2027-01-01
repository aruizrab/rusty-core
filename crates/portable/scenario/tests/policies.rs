//! Tests of policies that change against `scenarios/policy-changes.yaml`.

use std::time::Duration;

use rusty_core_codec::session::{BitRate, FiveQi};
use rusty_core_scenario::{Anchor, PhoneRate, PolicyChange, Problem, Scenario, Span, What, Who};

const EXAMPLE: &str = include_str!("../../../../scenarios/policy-changes.yaml");

/// The example without its own steps for the PCF, and with these steps instead, one on each line.
fn with(steps: &[&str]) -> String {
    let lines = EXAMPLE
        .lines()
        .filter(|line| !line.contains("do: change_policy"));
    let yaml = lines.collect::<Vec<_>>().join("\n");
    let numbers = 1..;
    let steps = numbers.zip(steps);
    let steps: Vec<_> = steps
        .map(|(number, step)| format!("\n  s{number}: {{who: pcf, do: change_policy, {step}}}"))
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

/// The change in the step with this name.
fn change<'a>(scenario: &'a Scenario, name: &str) -> &'a PolicyChange {
    match &scenario.timeline[name].what {
        What::ChangePolicy(change) => change,
        other => panic!("{other:?}"),
    }
}

#[test]
fn reads_changes() {
    let scenario = Scenario::parse(EXAMPLE).unwrap();
    assert!(scenario.network.pcf.is_some());
    let step = &scenario.timeline["limit"];
    let millis = Duration::from_millis;
    assert_eq!(step.start.from, Anchor::At(Span::fixed(millis(3500))));
    assert_eq!(step.lasts, Some(Span::fixed(millis(4000))));
    assert!(!step.fault);
    let change = change(&scenario, "limit");
    assert_eq!(change.slice, "2".parse().unwrap());
    assert_eq!(change.uplink, BitRate::new(1_000_000));
    assert_eq!(change.downlink, BitRate::new(5_000_000));
    assert_eq!(change.five_qi, FiveQi::new(8));

    let scenario = Scenario::parse(&with(&["slice: 2, at: 3s, five_qi: 5"])).unwrap();
    let change = self::change(&scenario, "s1");
    assert_eq!(change.five_qi, FiveQi::new(5));
    assert_eq!((change.uplink, change.downlink), (None, None));
}

#[test]
fn reads_rates_of_phones() {
    let steps = [
        "at: 3s, phone_rate: {downlink: 2Mbps}",
        "at: 1s, for: 2s, phone_rate: {uplink: 1Mbps}",
    ];
    let scenario = Scenario::parse(&with(&steps)).unwrap();
    let rate = |name: &str| match &scenario.timeline[name].what {
        What::ChangePhoneRate(PhoneRate {
            uplink, downlink, ..
        }) => (*uplink, *downlink),
        other => panic!("{other:?}"),
    };
    assert_eq!(rate("s1"), (None, BitRate::new(2_000_000)));
    assert_eq!(rate("s2"), (BitRate::new(1_000_000), None));
    let step = &scenario.timeline["s2"];
    assert_eq!(step.lasts, Some(Span::fixed(Duration::from_secs(2))));
    assert!(!step.fault && !step.interferes());
}

#[test]
fn rejects_rates_of_phones_that_make_no_sense() {
    let alone = "`phone_rate` is about all data sessions of a phone, so it needs a step without \
                 `slice`, `session_rate`, `five_qi`, `serving_priority` and `flows`";
    for (steps, word, message) in [
        (
            &["at: 1s, phone_rate: {}"][..],
            "{}",
            "this changes nothing, so add `uplink` or `downlink`",
        ),
        (
            &["at: 1s, slice: 2, phone_rate: {uplink: 1Mbps}"],
            "{uplink",
            alone,
        ),
        (
            &["at: 1s, session_rate: {uplink: 1Mbps}, phone_rate: {uplink: 1Mbps}"],
            "{uplink",
            alone,
        ),
        (
            &["at: 1s, session_rate: {downlink: 1Mbps}, phone_rate: {uplink: 1Mbps}"],
            "{uplink",
            alone,
        ),
        (
            &["at: 1s, five_qi: 5, phone_rate: {uplink: 1Mbps}"],
            "{uplink",
            alone,
        ),
    ] {
        rejects(&with(steps), word, message);
    }
    let steps = "\ntimeline:\n  x: {at: 3s, do: restart, who: pcf, phone_rate: {uplink: 1Mbps}}";
    let yaml = with(&[]).replacen("\ntimeline:", steps, 1);
    rejects(
        &yaml,
        "{uplink",
        "`phone_rate` only belongs to `change_policy`",
    );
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
        let yaml = with(&[&format!(
            "slice: 2, at: 1s, session_rate: {{uplink: {text}}}"
        )]);
        let scenario = Scenario::parse(&yaml).unwrap();
        assert_eq!(change(&scenario, "s1").uplink, BitRate::new(rate), "{text}");
    }
}

#[test]
fn rejects_rates_that_nobody_can_say() {
    let hint =
        "expected a whole number above zero and a unit (kbps, Mbps, Gbps, Tbps), such as 10Mbps";
    for text in [
        "0Mbps", "05Mbps", "Mbps", "5", "5bps", "5mbps", "1.5Mbps", "-1Mbps", "5 Mbps",
    ] {
        let yaml = with(&[&format!(
            "slice: 2, at: 1s, session_rate: {{uplink: '{text}'}}"
        )]);
        let message = format!("invalid rate {text:?}, {hint}");
        rejects(&yaml, &format!("'{text}"), &message);
    }
    for text in ["65536kbps", "99999999999999999999Mbps"] {
        let yaml = with(&[&format!(
            "slice: 2, at: 1s, session_rate: {{uplink: {text}}}"
        )]);
        let message = format!("the number in {text:?} is above 65535, so use a larger unit");
        rejects(&yaml, text, &message);
    }
    for text in ["5Tbps", "65535Tbps"] {
        let yaml = with(&[&format!(
            "slice: 2, at: 1s, session_rate: {{uplink: {text}}}"
        )]);
        rejects(&yaml, text, &format!("rate {text:?} is above 4Tbps"));
    }
}

#[test]
fn rejects_changes_that_make_no_sense() {
    let known = "5, 6, 7, 8, 9, 10, 69, 70, 79, 80";
    let guaranteed =
        |number| format!("no 5QI {number} without a guaranteed rate, expected one of {known}");
    let nothing =
        "this changes nothing, so add `session_rate`, `five_qi`, `serving_priority` or `flows`";
    for (steps, word, message) in [
        (
            &["slice: 9, at: 1s, five_qi: 5"][..],
            "9",
            "the network has no slice 9",
        ),
        (
            &["at: 1s, five_qi: 5"],
            "change_policy",
            "this step needs the key `slice`, `flows`, or `phone_rate` for whole phones",
        ),
        (&["slice: 2, at: 1s"], "change_policy", nothing),
        (
            &["slice: 2, at: 1s, session_rate: {}"],
            "{}",
            "this changes nothing, so add `uplink` or `downlink`",
        ),
        // As in files for older versions.
        (
            &["slice: 2, at: 1s, uplink: 1Mbps"],
            "1Mbps",
            "`change_policy` has this in `session_rate`, such as `session_rate: {uplink: 10Mbps}`",
        ),
        (
            &["slice: 2, at: 1s, downlink: none, five_qi: 5"],
            "none",
            "`change_policy` has this in `session_rate`, such as `session_rate: {downlink: 10Mbps}`",
        ),
        (&["slice: 2, at: 1s, five_qi: 1"], "1}", &guaranteed(1)),
        (&["slice: 2, at: 1s, five_qi: 11"], "11", &guaranteed(11)),
        (
            &["slice: 2, at: 10s, five_qi: 5"],
            "10s",
            "this step never happens, because the run stops first",
        ),
        (
            &["slice: 2, at: 1s, five_qi: 5, tracking_areas: [\"000001\"]"],
            "[",
            "`tracking_areas` only belongs to `withdraw_slice`",
        ),
    ] {
        rejects(&with(steps), word, message);
    }
}

#[test]
fn a_policy_can_change_several_times() {
    for steps in [
        &[][..],
        &[
            "slice: 2, at: 1s, five_qi: 5",
            "slice: 2, at: 2s, session_rate: {uplink: 1Mbps}",
        ],
        &[
            "slice: 2, at: 2s, five_qi: 5",
            "slice: 2, at: 1s, for: 2s, five_qi: 6",
        ],
        &[
            "slice: 2, at: 1s, for: 2s, five_qi: 5",
            "slice: 2, at: 3s, five_qi: 6",
        ],
        &[
            "slice: 2, at: 3s, five_qi: 5",
            "slice: 2, at: 1s, for: 2s, five_qi: 6",
        ],
        &[
            "slice: 2, at: 1s, five_qi: 5",
            "slice: 1, at: 1s, five_qi: 6",
        ],
        // The newer one counts then.
        &[
            "at: 1s, phone_rate: {uplink: 1Mbps}",
            "at: 2s, phone_rate: {downlink: 1Mbps}",
        ],
        &[
            "at: 1s, for: 2s, phone_rate: {uplink: 1Mbps}",
            "at: 3s, phone_rate: {uplink: 2Mbps}",
            "slice: 1, at: 1s, session_rate: {uplink: 1Mbps}",
        ],
    ] {
        assert!(Scenario::parse(&with(steps)).is_ok(), "{steps:?}");
    }
}

/// A step can only name a PCF that is there.
#[test]
fn other_steps_can_strike_the_pcf() {
    let steps = "\ntimeline:\n  again: {at: 3s, do: restart, who: pcf}\n  \
                 lost: {at: 3s, do: drop, who: {interface: sbi, from: pcf}}";
    let yaml = with(&[]).replacen("\ntimeline:", steps, 1);
    let scenario = Scenario::parse(&yaml).unwrap();
    let restart = &scenario.timeline["again"];
    let pcf = Who::all_of(vec!["pcf".parse().unwrap()]);
    assert_eq!(restart.what, What::Restart(pcf));
    let without = yaml.replace("  pcf: {}\n", "");
    assert_eq!(Scenario::parse(&without).unwrap_err().len(), 2);
}

#[test]
fn the_hash_covers_the_pcf() {
    let hash = |yaml: &str| Scenario::parse(yaml).unwrap().hash();
    let texts = [
        with(&[]).replace("  pcf: {}\n", ""),
        with(&[]),
        with(&["slice: 2, at: 1s, five_qi: 5"]),
        with(&["slice: 2, at: 1s, for: 1s, five_qi: 5"]),
        with(&["slice: 2, at: 1s, session_rate: {uplink: 1Mbps}"]),
        with(&["slice: 2, at: 1s, session_rate: {downlink: 1Mbps}"]),
        with(&["at: 1s, phone_rate: {uplink: 1Mbps}"]),
        with(&["at: 1s, phone_rate: {downlink: 1Mbps}"]),
        with(&["at: 1s, for: 1s, phone_rate: {uplink: 1Mbps}"]),
    ];
    let mut hashes: Vec<_> = texts.iter().map(|yaml| hash(yaml)).collect();
    hashes.sort();
    hashes.dedup();
    assert_eq!(hashes.len(), texts.len());
}
