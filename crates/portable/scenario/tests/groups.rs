//! Tests of groups of phones against `scenarios/two-groups.yaml`.

use rusty_core_scenario::{Authentication, Name, Phone, Problem, Scenario, Subscription};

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

/// The phones of a group.
fn group(scenario: &Scenario, name: &str) -> Vec<(Name, Phone)> {
    let prefix = format!("{name}-");
    let mut phones = scenario.every_phone();
    phones.retain(|phone, _| phone.as_str().starts_with(&prefix));
    phones.into_iter().collect()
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
fn changing_one_group_leaves_the_phones_of_the_others() {
    let original = parse(EXAMPLE);
    let people = group(&original, "people");
    for (from, to) in [
        ("count: 30", "count: 3"),
        ("imsi-999700000001001", "imsi-999700000005001"),
        ("gnbs: [gnb-2]", "gnbs: [gnb-1]"),
        ("    slice: \"3\"\n", ""),
        ("sensors", "cameras"),
    ] {
        assert!(EXAMPLE.contains(from), "{from}");
        let changed = parse(&EXAMPLE.replace(from, to));
        assert_ne!(changed.every_phone(), original.every_phone(), "{to}");
        assert_eq!(group(&changed, "people"), people, "{to}");
    }
}

#[test]
fn a_larger_group_keeps_the_phones_that_it_had() {
    let phones = group(&parse(EXAMPLE), "people");
    let more = group(&parse(&edited("count: 20", "count: 25")), "people");
    assert_eq!(more.len(), 25);
    assert!(phones.iter().all(|phone| more.contains(phone)));
}

#[test]
fn the_seed_changes_neither_phones_nor_the_hash() {
    let (one, two) = (parse(EXAMPLE), parse(&edited("seed: 1", "seed: 2")));
    assert_eq!(one.every_phone(), two.every_phone());
    assert_eq!(one.hash(), two.hash());
}

/// The example, which goes on for a minute, with these steps for its sensors.
fn sensors(steps: &str) -> String {
    let own = "  sensors-start: {at: 2s, who: sensors, do: register, gap: 100ms}\n";
    edited(own, steps).replace("at: 10s", "at: 60s")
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
