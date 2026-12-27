//! Tests of groups of phones against `scenarios/two-groups.yaml`.

use std::collections::BTreeSet;
use std::time::Duration;

use rusty_core_scenario::{
    Action, Authentication, Name, Phone, Problem, Scenario, Step, Subscription,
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

/// What the phones of a group are and do.
fn group(scenario: &Scenario, name: &str) -> (Vec<(Name, Phone)>, Vec<Step>) {
    let prefix = format!("{name}-");
    let is_in = |phone: &Name| phone.as_str().starts_with(&prefix);
    let phones = scenario.every_phone().into_iter();
    let steps = scenario.every_step().into_iter();
    (
        phones.filter(|(name, _)| is_in(name)).collect(),
        steps.filter(|step| is_in(&step.phone)).collect(),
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
fn phones_arrive_in_the_pattern_of_their_group() {
    let start = Duration::from_secs(2);
    let steady = arrivals(&parse(EXAMPLE), "sensors");
    let expected = (0..30).map(|index| start + Duration::from_millis(100) * index);
    assert!(steady.iter().copied().eq(expected), "{steady:?}");

    let together = edited("steady\n      every: 100ms", "together");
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
fn random_arrivals_are_spread_evenly() {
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

/// Changing this value changes every run with a random group, so do it only on purpose and
/// say so in the changelog. Computed with `sha256sum`.
#[test]
fn random_times_stay_the_same_between_versions() {
    let first = arrivals(&parse(EXAMPLE), "people")[0];
    assert_eq!(first, Duration::from_nanos(8_321_762_129));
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
        ("steady\n      every: 100ms", "random\n      within: 1s"),
        ("open_session_after: 1s", "open_session_after: 2s"),
        ("  sensors:", "  cameras:"),
    ] {
        let changed = parse(&edited(from, to));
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
fn the_seed_changes_random_arrivals_and_nothing_else() {
    let (one, two) = (parse(EXAMPLE), parse(&edited("seed: 1", "seed: 2")));
    assert_eq!(one.every_phone(), two.every_phone());
    assert_eq!(group(&one, "sensors"), group(&two, "sensors"));
    assert_ne!(arrivals(&one, "people"), arrivals(&two, "people"));
    assert_eq!(one.hash(), two.hash());
}

#[test]
fn steps_of_groups_and_of_the_timeline_are_in_order() {
    let listed = edited(
        "phones: {}",
        "phones:\n  one: {supi: imsi-999700000009000, gnb: gnb-1}",
    )
    .replace(
        "timeline: []",
        "timeline:\n  - {at: 2s, phone: one, do: register}\n  - {at: 2s, phone: one, do: ping}",
    );
    let steps = parse(&listed).every_step();
    assert!(steps.is_sorted_by_key(|step| step.at));
    let mut at_two = steps
        .iter()
        .filter(|step| step.at == Duration::from_secs(2));
    assert_eq!(at_two.next().unwrap().action, Action::Register);
    assert!(matches!(at_two.next().unwrap().action, Action::Ping(_)));
    assert_eq!(at_two.next().unwrap().phone, name("sensors-1"));
}

#[test]
fn hash_covers_groups() {
    let original = parse(EXAMPLE).hash();
    for (from, to) in [
        ("  sensors:", "  cameras:"),
        ("count: 30", "count: 29"),
        ("imsi-999700000001001", "imsi-999700000001002"),
        ("[gnb-1, gnb-2]", "[gnb-2, gnb-1]"),
        ("    slice: \"3\"", "    slice: \"1\""),
        ("    slice: \"3\"\n", ""),
        (
            "    slice: \"3\"\n",
            "    slice: \"3\"\n    requested_slices: [\"3\"]\n",
        ),
        ("start: 2s", "start: 3s"),
        ("every: 100ms", "every: 101ms"),
        ("steady\n      every: 100ms", "together"),
        ("steady\n      every: 100ms", "random\n      within: 100ms"),
        ("within: 8s", "within: 7s"),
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
    for (from, to, line, message) in [
        ("count: 30", "count: 0", "count: 0", "at least one phone"),
        ("count: 30", "count: -1", "count: -1", ""),
        (
            "  sensors:",
            &format!("  {long}:"),
            "count: 30",
            "more than 63 characters",
        ),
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
            "      every: 100ms\n",
            "",
            "pattern: steady",
            "needs the key `every`",
        ),
        (
            "      within: 8s\n",
            "",
            "pattern: random",
            "needs the key `within`",
        ),
        (
            "every: 100ms",
            "every: 100ms\n      within: 1s",
            "within: 1s",
            "only belongs",
        ),
        (
            "within: 8s",
            "within: 8s\n      every: 1s",
            "every: 1s",
            "only belongs",
        ),
        (
            "pattern: steady",
            "pattern: poisson",
            "pattern: poisson",
            "unknown variant",
        ),
        (
            "open_session_after: 1s",
            "open_session_after:",
            "open_session_after:",
            "",
        ),
        ("count: 30", "size: 30", "size: 30", "unknown field"),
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
            "timeline: []",
            "timeline: [{at: 9s, phone: sensors-30, do: ping}]",
            "timeline:",
            "sensors-30 is in the group sensors",
        ),
        (
            "timeline: []",
            "timeline: [{at: 9s, phone: sensors-31, do: ping}]",
            "timeline:",
            "no phone named sensors-31",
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
        ("  sensors:", &format!("  {long}:")),
        ("imsi-999700000001001", "imsi-999709999999970"),
        ("imsi-999700000001001", "imsi-999700000000021"),
        (
            "phones: {}",
            "phones:\n  sensors-31: {supi: imsi-999700000001031, gnb: gnb-1}\n  \
             sensors-01: {supi: imsi-999700000001000, gnb: gnb-1}",
        ),
    ] {
        let yaml = edited(from, to).replace("every: 100ms", "every: 1us");
        assert!(Scenario::parse(&yaml).is_ok(), "{to}");
    }
    let too_many = edited("count: 30", "count: 499981").replace("every: 100ms", "every: 1us");
    rejects(&too_many, "count: 499981", "at most 500000 phones");
}

/// The last sensor opens its session after 2 s + 29 * 100 ms + 1 s, and the last of the
/// people could do so just before 9.5 s.
#[test]
fn every_phone_has_to_be_done_before_the_run_stops() {
    let message = "the run stops before all of these phones are done";
    let only_sensors = |stop: &str| {
        let (before, rest) = EXAMPLE.split_once("  people:").expect("people");
        let (_, after) = rest.split_once("  sensors:").expect("sensors");
        format!("{before}  sensors:{after}").replace("at: 10s", &format!("at: {stop}"))
    };
    rejects(&only_sensors("5900ms"), "start: 2s", message);
    assert!(Scenario::parse(&only_sensors("5900001us")).is_ok());

    rejects(&edited("at: 10s", "at: 9499ms"), "start: 1s", message);
    assert!(Scenario::parse(&edited("at: 10s", "at: 9500ms")).is_ok());

    // Too long to compute.
    let forever = edited("every: 100ms", "every: 5000000h").replace("30", "499980");
    rejects(&forever, "start: 2s", message);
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
