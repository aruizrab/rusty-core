//! Tests of phones that do one thing after the other by themselves.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_scenario::{Action, GroupHabits, MisbehaviorKind, Problem, Scenario, Value, What};
use rusty_core_types::collections::BTreeMap;

const EXAMPLE: &str = include_str!("../../../../scenarios/day.yaml");

const STREAM: &str = "{every: 1s, uplink: {packets: 1, octets: 100}}";

/// Group `g` has this profile. `more` are keys of the scenario.
fn with(profile: &str, more: &str) -> String {
    format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"]}}
gnbs: {{a: {{id: 000001/24, tracking_area: \"000001\"}}}}
phones: {{one: {{supi: imsi-999700000009999, gnb: a}}}}
profiles:
  p: {{open_session_after: 1s, {profile}}}
  other: {{open_session_after: 1s, behaviors: {{chat: {{traffic: {{app: {STREAM}}}}}}}}}
groups:
  g: {{count: 10, first_supi: imsi-999700000000001, gnbs: [a], profile: p}}
  h: {{count: 10, first_supi: imsi-999700000001001, gnbs: [a], profile: other}}
capture: {{interfaces: []}}
stop: {{at: 1h}}
{more}
"
    )
}

const TWO: &str = "rest: {lasts: 10min}, chat: {lasts: 5min, traffic: {app: {every: 1s, uplink: {packets: 1, octets: 100}}}}";

fn parse(yaml: &str) -> Scenario {
    Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}\n{yaml}"))
}

fn habits(scenario: &Scenario, group: &str) -> GroupHabits {
    let habits = &scenario.groups[group].portions[0].profile.habits;
    habits.clone().unwrap()
}

/// Expects these messages, each about the text before it.
fn points(yaml: &str, problems: &[Problem], expected: &[(&str, &str)]) {
    assert_eq!(problems.len(), expected.len(), "{problems:?}\n{yaml}");
    for (problem, (word, message)) in problems.iter().zip(expected) {
        assert_eq!(problem.message, *message);
        let line = usize::try_from(problem.line).unwrap() - 1;
        let column = usize::try_from(problem.column).unwrap() - 1;
        let at = &yaml.lines().nth(line).unwrap()[column..];
        assert!(at.starts_with(word), "{message}: points at {at:?}");
    }
}

fn rejects(profile: &str, expected: &[(&str, &str)]) {
    let yaml = with(profile, "timeline: {}");
    let problems = Scenario::parse(&yaml).expect_err(profile);
    points(&yaml, &problems, expected);
}

#[test]
fn a_day_has_parts_in_the_order_of_their_times() {
    let scenario = parse(EXAMPLE);
    assert_eq!(scenario.starts_at, Some(Duration::ZERO));
    let residents = habits(&scenario, "residents");
    let parts = residents.parts.iter().map(|part| {
        let spend = part.spend.iter();
        let spend: BTreeMap<_, _> = spend.map(|(name, share)| (name.as_str(), *share)).collect();
        (
            part.name.as_ref().unwrap().as_str(),
            part.from.as_secs() / 3600,
            spend,
        )
    });
    let expected = [
        (
            "day",
            7,
            BTreeMap::from([("rest", 85), ("browse", 12), ("stream", 3)]),
        ),
        (
            "evening",
            18,
            BTreeMap::from([("rest", 70), ("browse", 15), ("stream", 15)]),
        ),
        ("night", 23, BTreeMap::from([("rest", 100)])),
    ];
    assert_eq!(parts.collect::<Vec<_>>(), expected);
    assert_eq!(residents.early_or_late, Duration::from_mins(90));
    let rest = residents.behaviors.iter().next_back().unwrap().1;
    assert_eq!(rest.lasts, Some(Value::Fixed(900_000_000_000)));
    let What::Phones { action, .. } = &scenario.timeline.values().next().unwrap().what else {
        panic!("not for phones");
    };
    assert_eq!(*action, Action::Behave("browse".parse().unwrap()));
}

/// A single behavior needs no habits, and phones and groups can have all of these keys themselves.
#[test]
fn the_simplest_forms_are_enough() {
    let scenario = parse(&with(
        &format!("behaviors: {{{TWO}}}, habits: {{always: {{spend: {{rest: 90%, chat: 10%}}}}}}"),
        "timeline: {}",
    ));
    assert_eq!(scenario.starts_at, None);
    let one = habits(&scenario, "h");
    assert_eq!(one.parts.len(), 1);
    assert_eq!(one.parts[0].name, None);
    assert_eq!(one.parts[0].spend.values().collect::<Vec<_>>(), [&100]);

    let with_keys = |keys: &str| {
        with("behaviors: {rest: {}}", "timeline: {}")
            .replace("gnb: a}", &format!("gnb: a, {keys}}}"))
            .replace("profile: other}", &format!("{keys}}}"))
    };
    let keys = format!(
        "open_session_after: 1s, behaviors: {{{TWO}}}, habits: {{always: {{spend: {{rest: 90%, chat: 10%}}}}}}"
    );
    let scenario = parse(&with_keys(&keys));
    assert_eq!(habits(&scenario, "h"), habits(&scenario, "one"));
}

#[test]
fn habits_that_make_no_sense_are_refused() {
    let habits = |habits: &str| format!("behaviors: {{{TWO}}}, habits: {{{habits}}}");
    rejects(
        "habits: {a: {spend: {rest: 100%}}}, early_or_late: 1h",
        &[
            ("{a:", "`habits` needs the key `behaviors`"),
            ("1h", "`early_or_late` needs the key `behaviors`"),
        ],
    );
    rejects(
        &format!("traffic: {{app: {STREAM}}}, behaviors: {{rest: {{}}}}"),
        &[(
            "{rest",
            "a profile has either `traffic` or `behaviors`, which have their own `traffic`",
        )],
    );
    rejects(
        "behaviors: {}",
        &[("{}", "`behaviors` holds 1 to 32 of them")],
    );
    rejects(
        &format!("behaviors: {{{TWO}}}"),
        &[(
            "{rest",
            "several behaviors need the key `habits`, with the share of the time for each",
        )],
    );
    rejects(
        &habits(""),
        &[("{}", "`habits` holds 1 to 48 parts of the day")],
    );
    rejects(
        &habits("a: {spend: {}}"),
        &[("{}", "`spend` needs at least one behavior")],
    );
    rejects(
        &habits("a: {spend: {rest: 90%, chat: 11%}}"),
        &[(
            "{rest",
            "these shares have to add up to 100%, but give 101%",
        )],
    );
    rejects(
        &habits("a: {spend: {rest: 100%, chat: 0%}}"),
        &[("0%", "this takes no time, so leave it out")],
    );
    rejects(
        &habits("a: {spend: {rest: 90%, sleep: 10%}}"),
        &[("sleep", "there is no behavior called sleep")],
    );
    rejects(
        "behaviors: {rest: {}, chat: {lasts: 1min}}, habits: {a: {spend: {rest: 90%, chat: 10%}}}",
        &[(
            "rest",
            "the behavior rest needs the key `lasts`, because it does not have all of the time here",
        )],
    );
}

#[test]
fn times_of_day_that_make_no_sense_are_refused() {
    let habits = |habits: &str| format!("behaviors: {{{TWO}}}, habits: {{{habits}}}");
    let always = "{spend: {rest: 90%, chat: 10%}}";
    rejects(
        &habits(&format!(
            "a: {always}, b: {{from: \"08:00\", spend: {{rest: 100%}}}}"
        )),
        &[
            (
                "{spend",
                "with several parts of the day, each needs the key `from`, such as \"18:00\"",
            ),
            (
                "\"08",
                "a time of day needs the key `starts_at` of the scenario, such as `starts_at: \"06:00\"`",
            ),
        ],
    );
    rejects(
        &habits("a: {from: \"08:00\", spend: {rest: 100%}}"),
        &[
            (
                "\"08",
                "a single part of the day always goes on, so leave out `from`",
            ),
            (
                "\"08",
                "a time of day needs the key `starts_at` of the scenario, such as `starts_at: \"06:00\"`",
            ),
        ],
    );
    rejects(
        &format!("{}, early_or_late: 1h", habits(&format!("a: {always}"))),
        &[(
            "1h",
            "this has no effect, because no part of `habits` has a time of day in `from`",
        )],
    );
    let day =
        "a: {from: \"08:00\", spend: {rest: 100%}}, b: {from: \"08:00\", spend: {chat: 100%}}";
    let yaml = with(&habits(day), "timeline: {}\nstarts_at: \"00:00\"");
    let problems = Scenario::parse(&yaml).unwrap_err();
    points(
        &yaml,
        &problems,
        &[(
            "\"08",
            "another part of the day begins at the same time on line 7",
        )],
    );
    let day =
        "a: {from: \"08:00\", spend: {rest: 100%}}, b: {from: \"09:00\", spend: {chat: 100%}}";
    for (shift, message) in [
        (
            "13h",
            "a phone can begin its day at most `12h` earlier or later",
        ),
        (
            "0s",
            "all phones begin their day on time, so leave this out",
        ),
    ] {
        let profile = format!("{}, early_or_late: {shift}", habits(day));
        let yaml = with(&profile, "timeline: {}\nstarts_at: \"00:00\"");
        points(
            &yaml,
            &Scenario::parse(&yaml).unwrap_err(),
            &[(shift, message)],
        );
    }
}

#[test]
fn what_cannot_be_read_says_so() {
    let lasts = |lasts: &str| format!("behaviors: {{rest: {{lasts: {lasts}}}}}");
    rejects(
        &lasts("999ms"),
        &[("999ms", "`lasts` has to be at least `1s`")],
    );
    rejects(
        &lasts("{each_time: {average: 5s}}"),
        &[(
            "{each",
            "each turn has a random length anyway, so leave out `each_time`",
        )],
    );
    rejects(
        &lasts("{from: 5min, to: 1min}"),
        &[("{from", "`from` has to be less than `to`")],
    );
    rejects(
        "behaviors: {chat: {traffic: {app: {every: 1s}}}}",
        &[("{every", "a stream needs `uplink` or `downlink`")],
    );
    rejects(
        "behaviors: {chat: {trafic: none}}",
        &[(
            "none",
            "unknown field `trafic`, expected one of `lasts`, `traffic`, `misbehave`",
        )],
    );
    for time in ["7:00", "24:00", "07:60", "07:00:00", "+7:00", "noon"] {
        let yaml = with(
            "behaviors: {rest: {}}",
            &format!("timeline: {{}}\nstarts_at: \"{time}\""),
        );
        let message = format!(
            "invalid time of day {time:?}, expected hours and minutes from \"00:00\" to \"23:59\""
        );
        points(
            &yaml,
            &Scenario::parse(&yaml).unwrap_err(),
            &[(&format!("\"{time}"), &message)],
        );
    }
    // Without quotes, it is the same.
    let yaml = with("behaviors: {rest: {}}", "timeline: {}\nstarts_at: 07:30");
    assert_eq!(parse(&yaml).starts_at, Some(Duration::from_mins(450)));
}

/// Everybody who is chosen has to know the behavior, and the step can say nothing else about traffic.
#[test]
fn a_step_can_choose_a_behavior_that_all_have() {
    let steps = |who: &str, keys: &str| {
        let habits = format!("behaviors: {{{TWO}}}, habits: {{a: {{spend: {{rest: 100%}}}}}}");
        with(
            &habits,
            &format!("timeline: {{\n  s: {{at: 5s, who: {who}, do: change_traffic, {keys}}}}}"),
        )
    };
    for who in ["g", "[g, h]", "g-3", "{profile: [p, other]}"] {
        parse(&steps(who, "behavior: chat"));
    }
    parse(&steps("g", "behavior: rest, for: 5s"));
    for (who, whose) in [
        ("h", "the profile other of h"),
        ("[g, h]", "the profile other of h"),
        ("one", "one"),
        ("{share: 10%}", "one"),
    ] {
        let yaml = steps(who, "behavior: rest");
        let message = format!(
            "everybody who can do this step needs the behavior rest, but {whose} does not have it"
        );
        let problems = Scenario::parse(&yaml).unwrap_err();
        let last = problems.last().unwrap();
        assert_eq!(last.message, message, "{problems:?}");
    }
    let yaml = steps("g", "behavior: chat, traffic: none, server: internet");
    let expected = [
        (
            "none",
            "the profile says what chat is, so leave out `traffic`",
        ),
        (
            "internet",
            "the profile says what chat is, so leave out `server`",
        ),
    ];
    points(&yaml, &Scenario::parse(&yaml).unwrap_err(), &expected);
}

/// What a phone draws once is in the dataset, and stays the same whatever others there are.
#[test]
fn each_phone_has_its_own_numbers() {
    let profile = "early_or_late: 1h, behaviors: {rest: {lasts: {from: 5min, to: 20min}}, chat: {lasts: 1min, \
                   traffic: {app: {every: {from: 1s, to: 9s}, first: random, uplink: {packets: 1, octets: 99}}}}}, \
                   habits: {a: {from: \"02:00\", spend: {rest: 50%, chat: 50%}}, b: {from: \"09:00\", spend: {rest: 100%}}}";
    let scenario = parse(&with(profile, "timeline: {}\nstarts_at: \"00:30\""));
    let members: Vec<_> = scenario
        .members()
        .filter(|it| it.profile.is_some_and(|it| it.as_str() == "p"))
        .collect();
    let values = &members[0].values;
    let keys: Vec<_> = values.keys().map(AsRef::as_ref).collect();
    let app = "behaviors/chat/traffic/app";
    let expected = [
        &format!("{app}/every"),
        &format!("{app}/first"),
        "behaviors/rest/lasts",
        "early_or_late",
    ];
    assert_eq!(keys, expected);
    let habits = habits(&scenario, "g");
    let mut late = 0;
    for phone in &members {
        let shift = phone.values["early_or_late"].as_i64().unwrap();
        assert!(shift.abs() <= 3_600_000_000_000);
        late += u32::from(shift > 0);
        // It is late if it is still the day before for it.
        let time = habits.time_of_phone(Duration::from_mins(30), 1, phone.supi);
        let expected = (1_800_000_000_000 - i128::from(shift)).rem_euclid(86_400_000_000_000);
        assert_eq!(i128::try_from(time.as_nanos()).unwrap(), expected);
        let lasts = habits
            .lasts(&"rest".parse().unwrap(), 1, phone.supi)
            .unwrap();
        assert_eq!(phone.values["behaviors/rest/lasts"], lasts);
        assert!((300_000_000_000..=1_200_000_000_000).contains(&lasts));
    }
    assert!((1..10).contains(&late));
}

#[test]
fn a_stream_that_is_mostly_cut_gets_a_hint() {
    let hints = |every: &str, spend: &str| {
        let profile = format!(
            "behaviors: {{rest: {{lasts: 10min}}, chat: {{lasts: 5min, traffic: {{app: {{every: {every}, uplink: {{packets: 1, octets: 99}}}}}}}}}}, habits: {{a: {{spend: {{{spend}}}}}}}"
        );
        let yaml = with(&profile, "timeline: {}");
        let (_, hints) = Scenario::parse_with_hints(&yaml).unwrap();
        hints
            .into_iter()
            .map(|hint| hint.message)
            .collect::<Vec<_>>()
    };
    let both = "rest: 50%, chat: 50%";
    let expected = "most turns of the behavior chat are over before the first burst of its stream app, which starts \
                    over in each turn. A longer `lasts`, a shorter `first` or `{each_time: {average: ...}}` helps";
    assert_eq!(hints("6min", both), [expected]);
    assert_eq!(hints("6min, first: 1s", both), [""; 0]);
    assert_eq!(hints("{each_time: {average: 6min}}", both), [""; 0]);
    assert_eq!(hints("5min", both), [""; 0]);
    // It has one turn, which takes the whole time.
    assert_eq!(hints("6min", "chat: 100%"), [""; 0]);
}

#[test]
fn phones_can_misbehave_by_habit() {
    let attack = |keys: &str| {
        format!(
            "behaviors: {{rest: {{lasts: 10min}}, attack: {{lasts: 2min, {keys}}}}}, \
             habits: {{always: {{spend: {{rest: 90%, attack: 10%}}}}}}"
        )
    };
    let scenario = parse(&with(
        &attack("misbehave: {do: wrong_keys, every: 100ms}"),
        "timeline: {}",
    ));
    let found = habits(&scenario, "g");
    assert!(found.misbehave());
    let misbehave = found.behaviors["attack"].misbehave;
    let misbehave = misbehave.unwrap();
    assert_eq!(misbehave.how, MisbehaviorKind::WrongKeys);
    assert_eq!(misbehave.every, Duration::from_millis(100));
    assert_eq!(misbehave.times, None);
    let phones: Vec<_> = scenario.misbehaving_phones().collect();
    assert_eq!(phones.len(), 10);
    assert_eq!(phones[0], scenario.groups["g"].first_supi);

    let way = "\"register\" is no way to misbehave, expected replay, flood, malformed, wrong_keys or take_over";
    let both = format!("traffic: {{app: {STREAM}}}, misbehave: {{do: flood, every: 1s}}");
    for (keys, at, message) in [
        ("misbehave: {do: register, every: 1s}", "register", way),
        (
            "misbehave: {do: flood, every: 0s}",
            "0s",
            "`every` has to be more than zero",
        ),
        (
            "misbehave: {do: flood}",
            "{do:",
            "`misbehave` needs the keys `do` and `every`",
        ),
        (
            "misbehave: flood",
            "flood",
            "`misbehave` is a map with the keys `do` and `every`, such as {do: flood, every: 100ms}",
        ),
        (
            &*both,
            "{do:",
            "a behavior has either `traffic` or `misbehave`",
        ),
    ] {
        rejects(&attack(keys), &[(at, message)]);
    }

    let step = "timeline: {now: {at: 1s, who: g, do: change_traffic, behavior: attack, for: 1min}}";
    let yaml = with(&attack("misbehave: {do: flood, every: 1s}"), step);
    let message = "phones misbehave in the behavior attack, and `change_traffic` can only choose traffic. For an \
                   attack at a certain moment, use a step such as `do: flood`";
    points(
        &yaml,
        &Scenario::parse(&yaml).unwrap_err(),
        &[("attack, for", message)],
    );
}
