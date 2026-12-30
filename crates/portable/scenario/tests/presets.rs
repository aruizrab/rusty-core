//! Tests of presets, of profiles that build on them, and of files that have them written out.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_scenario::{OpenScenario, Preset, Problem, Scenario};

/// A scenario with these profiles and one group with these keys.
fn with(profiles: &str, group: &str) -> String {
    format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\", \"2\"], servers: {{near: {{}}}}}}
gnbs: {{a: {{id: 000001/24, tracking_area: 000001}}}}
phones: {{}}
profiles: {{{profiles}}}
groups:
  g: {{count: 10, first_supi: imsi-999700000000001, gnbs: [a], {group}}}
timeline: {{go: {{at: 1s, who: g, do: register}}}}
capture: {{interfaces: []}}
stop: {{at: 1min}}
"
    )
}

fn parse(yaml: &str) -> Scenario {
    Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}\n{yaml}"))
}

/// What is at the place of each problem, and its message.
fn problems(yaml: &str) -> Vec<(String, String)> {
    let found = Scenario::parse(yaml).expect_err(yaml).into_iter();
    found.map(|problem| pointed_at(yaml, problem)).collect()
}

fn pointed_at(yaml: &str, problem: Problem) -> (String, String) {
    let line = usize::try_from(problem.line).unwrap() - 1;
    let column = usize::try_from(problem.column).unwrap() - 1;
    let at = yaml.lines().nth(line).unwrap().chars().skip(column);
    (at.take(12).collect(), problem.message)
}

/// Expects one problem for these profiles.
fn refuses(profiles: &str, at: &str, message: &str) {
    let yaml = with(profiles, "profile: p");
    let found = problems(&yaml);
    let [(found_at, found_message)] = &found[..] else {
        panic!("{profiles}: {found:?}");
    };
    assert_eq!(found_message, message, "{profiles}");
    assert!(found_at.starts_with(at), "{profiles}: points at {found_at}");
}

/// Both profiles mean the same.
fn same(changed: &str, plain: &str) {
    let [changed, plain] =
        [changed, plain].map(|profile| with(&format!("p: {profile}"), "profile: p"));
    let [changed, plain] = [parse(&changed), parse(&plain)];
    assert_eq!(changed.hash(), plain.hash(), "{changed:#?}\n{plain:#?}");
}

fn values(name: &str) -> String {
    Preset::find(name).unwrap().values
}

#[test]
fn each_preset_is_the_same_as_its_printed_values() {
    for preset in Preset::all() {
        let with_preset = with(&format!("p: {{preset: {}}}", preset.name), "profile: p");
        let values = preset.values.replace('\n', "\n    ");
        let own = with("", "profile: p");
        let own = own.replace("profiles: {}", &format!("profiles:\n  p:\n    {values}"));
        assert_eq!(parse(&with_preset).hash(), parse(&own).hash());
        assert_eq!(Preset::find(preset.name).unwrap(), preset);

        // A group can also name it without a profile. Then only the name of the profile differs.
        let direct = parse(&with("", &format!("profile: {}", preset.name)));
        let with_preset = parse(&with_preset);
        let [direct, with_preset] =
            [&direct, &with_preset].map(|scenario| &scenario.groups["g"].portions[0]);
        assert_eq!(direct.profile, with_preset.profile);
        assert_eq!(direct.name, direct.preset);
        assert_eq!(direct.preset, with_preset.preset);
        assert_eq!(direct.preset.as_ref().unwrap().as_str(), preset.name);
    }
}

#[test]
fn a_file_with_its_presets_written_out_means_the_same() {
    let profiles = "
  # This is not kept.
  other: &other {slice: 2, requested_slices: [2, \"1\"], open_session_after: 5s}
  same: *other
  q: {preset: simple_phone/1, traffic: none, server: none}
  p:
    preset: simple_camera/1
    authentication: eap_aka_prime
    open_session_after: 0x7s
";
    let profiles = profiles.replace("0x7s", "7s").replace(", server: none", "");
    let mix = "profile: {p: 30%, q: 20%, simple_phone/1: 40%, other: 5%, same: 5%}";
    let yaml = with("", mix).replace("profiles: {}", &format!("profiles:{profiles}"));
    let full = Preset::write_out(&yaml).unwrap();
    let [before, after] = [&yaml, &full].map(|yaml| parse(yaml));
    assert_eq!(before.hash(), after.hash());
    assert_eq!(before, after, "also the presets are known");
    assert!(full.contains("based_on: simple_camera/1"), "{full}");
    assert!(
        full.contains("  simple_phone/1:\n    based_on: simple_phone/1"),
        "{full}"
    );
    assert!(full.contains("tracking_area: 000001"), "{full}");
    assert!(!full.contains("preset:"), "{full}");
    assert_eq!(Preset::write_out(&full), None);

    // Without the section `profiles`.
    let yaml = with("", "profile: [simple_phone/1, simple_sensor/1]").replace("profiles: {}\n", "");
    let full = Preset::write_out(&yaml).unwrap();
    assert_eq!(parse(&yaml), parse(&full));

    // Without any preset, there is nothing to write out.
    assert_eq!(Preset::write_out(&with("p: {}", "profile: p")), None);
    assert_eq!(Preset::write_out("a: ["), None);
}

/// A profile is not read by the YAML library itself, but nobody should notice.
#[test]
fn what_is_wrong_in_a_profile_is_said_as_in_a_group() {
    let all = [
        "colour: red",
        "slice: [1]",
        "slice: {a: 1}",
        "slice:",
        "slice: ~",
        "slice: 9999",
        "slice: 0x1",
        "slice: true",
        "slice: 1.5",
        "subscription: maybe",
        "subscription: 5",
        "requested_slices: 1",
        "requested_slices: {1: 1}",
        "requested_slices: [1, []]",
        "requested_slices: [1, x]",
        "requested_slices:",
        "open_session_after: 1",
        "open_session_after: 1 s",
        "open_session_after: -1s",
        "open_session_after: 0s",
        "traffic: 5",
        "traffic: none",
        "traffic: [1]",
        "traffic: ",
        "mobility: still",
        "mobility: {}",
        "mobility: {model: fly}",
        "mobility: {model: still, speed: 5}",
        "mobility: {model: random_waypoint, speed: 5}",
        "mobility: {model: still, model: path}",
        "server: 5",
        "server: UPPER",
        "server: nowhere",
        "? [a, b] : 5",
        "1: 5",
    ];
    for keys in all {
        let in_group = problems(&with("", keys));
        let in_profile = problems(&with(&format!("p: {{{keys}}}"), "profile: p"));
        // A group has other keys next to these, and fewer braces around them.
        let start = |found: Vec<(String, String)>| {
            let found = found.into_iter().map(|(at, message)| {
                let message = message
                    .split(", expected one of")
                    .next()
                    .map(ToOwned::to_owned);
                (at.trim_end_matches('}').to_owned(), message)
            });
            found.collect::<Vec<_>>()
        };
        assert_eq!(start(in_group), start(in_profile), "{keys}");
    }
}
