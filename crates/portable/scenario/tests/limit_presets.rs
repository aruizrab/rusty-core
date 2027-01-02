//! Presets for `limits`, how a file changes them, and files that have them written out.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_scenario::{FaultInterface, Preset, Problem, Scenario};
use serde_json::Value;

/// A scenario with these keys in `network` and these `limits`.
fn with(network: &str, limits: &str) -> String {
    format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"]{network}}}
limits: {limits}
gnbs: {{a: {{id: 000001/24, tracking_area: 000001}}}}
phones: {{}}
groups: {{g: {{count: 10, first_supi: imsi-999700000000001, gnbs: [a]}}}}
timeline: {{go: {{at: 1s, who: g, do: register}}}}
capture: {{interfaces: []}}
stop: {{at: 1min}}
"
    )
}

fn parse(yaml: &str) -> Scenario {
    Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}\n{yaml}"))
}

/// Both limits mean the same.
fn same(changed: &str, plain: &str) {
    let [one, other] = [changed, plain].map(|limits| parse(&with("", limits)));
    assert_eq!(one.hash(), other.hash(), "{changed}\n{plain}");
    assert_eq!(one.limits, other.limits);
}

/// The rest of the line from where the problem is.
fn pointed_at<'a>(yaml: &'a str, problem: &Problem) -> &'a str {
    let [line, column] =
        [problem.line, problem.column].map(|number| usize::try_from(number).unwrap() - 1);
    &yaml.lines().nth(line).unwrap()[column..]
}

/// Expects one problem, and where it points.
fn refuses(limits: &str, at: &str, message: &str) {
    let yaml = with("", limits);
    let found = Scenario::parse(&yaml).expect_err(&yaml);
    let [problem] = &found[..] else {
        panic!("{limits}: {found:?}");
    };
    assert_eq!(problem.message, message, "{limits}");
    let there = pointed_at(&yaml, problem);
    assert!(there.starts_with(at), "{limits}: points at {there}");
}

const NORMAL_CELL: &str =
    "cell: {downlink: 800Mbps, uplink: 100Mbps, delay: 4ms, queue: 2MB, phones: 1800}";
const NORMAL_LINKS: &str =
    "links: {n2: {delay: 5ms}, n3: {rate: 10Gbps, delay: 5ms, queue: 5MB}, n6: {delay: 5ms}}";

#[test]
fn each_preset_is_the_same_as_its_printed_values() {
    let mut count = 0;
    for preset in Preset::all().filter(|preset| preset.kind == "limits") {
        count += 1;
        let printed = preset.as_yaml().replace('\n', "\n  ");
        same(
            &format!("{{preset: {}}}", preset.name),
            &format!("\n  {printed}"),
        );
    }
    assert_eq!(count, 3);
}

#[test]
fn each_number_of_the_file_counts_alone() {
    same(
        "{preset: normal_day/1}",
        &format!("{{{NORMAL_CELL}, {NORMAL_LINKS}}}"),
    );
    same(
        "{preset: normal_day/1, cell: {uplink: 7Mbps}, full_after: 1s, links: {n4: {delay: 1ms}}, scale: 5%}",
        &format!(
            "{{full_after: 1s, scale: 5%, {}, {}}}",
            NORMAL_CELL.replace("100Mbps", "7Mbps"),
            NORMAL_LINKS.replace("{n2", "{n4: {delay: 1ms}, n2"),
        ),
    );
    // How a delay varies is one thing.
    same(
        "{preset: normal_day/1, cell: {delay: {each_time: {average: 9ms}}}}",
        &format!(
            "{{{}, {NORMAL_LINKS}}}",
            NORMAL_CELL.replace("4ms", "{each_time: {average: 9ms}}")
        ),
    );
}

/// What a file says that is probably not meant so: the messages, and what they point at.
fn hints(yaml: &str) -> Vec<(String, &str)> {
    let (_, hints) = Scenario::parse_with_hints(yaml).unwrap();
    let hints = hints.into_iter();
    hints
        .map(|hint| (hint.message.clone(), pointed_at(yaml, &hint)))
        .collect()
}

/// A gNB or a step can make something wait there again (issue #733).
#[test]
fn a_queue_stays_if_nothing_waits_in_it() {
    let limits =
        "{preset: normal_day/1, cell: {downlink: none, uplink: none}, links: {n3: {rate: none}}}";
    same(
        limits,
        &format!(
            "{{{}, {}}}",
            NORMAL_CELL.replace("downlink: 800Mbps, uplink: 100Mbps, ", ""),
            NORMAL_LINKS.replace("rate: 10Gbps, ", "")
        ),
    );
    let yaml = with("", limits);
    // Nobody wrote these queues.
    assert_eq!(hints(&yaml), []);
    let own = ", limits: {cell: {downlink: 1Mbps}, links: {n3: {rate: 1Mbps}}}}}";
    let own = parse(&yaml.replacen(
        "tracking_area: 000001}}",
        &format!("tracking_area: 000001{own}"),
        1,
    ));
    let own = own.gnbs["a"].limits.as_ref().unwrap();
    assert_eq!(own.cell.queue, Some(2_000_000));
    assert_eq!(own.links[&FaultInterface::N3].queue, Some(5_000_000));
}

#[test]
fn says_where_nothing_waits_in_a_queue() {
    let without = |needs: &str| {
        format!("nothing ever waits here without {needs}, so this queue does nothing")
    };
    let cell = without("`downlink` or `uplink`");
    let link = without("`rate`");
    let time = without("`time` or `times`, or with `at_once: none`");
    let speed = without("`packets` or `rate`");
    for (limits, needs) in [
        ("{cell: {queue: 7kB}}", &cell),
        ("{links: {n3: {queue: 7kB}}}", &link),
        (
            "{preset: normal_day/1, links: {n3: {rate: none, queue: 7kB}}}",
            &link,
        ),
        ("{functions: {amf: {queue: 7}}}", &time),
        (
            "{functions: {amf: {at_once: none, time: 1ms, queue: 7}}}",
            &time,
        ),
        ("{functions: {upf: {user_plane: {queue: 7kB}}}}", &speed),
    ] {
        let yaml = with("", limits);
        let found = hints(&yaml);
        let [(message, at)] = &found[..] else {
            panic!("{limits}: {found:?}");
        };
        assert_eq!(message, needs, "{limits}");
        assert!(at.starts_with('7'), "{limits}: points at {at}");
        // Only a step that makes something wait there changes that, and a file with written out numbers has no hints.
        for (step, for_needs) in [
            ("who: a, do: change_limits, uplink: 1Mbps", Some(&cell)),
            ("who: a, do: change_limits, downlink: 1Mbps", Some(&cell)),
            ("who: a, do: change_limits, uplink: none", None),
            ("who: a, do: change_limits, phones: 7", None),
            (
                "who: {interface: n3}, do: change_limits, rate: 1Mbps",
                Some(&link),
            ),
            ("who: {interface: n3}, do: change_limits, delay: 1ms", None),
            ("who: {interface: n2}, do: change_limits, rate: 1Mbps", None),
            (
                "who: amf, do: change_limits, time: 1ms, at_once: 1",
                Some(&time),
            ),
            ("who: smf, do: change_limits, time: 1ms, at_once: 1", None),
            (
                "who: upf, do: change_limits, user_plane: {rate: 1Mbps}",
                Some(&speed),
            ),
            ("who: upf, do: change_limits, time: 1ms", None),
        ] {
            let steps = format!("timeline: {{slow: {{at: 1s, {step}}}, ");
            let yaml = yaml.replacen("timeline: {", &steps, 1);
            let found = hints(&yaml);
            assert_eq!(
                found.is_empty(),
                for_needs == Some(needs),
                "{limits} {step}: {found:?}"
            );
        }
        if !limits.contains("preset") {
            let limits = limits.replacen('{', "{based_on: small_core/1, ", 1);
            assert_eq!(hints(&with("", &limits)), [], "{limits}");
        }
    }
    let of_gnb = |limits: &str| {
        let own = format!("tracking_area: 000001, limits: {limits}");
        with("", "{cell: {queue: 7kB}}").replacen("tracking_area: 000001", &own, 1)
    };
    assert_eq!(hints(&of_gnb("{cell: {uplink: 1Mbps}}")), []);
    // The gNB has the rate for the queue that is for everybody.
    let for_link = of_gnb("{links: {n2: {rate: 1Mbps}}}")
        .replace("{cell: {queue: 7kB}}", "{links: {n2: {queue: 7kB}}}");
    assert_eq!(hints(&for_link), []);
    for other in [
        "{cell: {uplink: none}}",
        "{cell: {phones: 7}}",
        "{links: {n2: {rate: 1Mbps}}}",
    ] {
        assert_eq!(hints(&of_gnb(other)).len(), 1, "{other}");
    }
    let yaml = of_gnb("{cell: {queue: 8kB}, links: {n2: {queue: 9kB}}}");
    let found = hints(&yaml);
    let places: Vec<_> = found
        .iter()
        .map(|(message, at)| (message, &at[..3]))
        .collect();
    assert_eq!(places, [(&cell, "7kB"), (&cell, "8kB"), (&link, "9kB")]);
}

/// A step for other nodes makes nothing wait here.
#[test]
fn a_step_for_another_node_changes_no_queue() {
    let yaml = "format: 2
seed: 1
network: {plmn: 999-70, slices: [1], upfs: {x: {limits: {links: {n6: {queue: 6MB}}}}, y: {}}}
radio: {environment: urban_macro}
gnbs:
  a: {id: 000001/24, position: {x: 0, y: 0}, tracking_area: 000001, limits: {cell: {queue: 1MB}, links: {n3: {queue: 3MB}, xn: {queue: 4MB}}}}
  b: {id: 000002/24, position: {x: 100, y: 0}, tracking_area: 000001}
  c: {id: 000003/24, position: {x: 200, y: 0}, tracking_area: 000001}
phones: {}
timeline: {slow: {at: 1s, STEP}}
capture: {interfaces: []}
stop: {at: 2s}
";
    let all = ["6", "1", "3", "4"];
    for (step, changed) in [
        ("who: a, do: change_limits, uplink: 1Mbps", "1"),
        ("who: b, do: change_limits, uplink: 1Mbps", ""),
        ("who: {interface: n3}, RATE", "3"),
        ("who: {interface: n3, from: x}, RATE", "3"),
        ("who: {interface: n3, from: x, to: a}, RATE", "3"),
        ("who: {interface: n3, from: x, to: b}, RATE", ""),
        ("who: {interface: n3, from: b}, RATE", ""),
        ("who: {interface: xn, from: b}, RATE", "4"),
        ("who: {interface: xn, from: b, to: a}, RATE", "4"),
        ("who: {interface: xn, from: b, to: c}, RATE", ""),
        ("who: {interface: n6, from: x}, RATE", "6"),
        ("who: {interface: n6, from: y}, RATE", ""),
    ] {
        let step = step.replace("RATE", "do: change_limits, rate: 1Mbps");
        let yaml = yaml.replace("STEP", &step);
        let found = hints(&yaml);
        let places: Vec<_> = found.iter().map(|(_, at)| &at[..1]).collect();
        let expected: Vec<_> = all.into_iter().filter(|at| *at != changed).collect();
        assert_eq!(places, expected, "{step}");
    }
}

/// The gNBs of a group share what the file says, so a queue is of use if only one of them needs it.
#[test]
fn a_queue_of_a_group_is_useless_only_if_nobody_needs_it() {
    let yaml = "format: 2
seed: 1
network: {plmn: 999-70, slices: [1], UPFS}
gnbs: {}
gnb_groups: {t: {count: 3, first_id: 000010/24, tracking_area: 000001, limits: {cell: {queue: 1MB}, links: {n3: {queue: 3MB}}}}}
phones: {}
timeline: {slow: {at: 1s, STEP}}
capture: {interfaces: []}
stop: {at: 2s}
";
    let one = "upfs: {x: {}}";
    let of_one = "upfs: {x: {gnbs: [t-2], limits: {links: {n3: {rate: 1Mbps}}}}, y: {}}";
    let nothing = "who: t-1, do: change_limits, phones: 7";
    for (upfs, step, expected) in [
        (one, nothing, &["1", "3"][..]),
        (of_one, nothing, &["1"]),
        (one, "who: t-1, do: change_limits, downlink: 1Mbps", &["3"]),
        (one, "who: t-3, do: change_limits, downlink: 1Mbps", &["3"]),
        (
            one,
            "who: {interface: n3, from: x, to: t-2}, do: change_limits, rate: 1Mbps",
            &["1"],
        ),
    ] {
        let yaml = yaml.replace("UPFS", upfs).replace("STEP", step);
        let found = hints(&yaml);
        let places: Vec<_> = found.iter().map(|(_, at)| &at[..1]).collect();
        assert_eq!(places, expected, "{upfs} {step}");
    }
}

/// Only the queues under `limits` are those of the preset.
#[test]
fn written_out_limits_say_nothing_about_others() {
    let hinted = |based_on: &str| {
        let own = "tracking_area: 000001, limits: {cell: {queue: 7kB}}";
        let yaml = with(
            "",
            &format!("{{based_on: {based_on}, links: {{n3: {{queue: 8kB}}}}}}"),
        );
        let yaml = yaml.replacen("tracking_area: 000001", own, 1);
        let found = hints(&yaml).into_iter().map(|(_, at)| at[..1].to_owned());
        found
            .filter(|at| ["7", "8"].contains(&at.as_str()))
            .collect::<Vec<_>>()
    };
    assert_eq!(hinted("normal_day/1"), ["7"]);
    assert_eq!(hinted("nope/1"), ["8", "7"]);
}

/// The numbers of `small_core/1`.
fn small_core() -> Value {
    serde_saphyr::from_str(&Preset::find("small_core/1").unwrap().values).unwrap()
}

#[test]
fn functions_of_a_preset_can_change_too() {
    let mut own = small_core();
    let functions = own["functions"].as_object_mut().unwrap();
    functions["smf"]["time"] = "9ms".into();
    functions["amf"]["at_once"] = "none".into();
    same(
        "{preset: small_core/1, functions: {smf: {time: 9ms}, amf: {at_once: none}}}",
        &own.to_string(),
    );
}

#[test]
fn each_of_several_upfs_has_what_a_preset_says_about_one() {
    let network = ", upfs: {north: {servers: [internet]}, south: {servers: [internet]}}";
    let mut own = small_core();
    let functions = own["functions"].as_object_mut().unwrap();
    let upf = functions.remove("upf").unwrap();
    functions.insert("north".to_owned(), upf.clone());
    functions.insert("south".to_owned(), upf);
    functions["south"]["user_plane"]["rate"] = "5Mbps".into();
    let changed = "{preset: small_core/1, functions: {south: {user_plane: {rate: 5Mbps}}}}";
    let [changed, own] =
        [changed, &own.to_string()].map(|limits| parse(&with(network, limits)).hash());
    assert_eq!(changed, own);
}

#[test]
fn says_which_presets_there_are() {
    refuses(
        "{preset: simple_phone/1}",
        "simple_phone/1",
        "simple_phone/1 is no preset for `limits`, only crowded_place/1, normal_day/1, small_core/1",
    );
    refuses(
        "{preset: normal_day/7}",
        "normal_day/7",
        "there is no preset normal_day/7, only normal_day/1",
    );
    refuses(
        "{preset: normal_day}",
        "normal_day",
        "a preset needs its version, so write normal_day/1",
    );
    let profile = with("", "{}").replace("gnbs: [a]", "gnbs: [a], profile: normal_day/1");
    let found = Scenario::parse(&profile).unwrap_err();
    let start = "normal_day/1 is no preset for a profile, only camera_drone/1, ";
    assert!(found[0].message.starts_with(start), "{found:?}");
    assert!(!found[0].message.contains("small_core"), "{found:?}");
    for wrong in ["[normal_day/1]", "{a: 1}", "5", "~", "\"\""] {
        assert!(Scenario::parse(&with("", &format!("{{preset: {wrong}}}"))).is_err());
    }
}

#[test]
fn what_is_wrong_next_to_a_preset_is_said_where_it_is() {
    let yaml = with("", "{preset: normal_day/1, cell: {downlink: fast}}");
    let found = Scenario::parse(&yaml).unwrap_err();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(pointed_at(&yaml, &found[0]).starts_with("fast"));
    let both = with("", "{preset: normal_day/1, based_on: normal_day/1}");
    let found = Scenario::parse(&both).unwrap_err();
    assert!(found[0].message.contains("Remove it"), "{found:?}");
}

#[test]
fn a_file_with_its_limits_written_out_means_the_same() {
    let yaml = with(
        "",
        "{preset: small_core/1, scale: 50%, links: {n3: {rate: none}}, cell: {phones: 9}}",
    );
    let yaml = yaml.replace("gnbs: [a]", "gnbs: [a], profile: simple_phone/1");
    let full = Preset::write_out(&yaml).unwrap();
    assert_eq!(parse(&yaml), parse(&full), "{full}");
    assert_eq!(parse(&yaml).hash(), parse(&full).hash());
    assert!(full.contains("based_on: small_core/1"), "{full}");
    assert!(!full.contains("preset:"), "{full}");
    assert_eq!(Preset::write_out(&full), None);
}

#[test]
fn based_on_alone_gives_a_hint() {
    let hints = |limits: &str| -> Vec<String> {
        let (_, hints) = Scenario::parse_with_hints(&with("", limits)).unwrap();
        hints.into_iter().map(|hint| hint.message).collect()
    };
    let found = hints("{based_on: normal_day/1}");
    assert!(
        matches!(&found[..], [hint] if hint.contains("so there are no limits")),
        "{found:?}"
    );
    let found = hints("{based_on: normal_day/8, cell: {phones: 5}}");
    assert!(
        matches!(&found[..], [hint] if hint.contains("only normal_day/1")),
        "{found:?}"
    );
    assert_eq!(
        hints("{based_on: normal_day/1, cell: {phones: 5}}"),
        [""; 0]
    );
    assert_eq!(hints("{preset: normal_day/1}"), [""; 0]);
}

/// Steps start from what the preset says.
#[test]
fn a_step_can_change_what_a_preset_says() {
    let step = "timeline: {less: {at: 9s, who: a, do: change_limits, uplink: \"50%\"}, ";
    let [preset, own] = [
        "{preset: normal_day/1}".to_owned(),
        format!("{{{NORMAL_CELL}, {NORMAL_LINKS}}}"),
    ]
    .map(|limits| with("", &limits).replace("timeline: {", step));
    assert_eq!(parse(&preset).hash(), parse(&own).hash());
}
