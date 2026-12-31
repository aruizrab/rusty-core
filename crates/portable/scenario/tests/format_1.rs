//! Files of format 1 are refused, with what to write instead.

use rusty_core_scenario::{Problem, Scenario};

/// Everything that is somewhere else since format 2.
const OLD: &str = r#"
format: 1
seed: 1
network:
  plmn: 999-70
  slices: ["1", "2"]
  nssf:
    outages:
      - {slice: 2, from: 3s, until: 7500ms}
      - {slice: "1", from: 1s, tracking_areas: ["000001"]}
  pcf:
    changes: [{slice: 1, from: 60s, until: 2min, uplink: 1Mbps, downlink: 5Mbps, five_qi: 8}]
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001"}
phones:
  one: {supi: imsi-999700000000001, gnb: gnb-1}
groups:
  steady:
    count: 3
    first_supi: imsi-999700000001001
    gnbs: [gnb-1]
    arrival: {start: 1s, pattern: steady, every: 100ms}
  random:
    count: 3
    first_supi: imsi-999700000002001
    gnbs: [gnb-1]
    arrival: {start: 2s, pattern: random, within: 8s}
  together:
    count: 3
    first_supi: imsi-999700000003001
    gnbs: [gnb-1]
    arrival: {start: 3s, pattern: together}
faults:
  lost: {at: 1s, do: delay, by: 5ms, interface: n2, from: amf, for: 3s, chance: "5%", skip: 3, count: 4}
  down: {at: 5s, do: restart, node: upf}
timeline:
  - {at: 1s, phone: one, do: register}
  - {at: 2s, phone: one, do: open_session, session: 2, session_type: ipv6, dnn: internet}
  - {at: 2s, phone: one, do: flood, count: 7}
  - {at: 3s, phone: one, do: replay, count: 2, every: 1s}
  - {at: 9s, phone: one, do: malformed, count: 1, every: 1s}
capture: {interfaces: []}
stop: {at: 3min}
"#;

/// The same in format 2, without the steps.
const NEW: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1", "2"], nssf: {}, pcf: {}}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001"}
phones:
  one: {supi: imsi-999700000000001, gnb: gnb-1}
groups:
  steady: {count: 3, first_supi: imsi-999700000001001, gnbs: [gnb-1]}
  random: {count: 3, first_supi: imsi-999700000002001, gnbs: [gnb-1]}
  together: {count: 3, first_supi: imsi-999700000003001, gnbs: [gnb-1]}
capture: {interfaces: []}
stop: {at: 3min}
timeline:
"#;

fn problems(yaml: &str) -> Vec<Problem> {
    Scenario::parse(yaml).expect_err("format 1 is not supported")
}

/// The step that a message tells to write.
fn step(problem: &Problem) -> &str {
    let (_, step) = problem.message.rsplit_once("rite `").expect("a step");
    step.strip_suffix('`').expect("the end of the step")
}

#[test]
fn each_place_has_a_message_with_its_step() {
    let problems = problems(OLD);
    let line = |problem: &Problem| {
        let line = usize::try_from(problem.line).expect("a line number") - 1;
        OLD.lines().nth(line).expect("a line").trim()
    };
    let [format, places @ ..] = &problems[..] else {
        panic!("no problems")
    };
    assert_eq!(line(format), "format: 1");
    assert_eq!(
        format.message,
        "format 1 is not supported any more. Everything that happens is now a step with a name in \
         `timeline`. Write `format: 2` here, and change what else is listed"
    );

    let found: Vec<_> = places
        .iter()
        .map(|place| (line(place), step(place)))
        .collect();
    let expected = [
        (
            "- {slice: 2, from: 3s",
            "withdraw-slice: {at: 3s, who: nssf, do: withdraw_slice, for: 4500ms, slice: 2}",
        ),
        (
            "- {slice: \"1\", from: 1s",
            "withdraw-slice-2: {at: 1s, who: nssf, do: withdraw_slice, slice: \"1\", \
             tracking_areas: [\"000001\"]}",
        ),
        (
            "changes:",
            "change-policy: {at: 60s, who: pcf, do: change_policy, for: 1min, slice: 1, \
             session_rate: {uplink: 1Mbps, downlink: 5Mbps}, five_qi: 8}",
        ),
        (
            "arrival: {start: 1s",
            "steady-register: {at: 1s, who: steady, do: register, gap: 100ms}",
        ),
        (
            "arrival: {start: 2s",
            "random-register: {at: 2s, who: random, do: register, over: 8s}",
        ),
        (
            "arrival: {start: 3s",
            "together-register: {at: 3s, who: together, do: register}",
        ),
        (
            "lost:",
            "lost: {at: 1s, who: {interface: n2, from: amf}, do: delay, for: 3s, by: 5ms, \
             chance: \"5%\", skip: 3, count: 4}",
        ),
        ("down:", "down: {at: 5s, who: upf, do: restart}"),
        (
            "- {at: 1s, phone: one",
            "one-1-register: {at: 1s, who: one, do: register}",
        ),
        (
            "- {at: 2s, phone: one, do: open",
            "one-2-open-session: {at: 2s, who: one, do: open_session, session: 2, \
             session_type: ipv6, dnn: internet}",
        ),
        (
            "- {at: 2s, phone: one, do: flood",
            "one-3-flood: {at: 2s, who: one, do: flood, every: 100ms, times: 7}",
        ),
        (
            "- {at: 3s",
            "one-4-replay: {at: 3s, who: one, do: replay, every: 1s, times: 2}",
        ),
        (
            "- {at: 9s",
            "one-5-malformed: {at: 9s, who: one, do: malformed}",
        ),
    ];
    assert_eq!(found.len(), expected.len(), "{found:#?}");
    for ((place, step), (start, expected)) in found.iter().zip(expected) {
        assert!(place.starts_with(start), "{step} is at {place:?}");
        assert_eq!(*step, expected);
    }
}

#[test]
fn the_steps_make_a_scenario() {
    let problems = problems(OLD);
    let steps = problems[1..].iter();
    let steps: Vec<_> = steps
        .map(|problem| format!("  {}\n", step(problem)))
        .collect();
    let steps = steps.concat();
    let scenario = Scenario::parse(&format!("{NEW}{steps}")).expect("a valid scenario");
    assert_eq!(scenario.timeline.len(), problems.len() - 1);
}

/// The names of steps decide what is first at the same moment.
#[test]
fn many_steps_of_a_phone_stay_in_order() {
    let step = "  - {at: 2s, phone: one, do: ping}\n";
    let yaml = OLD.replace("timeline:\n", &format!("timeline:\n{}", step.repeat(5)));
    let found = problems(&yaml);
    let names = found.iter().filter_map(|problem| {
        let (name, _) = problem
            .message
            .rsplit_once("rite `one-")?
            .1
            .split_once(':')?;
        Some(name)
    });
    let names: Vec<_> = names.collect();
    assert_eq!(names[..2], ["01-ping", "02-ping"]);
    assert_eq!(names[9], "10-malformed");
    assert!(names.is_sorted(), "{names:?}");
}

#[test]
fn no_two_steps_get_the_same_name() {
    let yaml = OLD
        .replace("  down:", "  steady-register:")
        .replace("  lost:", "  one-1-register:");
    let found = problems(&yaml);
    let has = |name: &str| {
        found
            .iter()
            .any(|it| it.message.contains(&format!("`{name}: ")))
    };
    for name in [
        "steady-register",
        "steady-register-2",
        "one-1-register",
        "one-1-register-2",
    ] {
        assert!(has(name), "{name}: {found:?}");
    }
}

/// Also if the rest cannot be read, the most important message is there.
#[test]
fn says_first_that_the_format_is_old() {
    for yaml in [
        "format: 1",
        "format: 1\ntimeline: 5",
        "format: 1\nnonsense: [}",
    ] {
        let problems = problems(yaml);
        let is_about_format = problems[0].message.starts_with("format 1 is not supported");
        // Text that is not YAML has no format.
        assert_eq!(is_about_format, !yaml.contains('}'), "{problems:?}");
        assert_eq!(problems.len(), 1);
    }
    let empty = problems("format: 1\ntimeline: []");
    assert_eq!(empty.len(), 2);
    assert!(empty[1].message.contains("Write `timeline: {}`"));
    let other = problems("format: 3");
    let expected = "format 3 is not supported, this version reads format 2";
    assert_eq!(other[0].message, expected);
    // The size of such a file is not known either.
    assert_eq!(Scenario::size("format: 1").unwrap_err().len(), 1);
}

#[test]
fn a_new_file_with_the_old_format_number_hears_about_the_number_only() {
    let yaml = include_str!("../../../../scenarios/one-phone.yaml");
    let yaml = yaml.replace("format: 2", "format: 1");
    assert_eq!(problems(&yaml).len(), 1);
}

/// The first message says to write the new number, so the others still have to be there then.
#[test]
fn the_places_are_still_named_after_the_number_is_new() {
    let new = OLD.replace("format: 1", "format: 2");
    assert_eq!(problems(&new), problems(OLD)[1..]);

    // One after the other, in any order.
    let (before, rest) = new.split_once("timeline:\n").expect("a timeline");
    let (_, after) = rest.split_once("capture:").expect("a capture");
    let without_list = format!("{before}timeline: {{}}\ncapture:{after}");
    let left = problems(&without_list);
    assert_eq!(left.len(), problems(&new).len() - 5);
    assert!(
        left.iter()
            .all(|problem| problem.message.contains("rite `"))
    );
}

#[test]
fn sections_that_are_gone_are_named_also_without_anything_in_them() {
    let yaml = NEW.replace(
        "nssf: {}, pcf: {}",
        "nssf: {outages: []}, pcf: {changes: []}",
    );
    for format in [1, 2] {
        let yaml = yaml.replace("format: 2", &format!("format: {format}")) + " {}\nfaults: {}\n";
        let found = problems(&yaml);
        let gone: Vec<_> = found.iter().map(|problem| &*problem.message).collect();
        let expected = [
            "`outages` is gone. Remove it",
            "`changes` is gone. Remove it",
            "`faults` is gone. Remove it",
        ];
        assert_eq!(gone[gone.len() - 3..], expected, "{found:?}");
        assert_eq!(gone.len(), if format == 1 { 4 } else { 3 });
    }
}

/// A file of this format has problems of its own.
#[test]
fn a_new_file_hears_what_is_wrong_in_it() {
    let found = problems(&format!("{NEW}  a: {{at: 1s, who: one, do: dance}}\n"));
    assert!(found[0].message.contains("dance"), "{found:?}");
}

/// A step has a name too, which cannot be longer than that of a phone.
#[test]
fn a_long_name_still_gives_valid_ones() {
    let long = "x".repeat(63);
    let named = |yaml: &str| {
        let yaml = yaml.replace("  one:", &format!("  {long}:"));
        yaml.replace("phone: one", &format!("phone: {long}"))
    };
    let old = named(OLD);
    let steps = problems(&old)[1..]
        .iter()
        .map(step)
        .collect::<Vec<_>>()
        .join("\n  ");
    let scenario = Scenario::parse(&format!("{}  {steps}\n", named(NEW)));
    let scenario = scenario.expect("a valid scenario");
    let last = format!("{}-5", &long[..55]);
    assert!(scenario.timeline.contains_key(&*last), "{steps}");
}

/// `serve` answers nobody meanwhile. This test takes many minutes if the time grows with the square
/// of their number.
#[test]
fn a_file_with_many_equal_entries_is_refused_soon() {
    let entries = "0,".repeat(100_000);
    let yaml = format!("format: 1\nnetwork: {{nssf: {{outages: [{entries}]}}}}\n");
    let found = problems(&yaml);
    let last = &found.last().expect("a problem").message;
    assert!(last.contains("`withdraw-slice-100000: {"), "{last}");
}

#[test]
fn a_place_moves_out_of_the_movement() {
    let place = "arrival: {start: 1s, pattern: together}\n    \
                 mobility: {model: path, points: [{x: 0, y: 0}, {x: 9, y: 0}], speed: 1m/s}";
    let yaml = OLD.replace("arrival: {start: 3s, pattern: together}", place);
    let found = problems(&yaml);
    let message = "`points` belongs into the group, next to `gnbs`";
    assert!(found.iter().any(|it| it.message == message), "{found:?}");
}
