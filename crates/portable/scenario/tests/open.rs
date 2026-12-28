//! Adding to a scenario while it runs.

use std::time::Duration;

use rusty_core_scenario::{Action, FaultKind, OpenScenario, Scenario, Size};
use rusty_core_types::PduSessionId;

const EXAMPLE: &str = include_str!("../../../../scenarios/one-ping.yaml");
const NOW: Duration = Duration::from_secs(2);

/// The example with a group, in which nothing else is as it was.
fn example() -> OpenScenario {
    let yaml = EXAMPLE.replace("timeline:", &format!("{GROUP}timeline:"));
    assert_ne!(yaml, EXAMPLE);
    OpenScenario::parse(&yaml).expect("it is a scenario")
}

const GROUP: &str = "groups:
  sensors:
    count: 3
    first_supi: imsi-999700000000100
    gnbs: [gnb-1]
    arrival: {start: 10ms, pattern: together}
";

/// The problems of a piece, each with its line.
fn problems(open: &OpenScenario, piece: &str) -> Vec<String> {
    let result = open.add(piece, NOW);
    let problems = result
        .err()
        .unwrap_or_else(|| panic!("this is fine:\n{piece}"));
    let problems = problems.iter();
    problems
        .map(|problem| format!("{} {}", problem.line, problem.message))
        .collect()
}

#[test]
fn times_count_from_the_moment_at_which_it_is_added() {
    let open = example();
    let before = open.scenario();
    let added = open
        .add(
            "phones:
  late: {supi: imsi-999700000000201, gnb: gnb-1}
groups:
  crowd:
    count: 2
    first_supi: imsi-999700000000300
    gnbs: [gnb-1]
    arrival: {start: 5ms, pattern: steady, every: 1ms}
timeline:
  - {at: 0s, phone: late, do: register}
  - {at: 7ms, phone: sensors-3, do: deregister}
  - {at: 7ms, phone: crowd-2, do: ping}
faults:
  no-answer: {at: 1ms, do: drop, interface: n2, for: 10ms}
  again: {at: 2ms, do: restart, node: amf}
",
            NOW,
        )
        .unwrap();
    let after = |millis| NOW + Duration::from_millis(millis);

    let new = &added.new;
    assert_eq!(new.phones.len(), 1);
    assert_eq!(new.groups.len(), 1);
    assert_eq!(new.phone_count(), 3);
    let steps = new.every_step();
    let steps = steps.iter();
    let steps: Vec<_> = steps
        .map(|step| (step.at, step.phone.as_str(), step.action.clone()))
        .collect();
    assert_eq!(
        steps,
        [
            (after(0), "late", Action::Register),
            (after(5), "crowd-1", Action::Register),
            (after(6), "crowd-2", Action::Register),
            (after(7), "sensors-3", Action::Deregister),
            (
                after(7),
                "crowd-2",
                Action::Ping(PduSessionId::new(1).unwrap())
            ),
        ]
    );
    let faults: Vec<_> = new.faults.values().map(|fault| fault.at).collect();
    assert_eq!(faults, [after(2), after(1)]);
    let FaultKind::Messages(fault) = &new.faults["no-answer"].kind else {
        panic!("it is about messages");
    };
    assert_eq!(fault.until, after(11));

    let grown = added.grown.scenario();
    assert_eq!(grown.phone_count(), before.phone_count() + 3);
    assert_eq!(grown.faults, new.faults);
    assert_eq!(grown.timeline, before.timeline, "its steps are elsewhere");
    let supi = |scenario: &Scenario, name: &str| {
        let found = scenario.subscriber(&name.parse().unwrap());
        found.map(|(supi, _)| supi.to_string())
    };
    for (name, expected) in [
        ("late", Some("imsi-999700000000201")),
        ("crowd-2", Some("imsi-999700000000301")),
        ("sensors-3", Some("imsi-999700000000102")),
        ("sensors-4", None),
        ("nobody", None),
    ] {
        assert_eq!(supi(&grown, name).as_deref(), expected, "{name}");
    }
}

#[test]
fn json_is_fine_too() {
    let json = r#"{"timeline": [{"at": "1ms", "phone": "phone-1", "do": "deregister"}]}"#;
    let new = example().add(json, NOW).unwrap().new;
    assert_eq!(new.timeline[0].at, NOW + Duration::from_millis(1));
}

#[test]
fn files_of_other_systems_are_fine_too() {
    let piece = "\u{feff}phones:\r  a: {supi: imsi-999700000000201, gnb: gnb-1}\r";
    let grown = example().add(piece, NOW).unwrap().grown;
    // Its lines count as those of others do, so the next piece has its own.
    assert_eq!(
        problems(
            &grown,
            "phones:\n  b: {supi: imsi-999700000000201, gnb: gnb-1}"
        ),
        ["2 this SUPI is already used in the run"]
    );
}

#[test]
fn lines_are_those_of_the_piece() {
    let open = example();
    for (piece, expected) in [
        ("", "1 there is nothing in this, so nothing would happen"),
        (
            "timeline: []",
            "1 there is nothing in this, so nothing would happen",
        ),
        (
            "\n\nstop: {at: 1s}",
            "3 unknown field `stop`, expected one of `phones`, `groups`, `timeline`, `faults`",
        ),
        (
            "timeline:\n  - {at: 1ms, phone: nobody, do: register}",
            "2 there is no phone named nobody",
        ),
        (
            "timeline:
  - {at: 2ms, phone: phone-1, do: register}
  - {at: 1ms, phone: phone-1, do: ping}",
            "3 this step is earlier than a step before it",
        ),
        (
            "timeline:\n  - {at: 1h, phone: phone-1, do: register}",
            "2 this step never happens, because the run stops first",
        ),
        (
            "timeline:\n  - {at: 1ms, phone: phone-1, do: register, count: 2}",
            "2 `count` only belongs to `replay`, `flood`, `malformed` and `wrong_keys`",
        ),
        (
            "phones:\n  phone-1: {supi: imsi-999700000000201, gnb: gnb-1}",
            "2 the run already has a phone named phone-1",
        ),
        (
            "phones:\n  late: {supi: imsi-999700000000001, gnb: gnb-1}",
            "2 this SUPI is already used in the run",
        ),
        (
            "phones:
  one: {supi: imsi-999700000000201, gnb: gnb-1}
  two: {supi: imsi-999700000000201, gnb: gnb-1}",
            "3 this SUPI is already used on line 2",
        ),
        (
            "phones:\n  late: {supi: imsi-999700000000101, gnb: gnb-1}",
            "2 a group of the run has this SUPI already",
        ),
        (
            "phones:\n  late: {supi: imsi-999700000000201, gnb: gnb-9}",
            "2 there is no gNB named gnb-9",
        ),
        (
            "phones:\n  sensors-2: {supi: imsi-999700000000201, gnb: gnb-1}",
            "2 a phone in the group sensors is called sensors-2 too",
        ),
        (
            "faults:\n  odd: {at: 1ms, do: restart, node: phone-1}",
            "2 phone-1 is no gNB or core function, so it cannot restart",
        ),
    ] {
        assert_eq!(problems(&open, piece), [expected], "{piece}");
    }
    let group = |name: &str, first: &str| {
        GROUP
            .replace("sensors", name)
            .replace("imsi-999700000000100", first)
    };
    assert_eq!(
        problems(&open, &group("sensors", "imsi-999700000000400")),
        ["3 the run already has a group named sensors"]
    );
    assert_eq!(
        problems(&open, &group("others", "imsi-999700000000102")),
        ["4 the run already has a phone with a SUPI of this group"]
    );
    // A name that only a later group takes.
    let grown = open
        .add(
            "phones:\n  late-1: {supi: imsi-999700000000201, gnb: gnb-1}",
            NOW,
        )
        .unwrap()
        .grown;
    assert_eq!(
        problems(&grown, &group("late", "imsi-999700000000400")),
        ["1 a phone in the group late is called late-1 too"]
    );
}

#[test]
fn what_was_added_stays() {
    let open = example();
    let phone = "phones:\n  late: {supi: imsi-999700000000201, gnb: gnb-1}";
    let fault = "faults:\n  odd: {at: 1ms, do: restart, node: amf}";
    let once = open.add(phone, NOW).unwrap().grown;
    let twice = once.add(fault, 2 * NOW).unwrap_or_else(|_| panic!()).grown;
    assert_eq!(
        problems(&twice, phone),
        ["2 the run already has a phone named late"]
    );
    assert_eq!(
        problems(&twice, fault),
        ["2 the run already has a fault named odd"]
    );
    assert!(open.add(phone, NOW).is_ok(), "the first one did not change");
}

#[test]
fn the_size_of_a_piece_is_known_before_it_is_added() {
    let end = Duration::from_hours(1);
    let size = |yaml: &str| OpenScenario::size_of_piece(yaml, end).unwrap();
    assert_eq!(size("{}"), Size::default());
    let group = |count: u32, mobility: &str| {
        format!(
            "{{count: {count}, first_supi: imsi-999700000000901, gnbs: [gnb-1], \
             arrival: {{start: 0s, pattern: together}}, mobility: {{{mobility}}}}}"
        )
    };
    let path = "model: path, speed: 36km/h, points: [{x: 0, y: 0}, {x: 100, y: 0}, {x: 0, y: 0}]";
    let area =
        "model: random_waypoint, speed: 36km/h, area: {from: {x: 0, y: 0}, to: {x: 1, y: 0}}";
    // Nobody has looked yet whether it makes sense.
    let piece = format!(
        "phones: {{a: {{supi: imsi-999700000000901, gnb: nowhere}}}}\n\
         groups: {{b: {}, c: {}}}\nfaults: {{d: {{at: 1s, do: restart, node: amf}}}}",
        group(20, path),
        group(300, area)
    );
    let found = size(&piece);
    assert_eq!((found.phones, found.gnbs), (321, 0));
    assert_eq!((found.faults, found.points, found.listed_gnbs), (1, 3, 2));
    let slow = size(&format!("groups: {{b: {}}}", group(20, path)));
    assert_eq!(slow.turns, 360, "every ten seconds");
    assert!(found.turns > 10_000, "{found:?}");
    let problem = OpenScenario::size_of_piece("phones: 3", end).unwrap_err();
    assert_eq!((problem.line, problem.column), (1, 9));
}
