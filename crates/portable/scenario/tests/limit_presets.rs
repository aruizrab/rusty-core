//! Presets for `limits`, how a file changes them, and files that have them written out.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_scenario::{Preset, Problem, Scenario};
use serde_json::{Value, json};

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

#[test]
fn a_queue_goes_with_what_can_wait_in_it() {
    let links = |n3: &str| format!("{{preset: normal_day/1, links: {{n3: {{{n3}}}}}}}");
    let without = NORMAL_LINKS.replace("rate: 10Gbps, delay: 5ms, queue: 5MB", "delay: 5ms");
    same(
        &links("rate: none"),
        &format!("{{{NORMAL_CELL}, {without}}}"),
    );
    // One of two directions is enough.
    same(
        "{preset: normal_day/1, cell: {downlink: none}}",
        &format!(
            "{{{}, {NORMAL_LINKS}}}",
            NORMAL_CELL.replace("downlink: 800Mbps, ", "")
        ),
    );
    // Whoever writes a queue without a rate still hears that it is wrong.
    assert!(Scenario::parse(&with("", &links("rate: none, queue: 1MB"))).is_err());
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
    // Nothing waits for a function that handles any number at once, so the queue goes.
    functions["amf"] = json!({"at_once": "none", "time": functions["amf"]["time"]});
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
