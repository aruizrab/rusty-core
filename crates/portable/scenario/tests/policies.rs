//! Tests of policies that change against `scenarios/policy-changes.yaml`.

use std::time::Duration;

use rusty_core_codec::session::{BitRate, FiveQi};
use rusty_core_scenario::{PolicyChange, Problem, Scenario, What, Who};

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
    assert_eq!((step.at, step.lasts), (millis(3500), Some(millis(4000))));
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
fn reads_rates() {
    for (text, rate) in [
        ("1kbps", 1_000),
        ("65535kbps", 65_535_000),
        ("10Mbps", 10_000_000),
        ("3Gbps", 3_000_000_000),
        ("4Tbps", 4_000_000_000_000),
    ] {
        let yaml = with(&[&format!("slice: 2, at: 1s, uplink: {text}")]);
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
        let yaml = with(&[&format!("slice: 2, at: 1s, uplink: '{text}'")]);
        let message = format!("invalid rate {text:?}, {hint}");
        rejects(&yaml, &format!("'{text}"), &message);
    }
    for text in ["65536kbps", "99999999999999999999Mbps"] {
        let yaml = with(&[&format!("slice: 2, at: 1s, uplink: {text}")]);
        let message = format!("the number in {text:?} is above 65535, so use a larger unit");
        rejects(&yaml, text, &message);
    }
    for text in ["5Tbps", "65535Tbps"] {
        let yaml = with(&[&format!("slice: 2, at: 1s, uplink: {text}")]);
        rejects(&yaml, text, &format!("rate {text:?} is above 4Tbps"));
    }
}

#[test]
fn rejects_changes_that_make_no_sense() {
    let known = "5, 6, 7, 8, 9, 10, 69, 70, 79, 80";
    let guaranteed =
        |number| format!("no 5QI {number} without a guaranteed rate, expected one of {known}");
    let twice = "slice 2 has another change at that time already, on line 38";
    let nothing = "this changes nothing, so add `uplink`, `downlink` or `five_qi`";
    for (steps, word, message) in [
        (
            &["slice: 9, at: 1s, five_qi: 5"][..],
            "9",
            "the network has no slice 9",
        ),
        (
            &["at: 1s, five_qi: 5"],
            "change_policy",
            "this step needs the key `slice`",
        ),
        (&["slice: 2, at: 1s"], "change_policy", nothing),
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
        (
            &[
                "slice: 2, at: 1s, five_qi: 5",
                "slice: 2, at: 2s, uplink: 1Mbps",
            ],
            "2, at: 2s",
            twice,
        ),
        (
            &[
                "slice: 2, at: 2s, five_qi: 5",
                "slice: 2, at: 1s, for: 2s, five_qi: 6",
            ],
            "2, at: 1s",
            twice,
        ),
    ] {
        rejects(&with(steps), word, message);
    }
}

#[test]
fn changes_that_do_not_meet_are_fine() {
    for steps in [
        &[][..],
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
        with(&["slice: 2, at: 1s, uplink: 1Mbps"]),
        with(&["slice: 2, at: 1s, downlink: 1Mbps"]),
    ];
    let mut hashes: Vec<_> = texts.iter().map(|yaml| hash(yaml)).collect();
    hashes.sort();
    hashes.dedup();
    assert_eq!(hashes.len(), texts.len());
}
