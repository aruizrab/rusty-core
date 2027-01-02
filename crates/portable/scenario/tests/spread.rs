//! Tests of who does a step and how it spreads, against `scenarios/two-groups.yaml`, where 20
//! `people` and 30 `sensors` have two gNBs.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_scenario::{Action, Name, Part, Scenario, Span, Spread, Step, What, Who};

const EXAMPLE: &str = include_str!("../../../../scenarios/two-groups.yaml");

/// The example with these steps, one on each line, before its own.
fn written(steps: &[&str]) -> String {
    let steps = steps.iter().map(|step| format!("\n  {step}"));
    let steps = format!("\ntimeline:{}\n", steps.collect::<String>());
    EXAMPLE.replacen("\ntimeline:\n", &steps, 1)
}

/// The step `a`, which has these keys.
fn step(keys: &str) -> Step {
    let yaml = written(&[&format!("a: {{{keys}}}")]);
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|error| panic!("{keys}: {error:?}"));
    scenario.timeline["a"].clone()
}

fn who(keys: &str) -> Who {
    match step(&format!("at: 9s, do: ping, who: {keys}")).what {
        What::Phones { who, .. } => who,
        other => panic!("{other:?}"),
    }
}

fn names(names: &[&str]) -> Vec<Name> {
    names.iter().map(|name| name.parse().unwrap()).collect()
}

/// Expects these problems, each at the word before it.
fn rejects(steps: &[&str], expected: &[(&str, &str)]) {
    let yaml = written(steps);
    let problems = Scenario::parse(&yaml).expect_err(&format!("{steps:?}"));
    assert_eq!(problems.len(), expected.len(), "{steps:?}: {problems:?}");
    for (problem, (word, message)) in problems.iter().zip(expected) {
        assert_eq!(problem.message, *message, "{steps:?}");
        let line = usize::try_from(problem.line).unwrap() - 1;
        let column = usize::try_from(problem.column).unwrap() - 1;
        let at = &yaml.lines().nth(line).unwrap()[column..];
        assert!(at.starts_with(word), "{steps:?}: points at {at:?}");
    }
}

#[test]
fn a_step_is_for_one_or_for_several() {
    assert_eq!(who("people-3").of, names(&["people-3"]));
    assert_eq!(who("people").of, names(&["people"]));
    // In the order in which they queue.
    let several = who("[sensors, people-3]");
    assert_eq!(several, Who::all_of(names(&["sensors", "people-3"])));

    let gnbs = step("at: 9s, do: disconnect, who: [gnb-2, gnb-1], gap: 100ms");
    let all = Who::all_of(names(&["gnb-2", "gnb-1"]));
    assert_eq!(gnbs.what, What::Disconnect(all));
    assert_eq!(gnbs.spread, Spread::Gap(Duration::from_millis(100)));
    let both = step("at: 9s, do: restart, who: [amf, gnb-1], over: 500ms");
    let all = Who::all_of(names(&["amf", "gnb-1"]));
    assert_eq!(both.what, What::Restart(all));
}

#[test]
fn a_step_can_choose_some_of_many() {
    let share = who("{of: people, share: \"80%\"}");
    assert_eq!(share.of, names(&["people"]));
    assert_eq!(share.part, Some(Part::Share(80)));
    let count = who("{count: 3, of: [people, sensors]}");
    assert_eq!(count.of, names(&["people", "sensors"]));
    assert_eq!(count.part, Some(Part::Count(3)));

    let there = who("{at_gnb: gnb-1}");
    assert_eq!((there.of.len(), there.at_gnb), (0, names(&["gnb-1"])));
    let there = who("{at_gnb: [gnb-2, gnb-1], of: people, share: \"5%\"}");
    // Their order means nothing.
    assert_eq!(there.at_gnb, names(&["gnb-1", "gnb-2"]));
    assert_eq!(there.of, names(&["people"]));

    let begun = who("{step: sensors-start}");
    assert_eq!(begun.step, Some("sensors-start".parse().unwrap()));
    assert_eq!(begun.of, []);
    let others = who("{of: people, except: people-arrive}");
    assert_eq!(others.except, Some("people-arrive".parse().unwrap()));
}

#[test]
fn a_step_can_have_stages() {
    let step = step(
        "at: 3s, who: people, do: flood, stages: [{share: \"1%\"}, \
         {share: \"10%\", wait: 1s, over: 1s}, {share: \"100%\", wait: 2s, gap: 100ms}]",
    );
    let stages = step.stages.iter();
    let stages: Vec<_> = stages
        .map(|stage| (stage.until, stage.wait.from.as_secs(), stage.spread))
        .collect();
    let expected = [
        (Part::Share(1), 0, Spread::Together),
        (Part::Share(10), 1, Spread::Over(Duration::from_secs(1))),
        (Part::Share(100), 2, Spread::Gap(Duration::from_millis(100))),
    ];
    assert_eq!(stages, expected);
}

#[test]
fn every_step_can_repeat() {
    for (keys, times) in [
        ("who: people, do: ping, every: 1s", None),
        ("who: people, do: ping, every: 1s, times: 2", Some(2)),
        ("who: gnb-1, do: restart, every: 1s", None),
        ("who: {interface: n2}, do: drop, for: 1s, every: 1s", None),
    ] {
        let repeat = step(&format!("at: 5s, {keys}")).repeat;
        let repeat = repeat.map(|repeat| (repeat.every, repeat.times));
        assert_eq!(repeat, Some((Duration::from_secs(1), times)), "{keys}");
    }
    // Such a phone repeats by itself, so nothing else has to.
    let misbehaves = step("at: 5s, who: people, do: flood, every: 1s, times: 2");
    assert_eq!(misbehaves.repeat, None);
}

#[test]
fn rejects_names_that_do_not_fit() {
    for (who, word, message) in [
        ("[]", "[]", "this list needs at least one name"),
        (
            "[people, gnb-1]",
            "gnb-1",
            "gnb-1 is no phone or group of phones",
        ),
        (
            "[people, sensors, people]",
            "people]",
            "people is already on line 42",
        ),
        (
            "[people-3, people]",
            "people-3",
            "people-3 is in one of these groups already",
        ),
        (
            "{of: gnb-1}",
            "gnb-1",
            "gnb-1 is no phone or group of phones",
        ),
        ("{at_gnb: people}", "people", "there is no gNB named people"),
        (
            "{share: \"10%\"}",
            "{share",
            "this does not say whom to choose from, so add `of`, `profile`, `contract`, `at_gnb` or `step`",
        ),
        (
            "{}",
            "{}",
            "this does not say whom to choose from, so add `of`, `profile`, `contract`, `at_gnb` or `step`",
        ),
        (
            "{step: people-arrive, except: people-arrive}",
            "people-arrive}",
            "nobody has begun people-arrive and also has not",
        ),
        (
            "{step: nothing}",
            "nothing",
            "there is no step named nothing",
        ),
        (
            "{step: a}",
            "a}",
            "a step cannot ask who has begun it itself",
        ),
        (
            "{step: z}",
            "z}",
            "nobody has begun z by then. Steps at the same moment happen in the order of their \
             names",
        ),
        (
            "{step: cut}",
            "cut",
            "nobody who can do this step can have begun cut",
        ),
        (
            "{step: link}",
            "link",
            "nobody who can do this step can have begun link",
        ),
    ] {
        let a = format!("a: {{at: 9s, do: ping, who: {who}}}");
        let others = [
            "cut: {at: 8s, do: disconnect, who: gnb-1}",
            "link: {at: 8s, do: drop, who: {interface: n2}}",
            "z: {at: 9s, do: ping, who: people}",
        ];
        let steps = [&[&*a][..], &others].concat();
        let line = written(&steps)
            .lines()
            .position(|line| line.contains("a: {at"));
        let message = message.replace("line 42", &format!("line {}", line.unwrap() + 1));
        rejects(&steps, &[(word, &message)]);
    }
    // Whoever is left does not matter, so that step can come later.
    let except = "a: {at: 9s, do: ping, who: {of: people, except: z}}";
    let z = "z: {at: 9s, do: ping, who: people}";
    assert!(Scenario::parse(&written(&[except, z])).is_ok());
}

#[test]
fn rejects_parts_that_cannot_be() {
    let one = "there is only one to choose from, who cannot do a share of it";
    for (who, word, message) in [
        ("{of: people-1, share: \"50%\"}", "\"50%\"", one),
        ("{of: [people-1], share: \"50%\"}", "\"50%\"", one),
        (
            "{of: people, share: \"0%\"}",
            "\"0%\"",
            "`share` has to be more than zero, or nothing happens",
        ),
        (
            "{of: people, count: 0}",
            "0}",
            "`count` has to be more than zero, or nothing happens",
        ),
        (
            "{of: people, count: 21}",
            "21",
            "there are only 20 to choose from",
        ),
        (
            "{of: people, share: \"5%\", count: 2}",
            "\"5%\"",
            "`share` and `count` exclude each other",
        ),
    ] {
        let step = format!("a: {{at: 9s, do: ping, who: {who}}}");
        rejects(&[&step], &[(word, message)]);
    }
    let only = "a: {at: 9s, do: withdraw_slice, slice: 1, who: {of: nssf}}";
    let message = "this step is for one function, so write its name here";
    rejects(&[only], &[("{of", message)]);
    let first = "a: {at: 8s, do: restart, who: [gnb-1, amf]}";
    let again = "b: {at: 9s, do: restart, who: {step: a}}";
    let message = "only phones can be chosen without `of`, so say there which gNBs or \
                   core functions to choose from";
    rejects(&[first, again], &[("{step: a}", message)]);
    let again = "b: {at: 9s, do: restart, who: {of: [gnb-1, amf], step: a}}";
    assert!(Scenario::parse(&written(&[first, again])).is_ok());
    let gnbs = "a: {at: 9s, do: restart, who: {at_gnb: gnb-1}}";
    let message = "only phones are at a gNB, and this step is not for them";
    rejects(&[gnbs], &[("gnb-1", message)]);
}

#[test]
fn rejects_stages_that_cannot_be() {
    const RISE: &str = "a stage says how many have done the step by then, so it needs more than \
                        the one before it";
    for (stages, word, message) in [
        ("[]", "[]", "`stages` needs at least one stage"),
        (
            "[{share: \"10%\"}, {share: \"10%\", wait: 1s}]",
            "\"10%\", wait",
            RISE,
        ),
        ("[{count: 4}, {count: 3, wait: 1s}]", "3", RISE),
        (
            "[{share: \"10%\"}, {count: 3, wait: 1s}]",
            "3",
            "all stages have to use `share`, or all `count`",
        ),
        (
            "[{share: \"10%\", count: 3}]",
            "\"10%\"",
            "`share` and `count` exclude each other",
        ),
        (
            "[{count: 1}, {wait: 1s}]",
            "1s",
            "this stage needs the key `share` or `count`",
        ),
        (
            "[{count: 1, wait: 1s}]",
            "1s",
            "the first stage begins with the step, so it has no `wait`",
        ),
        (
            "[{count: 1}, {count: 2}]",
            "2",
            "this stage needs the key `wait`, the time since the one before",
        ),
        (
            "[{count: 2, gap: 1s}, {count: 4, wait: 1s}]",
            "1s}]",
            "the stage before is not over by then",
        ),
        (
            "[{share: \"10%\", over: 1100ms}, {share: \"20%\", wait: 1s}]",
            "1s}]",
            "the stage before is not over by then",
        ),
        (
            "[{count: 1}, {count: 21, wait: 1s}]",
            "21",
            "there are only 20 to choose from",
        ),
        (
            "[{count: 1, gap: 1s, over: 1s}]",
            "1s, over",
            "`gap` and `over` exclude each other",
        ),
        (
            "[{count: 1}, {count: 2, wait: 7s}]",
            "3s",
            "the run stops before all of these phones have done this",
        ),
    ] {
        let step = format!("a: {{at: 3s, do: flood, who: people, stages: {stages}}}");
        rejects(&[&step], &[(word, message)]);
    }
    for (key, value, instead) in [
        ("gap", "1ms", true),
        ("over", "1ms", true),
        ("every", "1s", false),
    ] {
        let step = format!(
            "a: {{at: 3s, do: flood, who: people, stages: [{{count: 1}}], {key}: {value}}}"
        );
        let instead = if instead {
            ", but each stage can have its own"
        } else {
            ""
        };
        let message = format!("`stages` and `{key}` exclude each other{instead}");
        rejects(&[&step], &[(value, &message)]);
    }
    let one = "a: {at: 3s, do: flood, who: people-1, stages: [{share: \"50%\"}]}";
    let message = "there is only one to choose from, who cannot do a share of it";
    rejects(&[one], &[("\"50%\"", message)]);
}

#[test]
fn rejects_rounds_that_cannot_be() {
    for (keys, word, message) in [
        (
            "who: people, do: ping, times: 2",
            "2}",
            "`times` needs the key `every`, the time from one to the next",
        ),
        (
            "who: {interface: n2}, do: drop, every: 1s",
            "1s",
            "`every` needs the key `for` here, or the first round would never be over",
        ),
        (
            "who: {interface: n2}, do: drop, every: 1s, for: 1001ms",
            "1s",
            "`for` cannot take longer than `every`, or rounds would overlap",
        ),
        (
            "who: people, do: ping, every: 1s, over: 2s",
            "1s",
            "`over` cannot take longer than `every`, or rounds would overlap",
        ),
        (
            "who: {of: people, count: 3}, do: ping, every: 1s, gap: 501ms",
            "1s",
            "the whole queue of `gap` cannot take longer than `every`, or rounds would overlap",
        ),
        (
            "who: people, do: ping, every: 1s, times: 6",
            "6",
            "the run stops before the last round of this step. Without `times`, it repeats until \
             then",
        ),
        (
            "who: people, do: ping, every: 1s, over: 1s, times: 5",
            "9",
            "",
        ),
        (
            "who: [gnb-1, gnb-2], do: disconnect, gap: 5s",
            "5s, who",
            "the run stops before all of these nodes have done this",
        ),
    ] {
        let step = format!("a: {{at: 5s, {keys}}}");
        if message.is_empty() {
            assert!(Scenario::parse(&written(&[&step])).is_ok(), "{keys}");
        } else {
            rejects(&[&step], &[(word, message)]);
        }
    }
}

/// Everybody who did the other step does this one, or those of them that it names.
#[test]
fn a_step_can_be_for_those_who_did_another() {
    let who = |step: &str| {
        let one = "one: {at: 8s, who: [people, sensors-3], do: ping}";
        let two = "two: {each_after: one, do: ping}";
        let step = format!("a: {{{step}, do: ping}}");
        let scenario = Scenario::parse(&written(&[one, two, &step]));
        match &scenario.unwrap().timeline["a"].what {
            What::Phones { who, .. } => who.clone(),
            other => panic!("{other:?}"),
        }
    };
    let all = Who::all_of(names(&["people", "sensors-3"]));
    assert_eq!(who("each_after: one"), all);
    assert_eq!(who("each_after: two"), all);
    let one = who("each_after: one, who: people-2");
    assert_eq!(one, Who::all_of(names(&["people-2"])));
    let some = who("each_after: one, who: {of: people, count: 2}");
    assert_eq!(some.of, names(&["people"]));
    assert_eq!(some.part, Some(Part::Count(2)));

    let at_gnb = "one: {at: 8s, who: {at_gnb: gnb-1}, do: ping}";
    let gnbs = "two: {at: 8s, who: [gnb-1, amf], do: restart}";
    let own_moment = "because everybody begins at a moment of their own";
    for (steps, place, message) in [
        (
            [at_gnb, "a: {each_after: one, do: restart}"],
            "one",
            "not everybody who does one can do this step".to_owned(),
        ),
        (
            [gnbs, "a: {each_after: two, do: disconnect}"],
            "two",
            "not everybody who does two can do this step".to_owned(),
        ),
        (
            [at_gnb, "a: {after: one, do: ping}"],
            "ping",
            "this step needs the key `who`".to_owned(),
        ),
        (
            [gnbs, "a: {each_after: two, who: people, do: ping}"],
            "two",
            "nobody who does this step does two too, so use `after` instead".to_owned(),
        ),
        (
            [at_gnb, "a: {each_after: one, do: ping, gap: 1ms}"],
            "1ms",
            format!("`gap` does not go with `each_after`, {own_moment}"),
        ),
        (
            [at_gnb, "a: {each_after: one, do: ping, who: {step: one}}"],
            "one",
            format!("`step` does not go with `each_after`, {own_moment}"),
        ),
    ] {
        rejects(&steps, &[(place, &message)]);
    }
}

#[test]
fn checks_what_everybody_does_at_a_moment_of_their_own() {
    let ping = "one: {at: 9s, who: people, do: ping, over: 200ms}";
    let leave = "a: {each_after: one, wait: 300ms, do: deregister}";
    // Between 1 s and 9 s, so some leave before others arrive.
    let arrive = "a: {each_after: people-arrive, wait: 500ms, do: deregister}";
    for (steps, expected) in [
        (
            [
                ping,
                leave,
                "b: {at: 9400ms, who: people, do: open_session}",
            ],
            None,
        ),
        (
            [
                ping,
                leave,
                "b: {at: 9600ms, who: people, do: open_session}",
            ],
            Some("people is not registered"),
        ),
        (
            [ping, leave, "b: {after: a, who: people, do: open_session}"],
            Some("people is not registered"),
        ),
        (
            [ping, arrive, "b: {at: 9300ms, who: people, do: deregister}"],
            None,
        ),
        (
            [ping, arrive, "b: {each_after: a, wait: 600ms, do: ping}"],
            Some("the run stops before all of these phones have done this"),
        ),
    ] {
        let found = Scenario::parse(&written(&steps));
        match (found, expected) {
            (Ok(_), None) => {}
            (Err(problems), Some(message)) => {
                assert_eq!(problems.len(), 1, "{steps:?}: {problems:?}");
                assert!(problems[0].message.contains(message), "{problems:?}");
            }
            (found, _) => panic!("{steps:?}: {:?}", found.map(|_| "accepted")),
        }
    }
}

#[test]
fn the_wait_of_a_stage_can_be_a_range() {
    let stages = |wait: &str| {
        format!(
            "a: {{at: 8s, who: people, do: ping, stages: [{{count: 1}}, {{count: 9, wait: {wait}}}]}}"
        )
    };
    let found = Scenario::parse(&written(&[&stages("{from: 1s, to: 2s}")])).unwrap();
    let wait = found.timeline["a"].stages[1].wait;
    assert_eq!(
        (wait.from, wait.to),
        (Duration::from_secs(1), Duration::from_secs(2))
    );
    for (wait, place, message) in [
        (
            "{from: 2s, to: 1s}",
            "{from",
            "`from` has to be less than `to`",
        ),
        (
            "{from: 0s, to: 1s}",
            "{from",
            "`wait` has to be more than zero",
        ),
        (
            "{from: 1s, to: 3s}",
            "8s",
            "the run can stop before all of these phones have done this",
        ),
    ] {
        rejects(&[&stages(wait)], &[(place, message)]);
    }
}

/// Only the run knows how long it is.
#[test]
fn a_queue_of_those_at_a_gnb_decides_what_comes_after_it() {
    let queue = "a: {at: 9s, who: {at_gnb: gnb-1}, do: ping, gap: 50ms}";
    let after = "b: {after: a, wait: 900ms, who: people, do: ping}";
    assert!(Scenario::parse(&written(&[queue, after])).is_ok());
    let queue = "a: {at: 9s, who: people, do: ping, gap: 10ms}";
    rejects(
        &[queue, after],
        &[("a", "this step never happens, because the run stops first")],
    );
}

/// Expects one problem that says this, or none.
fn checks_order(steps: &[&str], message: Option<&str>) {
    match (Scenario::parse(&written(steps)), message) {
        (Ok(_), None) => {}
        (Err(problems), Some(message)) => {
            assert_eq!(problems.len(), 1, "{steps:?}: {problems:?}");
            assert!(problems[0].message.contains(message), "{problems:?}");
        }
        (found, _) => panic!("{steps:?}: {:?}", found.map(|_| "accepted")),
    }
}

/// Only what is wrong for sure is.
#[test]
fn checks_the_order_of_steps_that_repeat_or_are_for_some() {
    let left = "no registration left";
    for (steps, message) in [
        // People register between 1 s and 9 s.
        (&["a: {at: 9s, who: people, do: deregister}"][..], None),
        // The second round is one too many.
        (
            &["a: {at: 9s, who: people, do: deregister, every: 500ms, times: 2}"],
            Some(left),
        ),
        (
            &[
                "a: {at: 9s, who: people, do: deregister, every: 400ms}",
                "b: {at: 9200ms, who: people, do: register, every: 400ms, times: 1}",
            ],
            Some(left),
        ),
        (
            &[
                "a: {at: 6s, who: sensors, do: switch_off, every: 200ms}",
                "b: {at: 6100ms, who: sensors, do: register, every: 200ms}",
            ],
            None,
        ),
        // Those who did not leave still can.
        (
            &[
                "a: {at: 9s, who: {of: people, share: \"50%\"}, do: deregister}",
                "b: {at: 9100ms, who: people, do: deregister}",
            ],
            None,
        ),
        (
            &[
                "a: {at: 9s, who: {at_gnb: gnb-1}, do: deregister}",
                "b: {at: 9100ms, who: people, do: deregister}",
            ],
            None,
        ),
        (
            &[
                "a: {at: 9s, who: people, do: deregister, stages: [{share: \"50%\"}]}",
                "b: {at: 9100ms, who: people, do: deregister}",
            ],
            None,
        ),
        (
            &[
                "a: {at: 9s, who: people, do: deregister, \
                 stages: [{share: \"50%\"}, {share: \"100%\", wait: 100ms}]}",
                "b: {at: 9200ms, who: people, do: deregister}",
            ],
            Some(left),
        ),
        // Whoever does it has no such session.
        (
            &["a: {at: 9s, who: {of: people, share: \"5%\"}, do: close_session, session: 5}"],
            Some("people has no session 5"),
        ),
        // Somebody at that gNB may have one.
        (
            &["a: {at: 9s, who: {at_gnb: gnb-1}, do: close_session, session: 5}"],
            None,
        ),
        (
            &[
                "a: {at: 9s, who: {at_gnb: gnb-1}, do: open_session, session: 5}",
                "b: {at: 9100ms, who: people-1, do: close_session, session: 5}",
            ],
            None,
        ),
        // The first sensor registers at 2 s, and is second in this queue.
        (
            &["t: {at: 1500ms, who: [sensors-9, sensors-1], do: deregister, gap: 500ms}"],
            Some("sensors-9 has no registration"),
        ),
    ] {
        checks_order(steps, message);
    }
}

/// Whoever cannot do a step may be left out of it.
#[test]
fn a_step_for_some_is_wrong_only_if_nobody_can_do_it() {
    let left = "no registration left";
    for (steps, message) in [
        // The others can still do it, and only they may be the ones who are chosen.
        (
            &[
                "a: {at: 9s, who: people-1, do: deregister}",
                "b: {at: 9100ms, who: {of: people, except: a}, do: deregister}",
            ][..],
            None,
        ),
        (
            &[
                "a: {at: 9s, who: people-1, do: deregister}",
                "b: {at: 9100ms, who: {of: people, except: a}, do: open_session, session: 2}",
            ],
            None,
        ),
        (
            &[
                "a: {at: 9s, who: people-1, do: deregister}",
                "b: {at: 9100ms, who: {of: people, at_gnb: gnb-1}, do: switch_off}",
            ],
            None,
        ),
        (
            &[
                "a: {at: 9s, who: people-1, do: deregister}",
                "b: {at: 9100ms, who: {of: people, count: 3}, do: network_deregister}",
                "c: {at: 9200ms, who: {of: people, share: \"5%\"}, do: deregister}",
                "d: {at: 9300ms, who: people, do: deregister, stages: [{count: 3}]}",
            ],
            None,
        ),
        (
            &[
                "a: {at: 9s, who: people, do: open_session, session: 2}",
                "b: {at: 9100ms, who: {of: [people, sensors], step: a}, do: close_session, session: 2}",
            ],
            None,
        ),
        // But not if they all have left.
        (
            &[
                "a: {at: 9s, who: people, do: deregister}",
                "b: {at: 9100ms, who: {of: people, count: 3}, do: deregister}",
            ],
            Some(left),
        ),
        // Nor if the step is for everybody.
        (
            &[
                "a: {at: 9s, who: people-1, do: deregister}",
                "b: {at: 9100ms, who: people, do: deregister}",
            ],
            Some("people-1 has no registration"),
        ),
    ] {
        checks_order(steps, message);
    }
}

/// None of these may take long either.
#[test]
fn survives_steps_that_make_no_sense() {
    for steps in [
        &[
            "a: {at: 9s, do: ping, who: {step: b}}",
            "b: {at: 9s, do: ping, who: {step: c}}",
            "c: {at: 9s, do: ping, who: {step: a}}",
        ][..],
        &["a: {at: 1ns, do: ping, who: people, every: 1ns, gap: 1ns}"],
        &["a: {at: 1ns, do: ping, who: people, every: 1000000h, times: 4294967295}"],
        &["a: {at: 20s, do: ping, who: nobody, every: 0s, times: 0, stages: [{}]}"],
    ] {
        let yaml = written(steps);
        assert!(Scenario::size(&yaml).is_ok(), "{steps:?}");
        assert!(Scenario::parse(&yaml).is_err(), "{steps:?}");
    }
}

#[test]
fn counts_everything_that_phones_are_told() {
    let size = |step: &str| {
        let size = |yaml: &str| Scenario::size(yaml).unwrap().phone_steps;
        size(&written(&[&format!("a: {{{step}}}")])) - size(EXAMPLE)
    };
    for (keys, expected) in [
        ("at: 5s, do: ping, who: people", 20),
        ("at: 5s, do: ping, who: [people, sensors-1]", 21),
        ("at: 5s, do: ping, who: {at_gnb: gnb-1}", 50),
        ("at: 5s, do: ping, who: {step: sensors-start}", 30),
        ("at: 5s, do: ping, who: {of: people, count: 3}", 3),
        ("at: 5s, do: ping, who: people, every: 1s", 100),
        ("at: 5s, do: ping, who: people, every: 1s, times: 2", 40),
        // Each opens a session after that.
        ("at: 5s, do: register, who: {of: people, count: 3}", 6),
        ("at: 5s, do: flood, who: people, every: 1s", 20),
        (
            "at: 5s, do: ping, who: {of: people, count: 1}, every: 1ns",
            5_000_000_000,
        ),
        // Others count only if they repeat.
        ("at: 5s, do: restart, who: gnb-1", 0),
        ("at: 5s, do: restart, who: gnb-1, every: 1s", 5),
        ("at: 5s, do: restart, who: [gnb-1, amf], every: 1s", 10),
        (
            "at: 5s, for: 1ns, do: drop, who: {interface: n2}, every: 2ns",
            2_500_000_000,
        ),
    ] {
        assert_eq!(size(keys), expected, "{keys}");
    }
}

#[test]
fn the_hash_covers_who_does_a_step_and_how() {
    let hash = |keys: &str| {
        let yaml = written(&[&format!("a: {{at: 5s, do: ping, {keys}}}")]);
        Scenario::parse(&yaml).unwrap().hash()
    };
    let keys = [
        "who: people",
        "who: [people, sensors]",
        "who: [sensors, people]",
        "who: {of: people, share: \"5%\"}",
        "who: {of: people, count: 5}",
        "who: {of: people, at_gnb: gnb-1}",
        "who: {of: people, step: people-arrive}",
        "who: {of: people, except: people-arrive}",
        "who: people, stages: [{share: \"5%\"}]",
        "who: people, stages: [{count: 5}]",
        "who: people, stages: [{count: 5, over: 1s}]",
        "who: people, every: 1s",
        "who: people, every: 1s, times: 2",
    ];
    let hashes: rusty_core_types::collections::BTreeSet<_> = keys.map(hash).into();
    assert_eq!(hashes.len(), keys.len());
    // Another way to write the same.
    assert_eq!(hash("who: [people]"), hash("who: {of: people}"));
    assert_eq!(hash("who: people"), hash("who: [people]"));
}

#[test]
fn phones_vanish_and_come_back() {
    for (keys, for_long, keeps) in [
        ("", None, false),
        ("for: 5s", Some(5), false),
        ("for: 5s, keeps_keys: true", Some(5), true),
        ("keeps_keys: false", None, false),
    ] {
        let step = step(&format!("at: 9s, who: people, do: vanish, {keys}"));
        assert_eq!(
            step.lasts,
            for_long.map(|it| Span::fixed(Duration::from_secs(it)))
        );
        let What::Phones { action, .. } = step.what else {
            panic!("{keys}: {:?}", step.what);
        };
        assert_eq!(action, Action::Vanish { keeps_keys: keeps });
    }
    // Everybody who comes back counts as registered for the steps that follow.
    step("at: 9s, who: people-1, do: vanish, for: 50ms, every: 100ms, times: 3");
    rejects(
        &[
            "a: {at: 9s, who: people, do: ping, keeps_keys: true}",
            "b: {at: 9s, for: 1s, who: people, do: ping}",
        ],
        &[
            ("true", "`keeps_keys` only belongs to `vanish`"),
            (
                "1s",
                "`for` only belongs to `vanish`, `change_traffic`, `fail`, `disconnect`, `weaken`, `switch_on` and `switch_off` of gNBs, `drop`, `delay`, `change`, `duplicate`, \
                 `withdraw_slice`, `change_policy` and `change_limits`",
            ),
        ],
    );
    let vanish = "a: {at: 9s, who: people, do: vanish";
    rejects(
        &[&format!("{vanish}, for: 600ms, over: 500ms, every: 1s}}")],
        &[(
            "1s",
            "`over` and `for` together cannot take longer than `every`, or rounds would overlap",
        )],
    );
    rejects(
        &[
            &format!("{vanish}}}"),
            "b: {at: 9500ms, who: people, do: deregister}",
        ],
        &[(
            "deregister",
            "people has no registration left that this step could end",
        )],
    );
}
