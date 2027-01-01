//! Tests of phones in the section `phones` that have a place or do something by themselves.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_scenario::{Growth, Name, OpenScenario, Preset, Problem, Scenario};

const EXAMPLE: &str = include_str!("../../../../scenarios/single-phones.yaml");

const TALKS: &str =
    "open_session_after: 1s, traffic: {app: {every: 1s, uplink: {packets: 1, octets: 100}}}";

/// A scenario with these phones and groups.
fn with(phones: &str, groups: &str, timeline: &str) -> String {
    format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\", \"2\"], servers: {{near: {{}}}}}}
radio: {{environment: urban_macro}}
gnbs:
  a: {{id: 000001/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}}}
  b: {{id: 000002/24, tracking_area: \"000001\", position: {{x: 500, y: 0}}}}
phones: {{{phones}}}
profiles:
  talker: {{{TALKS}}}
  second: {{slice: \"2\", subscription: unknown}}
  driver: {{mobility: {{model: path, speed: 50km/h}}}}
groups: {{{groups}}}
capture: {{interfaces: []}}
stop: {{at: 1min}}
timeline: {{{timeline}}}
"
    )
}

/// The phone `p` with these keys.
fn phone(keys: &str) -> String {
    with(
        &format!("p: {{supi: imsi-999700000000001, {keys}}}"),
        "",
        "",
    )
}

fn parse(yaml: &str) -> Scenario {
    Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}\n{yaml}"))
}

/// What is at the place of each problem, up to the next comma, and its message.
fn problems(yaml: &str) -> Vec<(String, String)> {
    let found = Scenario::parse(yaml).expect_err(yaml).into_iter();
    let found = found.map(
        |Problem {
             line,
             column,
             message,
             ..
         }| {
            let line = yaml
                .lines()
                .nth(usize::try_from(line).unwrap() - 1)
                .unwrap();
            let at = &line[usize::try_from(column).unwrap() - 1..];
            (at.split([',', '}']).next().unwrap().to_owned(), message)
        },
    );
    found.collect()
}

fn name(name: &str) -> Name {
    Name::try_from(name.to_owned()).unwrap()
}

/// A listed phone has the same as one in a group with the same identity.
#[test]
fn is_like_a_group_of_one_but_keeps_its_name() {
    let area = "area: {from: {x: -50, y: 0}, to: {x: 50, y: 90}}";
    let path = "points: [{x: 0, y: 0}, {x: 9, y: 9}], mobility: {model: path, speed: 5km/h}";
    let spot = "area: {from: {x: 4, y: -3}, to: {x: 4, y: -3}}";
    for (of_phone, of_group) in [
        (TALKS, TALKS),
        ("profile: talker", "profile: talker"),
        ("profile: simple_phone/1", "profile: simple_phone/1"),
        (
            "profile: talker, slice: \"2\"",
            "profile: talker, slice: \"2\"",
        ),
        (
            "slice: \"2\", subscription: unknown",
            "slice: \"2\", subscription: unknown",
        ),
        ("position: {x: 4, y: -3}", spot),
        (area, area),
        (path, path),
    ] {
        let single = parse(&phone(&format!("gnbs: [a], {of_phone}")));
        let group =
            format!("p: {{count: 1, first_supi: imsi-999700000000001, gnbs: [a], {of_group}}}");
        let group = parse(&with("", &group, ""));
        let (one, other) = (single.every_phone(), group.every_phone());
        assert_eq!(one.get(&name("p")), other.get(&name("p-1")), "{of_phone}");
        assert_eq!([one.len(), other.len()], [1, 1]);
        let member = single.members().next().unwrap();
        let of_group = group.members().next().unwrap();
        assert_eq!((member.name, member.group), (name("p"), None));
        assert_eq!(
            (member.supi, member.profile, member.preset, member.values),
            (
                of_group.supi,
                of_group.profile,
                of_group.preset,
                of_group.values
            )
        );
        assert_eq!(
            single.subscriber(&name("p")),
            group.subscriber(&name("p-1"))
        );
        assert_eq!(single.subscriber(&name("p-1")), None);
        assert_ne!(single.hash(), group.hash());
        assert_eq!(single.phone_count(), 1);
    }
}

#[test]
fn a_phone_without_new_keys_is_as_before() {
    let yaml = include_str!("../../../../scenarios/one-phone.yaml");
    let scenario = parse(yaml);
    assert_eq!((scenario.phones.len(), scenario.groups.len()), (1, 0));
    let keys =
        "gnb: a, subscription: wrong_key, authentication: eap_aka_prime, requested_slices: [\"2\"]";
    let scenario = parse(&phone(keys));
    assert_eq!((scenario.phones.len(), scenario.groups.len()), (1, 0));
}

#[test]
fn all_listed_phones_come_first_by_their_names() {
    let scenario = parse(EXAMPLE);
    let names: Vec<_> = scenario
        .members()
        .map(|phone| phone.name.to_string())
        .collect();
    assert_eq!(names, ["anna", "bus", "spare"]);
    let neighbors: Vec<_> = scenario.neighbors().of(&name("west")).collect();
    assert_eq!(neighbors, [(&name("east"), true)]);
}

#[test]
fn says_what_is_wrong() {
    for (keys, at, message) in [
        (
            "subscription: valid",
            "imsi-999700000000001",
            "this phone needs the key `gnb` or `gnbs`",
        ),
        (
            "gnb: a, gnbs: [b]",
            "[b]",
            "`gnb` and `gnbs` exclude each other",
        ),
        ("gnbs: []", "[]", "a phone needs at least one gNB"),
        ("gnbs: [c]", "c]", "there is no gNB named c"),
        (
            "gnbs: [a, b]",
            "[a",
            "a phone can use several gNBs only if it has a place, so add `position`, `area` or \
             `points`",
        ),
        (
            "gnb: a, position: {x: 1, y: 1}, area: {from: {x: 0, y: 0}, to: {x: 1, y: 1}}",
            "{from: {x: 0",
            "`position` and `area` exclude each other",
        ),
        (
            "gnb: a, position: {x: 100001, y: 1}",
            "{x: 100001",
            "this place is more than 100000 meters from the origin",
        ),
        (
            "gnb: a, position: {x: 1, y: 1}, mobility: {model: random_waypoint, speed: 5km/h}",
            "{x: 1",
            "a phone with a `position` stays there. To move at random, it needs `area` instead",
        ),
        (
            "gnb: a, points: [{x: 1, y: 1}, {x: 2, y: 1}], mobility: {model: still}",
            "still",
            "this phone stays at a place, so it needs `position` or `area` instead of `points`",
        ),
        (
            "gnb: a, position: {x: 1, y: 1}, mobility: {model: path, speed: 5km/h}",
            "path",
            "this phone moves with the model `path`, so it needs `points` instead of `position`",
        ),
        (
            "gnb: a, points: [{x: 1, y: 1}, {x: 2, y: 1}], mobility: {model: random_waypoint, speed: 5km/h}",
            "random_waypoint",
            "this phone moves with the model `random_waypoint`, so it needs `area` instead of `points`",
        ),
        (
            "gnb: a, profile: nobody",
            "nobody",
            "there is no profile named nobody",
        ),
        (
            "gnb: a, profile: talker, open_session_after: 2s",
            "2s",
            "`open_session_after` belongs into a profile, because this phone has the key `profile`",
        ),
        (
            "gnb: a, profile: second, slice: \"1\"",
            "\"1\"",
            "the profile second has `slice` too. Either the phone or its profiles can say it",
        ),
        (
            "gnb: a, server: near",
            "near",
            "`server` needs the key `traffic`, or `behaviors` of which one has `traffic`",
        ),
        (
            "gnb: a, profile: second, server: near",
            "near",
            "`server` needs a profile in this phone that has `traffic`, also in one of its `behaviors`",
        ),
        (
            "gnb: a, slice: \"3\"",
            "\"3\"",
            "the network has no slice 3",
        ),
    ] {
        let found = problems(&phone(keys));
        assert_eq!(found, [(at.to_owned(), message.to_owned())], "{keys}");
    }
    for keys in [
        "gnb: a, profile: [talker]",
        "gnb: a, real_packets: \"0%\"",
        "gnb: a, count: 2",
    ] {
        assert_eq!(problems(&phone(keys)).len(), 1, "{keys}");
    }
    let nowhere = phone("gnb: a, position: {x: 1, y: 1}");
    let nowhere = nowhere.replace("radio: {environment: urban_macro}\n", "");
    let nowhere = nowhere
        .replace(", position: {x: 0, y: 0}", "")
        .replace(", position: {x: 500, y: 0}", "");
    let expected = (
        "{x: 1".to_owned(),
        "`position` needs the section `radio`".to_owned(),
    );
    assert_eq!(problems(&nowhere), [expected]);
}

/// Names and identities are only there once, whatever kind of phone has them.
#[test]
fn is_told_apart_from_everything_else() {
    let supi = "supi: imsi-999700000000001, gnb: a";
    let placed = "position: {x: 1, y: 1}";
    let group = "first_supi: imsi-999700000000101, gnbs: [a]";
    for (phones, groups, message) in [
        (
            format!("p: {{{supi}, {placed}}}, q: {{{supi}}}"),
            String::new(),
            "this SUPI is already used on line 8",
        ),
        (
            format!("p: {{{supi}, {placed}}}, q: {{{supi}, {placed}}}"),
            String::new(),
            "this SUPI is already used on line 8",
        ),
        (
            format!("p: {{{supi}, {placed}}}"),
            "g: {count: 2, first_supi: imsi-999700000000000, gnbs: [a]}".to_owned(),
            "this group and line 8 would share a SUPI",
        ),
        (
            format!("p: {{{supi}, {placed}}}"),
            format!("p: {{count: 1, {group}}}"),
            "this group and something else are both called p",
        ),
        (
            format!("g-2: {{{supi}, {placed}}}"),
            format!("g: {{count: 2, {group}}}"),
            "a phone in the group g is called g-2 too",
        ),
        (
            format!("a: {{{supi}, {placed}}}"),
            String::new(),
            "this gNB and something else are both called a",
        ),
        (
            format!("near: {{{supi}, {placed}}}"),
            String::new(),
            "this server and something else are both called near",
        ),
        (
            format!("smf: {{{supi}, {placed}}}"),
            String::new(),
            "`smf` is the name of a part of every run, so give this phone another one",
        ),
    ] {
        let found = Scenario::parse(&with(&phones, &groups, "")).expect_err(&phones);
        let found: Vec<_> = found.into_iter().map(|problem| problem.message).collect();
        assert_eq!(found, [message], "{phones} {groups}");
    }
    // It has no phones with numbers.
    parse(&with(
        &format!("p: {{{supi}, {placed}}}, p-1: {{supi: imsi-999700000000002, gnb: a}}"),
        "",
        "",
    ));
}

#[test]
fn steps_find_it() {
    let phones =
        "p: {supi: imsi-999700000000001, gnbs: [a, b], position: {x: 1, y: 1}, profile: talker}";
    for step in [
        "who: p, do: register",
        "who: {of: p, profile: talker}, do: register",
        "who: {profile: talker}, do: register",
    ] {
        parse(&with(phones, "", &format!("x: {{at: 1s, {step}}}")));
    }
    for (step, message) in [
        (
            "who: p-1, do: register",
            "there is no phone or group named p-1",
        ),
        (
            "who: {profile: second}, do: register",
            "nobody who could do this step has such a profile",
        ),
    ] {
        let found = problems(&with(phones, "", &format!("x: {{at: 1s, {step}}}")));
        assert_eq!(
            found.iter().map(|it| &*it.1).collect::<Vec<_>>(),
            [message],
            "{step}"
        );
    }
    let go = "do: move, to: {x: 5, y: 5}, speed: 1m/s";
    let order = "j: {at: 1s, who: p, do: register}, ";
    parse(&with(
        phones,
        "",
        &format!("{order}x: {{at: 5s, who: p, {go}}}"),
    ));
    parse(&with(
        phones,
        "",
        &format!("{order}x: {{at: 5s, who: p, do: hand_over, to: b}}"),
    ));
    let phones = phones.replace("[a, b]", "[a]");
    let found = problems(&with(
        &phones,
        "",
        &format!("{order}x: {{at: 5s, who: p, do: hand_over, to: b}}"),
    ));
    assert_eq!(found[0].1, "p cannot use b, which is not in its `gnbs`");
    let phones = phones.replace("position: {x: 1, y: 1}, ", "");
    let found = problems(&with(
        &phones,
        "",
        &format!("{order}x: {{at: 5s, who: p, {go}}}"),
    ));
    assert_eq!(
        found[0].1,
        "p is nowhere, because it has no `position`, `area` or `points`"
    );
}

#[test]
fn can_be_added_to_a_run() {
    let open = OpenScenario::parse(EXAMPLE).unwrap();
    let new = |name: &str, number: u32| {
        format!(
            "phones: {{{name}: {{supi: imsi-99970000000{number:04}, gnb: west, position: {{x: 5, y: 5}}, profile: simple_camera/1}}}}"
        )
    };
    let added = open.add(&new("cam", 50), Duration::from_secs(1)).unwrap();
    let all = added.grown.scenario();
    let since: Vec<_> = all.members_since(&open.scenario()).collect();
    assert_eq!(since.len(), 1);
    assert_eq!((&since[0].name, since[0].group), (&name("cam"), None));
    assert_eq!(all.phone_count(), 4);

    let messages = |yaml: &str| {
        let found = open.add(yaml, Duration::from_secs(1)).err().unwrap();
        found
            .into_iter()
            .map(|it| format!("{}:{} {}", it.line, it.column, it.message))
            .collect::<Vec<_>>()
    };
    // `anna` has a place, and `spare` has none.
    for (taken, what) in [
        ("anna", "a phone"),
        ("spare", "something"),
        ("west", "something"),
    ] {
        let expected = format!("1:10 the run already has {what} named {taken}");
        assert_eq!(messages(&new(taken, 51)), [expected]);
    }
    assert_eq!(
        messages("phones: {anna: {supi: imsi-999700000000051, gnb: west}}"),
        ["1:10 the run already has something named anna"]
    );
    assert_eq!(
        messages("groups: {anna: {count: 1, first_supi: imsi-999700000000051, gnbs: [west]}}"),
        ["1:10 the run already has something named anna"]
    );
    assert_eq!(
        messages(&new("cam", 1)),
        ["1:22 this SUPI is already used in the run"]
    );
    assert_eq!(
        messages("copies: {more: {of: anna, count: 2}}"),
        ["1:21 the run has no group named anna"]
    );
}

#[test]
fn counts_as_one_phone() {
    let size = Scenario::size(EXAMPLE).unwrap();
    assert_eq!(size.phones, 3);
    let more = "phones: {cam: {supi: imsi-999700000000050, gnb: west, profile: simple_camera/1}}";
    let grown = Growth::start(EXAMPLE).unwrap().with(more).unwrap().size();
    assert_eq!((grown.phones, grown.streams), (4, size.streams + 1));
}

/// Somebody who reads only the written-out values gets the same run.
#[test]
fn its_preset_is_written_out() {
    let full = Preset::write_out(EXAMPLE).unwrap();
    assert!(full.contains("based_on: simple_phone/1"), "{full}");
    assert_eq!(parse(&full).hash(), parse(EXAMPLE).hash());
}

#[test]
fn hints_speak_of_a_phone() {
    let hints = |keys: &str| {
        let (_, hints) = Scenario::parse_with_hints(&phone(keys)).unwrap();
        let hints = hints.into_iter().map(|hint| hint.message);
        hints.collect::<Vec<_>>()
    };
    let without = "`mobility` has no effect on this phone, because it does not say where it is, with `position`, \
                   `area` or `points`";
    let [talker, second, driver] =
        ["talker", "second", "driver"].map(|name| format!("no phone has the profile {name}"));
    assert_eq!(hints("gnb: a"), [&*talker, &second, &driver]);
    let moves = "gnb: a, mobility: {model: still}";
    assert_eq!(hints(moves), [without, &talker, &second, &driver]);
    // The profile has it.
    assert_eq!(
        hints("gnb: a, profile: driver"),
        [without, &talker, &second]
    );
}

/// TS 37.340 §4.1.3.3. One phone has no share.
#[test]
fn a_single_phone_can_use_two_gnbs() {
    let connected = |phone: &str, timeline: &str| {
        let yaml = with(
            &format!("p: {{supi: imsi-999700000000001, {phone}}}"),
            "",
            timeline,
        );
        yaml.replacen("  b: {", "  b: {xn: [a], ", 1)
    };
    let place = "gnbs: [a, b], position: {x: 250, y: 0}, open_session_after: 1s";
    let step = "r: {at: 1s, who: p, do: register}, s: {at: 9s, who: p, do: add_second_gnb, to: b}";
    let name: Name = "p".parse().unwrap();
    for (key, can) in [
        (", two_gnbs: true", true),
        (", two_gnbs: false", false),
        ("", false),
    ] {
        let scenario = Scenario::parse(&connected(&format!("{place}{key}"), "")).unwrap();
        let phones = scenario.every_phone();
        let movement = &phones.get(&name).unwrap().movement;
        assert_eq!(movement.as_ref().unwrap().can_use_two, can, "{key}");
        let with_step = Scenario::parse(&connected(&format!("{place}{key}"), step));
        if can {
            with_step.unwrap();
        } else {
            let problems = with_step.unwrap_err();
            let reason = "p cannot use two gNBs, because it does not have `two_gnbs: true`";
            assert!(problems[0].to_string().contains(reason), "{problems:?}");
        }
    }
    // Then it needs no other gNB, and no place.
    for phone in ["gnb: a", "gnbs: [a], position: {x: 250, y: 0}"] {
        let yaml = connected(&format!("{phone}, two_gnbs: false"), "");
        Scenario::parse(&yaml.replacen("xn: [a], ", "", 1)).unwrap();
    }
    let nowhere = connected("gnb: a, two_gnbs: true", "");
    let problems = Scenario::parse(&nowhere).unwrap_err();
    let mut texts = problems.iter().map(Problem::to_string);
    assert!(
        texts.any(|it| it.contains("only phones with `position`")),
        "{problems:?}"
    );
}
