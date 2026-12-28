//! Tests of groups of phones against `scenarios/two-groups.yaml`.

use std::collections::BTreeSet;
use std::time::Duration;

use rusty_core_scenario::{
    Action, Authentication, Name, Phone, PhoneStep, Problem, Scenario, Subscription,
};
use rusty_core_types::PduSessionId;

const EXAMPLE: &str = include_str!("../../../../scenarios/two-groups.yaml");

/// The example with one piece of text, which must exist, replaced.
fn edited(from: &str, to: &str) -> String {
    assert!(
        EXAMPLE.contains(from),
        "the example does not contain {from:?}"
    );
    EXAMPLE.replacen(from, to, 1)
}

fn parse(yaml: &str) -> Scenario {
    Scenario::parse(yaml).expect("a valid scenario")
}

fn name(text: &str) -> Name {
    text.parse().expect("a valid name")
}

/// What the phones of a group are and do. The numbers of the steps depend on all others, so they
/// are left out.
fn group(scenario: &Scenario, name: &str) -> (Vec<(Name, Phone)>, Vec<PhoneStep>) {
    let prefix = format!("{name}-");
    let is_in = |phone: &Name| phone.as_str().starts_with(&prefix);
    let phones = scenario.every_phone().into_iter();
    let steps = scenario.every_step().into_iter();
    (
        phones.filter(|(name, _)| is_in(name)).collect(),
        steps
            .filter(|step| is_in(&step.phone))
            .map(|mut step| {
                step.step = 0;
                step
            })
            .collect(),
    )
}

/// When each phone of a group registers, by its number.
fn arrivals(scenario: &Scenario, group: &str) -> Vec<Duration> {
    let steps = scenario.every_step();
    let count = scenario.groups[group].count;
    let of = |number| {
        let phone = name(&format!("{group}-{number}"));
        let mut steps = steps.iter();
        let step = steps.find(|step| step.phone == phone && step.action == Action::Register);
        step.expect("every phone registers").at
    };
    (1..=count).map(of).collect()
}

/// Expects one problem, at the line that starts like this and with this in its message.
fn rejects(yaml: &str, line: &str, message: &str) {
    let problems = Scenario::parse(yaml).expect_err("the scenario should be rejected");
    let [Problem { line: at, .. }] = problems[..] else {
        panic!("{problems:?}")
    };
    let at = usize::try_from(at).expect("a line number") - 1;
    let text = yaml.lines().nth(at).unwrap_or_default().trim();
    assert!(text.starts_with(line), "{problems:?} is at {text:?}");
    assert!(problems[0].message.contains(message), "{problems:?}");
}

#[test]
fn a_group_stands_for_its_phones() {
    let scenario = parse(EXAMPLE);
    let phones = scenario.every_phone();

    assert_eq!(phones.len(), 50);
    assert!(scenario.phones.is_empty());
    for (phone, supi, gnb, slice) in [
        ("people-1", "imsi-999700000000001", "gnb-1", "1"),
        ("people-2", "imsi-999700000000002", "gnb-2", "1"),
        ("people-3", "imsi-999700000000003", "gnb-1", "1"),
        ("people-20", "imsi-999700000000020", "gnb-2", "1"),
        ("sensors-1", "imsi-999700000001001", "gnb-2", "3"),
        ("sensors-30", "imsi-999700000001030", "gnb-2", "3"),
    ] {
        let found = &phones[phone];
        assert_eq!(found.supi, supi.parse().unwrap(), "{phone}");
        assert_eq!(found.gnb.as_str(), gnb, "{phone}");
        assert_eq!(found.slice, Some(slice.parse().unwrap()), "{phone}");
        assert_eq!(found.subscription, Subscription::Valid, "{phone}");
        assert_eq!(found.authentication, Authentication::FiveGAka, "{phone}");
    }

    let yaml = edited(
        "    slice: \"3\"\n",
        "    subscription: unknown\n    authentication: eap_aka_prime\n",
    );
    let sensor = &parse(&yaml).every_phone()["sensors-1"];
    assert_eq!(sensor.slice, None);
    assert_eq!(sensor.subscription, Subscription::Unknown);
    assert_eq!(sensor.authentication, Authentication::EapAkaPrime);
}

#[test]
fn phones_ask_for_the_slices_of_their_group() {
    let yaml = edited("slice: \"3\"", "requested_slices: [\"9\", 3]");
    let phones = parse(&yaml).every_phone();
    let expected = ["3", "9"].map(|slice| slice.parse().unwrap());
    assert_eq!(phones["sensors-30"].requested_slices, expected);
    assert_eq!(phones["people-1"].requested_slices, []);
}

#[test]
fn a_step_spreads_over_the_phones_of_a_group() {
    let start = Duration::from_secs(2);
    let steady = arrivals(&parse(EXAMPLE), "sensors");
    let expected = (0..30).map(|index| start + Duration::from_millis(100) * index);
    assert!(steady.iter().copied().eq(expected), "{steady:?}");

    let together = edited(", gap: 100ms", "");
    let together = arrivals(&parse(&together), "sensors");
    assert_eq!(together, [start; 30]);

    let random = arrivals(&parse(EXAMPLE), "people");
    let range = Duration::from_secs(1)..Duration::from_secs(9);
    assert!(random.iter().all(|at| range.contains(at)), "{random:?}");
    let different: BTreeSet<_> = random.iter().collect();
    assert_eq!(different.len(), random.len());
}

/// With 4,000 phones, each quarter has 1,000 of them, give or take 27 (one standard
/// deviation).
#[test]
fn random_times_are_spread_evenly() {
    let scenario = parse(
        &edited("count: 20", "count: 4000").replace("imsi-999700000001001", "imsi-999700000009001"),
    );
    let mut quarters = [0_u32; 4];
    for at in arrivals(&scenario, "people") {
        let quarter = (at.as_secs() - 1) / 2;
        quarters[usize::try_from(quarter).unwrap()] += 1;
    }
    let is_near = |count: &u32| (850..=1150).contains(count);
    assert!(quarters.iter().all(is_near), "{quarters:?}");
}

/// Changing this value changes every run with `over`, so do it only on purpose and
/// say so in the changelog. Computed with `sha256sum`.
#[test]
fn random_times_stay_the_same_between_versions() {
    let first = arrivals(&parse(EXAMPLE), "people")[0];
    assert_eq!(first, Duration::from_nanos(1_036_032_344));
}

#[test]
fn a_phone_opens_its_session_after_it_registers() {
    let (_, steps) = group(&parse(EXAMPLE), "sensors");
    let steps: Vec<_> = steps
        .into_iter()
        .filter(|step| step.phone == name("sensors-2"))
        .collect();
    let [register, open] = &steps[..] else {
        panic!("{steps:?}")
    };
    assert_eq!(register.at, Duration::from_millis(2100));
    assert_eq!(register.action, Action::Register);
    assert_eq!(open.at, Duration::from_millis(3100));
    let session = PduSessionId::new(1).unwrap();
    assert!(
        matches!(&open.action, Action::OpenSession(open) if open.session == session),
        "{open:?}"
    );

    let without = edited("    open_session_after: 1s\n", "");
    let (_, steps) = group(&parse(&without), "sensors");
    assert_eq!(steps.len(), 30);
    assert!(steps.iter().all(|step| step.action == Action::Register));
}

#[test]
fn changing_one_group_leaves_the_others_as_they_were() {
    let original = parse(EXAMPLE);
    let people = group(&original, "people");
    let sensors = "count: 30\n    first_supi: imsi-999700000001001\n    gnbs: [gnb-2]";
    for (from, to) in [
        ("count: 30", "count: 3"),
        (
            sensors,
            "count: 40\n    first_supi: imsi-999700000005001\n    gnbs: [gnb-1]",
        ),
        ("    slice: \"3\"\n", ""),
        ("gap: 100ms", "over: 1s"),
        ("open_session_after: 1s", "open_session_after: 2s"),
        ("sensors", "cameras"),
        ("sensors-start", "cameras-start"),
    ] {
        assert!(EXAMPLE.contains(from), "{from}");
        let changed = parse(&EXAMPLE.replace(from, to));
        assert_ne!(changed.every_phone().len() + changed.every_step().len(), 0);
        assert_ne!(changed, original, "{to}");
        assert_eq!(group(&changed, "people"), people, "{to}");
    }
}

#[test]
fn a_larger_group_keeps_the_phones_that_it_had() {
    let (phones, steps) = group(&parse(EXAMPLE), "people");
    let larger = parse(&edited("count: 20", "count: 25"));
    let (more_phones, more_steps) = group(&larger, "people");
    assert_eq!(more_phones.len(), 25);
    assert!(phones.iter().all(|phone| more_phones.contains(phone)));
    assert!(steps.iter().all(|step| more_steps.contains(step)));
}

#[test]
fn the_seed_changes_random_times_and_nothing_else() {
    let (one, two) = (parse(EXAMPLE), parse(&edited("seed: 1", "seed: 2")));
    assert_eq!(one.every_phone(), two.every_phone());
    assert_eq!(group(&one, "sensors"), group(&two, "sensors"));
    assert_ne!(arrivals(&one, "people"), arrivals(&two, "people"));
    assert_eq!(one.hash(), two.hash());
}

#[test]
fn steps_at_the_same_time_are_in_the_order_of_their_names() {
    let yaml = edited(
        "phones: {}",
        "phones:\n  one: {supi: imsi-999700000009000, gnb: gnb-1}",
    )
    .replace(
        "timeline:",
        "timeline:\n  r1: {at: 2s, who: one, do: register}\n  \
         r2: {at: 2s, who: one, do: ping}\n  t: {at: 2s, who: sensors-1, do: ping}",
    );
    let steps = parse(&yaml).every_step();
    assert!(steps.is_sorted_by_key(|step| (step.at, step.step)));
    let two = Duration::from_secs(2);
    let at_two: Vec<_> = steps.iter().filter(|step| step.at == two).collect();
    let [one, two, three, four] = at_two[..] else {
        panic!("{at_two:?}")
    };
    assert_eq!((&one.phone, &one.action), (&name("one"), &Action::Register));
    assert!(matches!(two.action, Action::Ping(_)));
    assert_eq!((&two.phone, two.step), (&name("one"), 2));
    // The step for all sensors is called `sensors-start`, which comes before `t`.
    let first = name("sensors-1");
    assert_eq!((&three.phone, &three.action), (&first, &Action::Register));
    assert_eq!((&four.phone, four.step), (&first, 4));
}

/// The example, which goes on for a minute, with these steps for its sensors.
fn sensors(steps: &str) -> String {
    let own = "  sensors-start: {at: 2s, who: sensors, do: register, gap: 100ms}\n";
    edited(own, steps).replace("at: 10s", "at: 60s")
}

/// When the sensor with this number does what, in whole milliseconds.
fn of_sensor(yaml: &str, number: u32) -> Vec<(u128, &'static str)> {
    let (_, steps) = group(&parse(yaml), "sensors");
    let phone = name(&format!("sensors-{number}"));
    let steps = steps.into_iter().filter(|step| step.phone == phone);
    let steps = steps.map(|step| {
        let action = match step.action {
            Action::Register => "register",
            Action::Deregister => "deregister",
            Action::SwitchOff => "switch_off",
            Action::NetworkDeregister => "network_deregister",
            Action::OpenSession(_) => "open_session",
            Action::Misbehave(_) => "misbehave",
            _ => "other",
        };
        (step.at.as_millis(), action)
    });
    steps.collect()
}

#[test]
fn a_group_can_do_what_a_phone_can() {
    let yaml = sensors(
        "  a: {at: 2s, who: sensors, do: register, gap: 100ms}\n  \
         b: {at: 20s, who: sensors, do: switch_off}\n  \
         c: {at: 30s, who: sensors, do: register}\n  \
         d: {at: 40s, who: sensors-3, do: deregister, gap: 7s}\n  \
         e: {at: 50s, who: sensors, do: flood, over: 1s}\n",
    );
    let both = [
        (20_000, "switch_off"),
        (30_000, "register"),
        // It opens a data session after each registration.
        (31_000, "open_session"),
    ];
    let mut second = of_sensor(&yaml, 2);
    let mut third = of_sensor(&yaml, 3);
    for (steps, start) in [(&mut second, 2_100), (&mut third, 2_200)] {
        assert_eq!(
            steps[..2],
            [(start, "register"), (start + 1000, "open_session")]
        );
        assert_eq!(steps[2..5], both);
        let (at, misbehaves) = steps.pop().unwrap();
        assert_eq!(misbehaves, "misbehave");
        assert!((50_000..51_000).contains(&at), "{at}");
    }
    assert_eq!(second.len(), 5);
    // One phone waits for nobody.
    assert_eq!(third[5..], [(40_000, "deregister")]);
}

/// Otherwise it would open a session of a registration that is over, or two in the new one.
#[test]
fn a_phone_opens_no_session_for_a_registration_that_is_over() {
    let steps = |at: &str, action: &str| {
        let yaml = sensors(&format!(
            "  a: {{at: 2s, who: sensors, do: register}}\n  \
             b: {{at: {at}, who: sensors-1, do: {action}}}\n"
        ));
        assert_eq!(of_sensor(&yaml, 2).len(), 2);
        let steps = of_sensor(&yaml, 1).into_iter();
        let opens = steps.filter(|(_, action)| *action == "open_session");
        opens.map(|(at, _)| at).collect::<Vec<_>>()
    };
    for (at, action, expected) in [
        ("2500ms", "register", &[3500][..]),
        ("2500ms", "deregister", &[]),
        ("2500ms", "switch_off", &[]),
        ("2500ms", "network_deregister", &[]),
        ("2500ms", "flood", &[3000]),
        ("3s", "switch_off", &[]),
        ("3s", "register", &[4000]),
        ("3001ms", "register", &[3000, 4001]),
        ("3001ms", "switch_off", &[3000]),
        // The registration wins over a removal at the same moment.
        ("2s", "network_deregister", &[3000]),
    ] {
        assert_eq!(steps(at, action), expected, "{action} at {at}");
    }
}

/// Phones of a group do not all have the same steps in the same order.
#[test]
fn finds_steps_that_do_not_fit_for_each_phone() {
    let register = "  a: {at: 2s, who: sensors, do: register, gap: 1s}\n";
    let left = "no registration left";
    for (steps, message) in [
        // Sensor 3 registers at 4 s.
        (
            "  b: {at: 3s, who: sensors-3, do: deregister}\n",
            Some(left),
        ),
        ("  b: {at: 4s, who: sensors-3, do: deregister}\n", None),
        ("  b: {at: 5s, who: sensors-3, do: deregister}\n", None),
        (
            "  0: {at: 4s, who: sensors-3, do: deregister}\n",
            Some("Steps at the same moment happen in the order of their names"),
        ),
        // The last one registers at 31 s.
        ("  b: {at: 1s, who: sensors, do: deregister}\n", Some(left)),
        ("  b: {at: 31s, who: sensors, do: deregister}\n", None),
        (
            "  b: {at: 3s, who: sensors, do: deregister, gap: 1s}\n",
            None,
        ),
        // Chance decides what is first.
        (
            "  b: {at: 1s, who: sensors-3, do: deregister, over: 9s}\n",
            None,
        ),
        (
            "  b: {at: 1s, who: sensors-3, do: deregister, over: 3s}\n",
            Some(left),
        ),
        (
            "  b: {at: 40s, who: sensors, do: switch_off, over: 9s}\n  \
             c: {at: 50s, who: sensors, do: close_session}\n",
            Some("has no session 1"),
        ),
        (
            "  b: {at: 40s, who: sensors, do: switch_off, over: 9s}\n  \
             c: {at: 45s, who: sensors, do: close_session}\n",
            None,
        ),
        // The very last moment at which one of them can have left.
        (
            "  b: {at: 40s, who: sensors, do: switch_off, over: 9s}\n  \
             c: {at: 48999999999ns, who: sensors, do: close_session}\n",
            None,
        ),
        (
            "  b: {at: 40s, who: sensors, do: switch_off, over: 9s}\n  \
             c: {at: 49s, who: sensors, do: close_session}\n",
            Some("has no session 1"),
        ),
        ("  b: {at: 40s, who: sensors, do: close_session}\n", None),
        (
            "  b: {at: 40s, who: sensors, do: close_session}\n  \
             c: {at: 41s, who: sensors, do: close_session}\n",
            Some("sensors has no session 1"),
        ),
    ] {
        let yaml = sensors(&format!("{register}{steps}"));
        match (Scenario::parse(&yaml), message) {
            (Ok(_), None) => {}
            (Err(problems), Some(message)) => {
                let [problem] = &problems[..] else {
                    panic!("{steps}: {problems:?}")
                };
                assert!(problem.message.contains(message), "{steps}: {problem}");
            }
            (found, _) => panic!("{steps}: {:?}", found.map(|_| "accepted")),
        }
    }
}

#[test]
fn rejects_steps_that_do_not_spread() {
    for (keys, word, message) in [
        ("gap: 0s", "0s", "`gap` has to be more than zero"),
        ("over: 0s", "0s", "`over` has to be more than zero"),
        (
            "gap: 1ms, over: 1s",
            "1ms",
            "`gap` and `over` exclude each other",
        ),
        (
            "gap: 2s",
            "2s,",
            "the run stops before all of these phones have done this",
        ),
        (
            "over: 58000000001ns",
            "2s,",
            "the run stops before all of these phones have done this",
        ),
        (
            "over: 2s, every: 1s",
            "1s}",
            "`over` cannot take longer than `every`, or rounds would overlap",
        ),
        (
            "over: 2s, every: 1s, times: 2",
            "1s,",
            "`over` cannot take longer than `every`, or rounds would overlap",
        ),
        (
            "gap: 100ms, every: 2899ms",
            "2899ms",
            "the whole queue of `gap` cannot take longer than `every`, or rounds would overlap",
        ),
    ] {
        let yaml = sensors(&format!(
            "  a: {{at: 2s, who: sensors, do: flood, {keys}}}\n"
        ));
        let problems = Scenario::parse(&yaml).expect_err(keys);
        let [problem] = &problems[..] else {
            panic!("{keys}: {problems:?}")
        };
        assert_eq!(problem.message, message, "{keys}");
        let line = yaml.lines().nth(usize::try_from(problem.line).unwrap() - 1);
        let column = usize::try_from(problem.column).unwrap() - 1;
        let at = &line.unwrap_or_default()[column..];
        assert!(at.starts_with(word), "{keys}: points at {at:?}");
    }
    for keys in [
        "over: 58s",
        "gap: 1999ms",
        "over: 1s, every: 1s",
        "gap: 100ms, every: 2900ms",
        "over: 2s, every: 1s, times: 1",
    ] {
        let yaml = sensors(&format!(
            "  a: {{at: 2s, who: sensors, do: flood, {keys}}}\n"
        ));
        assert!(Scenario::parse(&yaml).is_ok(), "{keys}");
    }
}

#[test]
fn hash_covers_groups() {
    let original = parse(EXAMPLE).hash();
    let renamed = parse(&EXAMPLE.replace("sensors", "cameras"));
    assert_ne!(renamed.hash(), original);
    for (from, to) in [
        ("count: 30", "count: 29"),
        ("imsi-999700000001001", "imsi-999700000001002"),
        ("[gnb-1, gnb-2]", "[gnb-2, gnb-1]"),
        ("    slice: \"3\"", "    slice: \"1\""),
        ("    slice: \"3\"\n", ""),
        (
            "    slice: \"3\"\n",
            "    slice: \"3\"\n    requested_slices: [\"3\"]\n",
        ),
        ("sensors-start", "sensors-begin"),
        ("at: 2s", "at: 3s"),
        ("gap: 100ms", "gap: 101ms"),
        (", gap: 100ms", ""),
        ("gap: 100ms", "over: 100ms"),
        ("over: 8s", "over: 7s"),
        ("open_session_after: 1s", "open_session_after: 2s"),
        ("    open_session_after: 1s\n", ""),
        ("count: 30", "subscription: wrong_key\n    count: 30"),
        ("count: 30", "authentication: eap_aka_prime\n    count: 30"),
    ] {
        assert_ne!(parse(&edited(from, to)).hash(), original, "{to}");
    }
    let spelled_out = edited("count: 30", "subscription: valid\n    count: 30");
    assert_eq!(parse(&spelled_out).hash(), original);
}

/// Older files have no such section.
#[test]
fn a_scenario_without_groups_can_say_so() {
    let ping = include_str!("../../../../scenarios/one-ping.yaml");
    let empty = ping.replace("timeline:", "groups: {}\ntimeline:");
    assert_ne!(empty, ping);
    assert_eq!(parse(&empty), parse(ping));
    assert_eq!(parse(&empty).hash(), parse(ping).hash());
}

#[test]
fn rejects_groups_that_cannot_be() {
    let long = "x".repeat(61);
    let renamed = EXAMPLE
        .replace("sensors", &long)
        .replace(&format!("{long}-start"), "start");
    rejects(&renamed, "count: 30", "more than 63 characters");
    for (from, to, line, message) in [
        ("count: 30", "count: 0", "count: 0", "at least one phone"),
        ("count: 30", "count: -1", "count: -1", ""),
        (
            "imsi-999700000001001",
            "imsi-001010000001001",
            "first_supi: imsi-00101",
            "does not belong to network 999-70",
        ),
        (
            "imsi-999700000001001",
            "imsi-999709999999971",
            "first_supi:",
            "too few identities",
        ),
        ("gnbs: [gnb-2]", "gnbs: []", "gnbs: []", "at least one gNB"),
        (
            "gnbs: [gnb-2]",
            "gnbs: [gnb-3]",
            "gnbs: [gnb-3]",
            "no gNB named gnb-3",
        ),
        (
            "[gnb-1, gnb-2]",
            "[gnb-1, gnb-1]",
            "gnbs:",
            "gnb-1 is already on",
        ),
        ("slice: \"3\"", "slice: \"2\"", "slice: \"2\"", "no slice 2"),
        ("slice: \"3\"", "slice:", "slice:", ""),
        (
            "slice: \"3\"",
            "requested_slices: []",
            "requested_slices:",
            "leave out the key",
        ),
        (
            "slice: \"3\"",
            "requested_slices: [1, 2, 3, 4, 5, 6, 7, 8, 9]",
            "requested_slices:",
            "at most 8 slices",
        ),
        (
            "slice: \"3\"",
            "requested_slices: [9, 1, 9]",
            "requested_slices:",
            "slice 9 is already on",
        ),
        (
            "open_session_after: 1s",
            "open_session_after:",
            "open_session_after:",
            "",
        ),
        ("count: 30", "size: 30", "size: 30", "unknown field"),
        (
            "count: 30",
            "count: 30\n    arrival: {start: 1s, pattern: together}",
            "arrival:",
            "Remove `arrival`",
        ),
    ] {
        rejects(&edited(from, to), line, message);
    }
}

#[test]
fn rejects_phones_that_are_in_two_places() {
    for (from, to, line, message) in [
        (
            "imsi-999700000001001",
            "imsi-999700000000020",
            "first_supi: imsi-999700000000020",
            "this group and line 27 would share a SUPI",
        ),
        (
            "phones: {}",
            "phones:\n  one: {supi: imsi-999700000001030, gnb: gnb-1}",
            "first_supi: imsi-999700000001001",
            "this group and line 23 would share a SUPI",
        ),
        (
            "phones: {}",
            "phones:\n  sensors-30: {supi: imsi-999700000009000, gnb: gnb-1}",
            "sensors-30:",
            "a phone in the group sensors is called sensors-30 too",
        ),
        (
            "timeline:",
            "timeline:\n  a: {at: 9s, who: sensors-31, do: ping}",
            "a:",
            "no phone or group named sensors-31",
        ),
    ] {
        rejects(&edited(from, to), line, message);
    }
}

#[test]
fn accepts_groups_at_the_limits() {
    let long = "x".repeat(60);
    for (from, to) in [
        ("count: 30", "count: 499980"),
        ("imsi-999700000001001", "imsi-999709999999970"),
        ("imsi-999700000001001", "imsi-999700000000021"),
        (
            "phones: {}",
            "phones:\n  sensors-31: {supi: imsi-999700000001031, gnb: gnb-1}\n  \
             sensors-01: {supi: imsi-999700000001000, gnb: gnb-1}",
        ),
    ] {
        let yaml = edited(from, to).replace("gap: 100ms", "gap: 1us");
        assert!(Scenario::parse(&yaml).is_ok(), "{to}");
    }
    assert!(
        Scenario::parse(
            &EXAMPLE
                .replace("sensors", &long)
                .replace(&format!("{long}-start"), "s")
        )
        .is_ok()
    );
    let too_many = edited("count: 30", "count: 499981").replace("gap: 100ms", "gap: 1us");
    rejects(&too_many, "count: 499981", "at most 500000 phones");
}

/// The last sensor opens its session after 2 s + 29 * 100 ms + 1 s, and the last of the
/// people could do so just before 9.5 s.
#[test]
fn every_phone_has_to_be_done_before_the_run_stops() {
    let message = "the run stops before all of these phones open their data sessions";
    let only_sensors = |stop: &str| {
        let own = "  people-arrive: {at: 1s, who: people, do: register, over: 8s}\n";
        edited(own, "").replace("at: 10s", &format!("at: {stop}"))
    };
    rejects(&only_sensors("5900ms"), "sensors-start:", message);
    assert!(Scenario::parse(&only_sensors("5900001us")).is_ok());

    rejects(&edited("at: 10s", "at: 9499ms"), "people-arrive:", message);
    assert!(Scenario::parse(&edited("at: 10s", "at: 9500ms")).is_ok());

    // Too long to compute.
    let forever = edited("gap: 100ms", "gap: 5000000h").replace("30", "499980");
    let message = "the run stops before all of these phones have done this";
    rejects(&forever, "sensors-start:", message);
}

#[test]
fn a_group_that_shares_many_identities_is_reported_once() {
    let phones: Vec<_> = (1..=5)
        .map(|number| format!("  p{number}: {{supi: imsi-99970000000100{number}, gnb: gnb-1}}"))
        .collect();
    let phones = format!("phones:\n{}", phones.join("\n"));
    rejects(
        &edited("phones: {}", &phones),
        "first_supi: imsi-999700000001001",
        "would share a SUPI",
    );
}
