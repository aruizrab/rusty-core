//! Adding to a scenario while it runs.

use std::time::Duration;

use rusty_core_codec::session::BitRate;
use rusty_core_scenario::{
    Action, Anchor, Growth, LimitChange, NewLimit, OpenScenario, Scenario, Span, Spread, Step, What,
};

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
";

/// The moment at which a step begins.
fn at(step: &Step) -> Duration {
    match step.start.from {
        Anchor::At(at) if at.is_fixed() => at.from,
        ref other => panic!("{other:?}"),
    }
}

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
  crowd: {count: 2, first_supi: imsi-999700000000300, gnbs: [gnb-1]}
timeline:
  leave: {at: 7ms, who: sensors-3, do: deregister}
  ping-late: {at: 7ms, who: crowd-2, do: ping}
  come: {at: 5ms, who: crowd, do: register, gap: 1ms}
  begin: {at: 0s, who: late, do: register}
  no-answer: {at: 1ms, who: {interface: n2}, do: drop, for: 10ms}
  again: {at: 2ms, who: amf, do: restart}
",
            NOW,
        )
        .unwrap();
    let after = |millis| NOW + Duration::from_millis(millis);

    let new = &added.new;
    assert_eq!(new.phones.len(), 1);
    assert_eq!(new.groups.len(), 1);
    assert_eq!(new.phone_count(), 3);
    let steps = new.timeline.iter().filter_map(|(name, step)| {
        let What::Phones { who, action } = &step.what else {
            return None;
        };
        assert_eq!(who.of.len(), 1);
        let number = added.number_of(name).unwrap();
        let who = who.of[0].as_str();
        Some((at(step), number, who, step.spread, action.clone()))
    });
    let mut steps: Vec<_> = steps.collect();
    let (begins, number, who, _, Action::Ping(ping)) = steps.pop().unwrap() else {
        panic!("the last one is a ping");
    };
    assert_eq!((begins, number, who), (after(7), 9, "crowd-2"));
    assert_eq!(ping.session.get(), 1);
    let gap = Spread::Gap(Duration::from_millis(1));
    let (register, leave) = (Action::Register, Action::Deregister);
    // The example has the first four.
    assert_eq!(
        steps,
        [
            (after(0), 5, "late", Spread::Together, register.clone()),
            (after(5), 6, "crowd", gap, register),
            (after(7), 7, "sensors-3", Spread::Together, leave),
        ]
    );
    assert_eq!(at(&new.timeline["again"]), after(2));
    let no_answer = &new.timeline["no-answer"];
    assert_eq!(at(no_answer), after(1));
    assert_eq!(
        no_answer.lasts,
        Some(Span::fixed(Duration::from_millis(10)))
    );
    assert!(matches!(no_answer.what, What::Messages(_)));

    let grown = added.grown.scenario();
    assert_eq!(grown.phone_count(), before.phone_count() + 3);
    let mut all = before.timeline;
    all.extend(new.timeline.clone());
    assert_eq!(grown.timeline, all);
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

/// Also of groups and steps that the run has already.
#[test]
fn new_steps_can_be_about_what_the_run_has() {
    let piece = "timeline: {go: {at: 1ms, who: sensors, do: register, gap: 2ms}}";
    let added = example().add(piece, NOW).unwrap();
    assert!(added.new.groups.is_empty());
    assert_eq!(added.number_of(&"go".parse().unwrap()), Some(4));
    let run = added.grown;
    let rest = "timeline:
  a-rest: {at: 1ms, who: {of: sensors, except: go}, do: register}
  b-more: {at: 2ms, who: {step: a-rest, share: 50%}, do: deregister, every: 1s, times: 3}";
    let new = run.add(rest, NOW).unwrap().new;
    let What::Phones { who, .. } = &new.timeline["a-rest"].what else {
        panic!("it is about phones");
    };
    assert_eq!(who.except.as_ref().unwrap().as_str(), "go");
    let unknown = "timeline:\n  a: {at: 1ms, who: {step: gone}, do: deregister}";
    assert_eq!(problems(&run, unknown), ["2 there is no step named gone"]);
    let link = "timeline: {cut: {at: 0s, do: drop, who: {interface: n2}, for: 1s}}";
    let run = run.add(link, NOW).unwrap().grown;
    let nobody = "timeline:\n  a: {at: 1ms, who: {step: cut}, do: deregister}";
    let expected = "2 nobody who can do this step can have begun cut";
    assert_eq!(problems(&run, nobody), [expected]);
    let later = "timeline: {late: {at: 3s, who: sensors, do: register}}";
    let run = run.add(later, Duration::ZERO).unwrap().grown;
    let early = "timeline:\n  a: {at: 1ms, who: {step: late}, do: deregister}";
    let expected = "2 nobody has begun late by then. Steps at the same moment happen in the order of \
                    their names";
    assert_eq!(problems(&run, early), [expected]);
}

/// What a run has already comes first at the same moment, whatever the names are.
#[test]
fn a_new_step_can_ask_about_one_of_the_same_moment() {
    let first = "timeline: {z: {at: 1s, who: sensors, do: register}}";
    let run = example().add(first, NOW).unwrap().grown;
    let piece = "timeline: {a: {at: 1s, who: {step: z}, do: ping}}";
    assert!(run.add(piece, NOW).is_ok());
    // In one piece, the names decide.
    let both = "timeline:
  a: {at: 1s, who: {step: z}, do: ping}
  z: {at: 1s, who: sensors, do: register}";
    let expected = "2 nobody has begun z by then. Steps at the same moment happen in the order of \
                    their names";
    assert_eq!(problems(&example(), both), [expected]);
}

#[test]
fn new_steps_can_wait_for_something() {
    let run = example();
    let go = "timeline: {go: {at: 1s, who: sensors, do: register, gap: 1s}}";
    let run = run.add(go, Duration::ZERO).unwrap().grown;
    let added = run
        .add(
            "timeline:
  a-range: {at: {from: 1s, to: 2s}, who: sensors, do: ping}
  b-event: {when: {kind: reported, name: Registered, node: sensors}, who: sensors, do: ping}
  c-after: {after: go, wait: 1ms, who: sensors, do: ping}
  d-each: {each_after: go, do: ping}
",
            NOW,
        )
        .unwrap();
    let starts = added.new.timeline.values();
    let starts: Vec<_> = starts.map(|step| step.start.from.clone()).collect();
    let second = Duration::from_secs(1);
    let go = || "go".parse().unwrap();
    assert_eq!(
        starts,
        [
            Anchor::At(Span::between(NOW + second, NOW + 2 * second)),
            // It does not see what came before.
            Anchor::At(Span::fixed(NOW)),
            Anchor::After(go()),
            Anchor::EachAfter(go()),
        ]
    );
    let What::Phones { who, .. } = &added.new.timeline["d-each"].what else {
        panic!("it is about phones");
    };
    assert_eq!(who.of, ["sensors".parse().unwrap()]);

    for (step, expected) in [
        (
            "{after: gone, who: sensors, do: ping}",
            "2 there is no step named gone",
        ),
        (
            "{after: a, who: sensors, do: ping}",
            "2 a step cannot wait for itself",
        ),
        (
            "{when: {kind: reported, name: Nothing, node: timeline}, who: sensors, do: ping}",
            "2 no such event can happen between these nodes in this scenario",
        ),
        (
            "{after: go, wait: 30min, who: sensors, do: ping}",
            "2 this step never happens, because the run stops first",
        ),
    ] {
        assert_eq!(
            problems(&run, &format!("timeline:\n  a: {step}")),
            [expected]
        );
    }
    // What it follows is long over, so it begins at once. The other one does so too, and has the
    // lower name.
    let piece = "timeline:
  a: {at: 0s, who: phone-1, do: ping}
  b: {with: go, who: {step: a}, do: ping}";
    assert!(run.add(piece, NOW).is_ok());
}

#[test]
fn json_is_fine_too() {
    let json = r#"{"timeline": {"go": {"at": "1ms", "who": "phone-1", "do": "deregister"}}}"#;
    let new = example().add(json, NOW).unwrap().new;
    assert_eq!(at(&new.timeline["go"]), NOW + Duration::from_millis(1));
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
            "timeline: {}",
            "1 there is nothing in this, so nothing would happen",
        ),
        (
            "\n\nstop: {at: 1s}",
            "3 unknown field `stop`, expected one of `phones`, `groups`, `profiles`, `contracts`, `copies`, `timeline`",
        ),
        (
            "timeline:\n  go: {at: 1ms, who: nobody, do: register}",
            "2 there is no phone or group named nobody",
        ),
        (
            "timeline:\n  go: {at: 1h, who: phone-1, do: register}",
            "2 this step never happens, because the run stops first",
        ),
        (
            "timeline:\n  go: {at: 1ms, who: phone-1, do: register, times: 2}",
            "2 `times` needs the key `every`, the time from one to the next",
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
            "2 the run already has something named sensors-2",
        ),
        (
            "timeline:\n  odd: {at: 1ms, do: restart, who: phone-1}",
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
    // The same with a group that is called like it.
    let numbered = group("late-2", "imsi-999700000000500");
    let grown_too = open.add(&numbered, NOW).unwrap().grown;
    assert_eq!(
        problems(&grown_too, &group("late", "imsi-999700000000400")),
        ["2 the run already has late-2, and a phone of this group is called so too"]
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

#[test]
fn names_of_upfs_and_servers_are_taken_too() {
    let user_plane = "network:\n  upfs: {edge: {}, far-2: {}}\n  servers: {cache: {}, web-1: {}}\n";
    let yaml = EXAMPLE.replacen("network:\n", user_plane, 1);
    assert_ne!(yaml, EXAMPLE);
    let open = OpenScenario::parse(&yaml).unwrap();
    for name in ["edge", "cache", "upf"] {
        let piece = format!("phones:\n\n  {name}: {{supi: imsi-999700000000201, gnb: gnb-1}}");
        let expected = format!("3 the run already has something named {name}");
        assert_eq!(problems(&open, &piece), [expected]);
    }
    for (group, taken) in [("far", "far-2"), ("web", "web-1")] {
        let piece = format!(
            "groups:\n  {group}: {{count: 2, first_supi: imsi-999700000000201, gnbs: [gnb-1]}}"
        );
        let expected =
            format!("2 the run already has {taken}, and a phone of this group is called so too");
        assert_eq!(problems(&open, &piece), [expected]);
    }
}

/// A fault that names a node is not wrong because somebody wants to call a phone like it.
#[test]
fn a_taken_name_is_the_only_problem() {
    let fault = "timeline: {f: {at: 0s, do: drop, who: {interface: n2, from: amf}}}";
    let open = example().add(fault, NOW).unwrap().grown;
    for name in [
        "gnb-1", "amf", "ausf", "udm", "smf", "upf", "internet", "timeline",
    ] {
        let piece = format!("phones:\n\n  {name}: {{supi: imsi-999700000000201, gnb: gnb-1}}");
        let expected = format!("3 the run already has something named {name}");
        assert_eq!(problems(&open, &piece), [expected]);
    }
    // Functions that this run does not have.
    for name in ["nssf", "pcf"] {
        let piece = format!("phones: {{{name}: {{supi: imsi-999700000000201, gnb: gnb-1}}}}");
        assert!(open.add(&piece, NOW).is_ok());
    }
    let twice = "timeline:\n  f:\n    at: 0s\n    do: restart\n    who: amf";
    assert_eq!(
        problems(&open, twice),
        ["2 the run already has a step named f"]
    );
    let again = "phones: {a: {supi: imsi-999700000000201, gnb: gnb-1}, a: {supi: imsi-999700000000202, gnb: gnb-1}}";
    assert_eq!(problems(&open, again).len(), 1);
    let no_map = problems(&open, "phones: 3");
    assert_eq!(no_map, ["1 expected mapping start"]);
}

/// A policy starts while one of the run is still there, and the run has that one on its last line.
#[test]
fn new_steps_can_change_what_others_of_the_run_change() {
    let policy = |name: &str, at: &str| {
        format!(
            "timeline: {{{name}: {{at: {at}, for: 10ms, who: pcf, do: change_policy, slice: \"1\", session_rate: {{uplink: 1Mbps}}}}}}"
        )
    };
    let yaml = EXAMPLE.replace("network:", "network:\n  pcf: {}");
    let open = OpenScenario::parse(&yaml).unwrap();
    let grown = open.add(&policy("b", "5ms"), NOW).unwrap().grown;
    assert!(grown.add(&policy("a", "0ms"), NOW).is_ok());
    // But it cannot get such a function.
    assert_eq!(
        problems(&example(), &policy("a", "0ms")),
        ["1 the network of the run has no pcf, and that cannot change"]
    );
}

#[test]
fn what_was_added_stays() {
    let open = example();
    let phone = "phones:\n  late: {supi: imsi-999700000000201, gnb: gnb-1}";
    let fault = "timeline:\n  odd: {at: 1ms, do: restart, who: amf}";
    let once = open.add(phone, NOW).unwrap().grown;
    let twice = once.add(fault, 2 * NOW).unwrap_or_else(|_| panic!()).grown;
    assert_eq!(
        problems(&twice, phone),
        ["2 the run already has a phone named late"]
    );
    assert_eq!(
        problems(&twice, fault),
        ["2 the run already has a step named odd"]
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
             {mobility}}}"
        )
    };
    let path = "mobility: {model: path, speed: 36km/h}, \
                points: [{x: 0, y: 0}, {x: 100, y: 0}, {x: 0, y: 0}]";
    let area = "mobility: {model: random_waypoint, speed: 36km/h}, area: {from: {x: 0, y: 0}, to: {x: 1, y: 0}}";
    // Nobody has looked yet whether it makes sense.
    let piece = format!(
        "phones: {{a: {{supi: imsi-999700000000901, gnb: nowhere}}}}\n\
         groups: {{b: {}, c: {}}}\ntimeline: {{d: {{at: 1s, do: restart, who: amf}}}}",
        group(20, path),
        group(300, area)
    );
    let found = size(&piece);
    assert_eq!(found.phones, start.phones + 321);
    assert_eq!(found.gnbs, start.gnbs);
    assert_eq!(found.faults, start.faults + 1);
    assert_eq!(found.points, 3);
    assert_eq!(found.listed_gnbs, start.listed_gnbs + 2);
    // Each of the two groups that move goes to one gNB. The one at the start does not move.
    assert_eq!((start.neighbors, found.neighbors), (0, 2));
    let slow = size(&format!("groups: {{b: {}}}", group(20, path)));
    assert_eq!(slow.turns, 360, "every ten seconds");
    assert!(found.turns > 10_000, "{found:?}");
    // All go to both, which are the same for each group.
    let to_both = |count| group(count, path).replace("[gnb-1]", "[gnb-1, gnb-2]");
    let both = size(&format!("groups: {{b: {}, c: {}}}", to_both(1), to_both(2)));
    assert_eq!(both.neighbors, 4);
    // Each phone has all streams of its group or its profile.
    let stream = "{every: 5s, uplink: {size: 1kB}}";
    let own = format!("traffic: {{a: {stream}, b: {stream}, c: {stream}}}");
    let mixed = format!(
        "profiles: {{x: {{traffic: {{a: {stream}, b: {stream}}}}}}}\n\
         groups: {{b: {}, c: {}}}",
        group(5, &own),
        group(10, "profile: {x: 30%, simple_camera/1: 70%}")
    );
    let with_mixed = base.with(&mixed).unwrap();
    let added = with_mixed.size().streams - start.streams;
    let copied = with_mixed.with("copies: {d: {of: b, count: 4}}").unwrap();
    assert_eq!(copied.size().streams - with_mixed.size().streams, 4 * 3);
    let camera = size(&format!(
        "groups: {{b: {}}}",
        group(1, "profile: simple_camera/1")
    ))
    .streams;
    let camera = camera - start.streams;
    assert_eq!(camera, 1);
    assert_eq!(added, 5 * 3 + 3 * 2 + 7 * camera);
    let problems = base.with("phones: 3").err().unwrap();
    let [problem] = &problems[..] else {
        panic!("{problems:?}");
    };
    assert_eq!((problem.line, problem.column), (1, 9));
}

/// Its group lists two gNBs.
const SENSORS_THAT_MOVE: &str = "
format: 2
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
timeline: {}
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
timeline: {go: {at: 1ms, who: a-5, do: deregister}}",
            NOW,
        )
        .unwrap_or_else(|_| panic!());
    let new = &added.new;
    assert_eq!(new.groups.len(), 3);
    // After the highest identity, also of what comes with it.
    for (name, count, first) in [("a", 5, 401), ("b", 2, 406), ("c", 1, 200)] {
        let mut expected = original.clone();
        expected.count = count;
        expected.portions[0].until = count;
        expected.first_supi = format!("imsi-999700000000{first}").parse().unwrap();
        assert_eq!(new.groups[name], expected, "{name}");
    }
    // Copies can be copied too, and the next ones come after those.
    let again = added.grown.add("copies: {d: {of: a, count: 1}}", 2 * NOW);
    let group = &again.unwrap_or_else(|_| panic!()).new.groups["d"];
    assert_eq!(group.first_supi, "imsi-999700000000408".parse().unwrap());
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
        ["7 a group and a copy are both called a"]
    );
    // The last identity of the network can be used, and nothing says so in a place that nobody wrote.
    let almost = "phones: {late: {supi: imsi-999709999999998, gnb: gnb-1}}
copies: {a: {of: sensors, count: 1}}";
    assert!(open.add(almost, NOW).is_ok());
    // Only a piece can have them.
    let copies = "copies: {a: {of: sensors, count: 1}}\ntimeline:";
    let file = EXAMPLE.replace("timeline:", copies);
    assert!(Scenario::parse(&file).is_err());
}

/// One short step can tell many phones something, so their number counts too.
#[test]
fn the_size_counts_what_phones_are_told() {
    let base = Growth::start(SENSORS_THAT_MOVE).unwrap();
    let start = base.size();
    let size = |yaml: &str| base.with(yaml).unwrap().size();
    let one = size("timeline: {go: {at: 0s, who: sensors, do: register}}");
    assert_eq!(one.phone_steps, start.phone_steps + 3);
    // Of a group that comes at the same time, and of a copy.
    for piece in [
        "groups: {more: {count: 20, first_supi: imsi-999700000000901, gnbs: [gnb-1]}}\n",
        "copies: {more: {of: sensors, count: 20}}\n",
    ] {
        let piece = format!("{piece}timeline: {{go: {{at: 0s, who: more, do: register}}}}");
        assert_eq!(size(&piece).phone_steps, start.phone_steps + 20);
    }
    // Those of a step of the run, in each round.
    let run = base
        .with("timeline: {go: {at: 0s, who: {of: sensors, count: 2}, do: register}}")
        .unwrap();
    let again = "timeline: {again: {at: 0s, who: {step: go}, do: ping, every: 1s, times: 5}}";
    let more = run.with(again).unwrap().size().phone_steps - run.size().phone_steps;
    assert!((10..=15).contains(&more), "{more}");
}

/// `serve` answers nobody while it reads a piece, so the time must not grow with the square of its
/// length. This would take minutes.
#[test]
fn many_steps_can_name_each_other() {
    const STEPS: usize = 20_000;
    let steps = (1..STEPS).map(|number| {
        let before = number - 1;
        format!("  s{number:05}: {{at: 1s, who: {{step: s{before:05}}}, do: ping}}\n")
    });
    let steps = "timeline:\n  s00000: {at: 1s, who: sensors, do: register}\n".to_owned()
        + &steps.collect::<String>();
    let base = Growth::start(SENSORS_THAT_MOVE).unwrap();
    let more = base.with(&steps).unwrap().size().phone_steps - base.size().phone_steps;
    assert_eq!(more, 3 * STEPS as u64);
    assert!(example().add(&steps, NOW).is_ok());
}

/// The file can be of a newer version, with the values of a preset written out that this one lacks.
#[test]
fn a_new_group_can_have_a_profile_of_the_run_with_the_name_of_an_unknown_preset() {
    let profile = "profiles: {simple_phone/9: {based_on: simple_phone/9, open_session_after: 1s}}";
    let yaml = EXAMPLE.replace("timeline:", &format!("{profile}\n{GROUP}timeline:"));
    let open = OpenScenario::parse(&yaml).expect("it is a scenario");
    let piece = "groups: {new: {count: 1, first_supi: imsi-999700000000200, gnbs: [gnb-1], \
                 profile: simple_phone/9}}";
    let added = open.add(piece, NOW).expect("the run has this profile");
    assert_eq!(added.new.groups.len(), 1);
    let growth = Growth::start(&yaml).expect("the same");
    assert_eq!(growth.with(piece).expect("the same").size().phones, 5);

    let unknown = piece.replace("profile: simple_phone/9", "profile: simple_phone/8");
    let said = problems(&open, &unknown);
    assert!(
        said[0].contains("there is no preset simple_phone/8"),
        "{said:?}"
    );
}

/// Also where a group of gNBs hides that a name is there twice.
#[test]
fn a_repeated_gnb_of_a_group_is_on_a_line_of_the_piece() {
    let masts =
        "gnb_groups:\n  masts: {count: 3, first_id: 000101/24, tracking_area: \"000001\"}\n";
    let yaml = EXAMPLE.replace("phones:", &format!("{masts}phones:"));
    let open = OpenScenario::parse(&yaml).expect("it is a scenario");
    let piece = "groups:
  crowd:
    count: 2
    first_supi: imsi-999700000000300
    gnbs:
      - masts
      - masts-3
";
    assert_eq!(problems(&open, piece), ["7 masts-3 is already on line 6"]);
}

/// The limits in a new step are written for the real place too.
#[test]
fn a_new_step_is_scaled_like_the_run() {
    let yaml = EXAMPLE.replace("timeline:", "limits: {scale: 10%}\ntimeline:");
    let open = OpenScenario::parse(&yaml).expect("it is a scenario");
    let piece = "timeline: {slow: {at: 0s, who: {interface: n3}, do: change_limits, rate: 5Mbps}}";
    let added = open.add(piece, NOW).expect("it changes a link");
    let What::ChangeLimits(LimitChange::Links { change, .. }) =
        &added.new.timeline.values().next().expect("the step").what
    else {
        panic!("it changes links");
    };
    assert_eq!(change.rate, BitRate::new(500_000).map(NewLimit::Is));
}
