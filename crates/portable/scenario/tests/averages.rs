//! Reading of steps that keep an average number of phones or gNBs online.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_scenario::{Growth, OpenScenario, Part, Scenario, What};

const TOWN: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs:
  mast: {id: 000001/24, tracking_area: "000001"}
  hill: {id: 000002/24, tracking_area: "000001"}
gnb_groups:
  street: {count: 10, first_id: 000101/24, tracking_area: "000001"}
  harbor: {count: 10, first_id: 000201/24, tracking_area: "000001"}
phones:
  phone-1: {supi: imsi-999700000000001, gnb: mast}
groups:
  homes: {count: 200, first_supi: imsi-999700000100001, gnbs: [mast]}
  shops: {count: 100, first_supi: imsi-999700000200001, gnbs: [street], open_session_after: 1s}
capture: {interfaces: []}
stop: {at: 10h}
timeline:
"#;

const KEEP: &str = "do: keep_online, average: \"30%\", stay: 1h";

/// The town with these steps, one in each line.
fn town(steps: &[&str]) -> String {
    let steps = steps.iter().map(|step| format!("  {step}\n"));
    format!("{TOWN}{}", steps.collect::<String>())
}

/// What is wrong with these steps, and what the place in the file starts with.
fn problems(steps: &[&str]) -> Vec<(String, String)> {
    let yaml = town(steps);
    let problems = Scenario::parse(&yaml).err().unwrap_or_default();
    let place = |line: u64, column: u64| {
        let line = yaml
            .lines()
            .nth(usize::try_from(line).unwrap() - 1)
            .unwrap();
        line[usize::try_from(column).unwrap() - 1..].to_owned()
    };
    let problems = problems.into_iter();
    problems
        .map(|problem| (place(problem.line, problem.column), problem.message))
        .collect()
}

/// Expects one problem with these steps, at a place that starts with `at`.
fn rejects(steps: &[&str], at: &str, message: &str) {
    let found = problems(steps);
    let [(place, found)] = &found[..] else {
        panic!("{steps:?}: {found:?}");
    };
    assert!(place.starts_with(at), "{steps:?}: {place}");
    assert_eq!(found, message, "{steps:?}");
}

fn accepts(steps: &[&str]) {
    assert_eq!(problems(steps), [], "{steps:?}");
}

#[test]
fn reads_an_average() {
    let scenario = Scenario::parse(&town(&[
        "a: {at: 0s, who: homes, do: keep_online, average: 50, stay: 20min}",
        "b: {at: 1h, who: [homes], do: keep_online, average: {from: \"80%\", to: \"90%\"}, stay: 1h, abrupt: \"5%\", ramp: 2h, every: 4h}",
        "c: {at: 0s, who: [street, harbor], do: keep_online, average: \"100%\", stay: 1h, abrupt: \"5%\"}",
    ]))
    .unwrap();
    let steps = scenario.timeline.values().map(|step| {
        let What::KeepOnline(average) = &step.what else {
            panic!("{step:?}");
        };
        assert!(!step.fault);
        (
            average.from,
            average.to,
            average.stay.as_secs() / 60,
            average.abrupt,
            average.ramp.as_secs() / 60,
            average.are_gnbs,
            step.interferes(),
        )
    });
    let expected = [
        (Part::Count(50), Part::Count(50), 20, 0, 0, false, false),
        (Part::Share(80), Part::Share(90), 60, 5, 120, false, false),
        (Part::Share(100), Part::Share(100), 60, 5, 0, true, true),
    ];
    assert_eq!(steps.collect::<Vec<_>>(), expected);
}

#[test]
fn draws_an_average_from_a_range() {
    let mut found = rusty_core_types::collections::BTreeSet::new();
    for round in 1..200 {
        let Part::Share(share) = Part::Share(80).draw(Part::Share(85), 1, "day", round) else {
            panic!("a share gives a share");
        };
        found.insert(share);
    }
    assert!(found.into_iter().eq(80..=85));
    assert_eq!(
        Part::Count(7).draw(Part::Count(7), 1, "day", 1),
        Part::Count(7)
    );
}

#[test]
fn rejects_an_average_that_is_none() {
    let expected = "expected a share such as 30%, a whole number such as 200, or a range such as {from: 20%, to: 40%}";
    let share = "invalid share \"a lot\", expected a whole number from 0 to 100 and a percent sign, such as 10%";
    for (average, at, message) in [
        ("1.5", "1.5", expected),
        ("-3", "-3", expected),
        ("true", "true", expected),
        ("[1, 2]", "[1", expected),
        ("4294967296", "4294967296", expected),
        ("a lot", "a lot", share),
        ("201", "201", "there are only 200 of them"),
        ("{from: 10, to: 201}", "{from", "there are only 200 of them"),
        ("{from: 10}", "{from", "a range needs both `from` and `to`"),
        (
            "{from: 10, to: 10}",
            "{from",
            "`from` has to be less than `to`",
        ),
        (
            "{from: \"20%\", to: \"10%\"}",
            "{from",
            "`from` has to be less than `to`",
        ),
        (
            "{from: \"20%\", to: 100}",
            "{from",
            "`from` and `to` have to be both shares, or both numbers",
        ),
        ("{from: 1, to: {}}", "{}", expected),
        (
            "{of: 3}",
            "3",
            "unknown field `of`, expected one of `from`, `to`",
        ),
    ] {
        let step =
            format!("a: {{at: 0s, who: homes, do: keep_online, stay: 1h, average: {average}}}");
        rejects(&[&step], at, message);
    }
    for average in ["0", "\"0%\"", "200", "\"100%\"", "{from: 0, to: 200}"] {
        accepts(&[&format!(
            "a: {{at: 0s, who: homes, do: keep_online, stay: 1h, average: {average}}}"
        )]);
    }
}

#[test]
fn rejects_keys_that_are_missing_or_mean_nothing() {
    rejects(
        &["a: {at: 0s, who: homes, do: keep_online, stay: 1h}"],
        "keep_online",
        "this step needs the key `average`",
    );
    rejects(
        &["a: {at: 0s, who: homes, do: keep_online, average: 3}"],
        "keep_online",
        "this step needs the key `stay`",
    );
    for (key, value) in [
        ("average", "3"),
        ("stay", "3s"),
        ("abrupt", "\"3%\""),
        ("ramp", "3s"),
    ] {
        rejects(
            &[&format!(
                "a: {{at: 0s, who: homes, do: register, {key}: {value}}}"
            )],
            value,
            &format!("`{key}` only belongs to `keep_online`"),
        );
    }
    let many = "only belongs to what phones do, and to `restart`, `disconnect`, `fail`, `switch_on` and `switch_off`. For `keep_online`, there is `ramp`";
    let ending = "only belongs to `vanish`, `change_traffic`, `fail`, `disconnect`, `switch_on` and `switch_off` of gNBs, `drop`, `delay`, `change`, `duplicate`, `withdraw_slice`, `change_policy` and `change_limits`";
    for (key, value, message) in [
        ("over", "3s", many),
        ("gap", "3s", many),
        ("stages", "[{share: \"50%\"}]", many),
        ("for", "3s", ending),
    ] {
        for who in ["homes", "street"] {
            rejects(
                &[&format!(
                    "a: {{at: 0s, who: {who}, {KEEP}, {key}: {value}}}"
                )],
                value,
                &format!("`{key}` {message}"),
            );
        }
    }
    for key in ["stay", "ramp"] {
        let step =
            format!("a: {{at: 0s, who: homes, do: keep_online, average: 3, stay: 1h, {key}: 0s}}");
        let step = if key == "stay" {
            step.replace("stay: 1h, ", "")
        } else {
            step
        };
        rejects(&[&step], "0s", &format!("`{key}` has to be more than zero"));
    }
    rejects(
        &[&format!(
            "a: {{at: 0s, who: homes, {KEEP}, ramp: 2h, every: 1h}}"
        )],
        "1h",
        "`ramp` cannot take longer than `every`, or rounds would overlap",
    );
}

#[test]
fn an_average_is_for_whole_groups() {
    let whole = "an average is for whole groups, of phones or of gNBs, so write their names here";
    for who in [
        "phone-1",
        "homes-3",
        "mast",
        "street-3",
        "[homes, shops-1]",
        "{of: homes, share: \"50%\"}",
        "{of: homes}",
    ] {
        rejects(&[&format!("a: {{at: 0s, who: {who}, {KEEP}}}")], who, whole);
    }
    rejects(
        &[&format!("a: {{at: 0s, who: [homes, street], {KEEP}}}")],
        "street",
        "street is no phone or group of phones",
    );
    rejects(
        &[&format!("a: {{at: 0s, who: amf, {KEEP}}}")],
        "amf",
        "amf is no phone or group of phones",
    );
    rejects(
        &[&format!("a: {{at: 0s, who: nobody, {KEEP}}}")],
        "nobody",
        "there is no phone or group named nobody",
    );
    rejects(
        &[&format!("a: {{at: 0s, {KEEP}}}")],
        "keep_online",
        "this step needs the key `who`",
    );
    rejects(
        &[
            "a: {at: 0s, who: homes, do: register}",
            &format!("b: {{each_after: a, {KEEP}}}"),
        ],
        "a,",
        "an average begins for everybody at once, so use `after` or `with` here",
    );
}

#[test]
fn two_averages_are_for_the_same_groups() {
    let first = format!("a: {{at: 0s, who: [homes, shops], {KEEP}}}");
    accepts(&[
        &first,
        &format!("b: {{at: 1h, who: [shops, homes], {KEEP}}}"),
    ]);
    accepts(&[
        &format!("a: {{at: 0s, who: homes, {KEEP}}}"),
        &format!("b: {{at: 0s, who: shops, {KEEP}}}"),
    ]);
    rejects(
        &[&first, &format!("b: {{at: 1h, who: shops, {KEEP}}}")],
        "shops",
        "a keeps an average for some of these. A new average has to be for the same groups",
    );
}

/// An average would quietly bring back what such a step changes.
#[test]
fn rejects_steps_against_an_average() {
    let life = &*format!("a: {{at: 0s, who: [homes, shops], {KEEP}}}");
    let cells = &*format!("a: {{at: 0s, who: [street, harbor], {KEEP}}}");
    let why = |of: &str, or: &str| {
        format!(
            "a keeps an average of {of}, which would soon undo this. Change the average instead{or}"
        )
    };
    let or = ", or say with `for` how long this lasts";
    for (first, who, word, of, or) in [
        (life, "homes", "register", "homes", ""),
        (life, "homes-7", "deregister", "homes", ""),
        (life, "{of: shops, count: 3}", "switch_off", "shops", ""),
        (life, "shops", "vanish", "shops", or),
        (life, "shops", "network_deregister", "shops", ""),
        (life, "{at_gnb: street-3}", "vanish", "shops", or),
        (life, "{at_gnb: street}", "deregister", "shops", ""),
        (life, "{at_gnb: mast}", "deregister", "homes", ""),
        (cells, "street", "switch_off", "street", or),
        (cells, "harbor-2", "switch_on", "harbor", or),
        (cells, "[mast, harbor-2]", "fail", "harbor", or),
    ] {
        let step = format!("b: {{at: 1h, who: {who}, do: {word}}}");
        rejects(&[first, &step], word, &why(of, or));
        if !or.is_empty() {
            accepts(&[
                first,
                &format!("b: {{at: 1h, who: {who}, do: {word}, for: 1min}}"),
            ]);
        }
    }
    for step in [
        "b: {at: 1h, who: phone-1, do: register}",
        "b: {at: 1h, who: {at_gnb: hill}, do: deregister}",
        "b: {at: 1h, who: homes, do: ping}",
        "b: {at: 1h, who: shops, do: close_session}",
        "b: {at: 1h, who: homes, do: flood, every: 1s, times: 9}",
        "b: {at: 1h, who: street, do: fail}",
        "b: {at: 1h, who: street, do: switch_off}",
    ] {
        accepts(&[life, step]);
    }
    for word in ["disconnect", "restart"] {
        accepts(&[cells, &format!("b: {{at: 1h, who: street-1, do: {word}}}")]);
    }
}

/// What a member does before its average is what `validate` finds otherwise too.
#[test]
fn phones_are_there_only_with_their_average() {
    rejects(
        &[
            "a: {at: 1h, who: homes, do: keep_online, average: 3, stay: 1h}",
            "b: {at: 1s, who: homes, do: vanish, for: 1s}",
        ],
        "vanish",
        "homes has no registration left that this step could end",
    );
}

#[test]
fn a_ramp_belongs_to_the_step() {
    let ramp = format!("a: {{at: 1h, who: homes, {KEEP}, ramp: 2h}}");
    let scenario = Scenario::parse(&town(&[
        &ramp,
        "b: {after: a, wait: 1h, who: phone-1, do: register}",
    ]));
    assert!(scenario.is_ok());
    rejects(
        &[&ramp, "b: {after: a, wait: 7h, who: phone-1, do: register}"],
        "a,",
        "this step never happens, because the run stops first",
    );
    // It gets as far as the run goes.
    accepts(&[&format!("a: {{at: 1h, who: homes, {KEEP}, ramp: 20h}}")]);
}

/// A run in which many come and go often is as large as one with as many steps.
#[test]
fn counts_how_often_somebody_comes() {
    let steps = |step: &str| Growth::start(&town(&[step])).unwrap().size().phone_steps;
    // 60 of 200 are there, and are so 10 times. Everybody can change sides at the start.
    let keep = |who, more: &str| format!("a: {{at: 0s, who: {who}, {KEEP}{more}}}");
    assert_eq!(steps(&keep("homes", "")), 200 + 60 * 10 * 2);
    // They also open a session each time.
    assert_eq!(steps(&keep("shops", "")), 200 + 30 * 10 * 3);
    assert_eq!(steps(&keep("homes", ", every: 1h")), 200 * 10 + 60 * 10 * 2);
    assert_eq!(steps(&keep("street", "")), 3 * 10 * 2);
    let short = "a: {at: 0s, who: homes, do: keep_online, average: 100, stay: 1ns}";
    assert_eq!(
        steps(short),
        200 + 200 * u64::try_from(Duration::from_hours(10).as_nanos()).unwrap()
    );
}

/// Nobody can change what a run has already, so the message is about what is new.
#[test]
fn says_what_in_a_run_is_in_the_way_of_a_new_average() {
    let run = town(&[
        "m: {at: 0s, who: homes, do: register}",
        &format!("n: {{at: 0s, who: [street, harbor], {KEEP}}}"),
    ]);
    let run = OpenScenario::parse(&run).unwrap();
    let add = |who: &str| {
        let piece = format!("# comment\n\ntimeline:\n  a: {{at: 0s, who: {who}, {KEEP}}}\n");
        let result = run.add(&piece, Duration::from_hours(1));
        let problems = result.err().unwrap_or_default().into_iter();
        let problems = problems.map(|problem| (problem.line, problem.column, problem.message));
        problems.collect::<Vec<_>>()
    };

    assert_eq!(add("shops"), []);
    assert_eq!(
        add("homes"),
        [(
            4,
            20,
            "the step m of the run makes some of homes come or go, so these cannot get an average \
             any more"
                .to_owned()
        )]
    );
    assert_eq!(
        add("street"),
        [(
            4,
            20,
            "n keeps an average for some of these. A new average has to be for the same groups"
                .to_owned()
        )]
    );
}
