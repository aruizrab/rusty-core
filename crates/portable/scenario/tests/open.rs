//! Adding to a scenario while it runs.

use std::time::Duration;

use rusty_core_scenario::{Action, FaultKind, Growth, OpenScenario, Scenario};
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
            "3 unknown field `stop`, expected one of `phones`, `groups`, `copies`, `timeline`, `faults`",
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
        ["2 the run already has a group named sensors"]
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
        ["2 the run already has late-1, and a phone of this group is called so too"]
    );
    let small = group("late", "imsi-999700000000400").replace("count: 3", "count: 1");
    assert_eq!(problems(&grown, &small).len(), 1, "it has only late-1");
    // The example has gnb-1.
    assert_eq!(
        problems(&open, "copies:\n\n  gnb: {of: sensors, count: 1}"),
        ["3 the run already has gnb-1, and a phone of this group is called so too"]
    );
    let phone = "phones:\n  late-4: {supi: imsi-999700000000201, gnb: gnb-1}";
    let grown = open.add(phone, NOW).unwrap().grown;
    assert!(
        grown
            .add(&group("late", "imsi-999700000000400"), NOW)
            .is_ok()
    );
}

/// A fault that names a node is not wrong because somebody wants to call a phone like it.
#[test]
fn a_taken_name_is_the_only_problem() {
    let fault = "faults: {f: {at: 0s, do: drop, interface: n2, from: amf}}";
    let open = example().add(fault, NOW).unwrap().grown;
    for name in [
        "gnb-1", "amf", "ausf", "udm", "smf", "upf", "internet", "timeline",
    ] {
        let piece = format!("phones:\n\n  {name}: {{supi: imsi-999700000000201, gnb: gnb-1}}");
        let expected = format!("3 the run already has a node named {name}");
        assert_eq!(problems(&open, &piece), [expected]);
    }
    // Functions that this run does not have.
    for name in ["nssf", "pcf"] {
        let piece = format!("phones: {{{name}: {{supi: imsi-999700000000201, gnb: gnb-1}}}}");
        assert!(open.add(&piece, NOW).is_ok());
    }
    let twice = "faults:\n  f:\n    at: 0s\n    do: restart\n    node: amf";
    assert_eq!(
        problems(&open, twice),
        ["2 the run already has a fault named f"]
    );
    let again = "phones: {a: {supi: imsi-999700000000201, gnb: gnb-1}, a: {supi: imsi-999700000000202, gnb: gnb-1}}";
    assert_eq!(problems(&open, again).len(), 1);
    let no_map = problems(&open, "phones: 3");
    assert_eq!(no_map, ["1 expected mapping start"]);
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
fn the_size_is_known_before_anything_is_added() {
    let base = Growth::start(SENSORS_THAT_MOVE).unwrap();
    assert_eq!(base.size(), Scenario::size(SENSORS_THAT_MOVE).unwrap());
    let start = base.size();
    let size = |yaml: &str| base.with(yaml).unwrap().size();
    assert_eq!(size("{}"), start);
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
    assert_eq!(found.phones, start.phones + 321);
    assert_eq!(found.gnbs, start.gnbs);
    assert_eq!(found.faults, start.faults + 1);
    assert_eq!(found.points, 3);
    assert_eq!(found.listed_gnbs, start.listed_gnbs + 2);
    let slow = size(&format!("groups: {{b: {}}}", group(20, path)));
    assert_eq!(slow.turns, 360, "every ten seconds");
    assert!(found.turns > 10_000, "{found:?}");
    let problem = base.with("phones: 3").err().unwrap();
    assert_eq!((problem.line, problem.column), (1, 9));
}

/// Its group lists two gNBs.
const SENSORS_THAT_MOVE: &str = "
format: 1
seed: 3
network: {plmn: 999-70, slices: ['1'], security: {concealment: profile_a}}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: '000001'}
  gnb-2: {id: 000002/24, tracking_area: '000001'}
phones: {one: {supi: imsi-999700000000001, gnb: gnb-1}}
groups:
  sensors:
    count: 3
    first_supi: imsi-999700000000100
    gnbs: [gnb-1, gnb-2]
    arrival: {start: 10ms, pattern: together}
timeline: []
capture: {interfaces: []}
stop: {at: 1h}
";

#[test]
fn the_size_counts_copies_like_groups() {
    let base = Growth::start(SENSORS_THAT_MOVE).unwrap();
    let once = base
        .with("copies: {more: {of: sensors, count: 7}}")
        .unwrap();
    assert_eq!(once.size().phones, 11);
    assert_eq!(once.size().listed_gnbs, 4);
    // A copy of a copy, and one of a group that was added.
    let twice = once.with("copies: {most: {of: more, count: 1}}").unwrap();
    assert_eq!(twice.size().phones, 12);
    assert_eq!(twice.size().listed_gnbs, 6);
    let group = GROUP.replace("sensors", "single");
    let added = base.with(&group).unwrap();
    let copied = added.with("copies: {b: {of: single, count: 1}}").unwrap();
    assert_eq!(copied.size().listed_gnbs, 4);
    // What the size says is what the scenario then has.
    let mut open = OpenScenario::parse(SENSORS_THAT_MOVE).unwrap();
    for piece in [
        "copies: {more: {of: sensors, count: 7}}",
        "copies: {most: {of: more, count: 1}}",
    ] {
        open = open.add(piece, NOW).unwrap_or_else(|_| panic!()).grown;
    }
    let grown = open.scenario();
    assert_eq!(grown.phone_count(), 12);
    let lists = grown.groups.values().map(|group| group.gnbs.len());
    assert_eq!(lists.sum::<usize>(), 6);
}

#[test]
fn a_group_can_be_copied() {
    let open = example();
    let original = open.scenario().groups["sensors"].clone();
    let added = open
        .add(
            "phones: {late: {supi: imsi-999700000000400, gnb: gnb-1}}
copies:
  a: {of: sensors, count: 5}
  b: {of: sensors, count: 2}
  c: {of: sensors, count: 1, first_supi: imsi-999700000000200}
timeline: [{at: 1ms, phone: a-5, do: deregister}]",
            NOW,
        )
        .unwrap_or_else(|_| panic!());
    let new = &added.new;
    assert_eq!(new.groups.len(), 3);
    // After the highest identity, also of what comes with it.
    for (name, count, first) in [("a", 5, 401), ("b", 2, 406), ("c", 1, 200)] {
        let mut expected = original.clone();
        expected.count = count;
        expected.first_supi = format!("imsi-999700000000{first}").parse().unwrap();
        // They arrive in the same way, but from now on.
        expected.arrival.start = NOW;
        assert_eq!(new.groups[name], expected, "{name}");
    }
    // Copies can be copied too, and the next ones come after those.
    let again = added.grown.add("copies: {d: {of: a, count: 1}}", 2 * NOW);
    let group = &again.unwrap_or_else(|_| panic!()).new.groups["d"];
    assert_eq!(group.first_supi, "imsi-999700000000408".parse().unwrap());
    assert_eq!(group.arrival.start, 2 * NOW);
}

#[test]
fn a_copy_can_be_wrong_too() {
    let open = example();
    for (piece, expected) in [
        (
            "copies:\n  a: {of: nobody, count: 1}",
            "2 the run has no group named nobody",
        ),
        (
            "copies:\n  a: {of: sensors, count: 1}\n  b: {of: a, count: 1}",
            "3 the run has no group named a",
        ),
        (
            "copies:\n  a: {of: sensors, count: 0}",
            "2 a copy has at least one phone",
        ),
        (
            "copies:\n  sensors: {of: sensors, count: 1}",
            "2 the run already has a group named sensors",
        ),
        (
            "copies:\n  a: {of: sensors, count: 1, first_supi: imsi-999700000000102}",
            "2 the run already has a phone with a SUPI of this group",
        ),
        (
            "phones: {late: {supi: imsi-999709999999998, gnb: gnb-1}}\ncopies:\n  a: {of: sensors, count: 2}",
            "3 too few identities are left after the highest one, so give a `first_supi`",
        ),
    ] {
        assert_eq!(problems(&open, piece), [expected], "{piece}");
    }
    let both = GROUP.replace("sensors", "a").replace("000100", "000400")
        + "copies:\n  a: {of: sensors, count: 1}";
    assert_eq!(
        problems(&open, &both),
        ["8 a group and a copy are both called a"]
    );
    // The last identity of the network can be used, and nothing says so in a place that nobody wrote.
    let almost = "phones: {late: {supi: imsi-999709999999998, gnb: gnb-1}}
copies: {a: {of: sensors, count: 1}}";
    assert!(open.add(almost, NOW).is_ok());
    let end = open.scenario().stop.at;
    let late = open.add("copies:\n  a: {of: sensors, count: 1}", end);
    let late = late.err().unwrap();
    assert_eq!(late[0].line, 2);
    assert_eq!(
        late[0].message,
        "the run stops before all of these phones are done"
    );
    // Only a piece can have them.
    let copies = "copies: {a: {of: sensors, count: 1}}\ntimeline:";
    let file = EXAMPLE.replace("timeline:", copies);
    assert!(Scenario::parse(&file).is_err());
}
