//! Tests of presets, of profiles that build on them, and of files that have them written out.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_scenario::{Growth, OpenScenario, Preset, Problem, Scenario, json_schema};
use serde_json::Value;

/// A scenario with these profiles and one group with these keys.
fn with(profiles: &str, group: &str) -> String {
    format!(
        "format: 2
seed: 1
starts_at: \"00:00\"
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

/// The presets for phones.
fn profiles() -> impl Iterator<Item = Preset> {
    Preset::all().filter(|preset| preset.kind == "profile")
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

#[test]
fn each_preset_is_the_same_as_its_printed_values() {
    for preset in profiles() {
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
  q: {preset: simple_phone/1, traffic: none}
  p:
    preset: simple_camera/1
    authentication: eap_aka_prime
    open_session_after: 7s
";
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

    // Without its tag, a value in quotes would be a text.
    let tagged = yaml.replace("seed: 1", "seed: !!int \"5\"");
    assert_ne!(tagged, yaml);
    let full = Preset::write_out(&tagged).unwrap();
    assert_eq!(parse(&tagged), parse(&full));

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

const APP: &str = "app: {every: {each_time: {from: 0s, to: 40s}}, uplink: {packets: 20, octets: 100}, \
                   downlink: {packets: 100, octets: 1358}}";

#[test]
fn a_profile_changes_its_preset() {
    // Streams are changed one by one, and so are their keys. Everything else changes as a whole.
    same(
        "{preset: simple_phone/1, traffic: {app: {every: 5s, first: random}, \
         news: {every: 1min, downlink: {size: 20kB}}}, slice: \"2\"}",
        "{open_session_after: 1s, slice: \"2\", traffic: {news: {every: 1min, downlink: {size: 20kB}}, \
         app: {every: 5s, first: random, uplink: {packets: 20, octets: 100}, \
         downlink: {packets: 100, octets: 1358}}}}",
    );
    let app = |uplink: &str, downlink: &str| {
        let app = APP.replace("uplink: {packets: 20, octets: 100}", uplink);
        app.replace("downlink: {packets: 100, octets: 1358}", downlink)
    };
    same(
        "{preset: simple_phone/1, traffic: {app: {uplink: {size: 3kB}, downlink: none}}}",
        &format!(
            "{{open_session_after: 1s, traffic: {{{}}}}}",
            app("uplink: {size: 3kB}", "session: 1")
        ),
    );
    same(
        "{preset: simple_phone/1, open_session_after: none, traffic: none}",
        "{}",
    );
    same(
        "{preset: simple_phone/1, open_session_after: none, traffic: {app: none}}",
        "{}",
    );
    let other = "news: {every: 1min, downlink: {size: 20kB}}";
    same(
        &format!("{{preset: simple_phone/1, traffic: {{app: none, {other}}}}}"),
        &format!("{{open_session_after: 1s, traffic: {{{other}}}}}"),
    );
    // A stream can have the name of a key.
    let named = other.replace("news", "traffic");
    same(
        &format!("{{preset: simple_phone/1, traffic: {{{named}}}}}"),
        &format!("{{open_session_after: 1s, traffic: {{{named}, {APP}}}}}"),
    );
}

#[test]
fn says_what_is_wrong_in_a_change() {
    let all: Vec<_> = profiles().map(|preset| preset.name).collect();
    let all = all.join(", ");
    for (profile, at, message) in [
        (
            "{preset: phone/1}",
            "phone/1",
            format!("there is no preset phone/1, only {all}"),
        ),
        (
            "{preset: simple_phone/9}",
            "simple_phone",
            "there is no preset simple_phone/9, only simple_phone/1".to_owned(),
        ),
        (
            "{preset: simple_phone}",
            "simple_phone",
            "a preset needs its version, so write simple_phone/1".to_owned(),
        ),
        (
            "{preset: simple_phone/1, server: none}",
            "server",
            "simple_phone/1 has no `server` here that could be taken out, only \
             `open_session_after`, `mobility`, `traffic`"
                .to_owned(),
        ),
        (
            "{preset: simple_phone/1, traffic: {video: none}}",
            "video",
            "simple_phone/1 has no `video` here that could be taken out, only `app`".to_owned(),
        ),
        (
            "{preset: simple_phone/1, traffic: {app: {every: none}}}",
            "{every",
            "a stream needs the key `every`".to_owned(),
        ),
        (
            "{preset: simple_phone/1, traffic: {video: {uplink: {size: 1kB}}}}",
            "{uplink",
            "a stream needs the key `every`, because the preset has only `app` here".to_owned(),
        ),
        (
            "{preset: simple_phone/1, based_on: simple_phone/1}",
            "simple_phone",
            "`based_on` only informs if the values of a preset are written out. Remove it, because \
             this profile has `preset`"
                .to_owned(),
        ),
    ] {
        refuses(&format!("p: {profile}"), at, &message);
    }
    let unknown = problems(&with(
        "p: {preset: simple_phone/1, colour: red}",
        "profile: p",
    ));
    assert!(
        unknown[0].1.starts_with("unknown field `colour`"),
        "{unknown:?}"
    );
    let unknown = "p: {preset: simple_phone/1, traffic: {app: {often: 5s}}}";
    let unknown = problems(&with(unknown, "profile: p"));
    assert!(
        unknown[0].1.starts_with("unknown field `often`"),
        "{unknown:?}"
    );

    let own = with("simple_phone/1: {}", "profile: simple_phone/1");
    let message = "only presets have a `/` in their names, so give this profile another one";
    assert!(problems(&own).iter().any(|(_, found)| found == message));
    let gone = problems(&with(
        "",
        "profile: {simple_phone/2: 50%, simple_phone/1: 50%}",
    ));
    let message = "there is no preset simple_phone/2, only simple_phone/1";
    assert_eq!(gone, [("simple_phone".to_owned(), message.to_owned())]);
}

#[test]
fn hints_are_about_presets_that_only_inform() {
    let app = format!("open_session_after: 1s, traffic: {{{APP}}}");
    for (keys, expected) in [
        (
            "based_on: simple_phone/1",
            Some("write `preset: simple_phone/1`"),
        ),
        (
            &format!("based_on: simple_phone/9, {app}"),
            Some("there is no preset simple_phone/9, only simple_phone/1"),
        ),
        (&format!("based_on: simple_phone/1, {app}"), None),
        ("preset: simple_phone/1", None),
    ] {
        let yaml = with(&format!("p: {{{keys}}}"), "profile: p");
        let (_, hints) = Scenario::parse_with_hints(&yaml).unwrap();
        let messages: Vec<_> = hints.iter().map(|hint| &hint.message).collect();
        match expected {
            Some(text) => assert!(messages.iter().any(|it| it.contains(text)), "{messages:?}"),
            None => assert!(messages.is_empty(), "{messages:?}"),
        }
    }
}

/// An editor marks what the schema refuses.
#[test]
fn the_schema_allows_changes_of_streams() {
    let schema: Value = serde_json::from_str(&json_schema()).unwrap();
    let traffic = &schema["$defs"]["ChangedPreset"]["properties"]["traffic"]["anyOf"][0];
    let streams = traffic["patternProperties"].as_object().unwrap();
    assert_eq!(streams.len(), 1);
    for stream in streams.values() {
        assert_eq!(stream["$ref"], "#/$defs/ChangedStream");
    }
    assert_eq!(traffic["additionalProperties"], false);
    let stream = &schema["$defs"]["ChangedStream"]["anyOf"];
    assert_eq!(stream[1]["const"], "none");
    let uplink = &stream[0]["properties"]["uplink"]["anyOf"];
    assert_eq!(uplink[1]["const"], "none");
    assert_eq!(stream[0].get("required"), None);
}

/// The phones of a preset can be chosen by its name, and a run can get more of them.
#[test]
fn steps_and_pieces_know_presets() {
    let step =
        "timeline: {quiet: {at: 9s, who: {of: g, profile: simple_sensor/1}, do: close_session}, ";
    let yaml = with("", "profile: [simple_phone/1, simple_sensor/1]");
    let yaml = yaml.replace("timeline: {", step);
    parse(&yaml);
    let other = yaml.replace("profile: simple_sensor/1}", "profile: simple_camera/1}");
    let found = problems(&other);
    let [(at, message)] = &found[..] else {
        panic!("{found:?}");
    };
    assert_eq!(at, "simple_camer");
    assert_eq!(message, "there is no profile named simple_camera/1");

    let open = OpenScenario::parse(&yaml).unwrap();
    let piece = "profiles: {rare: {preset: simple_sensor/1, traffic: {readings: {every: 30s}}}}
groups:
  h: {count: 4, first_supi: imsi-999700000000101, gnbs: [a], profile: [rare, simple_camera/1]}
timeline:
  go-h: {at: 1s, who: {profile: simple_camera/1}, do: register}
  rest: {at: 9s, who: {profile: simple_sensor/1}, do: deregister}";
    let now = std::time::Duration::from_secs(20);
    let added = open.add(piece, now);
    let added = added.unwrap_or_else(|problems| panic!("{problems:?}"));
    let portions = &added.new.groups["h"].portions;
    let of = |name: &str| {
        let mut portions = portions.iter();
        let found = portions.find(|it| it.name.as_ref().unwrap().as_str() == name);
        found.unwrap()
    };
    assert!(of("simple_camera/1").until > 0);
    let rare = of("rare").preset.as_ref().unwrap();
    assert_eq!(rare.as_str(), "simple_sensor/1");
    let size = Growth::start(&yaml).unwrap().with(piece).unwrap().size();
    assert_eq!(size.phones, 14);
    let wrong = piece.replace("simple_camera/1]", "simple_camera/2]");
    let found = open.add(&wrong, now).err().unwrap();
    assert_eq!(
        found[0].message,
        "there is no preset simple_camera/2, only simple_camera/1"
    );
}

/// A preset says all that it means, so that another default cannot change it.
#[test]
fn no_preset_relies_on_a_default() {
    /// They are about the subscriber, whom a preset leaves open, or about the preset.
    const LEFT_OPEN: [&str; 7] = [
        "subscription",
        "authentication",
        "slice",
        "requested_slices",
        "server",
        "contract",
        "based_on",
    ];
    /// What presets with habits have in place of `traffic`.
    const HABITS: [&str; 3] = ["behaviors", "habits", "early_or_late"];
    let schema: Value = serde_json::from_str(&json_schema()).unwrap();
    let keys = |of: &str| {
        let keys = &schema["$defs"][of]["properties"];
        let keys = keys
            .as_object()
            .unwrap_or_else(|| panic!("no keys of {of}"));
        keys.clone()
    };
    for preset in profiles() {
        let name = preset.name;
        let values: Value = serde_saphyr::from_str(&preset.values).unwrap();
        let has_habits = values.get("behaviors").is_some();
        for key in keys("ProfileFile").keys() {
            // Whoever has `traffic` can't have the keys of habits.
            let is_open = LEFT_OPEN.contains(&key.as_str())
                || HABITS.contains(&key.as_str()) != has_habits && (key == "traffic") == has_habits;
            assert_ne!(values.get(key).is_some(), is_open, "{name}: {key}");
        }
        let traffic = if has_habits {
            let behaviors = values["behaviors"].as_object().unwrap().values();
            let all = behaviors.filter_map(|behavior| {
                assert!(behavior.get("lasts").is_some(), "{name}");
                behavior.get("traffic")
            });
            all.collect()
        } else {
            vec![&values["traffic"]]
        };
        let streams = traffic.into_iter().map(|it| it.as_object().unwrap());
        for stream in streams.flat_map(|streams| streams.values()) {
            for (key, value) in keys("Stream") {
                let has_default = value.get("default").is_some();
                assert!(!has_default || stream.get(&key).is_some(), "{name}: {key}");
            }
        }
        // Of all models of movement, only this one has a key with a default.
        let mobility = &values["mobility"];
        let has_pause = mobility.get("pause").is_some();
        assert_eq!(has_pause, mobility["model"] == "random_waypoint", "{name}");
    }
}

/// A profile can change one stream of one behavior, take one out or add one, and give the time in another way.
#[test]
fn a_profile_can_change_the_habits_of_a_preset() {
    let watch = "rest: {lasts: 2h}, active: {lasts: 30min, traffic: {apps: {every: {each_time: {average: 2min}}, \
                 first: every, uplink: {size: 500B}, downlink: {size: 2500B}, session: 1}";
    let keys = "open_session_after: 1s, mobility: {model: random_waypoint, speed: 5km/h, pause: 30min}, \
                early_or_late: 1h";
    let night = "night: {from: \"23:00\", spend: {rest: 100%}}";
    let day = "day: {from: \"07:00\", spend: {rest: 81%, active: 19%}}";
    same(
        "{preset: smart_watch/1, behaviors: {active: {traffic: {apps: {uplink: {size: 1kB}}}}}}",
        &format!(
            "{{{keys}, habits: {{{night}, {day}}}, behaviors: {{{}}}}}}}}}",
            watch.replace(" 500B", " 1kB")
        ),
    );
    same(
        "{preset: smart_watch/1, behaviors: {sport: {lasts: 1h}}, \
         habits: {day: {spend: {rest: 70%, active: 20%, sport: 10%}}}}",
        &format!(
            "{{{keys}, habits: {{{night}, {}}}, behaviors: {{sport: {{lasts: 1h}}, {watch}}}}}}}}}",
            day.replace(
                "rest: 81%, active: 19%",
                "rest: 70%, active: 20%, sport: 10%"
            )
        ),
    );
}

/// `scripts/document-presets.sh` writes them there.
#[test]
fn the_documentation_has_each_preset() {
    let page = include_str!("../../../../docs/presets.md");
    let (_, presets) = page.split_once("\n## The presets\n").unwrap();
    let expected = Preset::all().map(|preset| {
        let printed = preset.as_yaml();
        format!("\n### `{}`\n\n```yaml\n{printed}```\n", preset.name)
    });
    assert_eq!(presets, expected.collect::<String>());
}

/// By night, a watch does nothing, and by day it rests most of the time.
#[test]
fn a_run_can_be_too_short_for_habits() {
    let hint = |profile: &str, starts_at: &str, end: &str| {
        let yaml = with(&format!("p: {profile}"), "profile: p");
        let yaml = yaml.replace("at: 1min}", &format!("at: {end}}}"));
        let yaml = yaml.replace("\"00:00\"", &format!("\"{starts_at}\""));
        let (_, mut hints) = Scenario::parse_with_hints(&yaml).unwrap();
        assert!(hints.len() <= 1, "{hints:?}");
        let message = hints.pop()?.message;
        let (_, share) = message.split_once("only about ").unwrap();
        let (share, help) = share.split_once(" of them send or get anything").unwrap();
        let other = help.contains("another time of day in `starts_at`");
        assert_eq!(other, profile.contains("preset"), "{message}");
        Some(share.to_owned())
    };
    let watch = "{preset: smart_watch/1}";
    let none = Some("1% or less".to_owned());
    assert_eq!(hint(watch, "02:00", "1h"), none);
    // The first ones begin their day an hour early, and most of them later. In a simulation of 1,000 watches, 0, 1.4,
    // 4.8 and 1.5% send something in the four runs after the first.
    assert_eq!(hint(watch, "02:00", "4h"), none);
    assert_eq!(hint(watch, "05:00", "3601s"), none);
    assert_eq!(hint(watch, "05:00", "70min"), Some("1%".to_owned()));
    assert_eq!(hint(watch, "05:00", "90min"), Some("6%".to_owned()));
    assert_eq!(hint(watch, "06:00", "10min"), Some("1%".to_owned()));
    assert_eq!(hint(watch, "02:00", "5h"), None);
    assert_eq!(hint(watch, "12:00", "30s"), Some("3%".to_owned()));
    assert_eq!(hint(watch, "12:00", "30min"), None);
    // The last ones are an hour late, at the end of the day too: 19.6 and 5.3% in a simulation.
    assert_eq!(hint(watch, "22:30", "30min"), None);
    assert_eq!(hint(watch, "23:30", "30min"), Some("6%".to_owned()));
    assert_eq!(
        hint("{preset: connected_car/1}", "03:00", "2min"),
        Some("8%".to_owned())
    );
    for name in ["everyday_phone", "gaming_phone", "streaming_phone"] {
        assert_eq!(
            hint(&format!("{{preset: {name}/1}}"), "12:00", "2min"),
            None
        );
    }
    let own = |misbehave: &str| {
        format!(
            "{{open_session_after: 1s, behaviors: {{rest: {{lasts: 1h{misbehave}}}, \
             work: {{lasts: 1h, traffic: {{s: {{every: 1s, uplink: {{size: 1kB}}}}}}}}}}, \
             habits: {{all: {{spend: {{rest: \"96%\", work: \"4%\"}}}}}}}}"
        )
    };
    assert_eq!(hint(&own(""), "12:00", "1min"), Some("4%".to_owned()));
    // Most phones have short turns, so they come to `work` often: 89% of 1,000 send something in two hours.
    let differ = own("").replace(
        "work: {lasts: 1h",
        "work: {lasts: {one_of: {1min: \"99%\", 10h: \"1%\"}}",
    );
    assert_ne!(differ, own(""));
    assert_eq!(hint(&differ, "12:00", "1min"), Some("7%".to_owned()));
    assert_eq!(hint(&differ, "12:00", "2h"), None);
    // Many rare streams together are not rare: 25% of 1,000 send something.
    let stream =
        |n| format!("s{n}: {{every: {{each_time: {{average: 20h}}}}, uplink: {{size: 1kB}}}}");
    let streams: Vec<_> = (0..32).map(stream).collect();
    let many = format!(
        "{{open_session_after: 1s, behaviors: {{work: {{lasts: 1h, traffic: {{{}}}}}}}}}",
        streams.join(", ")
    );
    assert_eq!(hint(&many, "12:00", "11min"), None);
    // A hint is rather missing than wrong. In a simulation, 18% send in many short turns, and 25% if half of the phones
    // have long ones.
    let turns = |lasts: &str, every: &str| {
        format!(
            "{{open_session_after: 1s, behaviors: {{rest: {{lasts: 10s}}, work: {{lasts: {lasts}, \
             traffic: {{s: {{every: {every}, uplink: {{size: 1kB}}}}}}}}}}, \
             habits: {{all: {{spend: {{rest: \"50%\", work: \"50%\"}}}}}}}}"
        )
    };
    let short = turns("5s", "{each_time: {average: 20h}}");
    assert_eq!(hint(&short, "12:00", "8h"), None);
    let differ = turns("{one_of: {1min: \"50%\", 10h: \"50%\"}}", "50min");
    assert_eq!(hint(&differ, "12:00", "2h"), None);
    let attacks = own(", misbehave: {do: flood, every: 1s}");
    assert_eq!(hint(&attacks, "12:00", "1min"), None);
}

/// A meter that reports once a day sends nothing in most runs.
#[test]
fn a_run_can_be_too_short_for_a_device_that_hardly_ever_sends() {
    let hints = |profile: &str, end: &str| {
        let yaml = with(&format!("p: {profile}"), "profile: p");
        let yaml = yaml.replace("at: 1min}", &format!("at: {end}}}"));
        let (_, hints) = Scenario::parse_with_hints(&yaml).unwrap();
        let hints = hints.into_iter().map(|hint| hint.message);
        let what = if profile.contains("first: ") {
            "first"
        } else {
            "every"
        };
        let hints = hints.map(|hint| {
            assert!(
                hint.ends_with(&format!("a shorter `{what}` helps")),
                "{hint}"
            );
            let (_, share) = hint.split_once("only about ").unwrap();
            share.split_once(" of these").unwrap().0.to_owned()
        });
        hints.collect::<Vec<_>>()
    };
    // Of all meters, 5% draw 30 minutes, 15% an hour, 40% 2 hours and 40% a day.
    let meter = "{preset: smart_meter/1}";
    assert_eq!(hints(meter, "1min"), ["1% or less"]);
    assert_eq!(hints(meter, "10min"), ["7%"]);
    assert_eq!(hints(meter, "1h"), [""; 0]);
    for preset in [
        "camera_drone",
        "factory_sensor",
        "traffic_camera",
        "vehicle_tracker",
    ] {
        assert_eq!(hints(&format!("{{preset: {preset}/1}}"), "1min"), [""; 0]);
    }

    let stream = |keys: &str| {
        format!("{{open_session_after: 1s, traffic: {{s: {{{keys}, uplink: {{size: 1kB}}}}}}}}")
    };
    // They have their session after 2 seconds, and traffic ends a second before the run.
    for (keys, expected) in [
        ("every: 58s", &["1% or less"][..]),
        ("every: 57s", &[]),
        ("every: 24h, first: 57s", &[]),
        ("every: 1s, first: 58s", &["1% or less"]),
        ("every: {from: 54s, to: 154s}", &["2%"]),
        ("every: {each_time: {average: 30min}}", &["3%"]),
        ("every: {each_time: {average: 5min}}", &[]),
        (
            "every: {each_time: {median: 5min, average: 10min}}",
            &["7%"],
        ),
    ] {
        assert_eq!(hints(&stream(keys), "1min"), expected, "{keys}");
    }
}

#[test]
fn a_late_data_session_leaves_less_time_for_the_first_burst() {
    let hints = |profile: &str, end: &str, timeline: &str| {
        let yaml = with(&format!("p: {profile}"), "profile: p");
        let yaml = yaml.replace("at: 1min}", &format!("at: {end}}}"));
        let yaml = yaml.replace("go: {at: 1s, who: g, do: register}", timeline);
        let (_, hints) = Scenario::parse_with_hints(&yaml).unwrap_or_else(|problems| {
            panic!("{problems:?}\n{yaml}");
        });
        hints.len()
    };
    let meter = "{preset: smart_meter/1}";
    let register = |at: &str| format!("go: {{at: {at}, who: g, do: register}}");
    assert_eq!(hints(meter, "1h", &register("1s")), 0);
    assert_eq!(hints(meter, "1h", &register("55min")), 1);
    let waits = "{preset: smart_meter/1, open_session_after: 55min}";
    assert_eq!(hints(waits, "1h", &register("1s")), 1);
    let tracker = "{preset: vehicle_tracker/1}";
    assert_eq!(hints(tracker, "4s", &register("1s")), 1);
    assert_eq!(hints(tracker, "10s", &register("1s")), 0);

    // A step opens the session, for all or for those with the profile.
    let opened = "{preset: smart_meter/1, open_session_after: none}";
    for (who, at, expected) in [
        ("g", "2s", 0),
        ("g", "59min", 1),
        ("{of: g, profile: p}", "2s", 0),
        ("{of: g, profile: p}", "59min", 1),
        ("g-3", "2s", 0),
    ] {
        let open = format!("open: {{at: {at}, who: {who}, do: open_session}}");
        let timeline = format!("{}, {open}", register("1s"));
        assert_eq!(hints(opened, "1h", &timeline), expected, "{who} {at}");
    }
    // The first registration counts, also if it follows another step.
    let again = "go: {at: 1s, who: g, do: register}, \
                 off: {at: 58min, who: g, do: switch_off}, \
                 on: {after: off, wait: 1s, who: g, do: register}";
    assert_eq!(hints(meter, "1h", again), 0);
}
