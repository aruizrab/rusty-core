//! Tests of profiles, and of groups whose phones have different ones.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_scenario::{Growth, OpenScenario, Problem, Scenario, Source, What};
use rusty_core_types::collections::BTreeMap;

const EXAMPLE: &str = include_str!("../../../../scenarios/mixed-group.yaml");

/// A scenario with four profiles and one group with these keys.
fn with(group: &str, timeline: &str) -> String {
    format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\", \"2\"], servers: {{near: {{}}, far: {{}}}}}}
radio: {{environment: urban_macro}}
gnbs:
  a: {{id: 000001/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}}}
  b: {{id: 000002/24, tracking_area: \"000001\", position: {{x: 500, y: 0}}}}
phones: {{one: {{supi: imsi-999700000009999, gnb: a}}}}
profiles:
  plain: {{}}
  talker: {{open_session_after: 1s, traffic: {{app: {{every: 1s, uplink: {{packets: 1, octets: 100}}}}}}}}
  second: {{slice: \"2\", subscription: unknown}}
  driver: {{mobility: {{model: path, speed: 50km/h}}}}
groups:
  g: {{first_supi: imsi-999700000000001, gnbs: [a, b], {group}}}
capture: {{interfaces: []}}
stop: {{at: 1min}}
timeline: {{{timeline}}}
"
    )
}

fn parse(yaml: &str) -> Scenario {
    Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}\n{yaml}"))
}

/// The profile of each phone of the group `g`.
fn profiles(scenario: &Scenario) -> Vec<String> {
    let members = scenario.members().filter(|phone| phone.group.is_some());
    let profiles = members.map(|phone| phone.profile.map_or_default(ToString::to_string));
    profiles.collect()
}

fn counts(scenario: &Scenario) -> BTreeMap<String, u32> {
    let mut counts = BTreeMap::new();
    for profile in profiles(scenario) {
        *counts.entry(profile).or_default() += 1;
    }
    counts
}

/// Expects these messages, each about the text before it.
fn rejects(group: &str, expected: &[(&str, &str)]) {
    let yaml = with(group, "");
    points(&yaml, &Scenario::parse(&yaml).expect_err(group), expected);
}

fn points(yaml: &str, problems: &[Problem], expected: &[(&str, &str)]) {
    assert_eq!(problems.len(), expected.len(), "{problems:?}");
    for (problem, (word, message)) in problems.iter().zip(expected) {
        assert_eq!(problem.message, *message);
        let line = usize::try_from(problem.line).unwrap() - 1;
        let column = usize::try_from(problem.column).unwrap() - 1;
        let at = &yaml.lines().nth(line).unwrap()[column..];
        assert!(at.starts_with(word), "{message}: points at {at:?}");
    }
}

#[test]
fn no_profile_is_off_by_a_whole_phone() {
    let mixes: [&[(&str, u32)]; 5] = [
        &[("driver", 0), ("plain", 70), ("second", 20), ("talker", 10)],
        &[("driver", 1), ("plain", 1), ("second", 1), ("talker", 97)],
        &[("driver", 33), ("plain", 33), ("second", 33), ("talker", 1)],
        &[("plain", 50), ("talker", 50)],
        &[("driver", 7), ("plain", 13), ("talker", 80)],
    ];
    for count in (1..=60).chain([99, 100, 101, 199, 250, 299, 300]) {
        for mix in mixes {
            let shares = mix.iter().filter(|(_, percent)| *percent > 0);
            let shares: Vec<_> = shares
                .map(|(name, percent)| format!("{name}: \"{percent}%\""))
                .collect();
            let group = format!("count: {count}, profile: {{{}}}", shares.join(", "));
            let found = counts(&parse(&with(&group, "")));
            assert_eq!(found.values().sum::<u32>(), count);
            for (name, percent) in mix {
                let found = found.get(*name).copied().unwrap_or_default();
                let off = (found * 100).abs_diff(count * percent);
                assert!(off < 100, "{found} of {count} have {name}, not {percent}%");
            }
        }
        let group = format!("count: {count}, profile: [talker, plain, second]");
        let found = counts(&parse(&with(&group, "")));
        let each: Vec<_> = ["plain", "second", "talker"]
            .map(|name| found.get(name).copied().unwrap_or_default())
            .into();
        let (least, most) = (each.iter().min().unwrap(), each.iter().max().unwrap());
        assert!(most - least <= 1, "{count}: {found:?}");
    }
}

#[test]
fn the_seed_and_the_identity_choose_the_profile() {
    let mix = "profile: {plain: \"50%\", talker: \"30%\", second: \"20%\"}";
    let of = |yaml: &str| profiles(&parse(yaml));
    let yaml = with(&format!("count: 100, {mix}"), "");
    let before = of(&yaml);
    assert_eq!(before, of(&yaml.replace("  g:", "  other-name:")));
    assert_eq!(before, of(&yaml.replace("gnbs: [a, b]", "gnbs: [b]")));
    assert_ne!(before, of(&yaml.replace("seed: 1", "seed: 2")));
    assert_ne!(before, of(&yaml.replace("000000001,", "000000501,")));
    // They are mixed, and not one profile after the other.
    let changes = before.windows(2).filter(|pair| pair[0] != pair[1]);
    assert!(changes.count() > 30);

    // One more phone changes few others.
    let of = |count| of(&with(&format!("count: {count}, {mix}"), ""));
    for count in 100..130 {
        let (fewer, more) = (of(count), of(count + 1));
        let others = fewer.iter().zip(&more).filter(|(old, new)| old != new);
        assert!(others.count() <= 2);
    }
}

#[test]
fn a_phone_is_what_its_profile_says() {
    let group =
        "count: 20, profile: [second, talker], area: {from: {x: 0, y: 0}, to: {x: 9, y: 9}}";
    let scenario = parse(&with(group, ""));
    let phones = scenario.every_phone();
    for member in scenario.members().filter(|phone| phone.group.is_some()) {
        let phone = &phones[&member.name];
        assert_eq!(phone.supi, member.supi);
        let is_second = member.profile.unwrap().as_str() == "second";
        assert_eq!(phone.slice.is_some(), is_second);
        // Those without `mobility` stand still.
        assert!(phone.movement.is_some());
        let (supi, subscription) = scenario.subscriber(&member.name).unwrap();
        assert_eq!((supi, subscription), (phone.supi, phone.subscription));
    }
    // What concerns the subscriber can be in the group, if no profile has it.
    let group = "count: 9, profile: [plain, talker], slice: \"2\", server: near";
    let scenario = parse(&with(group, ""));
    let mut phones = scenario.every_phone().into_values();
    assert_eq!(
        phones
            .by_ref()
            .filter(|phone| phone.slice.is_some())
            .count(),
        9
    );
    let portions = &scenario.groups["g"].portions;
    let server = |at: usize| portions[at].profile.traffic.as_ref()?.server.clone();
    assert_eq!((server(0), server(1).unwrap().as_str()), (None, "near"));
}

/// Old recordings and those of groups without profiles keep their hash.
#[test]
fn the_hash_has_what_phones_do() {
    let two = include_str!("../../../../scenarios/two-groups.yaml");
    assert_eq!(
        parse(two).hash(),
        "d299f68b1a4c7e9c780e68867c926ba60143869cb3d4ad598f9967620cbc1ced"
    );
    let hash = |group: &str| parse(&with(group, "")).hash();
    let mix = hash("count: 10, profile: {plain: \"50%\", talker: \"50%\"}");
    assert_eq!(mix, hash("count: 10, profile: [talker, plain]"));
    assert_ne!(
        mix,
        hash("count: 10, profile: {plain: \"40%\", talker: \"60%\"}")
    );
    assert_ne!(mix, hash("count: 10, profile: [talker, second]"));
    assert_ne!(mix, hash("count: 10, profile: talker"));
}

#[test]
fn rejects_mixes_that_cannot_be() {
    for (group, expected) in [
        (
            "count: 9, profile: nobody",
            &[("nobody", "there is no profile named nobody")][..],
        ),
        (
            "count: 9, profile: [plain, talker, plain]",
            &[("plain]", "plain is already on line 15")],
        ),
        (
            "count: 9, profile: []",
            &[("[]", "this needs at least one profile")],
        ),
        (
            "count: 9, profile: {plain: \"50%\", talker: \"49%\"}",
            &[(
                "{plain",
                "these shares have to add up to 100%, but give 99%",
            )],
        ),
        (
            "count: 9, profile: {plain: \"100%\", talker: \"0%\"}",
            &[(
                "\"0%\"",
                "no phone would have this profile, so leave it out",
            )],
        ),
        (
            "count: 9, profile: plain, open_session_after: 1s",
            &[(
                "1s",
                "`open_session_after` belongs into a profile, because this group has the key \
                 `profile`",
            )],
        ),
        (
            "count: 9, profile: [plain, second], slice: \"1\"",
            &[(
                "\"1\"",
                "the profile second has `slice` too. Either the group or its profiles can say it",
            )],
        ),
        (
            "count: 9, profile: driver, area: {from: {x: 0, y: 0}, to: {x: 9, y: 9}}",
            &[
                (
                    "driver",
                    "these phones move with the model `path`, so the group needs the key `points`",
                ),
                (
                    "{from",
                    "`area` means nothing here, because no phone of the group moves so that it \
                     needs it",
                ),
            ],
        ),
    ] {
        rejects(group, expected);
    }
}

#[test]
fn hints_are_about_what_is_probably_not_meant() {
    let hints = |group: &str| {
        let yaml = with(group, "");
        let (scenario, hints) = Scenario::parse_with_hints(&yaml).unwrap();
        assert_eq!(scenario, parse(&yaml));
        let hints = hints.into_iter().map(|hint| hint.message);
        // Each case uses only some of the profiles.
        let hints = hints.filter(|hint| !hint.starts_with("no phone has"));
        hints.collect::<Vec<_>>()
    };
    assert_eq!(
        hints("count: 20, profile: {plain: \"99%\", talker: \"1%\"}"),
        ["no phone gets the profile talker, because the group has only 20"]
    );
    assert_eq!(
        hints("count: 2, profile: [plain, driver]"),
        [
            "`mobility` has no effect in this group, because it does not say where its phones are, with \
          `area` or `points`"
        ]
    );
    assert_eq!(
        hints("count: 100, profile: {plain: \"99%\", talker: \"1%\"}"),
        [""; 0]
    );
    let (_, unused) = Scenario::parse_with_hints(&with("count: 2, profile: plain", "")).unwrap();
    assert_eq!(unused.len(), 3);
    assert_eq!(Scenario::parse_with_hints(EXAMPLE).unwrap().1, []);
}

/// Of 20 phones, 1% is none, so nobody opens a session by itself.
#[test]
fn a_profile_that_nobody_gets_opens_no_session() {
    let yaml = with(
        "count: 20, profile: {talker: 1%, plain: 99%}",
        "a: {at: 1s, who: g, do: register}, b: {at: 9s, who: g-1, do: close_session}",
    );
    let found = Scenario::parse(&yaml).unwrap_err();
    assert_eq!(found.len(), 1, "{found:?}");
    parse(&yaml.replace("{talker: 1%, plain: 99%}", "talker"));
}

#[test]
fn a_step_can_choose_by_profile() {
    let mix = "count: 10, profile: {plain: \"50%\", talker: \"50%\"}";
    let start = "a: {at: 0s, who: [g, one], do: register}, ";
    let valid = |who: &str, action: &str| {
        parse(&with(
            mix,
            &format!("{start}b: {{at: 9s, who: {who}, do: {action}}}"),
        ))
    };
    let scenario = valid("{of: g, profile: [talker, plain], count: 7}", "ping");
    let What::Phones { who, .. } = &scenario.timeline["b"].what else {
        panic!("a step of phones");
    };
    let names: Vec<_> = who.profiles.iter().map(ToString::to_string).collect();
    assert_eq!(names, ["plain", "talker"]);
    valid("{profile: talker, share: \"10%\"}", "ping");

    for (who, action, expected) in [
        (
            "{profile: nobody}",
            "ping",
            ("nobody", "there is no profile named nobody"),
        ),
        (
            "{of: g, profile: second}",
            "ping",
            ("second", "nobody who could do this step has such a profile"),
        ),
        (
            "{of: g, profile: talker, count: 6}",
            "ping",
            ("6", "there are only 5 to choose from"),
        ),
        (
            "{of: one, profile: talker}",
            "ping",
            ("talker", "nobody who could do this step has such a profile"),
        ),
        (
            "{of: a, profile: talker}",
            "disconnect",
            (
                "talker",
                "only phones have a profile, and this step is not for them",
            ),
        ),
    ] {
        let yaml = with(
            mix,
            &format!("{start}b: {{at: 9s, who: {who}, do: {action}}}"),
        );
        let problems = Scenario::parse(&yaml).expect_err(who);
        points(&yaml, &problems, &[expected]);
    }
}

#[test]
fn a_server_that_does_not_exist_is_reported_where_it_is_named() {
    let yaml = with("count: 9, profile: [plain, talker]", "");
    let unknown = yaml.replace("talker: {", "talker: {server: nowhere, ");
    let problems = Scenario::parse(&unknown).unwrap_err();
    points(
        &unknown,
        &problems,
        &[("nowhere", "there is no server named nowhere")],
    );
}

#[test]
fn a_hint_says_that_nobody_would_do_a_step() {
    let hints = |mix: &str, who: &str| {
        let steps = format!("a: {{at: 1s, who: {who}, do: register}}");
        let yaml = with(mix, &steps);
        let (_, hints) = Scenario::parse_with_hints(&yaml).unwrap_or_else(|it| panic!("{it:?}"));
        let hints = hints.into_iter().map(|hint| hint.message);
        hints.filter(|hint| hint.starts_with("nobody")).count()
    };
    let mix = "count: 10, profile: [plain, talker]";
    let scenario = parse(&with(mix, ""));
    for phone in scenario.members().filter(|phone| phone.group.is_some()) {
        for profile in ["plain", "talker"] {
            let who = format!("{{of: {}, profile: {profile}}}", phone.name);
            let has_it = phone.profile.unwrap().as_str() == profile;
            assert_eq!(hints(mix, &who), usize::from(!has_it), "{who}");
        }
    }
    let small = "count: 10, profile: {plain: \"99%\", talker: \"1%\"}";
    assert_eq!(hints(small, "{profile: talker}"), 1);
    assert_eq!(hints(small, "{of: g, profile: talker}"), 1);
    assert_eq!(hints(small, "{profile: [plain, talker]}"), 0);
}

#[test]
fn a_key_in_the_wrong_place_has_one_problem() {
    let traffic = "traffic: {app: {every: 1s, uplink: {packets: 1, octets: 100}}}";
    rejects(
        &format!("count: 9, profile: [talker], {traffic}"),
        &[(
            "{app",
            "`traffic` belongs into a profile, because this group has the key `profile`",
        )],
    );
    rejects(
        "count: 9, profile: [plain], real_packets: \"50%\"",
        &[(
            "\"50%\"",
            "`real_packets` needs a profile in this group that has `traffic`, also in one of its `behaviors`",
        )],
    );
}

#[test]
fn what_the_seed_decided_is_there_for_each_phone() {
    let area = "area: {from: {x: 0, y: 0}, to: {x: 99, y: 99}}";
    let group = format!("count: 20, profile: [plain, talker], real_packets: \"50%\", {area}");
    let scenario = parse(&with(&group, ""));
    let phones = scenario.every_phone();
    let mut real = 0;
    for member in scenario.members().filter(|phone| phone.group.is_some()) {
        let mut route = phones[&member.name].movement.clone().unwrap().route;
        let place = route.position(rusty_core_node::Time::ZERO);
        assert_eq!(member.values["position"]["x"], place.x);
        assert_eq!(member.values["position"]["y"], place.y);
        let is_talker = member.profile.unwrap().as_str() == "talker";
        assert_eq!(member.values.contains_key("real_packets"), is_talker);
        real += u32::from(
            member
                .values
                .get("real_packets")
                .is_some_and(|it| *it == true),
        );
    }
    assert!((1..10).contains(&real), "{real}");
}

/// The phones of one profile can have steps that others do not have.
#[test]
fn each_profile_has_its_own_order_of_steps() {
    let mix = "count: 10, profile: [plain, talker]";
    let steps = |more: &str| with(mix, &format!("a: {{at: 1s, who: g, do: register}}, {more}"));
    parse(&steps(
        "b: {at: 9s, who: {profile: talker}, do: deregister}, \
         c: {at: 10s, who: {profile: plain}, do: deregister}",
    ));
    // Only talkers have a session by themselves.
    parse(&steps(
        "b: {at: 9s, who: {profile: talker}, do: close_session}",
    ));
    for (step, message) in [
        (
            "b: {at: 9s, who: {profile: talker}, do: deregister}, \
             c: {at: 10s, who: {profile: talker}, do: close_session}",
            "g with the profile talker",
        ),
        (
            "b: {at: 9s, who: {profile: plain}, do: close_session}",
            "g with the profile plain",
        ),
    ] {
        let problems = Scenario::parse(&steps(step)).expect_err(step);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].message.contains(message), "{problems:?}");
    }
}

/// A profile that no phone gets has a hint, and steps for it change nothing for the others.
#[test]
fn a_step_for_a_profile_that_nobody_gets_changes_nothing() {
    let small = "count: 20, profile: {plain: 99%, talker: 1%}";
    for group in [small, "count: 1, profile: [plain, talker]"] {
        let steps = |more: &str| {
            with(
                group,
                &format!("a: {{at: 1s, who: g, do: register}}, {more}"),
            )
        };
        parse(&steps(
            "b: {at: 9s, who: {of: g, profile: talker}, do: switch_off}, \
             c: {at: 20s, who: {of: g, profile: plain}, do: switch_off}",
        ));
        parse(&steps(
            "b: {at: 9s, who: {profile: talker}, do: deregister}, \
             c: {at: 20s, who: g, do: deregister}",
        ));
        // A phone with steps of its own does not have those of the profile either.
        parse(&steps(
            "b: {at: 9s, who: {of: g, profile: talker}, do: deregister}, \
             c: {at: 20s, who: g-1, do: deregister}",
        ));
    }
    let never = "a: {at: 1s, who: {of: g, profile: talker}, do: register}, \
                 b: {at: 20s, who: g, do: deregister}";
    let problems = Scenario::parse(&with(small, never)).expect_err("nobody registers");
    assert_eq!(problems.len(), 1, "{problems:?}");
    let message = "g with the profile plain has no registration left";
    assert!(problems[0].message.contains(message), "{problems:?}");
}

#[test]
fn a_run_can_get_more_groups_and_profiles() {
    let yaml = with("count: 10, profile: [plain, talker]", "");
    let open = OpenScenario::parse(&yaml).unwrap();
    let add = |piece: &str| open.add(piece, Duration::from_secs(1));
    let piece = "profiles: {new: {open_session_after: 2s}}
groups:
  h: {count: 10, first_supi: imsi-999700000001001, gnbs: [a], profile: [new, talker]}
timeline: {later: {at: 1s, who: {of: [g, h], profile: talker}, do: register}}";
    let added = add(piece).unwrap_or_else(|problems| panic!("{problems:?}"));
    assert_eq!(added.new.groups["h"].portions.len(), 2);
    let taken = "profiles: {plain: {open_session_after: 2s}}";
    assert!(add(taken).is_err());
}

/// Otherwise, a run would refuse steps although it has room for them.
#[test]
fn steps_for_a_profile_count_only_the_phones_that_have_it() {
    let start = Growth::start(&with("count: 10, profile: {plain: 90%, talker: 10%}", "")).unwrap();
    let copies = "copies: {c: {of: g, count: 9000, first_supi: imsi-999700000100001}}";
    let step = |who: &str| format!("timeline: {{s: {{at: 1s, who: {who}, do: deregister}}}}");
    for (who, expected) in [
        ("g", 10),
        ("{of: g, profile: talker}", 1),
        ("c", 9000),
        ("{of: c, profile: talker}", 900),
        ("{of: c, profile: plain}", 8100),
        ("{of: c, profile: [plain, talker]}", 9000),
        ("{profile: talker}", 901),
    ] {
        let one_by_one = start.with(copies).unwrap().with(&step(who)).unwrap();
        assert_eq!(one_by_one.size().phone_steps, expected, "{who}");
        if who != "{profile: talker}" {
            let together = start.with(&format!("{copies}\n{}", step(who))).unwrap();
            assert_eq!(together.size().phone_steps, expected, "{who}");
        }
    }
}

/// Only some of a group open sessions by themselves, and only they count for that. Two groups with the same
/// phones would count the same.
#[test]
fn what_phones_do_by_themselves_counts_only_for_their_profile() {
    let start = Growth::start(&with("count: 1000, profile: {plain: 99%, talker: 1%}", "")).unwrap();
    let copies = "copies: {c: {of: g, count: 3000, first_supi: imsi-999700000100001}}";
    let start = start.with(copies).unwrap();
    for (who, expected) in [
        ("g", 1000 + 10),
        ("{of: g, profile: talker}", 2 * 10),
        ("{of: g, profile: plain}", 990),
        ("{of: g, count: 5}", 2 * 5),
        ("{of: g, profile: plain, count: 5}", 5),
        // At most these ten can talk.
        ("{of: g, count: 500}", 500 + 10),
        ("c", 3000 + 30),
        ("{of: c, profile: talker}", 2 * 30),
        ("{profile: talker}", 2 * 40),
        // Nobody knows here which profile this phone has.
        ("g-1", 2),
        ("{of: g-1, profile: plain}", 1),
        // Those who did this step are all of `g`, and those of the other one all that can talk.
        ("{step: all, profile: talker}", 2 * 10),
        ("{step: talk, profile: [plain, talker]}", 2 * 40),
        ("{step: talk, profile: plain}", 0),
        ("{at_gnb: a, profile: plain}", 990 + 2970),
        ("{at_gnb: a}", 1 + 4000 + 40),
    ] {
        let earlier = "all: {at: 1s, who: g, do: deregister}, \
                       talk: {at: 1s, who: {profile: talker}, do: deregister}";
        let start = start.with(&format!("timeline: {{{earlier}}}")).unwrap();
        let step = format!("timeline: {{s: {{at: 2s, who: {who}, do: register}}}}");
        let told = start.with(&step).unwrap().size().phone_steps - start.size().phone_steps;
        assert_eq!(told, expected, "{who}");
    }
}

/// A copy can be large enough for a profile that no phone of the original has.
#[test]
fn copies_count_how_often_their_own_phones_turn() {
    let yaml = |count: u32| {
        let group = format!("count: {count}, profile: {{plain: 99%, driver: 1%}}");
        let yaml = with(&group, "").replace("model: path", "model: random_waypoint");
        let area = "area: {from: {x: 0, y: 0}, to: {x: 1, y: 1}}, gnbs: [a, b]";
        yaml.replace("gnbs: [a, b]", area)
    };
    let turns = |growth: &Growth| growth.size().turns;
    let expected = turns(&Growth::start(&yaml(100)).unwrap());
    assert!(expected > 100, "{expected}");
    let small = Growth::start(&yaml(20)).unwrap();
    assert_eq!(turns(&small), 0);
    let copy = |count: u32| {
        let first = "first_supi: imsi-999700000100001";
        let copy = small.with(&format!(
            "copies: {{c: {{of: g, count: {count}, {first}}}}}"
        ));
        turns(&copy.unwrap())
    };
    assert_eq!(copy(20), 0);
    assert_eq!(copy(100), expected);
}

/// Limits have to see what steps make of the way of phones, also those that come later.
#[test]
fn steps_count_how_far_they_lead_and_how_often_phones_turn() {
    let place = "count: 1, area: {from: {x: 0, y: 0}, to: {x: 1, y: 1}}, mobility: {model: still}";
    let start = Growth::start(&with(place, "")).unwrap();
    let before = start.size();
    let step = |keys: &str| {
        let step = format!("timeline: {{s: {{at: 2s, who: g, do: move, {keys}}}}}");
        start.with(&step).unwrap().size()
    };
    let path = step(
        "mobility: {model: path, speed: 1m/s}, \
         points: [{x: 0, y: 0}, {x: 1, y: 0}, {x: 2, y: 0}, {x: 3, y: 0}, {x: 4, y: 0}]",
    );
    assert_eq!((path.points, before.points < 5), (5, true));
    let around = step(
        "mobility: {model: random_waypoint, speed: 1m/s}, \
         area: {from: {x: 0, y: 0}, to: {x: 1, y: 1}}",
    );
    assert!(around.turns > before.turns, "{}", around.turns);
}

/// What only phones with a profile would do that nobody has cannot be wrong.
#[test]
fn a_profile_that_nobody_gets_cannot_be_wrong() {
    let edge = |yaml: String| {
        yaml.replace(
            "servers: {near: {}, far: {}}",
            "servers: {near: {}}, upfs: {central: {servers: [internet]}, edge: {gnbs: [b], servers: [near, internet]}}",
        )
    };
    let ping = |group: &str, who: &str| {
        let steps = format!(
            "a: {{at: 1s, who: g, do: register}}, \
             p: {{at: 9s, who: {who}, do: ping, server: near}}"
        );
        // The first gNB has no way to this server.
        Scenario::parse(&edge(with(group, &steps)).replace("gnbs: [a, b]", "gnbs: [a]"))
    };
    let small = "count: 20, profile: {plain: 99%, talker: 1%}";
    let large = "count: 100, profile: {plain: 99%, talker: 1%}";
    for who in [
        "{profile: talker}",
        "{of: g, profile: talker}",
        "{of: g-1, profile: talker}",
    ] {
        ping(small, who).unwrap_or_else(|problems| panic!("{who}: {problems:?}"));
        ping(large, who).expect_err(who);
    }
    ping(small, "{profile: plain}").expect_err("nobody has a way");

    // Drivers need `points`, and those who send to a server a way to it.
    let mix = |count: u32, profile: &str| {
        let group = format!("count: {count}, profile: {{plain: 99%, {profile}: 1%}}");
        let yaml = edge(with(&group, "")).replace(
            "gnbs: [a, b]",
            "area: {from: {x: 0, y: 0}, to: {x: 9, y: 9}}, gnbs: [a]",
        );
        Scenario::parse(&yaml.replace("traffic: {app", "server: near, traffic: {app"))
    };
    // Nor can it be wrong that one who walks around has nowhere to go.
    let nowhere = |count: u32| {
        let group = format!("count: {count}, profile: {{plain: 99%, driver: 1%}}");
        let yaml = with(&group, "").replace("model: path", "model: random_waypoint");
        let area = "area: {from: {x: 5, y: 5}, to: {x: 5, y: 5}}, gnbs: [a, b]";
        Scenario::parse(&yaml.replace("gnbs: [a, b]", area))
    };
    nowhere(20).unwrap();
    nowhere(100).expect_err("it has nowhere to go");
    for profile in ["driver", "talker"] {
        mix(20, profile).unwrap_or_else(|problems| panic!("{profile}: {problems:?}"));
        mix(100, profile).expect_err(profile);
    }
}

/// Phones that register for the first time shortly before the end do too little, each with the
/// wait of its own profile. Those who have registered before do not count.
#[test]
fn a_wait_that_is_too_long_is_found_for_each_profile() {
    let mix = "count: 10, profile: [plain, talker]";
    let late = "z: {at: 58s, who: g, do: register}";
    let result = |steps: &str| Scenario::parse(&with(mix, steps));
    let message = |steps: &str| result(steps).expect_err(steps)[0].message.clone();
    assert!(message(late).contains("not all of these phones can send traffic"));
    let early = |who: &str| format!("a: {{at: 1s, who: {who}, do: register}}, {late}");
    result(&early("{profile: talker}")).unwrap();
    result(&early("g")).unwrap();
    assert!(message(&early("{profile: plain}")).contains("not all of these phones"));
    let later = "z: {at: 59500ms, who: g, do: register}";
    assert!(message(later).contains("the run stops before all of these phones open"));
}

/// `serve` answers nobody meanwhile. This test takes minutes if the time grows with the steps times
/// the phones.
#[test]
fn many_steps_for_profiles_are_checked_soon() {
    let who = "{profile: [talker, plain], count: 9}";
    let steps = (1..=4_000)
        .map(|number| format!("s{number}: {{at: {number}ms, who: {who}, do: register}}, "));
    let names: Vec<_> = (0..100).map(|number| format!("p{number}")).collect();
    let mix = names.join(", ");
    let profiles = names
        .iter()
        .map(|name| format!("  {name}: {{open_session_after: 1s}}\n"));
    let groups = (1..200).map(|number| {
        let supi = format!("imsi-99970{number:03}0000001");
        format!("  h{number}: {{count: 1000, first_supi: {supi}, gnbs: [a], profile: [{mix}]}}\n")
    });
    let steps = steps.collect::<String>();
    let yaml = with("count: 10, profile: [plain, talker]", &steps);
    let (profiles, groups) = (profiles.collect::<String>(), groups.collect::<String>());
    let yaml = yaml.replace("profiles:\n", &format!("profiles:\n{profiles}"));
    parse(&yaml.replace("groups:\n", &format!("groups:\n{groups}")));
}

/// Like the one above, for steps that all do for sure and groups that have none of the profiles.
#[test]
fn many_sure_steps_for_many_small_groups_are_checked_soon() {
    let names: Vec<_> = (0..100).map(|number| format!("p{number}")).collect();
    let mix = names.join(", ");
    let profiles = names
        .iter()
        .map(|name| format!("  {name}: {{open_session_after: 1s}}\n"));
    let groups = (1..1_000).map(|number| {
        let supi = format!("imsi-99970{number:03}0000001");
        format!("  h{number}: {{count: 1, first_supi: {supi}, gnbs: [a], profile: [{mix}]}}\n")
    });
    // The same profiles in each step, and others in each.
    let same = (1..=4_000).map(|number| {
        format!("s{number}: {{at: {number}ms, who: {{profile: p0}}, do: register}}, ")
    });
    let others = (1..=2_000).map(|number| {
        let (one, two) = (number % 100, (number + 1 + number / 100) % 100);
        format!("t{number}: {{at: {number}ms, who: {{profile: [p{one}, p{two}]}}, do: register}}, ")
    });
    let steps: String = same.chain(others).collect();
    let (profiles, groups) = (profiles.collect::<String>(), groups.collect::<String>());
    let yaml = with("count: 10, profile: [plain, talker]", &steps);
    let yaml = yaml.replace("profiles:\n", &format!("profiles:\n{profiles}"));
    let yaml = yaml.replace("groups:\n", &format!("groups:\n{groups}"));
    parse(&yaml);
    Growth::start(&yaml).unwrap();
}

/// Several streams, two of them in a session that only a step can open.
const APPS: &str = "traffic: {app: {every: 1s, uplink: {packets: 1, octets: 100}}, \
    chat: {every: {from: 1s, to: 9s}, session: 2, downlink: {packets: 1, octets: 100}}, \
    push: {every: 1s, session: 2, downlink: {packets: 1, octets: 100}}}";

fn with_apps(count: u32, profile: &str, timeline: &str) -> String {
    let yaml = with(&format!("count: {count}, profile: {profile}"), timeline);
    let apps = "traffic: {app: {every: 1s, uplink: {packets: 1, octets: 100}}}";
    assert!(yaml.contains(apps));
    yaml.replace(apps, APPS)
}

#[test]
fn somebody_has_to_open_the_sessions_of_a_profile() {
    let without = with_apps(10, "[plain, talker]", "");
    let message = "`traffic` of the profile talker needs a step with `do: open_session` for data \
                   session 2";
    points(
        &without,
        &Scenario::parse(&without).unwrap_err(),
        &[("talker]", message)],
    );
    let no_wait = without.replace("open_session_after: 1s, ", "");
    let first = "`traffic` of the profile talker needs the key `open_session_after`, or a step with \
                 `do: open_session` for data session 1";
    points(
        &no_wait,
        &Scenario::parse(&no_wait).unwrap_err(),
        &[("talker]", first), ("talker]", message)],
    );
    let camera = no_wait.replace(APPS, "preset: simple_camera/1, open_session_after: none");
    points(
        &camera,
        &Scenario::parse(&camera).unwrap_err(),
        &[("talker]", first)],
    );

    let open = "y: {at: 1s, who: g, do: register}, \
                z: {at: 9s, who: g, do: open_session, session: 2}";
    parse(&with_apps(10, "[plain, talker]", open));
    // It does not matter for a profile that nobody has.
    parse(&with_apps(10, "plain", ""));
    parse(&with_apps(10, "{plain: 99%, talker: 1%}", ""));
}

#[test]
fn what_a_phone_drew_for_its_traffic_is_there() {
    let open = "y: {at: 1s, who: g, do: register}, \
                z: {at: 9s, who: g, do: open_session, session: 2}";
    let scenario = parse(&with_apps(10, "[plain, talker]", open));
    let traffic = scenario.groups["g"].portions[1].profile.traffic.clone();
    let traffic = traffic.unwrap();
    let mut drawn = Vec::new();
    for phone in scenario.members() {
        if phone
            .profile
            .is_none_or(|profile| profile.as_str() != "talker")
        {
            assert!(phone.values.is_empty(), "{phone:?}");
            continue;
        }
        let keys: Vec<_> = phone
            .values
            .keys()
            .map(AsRef::as_ref)
            .collect::<Vec<&str>>();
        assert_eq!(keys, ["traffic/chat/every"]);
        let every = phone.values["traffic/chat/every"].as_u64().unwrap();
        assert!((1_000_000_000..=9_000_000_000).contains(&every));
        // It is what the phone does.
        let streams = traffic.of_phone(Source::Own, 1, phone.supi);
        let chat = streams
            .into_iter()
            .find(|(name, ..)| name.as_str() == "chat");
        assert_eq!(chat.unwrap().2.every.average(), every);
        drawn.push(every);
    }
    assert_eq!(drawn.len(), 5);
    drawn.dedup();
    assert_eq!(drawn.len(), 5);
}

/// Also one in quotes, which a tag makes a number.
#[test]
fn a_name_can_be_a_number() {
    let [plain, tagged] = ["5", "!!int \"5\""].map(|name| {
        let yaml = include_str!("../../../../scenarios/one-ping.yaml");
        Scenario::parse(&format!("{yaml}\nprofiles: {{{name}: {{}}}}\n")).expect("a scenario")
    });
    assert_eq!(plain, tagged);
}
