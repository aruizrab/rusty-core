//! Tests of steps that interfere with links and nodes, against `scenarios/two-groups.yaml`.

use std::time::Duration;

use rusty_core_scenario::{
    Anchor, Decibels, FaultInterface, MessageEffect, Name, Problem, Scenario, Span, Step, What, Who,
};

const EXAMPLE: &str = include_str!("../../../../scenarios/two-groups.yaml");

/// The example with these steps, one on each line, before its own.
fn written(steps: &[&str]) -> String {
    let steps = steps.iter().map(|step| format!("\n  {step}"));
    let steps = format!("\ntimeline:{}\n", steps.collect::<String>());
    EXAMPLE.replacen("\ntimeline:\n", &steps, 1)
}

/// These steps as they are read, without those of the example.
fn steps(steps: &[&str]) -> Vec<Step> {
    let scenario = Scenario::parse(&written(steps)).expect("a valid scenario");
    let mut timeline = scenario.timeline;
    timeline.retain(|name, _| name.as_str().len() == 1);
    timeline.into_values().collect()
}

fn name(text: &str) -> Name {
    text.parse().expect("a valid name")
}

/// Expects one problem with this step, at the word that is given.
fn rejects(step: &str, word: &str, message: &str) {
    let yaml = written(&[&format!("a: {{{step}}}")]);
    let problems = Scenario::parse(&yaml).expect_err(step);
    let [
        Problem {
            line,
            column,
            message: found,
        },
    ] = &problems[..]
    else {
        panic!("{step}: {problems:?}")
    };
    let line = usize::try_from(*line).expect("a line number") - 1;
    let column = usize::try_from(*column).expect("a column number") - 1;
    let text = yaml.lines().nth(line).unwrap_or_default();
    let at = text.get(column..).unwrap_or_default();
    assert!(at.starts_with(word), "{step}: points at {at:?}");
    assert_eq!(found, message, "{step}");
}

#[test]
fn reads_steps_for_links() {
    let found = steps(&[
        "a: {at: 1s, do: drop, who: {interface: n2}}",
        "b: {at: 2s, do: delay, by: 5ms, who: {interface: radio, from: sensors-7, to: gnb-1}, \
         for: 3s, chance: \"5%\", skip: 3, count: 4}",
        "c: {at: 2s, do: change, who: {interface: n6, from: internet}, for: 1000s, fault: false}",
        "d: {at: 0s, do: duplicate, who: {interface: sbi, from: amf, to: ausf}}",
        "e: {at: 0s, do: duplicate, by: 1s, who: {interface: n4}}",
    ]);
    let messages: Vec<_> = found
        .iter()
        .map(|step| match &step.what {
            What::Messages(messages) => messages,
            other => panic!("{other:?}"),
        })
        .collect();
    let second = Duration::from_secs;

    assert_eq!(found[0].start.from, Anchor::At(Span::fixed(second(1))));
    assert_eq!((found[0].lasts, found[0].fault), (None, true));
    let a = messages[0];
    assert_eq!(a.effect, MessageEffect::Drop);
    assert_eq!(a.interface, FaultInterface::N2);
    assert_eq!((&a.from, &a.to), (&None, &None));
    assert_eq!((a.chance, a.skip, a.count), (100, None, None));

    assert_eq!(found[1].start.from, Anchor::At(Span::fixed(second(2))));
    assert_eq!(found[1].lasts, Some(Span::fixed(second(3))));
    let b = messages[1];
    assert_eq!(b.effect, MessageEffect::Delay(Duration::from_millis(5)));
    assert_eq!(b.interface, FaultInterface::Radio);
    assert_eq!(b.from, Some(name("sensors-7")));
    assert_eq!(b.to, Some(name("gnb-1")));
    assert_eq!((b.chance, b.skip, b.count), (5, Some(3), Some(4)));

    // It may last longer than the run.
    assert_eq!(found[2].lasts, Some(Span::fixed(second(1000))));
    assert!(!found[2].fault);
    assert_eq!(messages[2].effect, MessageEffect::Change);

    let effect = MessageEffect::Duplicate(Duration::ZERO);
    assert_eq!(messages[3].effect, effect);
    let effect = MessageEffect::Duplicate(second(1));
    assert_eq!(messages[4].effect, effect);
}

#[test]
fn reads_steps_for_nodes() {
    let found = steps(&[
        "a: {at: 1s, do: restart, who: upf}",
        "b: {at: 1s, do: restart, who: gnb-1, fault: false}",
        "c: {at: 1s, do: disconnect, who: gnb-1}",
        "f: {at: 1s, for: 3s, do: fail, who: [gnb-1, gnb-2], gap: 1s}",
    ]);
    let found: Vec<_> = found.into_iter().map(|it| (it.what, it.fault)).collect();
    let only = |node| Who::all_of(vec![name(node)]);
    let expected = [
        (What::Restart(only("upf")), true),
        (What::Restart(only("gnb-1")), false),
        (What::Disconnect(only("gnb-1")), true),
        (
            What::Fail(Who::all_of(vec![name("gnb-1"), name("gnb-2")])),
            true,
        ),
    ];
    assert_eq!(found, expected);
}

/// The example with a section `radio`.
fn with_radio(step: &str) -> String {
    let yaml = written(&[step]);
    let radio = "\nradio: {environment: urban_macro}\n\ngnbs:";
    let yaml = yaml.replacen("\ngnbs:", radio, 1);
    let place = "tracking_area: \"000001\"\n    position: {x: 0, y: 0}";
    yaml.replace("tracking_area: \"000001\"", place)
}

#[test]
fn reads_how_much_weaker_a_gnb_gets() {
    let found = |keys: &str| {
        let yaml = with_radio(&format!("a: {{at: 1s, who: gnb-1, do: weaken, {keys}}}"));
        let scenario = Scenario::parse(&yaml).unwrap_or_else(|error| panic!("{yaml}{error:?}"));
        scenario.timeline[&name("a")].what.clone()
    };
    let weaken = |by, ramp| What::Weaken {
        who: Who::all_of(vec![name("gnb-1")]),
        by,
        ramp,
    };
    let expected = weaken(Decibels::fixed(20), Duration::ZERO);
    assert_eq!(found("by: 20"), expected);
    let expected = weaken(Decibels::between(0, 100), Duration::from_secs(5));
    assert_eq!(found("by: {from: 0, to: 100}, ramp: 5s"), expected);
}

#[test]
fn rejects_wrong_details_of_a_weaker_gnb() {
    let message = |keys: &str| {
        let yaml = with_radio(&format!("a: {{at: 1s, {keys}}}"));
        let problems = Scenario::parse(&yaml).expect_err(keys);
        assert_eq!(problems.len(), 1, "{keys}: {problems:?}");
        problems[0].message.clone()
    };
    for (keys, expected) in [
        ("who: gnb-1, do: weaken", "this step needs the key `by`"),
        (
            "who: gnb-1, do: weaken, by: 20ms",
            "`by` has to be a whole number of dB here, such as 20",
        ),
        (
            "who: gnb-1, do: weaken, by: 20dB",
            "write dB without the unit, such as 20",
        ),
        (
            "who: gnb-1, do: weaken, by: 101",
            "`by` can be at most 100 dB, which is more than enough to silence a gNB",
        ),
        (
            "who: gnb-1, do: weaken, by: {from: 10, to: 900}",
            "`by` can be at most 100 dB, which is more than enough to silence a gNB",
        ),
        (
            "who: gnb-1, do: weaken, by: {from: 9, to: 9}",
            "`from` has to be less than `to`",
        ),
        (
            "who: gnb-1, do: weaken, by: 5, ramp: 0s",
            "`ramp` has to be more than zero",
        ),
        (
            "who: gnb-1, do: fail, ramp: 1s",
            "`ramp` only belongs to `weaken`",
        ),
        (
            "who: {interface: n2}, do: delay, by: 5",
            "`by` has to be a time here, such as 250ms",
        ),
    ] {
        let found = message(keys);
        assert!(found.starts_with(expected), "{keys}: {found}");
    }
    let found = message("who: gnb-1, do: weaken, by: -5");
    assert!(found.contains("this cannot be less than zero"), "{found}");
}

#[test]
fn only_a_gnb_with_a_place_gets_weaker() {
    let message = "`weaken` needs the section `radio`, because without it no gNB has a range";
    rejects("at: 1s, who: gnb-1, do: weaken, by: 20", "weaken", message);
}

/// Whether it counts as a fault does not matter for this.
#[test]
fn knows_what_gets_in_the_way() {
    let interferes = |step: &str| {
        let scenario = Scenario::parse(&written(&[step])).unwrap();
        scenario.named_steps().iter().any(|step| step.interferes)
    };
    let example = Scenario::parse(EXAMPLE).unwrap().named_steps();
    assert!(!example.iter().any(|step| step.interferes));
    for (step, expected) in [
        ("a: {at: 1s, do: restart, who: upf, fault: false}", true),
        ("a: {at: 1s, do: disconnect, who: gnb-1}", true),
        (
            "a: {at: 1s, do: drop, who: {interface: n2}, fault: false}",
            true,
        ),
        ("a: {at: 1s, do: flood, who: people-1}", false),
        ("a: {at: 9s, do: ping, who: people-1, fault: true}", false),
    ] {
        assert_eq!(interferes(step), expected, "{step}");
    }
}

/// What a recording needs to know to name a step and to tell where its label starts.
#[test]
fn says_which_steps_show_themselves() {
    let steps = [
        "a: {at: 9s, do: ping, who: people-1, fault: true}",
        "b: {at: 1s, do: flood, who: people-1}",
        "c: {at: 1s, do: replay, who: people-2, fault: false}",
        "d: {at: 1s, do: drop, who: {interface: n2}}",
        "e: {at: 1s, do: restart, who: upf, fault: false}",
    ];
    let steps = Scenario::parse(&written(&steps)).unwrap().named_steps();
    let steps: Vec<_> = steps
        .iter()
        .filter(|step| step.name.len() == 1)
        .map(|step| (&*step.name, step.fault, step.shows_itself))
        .collect();
    let expected = [
        ("a", true, false),
        ("b", true, true),
        ("c", false, true),
        ("d", true, true),
        ("e", false, true),
    ];
    assert_eq!(steps, expected);
}

#[test]
fn rejects_keys_that_are_missing_or_mean_nothing() {
    let links = "only belongs to `drop`, `delay`, `change` and `duplicate`";
    let ending = "only belongs to `vanish`, `change_traffic`, `fail`, `disconnect`, `weaken`, `switch_on` and `switch_off` of gNBs, `drop`, `delay`, `change`, `duplicate`, `withdraw_slice`, `change_policy` and `change_limits`";
    for (step, word, message) in [
        (
            "at: 1s, do: drop",
            "drop",
            "this step needs the key `who`".to_owned(),
        ),
        (
            "at: 1s, do: drop, who: {from: amf}",
            "{from",
            "missing field `interface`".into(),
        ),
        (
            "at: 1s, do: delay, who: {interface: n2}",
            "delay",
            "this step needs the key `by`".into(),
        ),
        (
            "at: 1s, do: drop, who: {interface: n2}, by: 1s",
            "1s}",
            "`by` only belongs to `delay`, `duplicate` and `weaken`".into(),
        ),
        (
            "at: 1s, do: restart, who: gnb-1, for: 7s",
            "7s",
            format!("`for` {ending}"),
        ),
        (
            "at: 1s, do: disconnect, who: gnb-1, chance: 5%",
            "5%",
            format!("`chance` {links}"),
        ),
        (
            "at: 1s, do: disconnect, who: gnb-1, count: 9",
            "9",
            format!("`count` {links}"),
        ),
        (
            "at: 1s, do: disconnect, who: gnb-1, skip: 9",
            "9",
            format!("`skip` {links}"),
        ),
        (
            "at: 1s, do: drop, who: {interface: n2}, over: 9s",
            "9s",
            "`over` only belongs to what phones do, and to `restart`, `disconnect`, `fail`, `weaken`, `switch_on` and `switch_off`"
                .into(),
        ),
    ] {
        rejects(step, word, &message);
    }
}

#[test]
fn rejects_steps_that_never_happen() {
    rejects(
        "at: 1000s, do: restart, who: amf",
        "1000s",
        "this step never happens, because the run stops first",
    );
    let nothing = ", or nothing happens";
    for (key, zero, nothing) in [
        ("for", "0s", ""),
        ("chance", "0%", nothing),
        ("count", "0", nothing),
        ("by", "0s", nothing),
    ] {
        let by = if key == "by" { "" } else { ", by: 1s" };
        rejects(
            &format!("at: 1s, do: delay, who: {{interface: n2}}, {key}: {zero}{by}"),
            zero,
            &format!("`{key}` has to be more than zero{nothing}"),
        );
    }
    rejects(
        "at: 1s, do: drop, who: {interface: n2}, skip: 0",
        "0",
        "`skip` has to be more than zero. Leave it out to let none pass",
    );
}

#[test]
fn rejects_those_who_cannot_be_concerned() {
    for (step, word, message) in [
        (
            "at: 1s, do: disconnect, who: gnb-9",
            "gnb-9",
            "there is no gNB named gnb-9",
        ),
        (
            "at: 1s, do: disconnect, who: amf",
            "amf",
            "there is no gNB named amf",
        ),
        (
            "at: 1s, do: restart, who: sensors-1",
            "sensors-1",
            "sensors-1 is no gNB or core function, so it cannot restart",
        ),
        (
            "at: 1s, do: restart, who: sensors",
            "sensors",
            "sensors is no gNB or core function, so it cannot restart",
        ),
        (
            "at: 1s, do: restart, who: internet",
            "internet",
            "internet is no gNB or core function, so it cannot restart",
        ),
        (
            "at: 1s, do: restart, who: {interface: n2}",
            "{interface",
            "this step is not for a link, so write a name here",
        ),
        (
            "at: 1s, do: drop, who: gnb-1",
            "gnb-1",
            "this step is for a link, such as `{interface: n2, from: amf, to: gnb-1}`",
        ),
        (
            "at: 1s, do: ping, who: gnb-1",
            "gnb-1",
            "gnb-1 is no phone or group of phones",
        ),
        (
            "at: 1s, do: register, who: amf",
            "amf",
            "amf is no phone or group of phones",
        ),
        (
            "at: 1s, do: ping, who: nobody",
            "nobody",
            "there is no phone or group named nobody",
        ),
        (
            "at: 1s, do: ping, who: 7",
            "7",
            "invalid type: integer `7`, expected a name in text, a list of names, a choice such as \
             {of: fans, share: 80%}, or a link such as {interface: n2, to: amf}",
        ),
        (
            "at: 1s, do: drop, who: {interface: n2, from: gnb-9}",
            "gnb-9",
            "there is no node named gnb-9",
        ),
        (
            "at: 1s, do: drop, who: {interface: n2, from: sensors}",
            "sensors",
            "there is no node named sensors",
        ),
        (
            "at: 1s, do: drop, who: {interface: n2, to: upf}",
            "upf",
            "upf is not on this interface",
        ),
        (
            "at: 1s, do: drop, who: {interface: n4, from: smf, to: smf}",
            "smf}",
            "no message goes from such a node to another one here",
        ),
        (
            "at: 1s, do: change, who: {interface: sbi}",
            "change",
            "messages on `sbi` have no octets that could change yet",
        ),
    ] {
        rejects(step, word, message);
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
            steps(&[&format!(
                "a: {{at: 1s, do: drop, who: {{interface: {interface}, from: {from}, to: {to}}}}}"
            )]);
        }
    }
}

#[test]
fn hash_covers_every_part_of_a_step() {
    let hash = |steps: &[&str]| Scenario::parse(&written(steps)).unwrap().hash();
    let step = "a: {at: 1s, do: drop, who: {interface: n2}}";
    let hashes = [
        Scenario::parse(EXAMPLE).unwrap().hash(),
        hash(&[step]),
        hash(&["b: {at: 1s, do: drop, who: {interface: n2}}"]),
        hash(&["a: {at: 2s, do: drop, who: {interface: n2}}"]),
        hash(&["a: {at: 1s, do: change, who: {interface: n2}}"]),
        hash(&["a: {at: 1s, do: drop, who: {interface: n3}}"]),
        hash(&["a: {at: 1s, do: drop, who: {interface: n2, from: amf}}"]),
        hash(&["a: {at: 1s, do: drop, who: {interface: n2, to: amf}}"]),
        hash(&["a: {at: 1s, do: drop, who: {interface: n2}, for: 1s}"]),
        hash(&["a: {at: 1s, do: drop, who: {interface: n2}, chance: 9%}"]),
        hash(&["a: {at: 1s, do: drop, who: {interface: n2}, count: 1}"]),
        hash(&["a: {at: 1s, do: drop, who: {interface: n2}, skip: 1}"]),
        hash(&["a: {at: 1s, do: drop, who: {interface: n2}, fault: false}"]),
        hash(&["a: {at: 1s, do: restart, who: amf}"]),
        hash(&["a: {at: 1s, do: restart, who: gnb-1}"]),
        hash(&["a: {at: 1s, do: disconnect, who: gnb-1}"]),
    ];
    for (index, one) in hashes.iter().enumerate() {
        assert!(!hashes[..index].contains(one), "{index}");
    }

    let spelled_out = "a: {chance: 100%, fault: true, at: 1000ms, who: {interface: n2}, do: drop}";
    assert_eq!(hash(&[spelled_out]), hash(&[step]));
    let copy = "a: {at: 1s, do: duplicate, who: {interface: n2}}";
    let spelled_out = "a: {at: 1s, do: duplicate, who: {interface: n2}, by: 0s}";
    assert_eq!(hash(&[spelled_out]), hash(&[copy]));
}
