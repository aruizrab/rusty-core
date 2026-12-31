//! Tests of contracts, and of who has which one.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use rusty_core_scenario::{
    Action, FirstRenewal, Growth, Name, OpenScenario, Problem, Scenario, Then, What, WhenEmpty,
};
use rusty_core_types::Money;

/// A scenario with two contracts and these groups and steps.
fn with(groups: &str, timeline: &str) -> String {
    format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\", \"2\"], pcf: {{}}}}
gnbs: {{a: {{id: 000001/24, tracking_area: \"000001\"}}}}
phones: {{one: {{supi: imsi-999700000009999, gnb: a, contract: fast}}, two: {{supi: imsi-999700000009998, gnb: a}}}}
contracts:
  basic: {{session_rate: {{uplink: 2Mbps, downlink: 10Mbps}}}}
  fast: {{session_rate: {{downlink: 500Mbps}}, phone_rate: {{downlink: 400Mbps}}}}
profiles:
  plain: {{}}
  mixed: {{contract: {{basic: 75%, fast: 25%}}}}
  sliced: {{slice: \"2\"}}
groups: {{{groups}}}
capture: {{interfaces: []}}
stop: {{at: 1min}}
timeline: {{{timeline}}}
"
    )
}

/// A group with this name whose identities begin after so many.
fn group(name: &str, first: u32, count: u32, keys: &str) -> String {
    format!("{name}: {{first_supi: imsi-99970{first:010}, count: {count}, gnbs: [a], {keys}}}")
}

fn parse(yaml: &str) -> Scenario {
    Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}\n{yaml}"))
}

/// The profile and contract of each phone.
fn kinds(scenario: &Scenario) -> BTreeMap<String, (Option<String>, Option<String>)> {
    let members = scenario.members().map(|phone| {
        let profile = phone.profile.map(ToString::to_string);
        let contract = phone.contract.map(|contract| contract.to_string());
        (phone.name.to_string(), (profile, contract))
    });
    members.collect()
}

/// How many phones, in groups with names that start like this, have this contract.
fn count(scenario: &Scenario, start: &str, contract: Option<&str>) -> usize {
    let kinds = kinds(scenario);
    let own = kinds.iter().filter(|(name, _)| name.starts_with(start));
    own.filter(|(_, (_, own))| own.as_deref() == contract)
        .count()
}

/// Expects these messages, each about the text before it.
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

fn rejects(yaml: &str, expected: &[(&str, &str)]) {
    points(yaml, &Scenario::parse(yaml).expect_err(yaml), expected);
}

#[test]
fn a_contract_says_rates() {
    let scenario = parse(&with("", ""));
    let megabits = |rates: rusty_core_scenario::Rates| {
        [rates.uplink, rates.downlink].map(|rate| rate.map(|rate| rate.get() / 1_000_000))
    };
    let [basic, fast] = ["basic", "fast"].map(|name| &scenario.contracts[name]);
    assert_eq!(megabits(basic.session_rate), [Some(2), Some(10)]);
    assert_eq!(megabits(basic.phone_rate), [None, None]);
    assert_eq!(megabits(fast.session_rate), [None, Some(500)]);
    assert_eq!(megabits(fast.phone_rate), [None, Some(400)]);
    let phones = scenario.every_phone();
    assert_eq!(
        phones["one"].contract.as_ref().map(Name::as_str),
        Some("fast")
    );
    assert_eq!(phones["two"].contract, None);
}

#[test]
fn contracts_turn_the_rates_on() {
    let yaml = with("", "");
    assert!(parse(&yaml).enforces_rates());
    let start = yaml.find("contracts:").unwrap();
    let end = yaml.find("profiles:").unwrap();
    let without = format!("{}{}", &yaml[..start], &yaml[end..]);
    let without = without.replace(", contract: fast", "");
    let without = without.replace("contract: {basic: 75%, fast: 25%}", "");
    assert!(!parse(&without).enforces_rates());
}

#[test]
fn no_contract_is_off_by_a_whole_phone() {
    for (all, fast) in [(1, 0), (2, 0), (10, 2), (11, 3), (200, 50)] {
        let keys = "contract: {basic: 75%, fast: 25%}";
        let scenario = parse(&with(&group("g", 1, all, keys), ""));
        assert_eq!(count(&scenario, "g-", Some("fast")), fast, "{all}");
    }
    let scenario = parse(&with(&group("g", 1, 7, "contract: [fast, basic]"), ""));
    let fast = count(&scenario, "g-", Some("fast"));
    assert!([3, 4].contains(&fast), "{fast}");
    let scenario = parse(&with(&group("g", 1, 7, "contract: fast"), ""));
    assert_eq!(count(&scenario, "g-", Some("fast")), 7);
}

/// Each group alone would round, and all of them together would then be off.
#[test]
fn all_with_a_profile_share_its_mix() {
    let groups: Vec<_> = (0..20)
        .map(|n| group(&format!("g{n}"), 1 + n * 10, 2, "profile: [plain, mixed]"))
        .collect();
    let scenario = parse(&with(&groups.join(", "), ""));
    assert_eq!(count(&scenario, "g", None), 20);
    assert_eq!(count(&scenario, "g", Some("fast")), 5);
    for (name, (profile, contract)) in kinds(&scenario) {
        if name.starts_with('g') {
            assert_eq!(profile.as_deref() == Some("mixed"), contract.is_some());
        }
    }
}

/// If one number decided both, all phones with one of the profiles would have the same contract.
#[test]
fn a_contract_does_not_depend_on_the_profile() {
    let keys = "profile: [plain, sliced], contract: [basic, fast]";
    let yaml = with(&group("g", 1, 1000, keys), "").replace("slice: \"2\"", "");
    let both = kinds(&parse(&yaml));
    let wanted = (Some("plain".to_owned()), Some("fast".to_owned()));
    let both = both.values().filter(|kind| **kind == wanted).count();
    assert!((200..=300).contains(&both), "{both}");
}

#[test]
fn a_mix_has_one_hash() {
    let hash = |keys: &str| parse(&with(&group("g", 1, 10, keys), "")).hash();
    let equal = hash("contract: [basic, fast]");
    assert_eq!(equal, hash("contract: {fast: 50%, basic: 50%}"));
    assert_eq!(hash("contract: basic"), hash("contract: {basic: 100%}"));
    assert_ne!(equal, hash("contract: basic"));
    assert_ne!(equal, hash("contract: {fast: 49%, basic: 51%}"));
}

#[test]
fn rejects_contracts_that_cannot_be() {
    let slices = "a phone with a contract cannot have `slice` yet, because contracts will say themselves which slices it may use";
    let none = "there is no contract named gold";
    for (keys, expected) in [
        ("contract: gold", &[("gold", none)][..]),
        ("contract: [basic, gold]", &[("gold", none)]),
        (
            "contract: {basic: 50%, fast: 49%}",
            &[(
                "{basic",
                "these shares have to add up to 100%, but give 99%",
            )],
        ),
        (
            "contract: {basic: 100%, fast: 0%}",
            &[("0%", "no phone would have this contract, so leave it out")],
        ),
        (
            "contract: []",
            &[("[]", "this needs at least one contract")],
        ),
        (
            "contract: [fast, fast]",
            &[("fast]", "fast is already on line 13")],
        ),
        ("contract: fast, slice: \"1\"", &[("\"1\"", slices)]),
        ("contract: fast, profile: sliced", &[("fast", slices)]),
        ("slice: \"1\", profile: mixed", &[("\"1\"", slices)]),
        (
            "contract: fast, profile: mixed",
            &[(
                "fast",
                "the profile mixed has `contract` too. Either the group or its profiles can say it",
            )],
        ),
    ] {
        rejects(&with(&group("g", 1, 9, keys), ""), expected);
    }
    let yaml = with("", "");
    rejects(
        &yaml.replace("contract: fast}", "contract: gold}"),
        &[("gold", none)],
    );
    rejects(
        &yaml.replace("{slice: \"2\"}", "{slice: \"2\", contract: basic}"),
        &[("\"2\"", slices)],
    );
    rejects(
        &yaml.replace("phone_rate: {downlink: 400Mbps}", "phone_rate: {}"),
        &[("{}", "`phone_rate` needs `uplink`, `downlink` or both")],
    );
}

#[test]
fn says_what_is_probably_not_wanted() {
    let yaml = with(
        &group("g", 1, 3, "contract: {basic: 99%, fast: 1%}"),
        "a: {at: 1s, who: {of: g, contract: fast}, do: register}",
    );
    let yaml = yaml.replace(
        "  fast: {session_rate: {downlink: 500Mbps}",
        "  spare: {}\n  fast: {session_rate: {uplink: 9Mbps}",
    );
    let (_, hints) = Scenario::parse_with_hints(&yaml).unwrap();
    let hints: Vec<_> = hints
        .iter()
        .filter(|hint| !hint.message.contains("profile"))
        .cloned()
        .collect();
    points(
        &yaml,
        &hints,
        &[
            ("{}", "nobody has the contract spare"),
            (
                "{downlink: 400Mbps",
                "`phone_rate` of the contract fast has a higher `downlink` than one data session may \
                 use, so a phone with one session never gets that much. Maybe `session_rate` has to be \
                 higher too",
            ),
            (
                "fast: 1%",
                "no phone gets the contract fast, because this mix is for only 3",
            ),
            (
                "fast}",
                "nobody who could do this step gets such a contract",
            ),
        ],
    );
}

/// The phones of all groups with a profile share its contracts, so all of them count.
#[test]
fn says_when_a_share_is_too_small() {
    let one = group("g", 1, 1, "profile: mixed");
    let two = format!("{one}, {}", group("h", 101, 3, "profile: mixed"));
    let hint = "no phone gets the contract fast, because this mix is for only 1";
    for (groups, fast, expected) in [(&one, 0, vec![hint]), (&two, 1, vec![])] {
        let (scenario, hints) = Scenario::parse_with_hints(&with(groups, "")).unwrap();
        let all = kinds(&scenario);
        let having = all
            .values()
            .filter(|(profile, contract)| profile.is_some() && contract.as_deref() == Some("fast"));
        assert_eq!(having.count(), fast);
        let hints = hints.iter().map(|hint| hint.message.as_str());
        let hints: Vec<_> = hints.filter(|hint| hint.contains("contract")).collect();
        assert_eq!(hints, expected);
    }
}

/// Otherwise, a run would refuse steps although it has room for them.
#[test]
fn steps_for_a_contract_count_only_the_phones_that_have_it() {
    let groups = [
        group("g", 1, 100, "contract: {basic: 90%, fast: 10%}"),
        group("h", 1001, 100, "profile: {plain: 80%, mixed: 20%}"),
        group("i", 2001, 100, "profile: mixed"),
        group(
            "j",
            3001,
            10,
            "profile: {plain: 90%, talker: 10%}, contract: {basic: 50%, fast: 50%}",
        ),
    ];
    let yaml = with(&groups.join(", "), "").replace(
        "  sliced:",
        "  talker: {open_session_after: 1s}
  sliced:",
    );
    let copies = "copies: {c: {of: i, count: 1000, first_supi: imsi-999700000100001}}";
    let earlier = "timeline: {quick: {at: 1s, who: {contract: fast}, do: deregister}, \
                   some: {at: 1s, who: [g, h], do: deregister}, \
                   slow: {at: 1s, who: {contract: basic}, do: deregister}}";
    let start = Growth::start(&yaml).unwrap();
    let start = start.with(copies).unwrap().with(earlier).unwrap();
    for (who, expected) in [
        ("{of: g, contract: fast}", 10),
        ("{of: g, contract: [fast, basic]}", 100),
        // All of `mixed` in `h` and `i` together have it 30 times, and nobody counts who.
        ("{of: h, contract: fast}", 20),
        ("{of: i, contract: fast}", 30),
        ("{of: [h, i], contract: fast}", 30),
        ("{of: [h, i], contract: fast, profile: plain}", 0),
        ("{of: c, contract: fast}", 250),
        ("{of: j, contract: fast}", 5 + 1),
        ("{of: j, contract: fast, profile: plain}", 5),
        ("{of: j, contract: fast, profile: talker}", 2),
        ("{of: [g-1, h-1, one, two], contract: fast}", 3),
        // The phone `one` has it too.
        ("{contract: fast}", 10 + 30 + 250 + 5 + 1 + 1),
        ("{contract: fast, profile: mixed}", 30 + 250),
        ("{step: quick}", 10 + 30 + 250 + 5 + 1 + 1),
        ("{step: quick, profile: mixed}", 30 + 250),
        ("{step: some, contract: fast}", 10 + 20),
        ("{step: slow, contract: fast}", 0),
    ] {
        let step = format!("timeline: {{s: {{at: 2s, who: {who}, do: register}}}}");
        let told = start.with(&step).unwrap().size().phone_steps - start.size().phone_steps;
        assert_eq!(told, expected, "{who}");
    }
}

/// A single phone has the contract that it names, or that of its profile, which it shares with the groups.
#[test]
fn a_single_phone_can_have_a_profile_and_a_contract() {
    let phones = "one: {supi: imsi-999700000009999, gnb: a, contract: fast, profile: plain}, \
                  three: {supi: imsi-999700000009997, gnb: a, profile: mixed}, two: {";
    let yaml = |groups: &str, timeline: &str| {
        let yaml = with(groups, timeline);
        let yaml = yaml.replace(
            "one: {supi: imsi-999700000009999, gnb: a, contract: fast}, two: {",
            phones,
        );
        assert!(yaml.contains("three"));
        yaml
    };
    let kind = |scenario: &Scenario, name: &str| kinds(scenario)[name].clone();
    let some = |name: &str| Some(name.to_owned());
    let scenario = parse(&yaml("", ""));
    assert_eq!(kind(&scenario, "one"), (some("plain"), some("fast")));
    assert_eq!(kind(&scenario, "two"), (None, None));
    // One of four has the other contract, and it can be this phone.
    let found: Vec<_> = (1..=40)
        .map(|seed| {
            let yaml = yaml(&group("g", 1, 3, "profile: mixed"), "");
            let scenario = parse(&yaml.replace("seed: 1", &format!("seed: {seed}")));
            let own = usize::from(kind(&scenario, "three").1 == some("fast"));
            assert_eq!(own + count(&scenario, "g-", Some("fast")), 1);
            own
        })
        .collect();
    let often: usize = found.iter().sum();
    assert!((4..=18).contains(&often), "{found:?}");

    let step = "a: {at: 1s, who: {of: [one, two], contract: fast}, do: register}";
    parse(&yaml("", step));
    rejects(
        &yaml("", "").replace(
            "contract: fast, profile",
            "contract: [fast, basic], profile",
        ),
        &[(
            "[fast",
            "a single phone has one contract, so write only its name",
        )],
    );
    rejects(
        &yaml("", "").replace(
            "gnb: a, profile: mixed",
            "gnb: a, contract: fast, profile: mixed",
        ),
        &[(
            "fast, profile: mixed",
            "the profile mixed has `contract` too. Either the phone or its profiles can say it",
        )],
    );
}

/// Who has a profile also has its contract, so a step for one and a step for the other can miss each other.
#[test]
fn a_step_after_another_needs_somebody_who_can_do_both() {
    let groups = group("g", 1, 40, "profile: [plain, mixed]");
    let after = |first: &str, then: &str| {
        let steps = format!(
            "a: {{at: 1s, who: {first}, do: ping}}, \
             b: {{each_after: a, wait: 1s, who: {then}, do: register}}"
        );
        with(&groups, &steps)
    };
    parse(&after("{contract: fast}", "{of: g, profile: mixed}"));
    parse(&after("{of: g, profile: mixed}", "{contract: basic}"));
    let message = "nobody who does this step does a too, so use `after` instead";
    for (first, then) in [
        ("{contract: fast}", "{of: g, profile: plain}"),
        ("{of: g, profile: plain}", "{of: g, contract: fast}"),
    ] {
        rejects(&after(first, then), &[("a, wait", message)]);
    }
}

#[test]
fn a_step_can_choose_by_contract() {
    let own = group("g", 1, 10, "contract: [basic, fast]");
    let shared = group("h", 101, 10, "profile: [plain, mixed]");
    let groups = format!("{own}, {shared}");
    let start = "a: {at: 1s, who: [g, h, one, two], do: register}";
    for who in [
        "{contract: fast}",
        "{of: [g, one], contract: [fast, basic]}",
        "{of: h, contract: fast, profile: mixed}",
        "{of: g-1, contract: fast}",
        "{of: g, contract: fast, count: 5}",
        "{step: a, contract: basic, share: 50%}",
    ] {
        parse(&with(
            &groups,
            &format!("{start}, b: {{at: 9s, who: {who}, do: deregister}}"),
        ));
    }
    // Each phone does one of both, so none leaves twice.
    parse(&with(
        &own,
        "a: {at: 1s, who: g, do: register}, \
         b: {at: 9s, who: {of: g, contract: fast}, do: deregister}, \
         c: {at: 9s, who: {of: g, contract: basic}, do: deregister}",
    ));
    let nobody = "nobody who could do this step has such a contract";
    for (who, word, message) in [
        (
            "{contract: gold}",
            "gold",
            "there is no contract named gold",
        ),
        ("{contract: []}", "[]", "this list needs at least one name"),
        ("{of: two, contract: fast}", "fast", nobody),
        (
            "{of: g, contract: fast, count: 6}",
            "6",
            "there are only 5 to choose from",
        ),
        (
            "{of: h, contract: fast, profile: plain}",
            "plain",
            "nobody who could do this step has such a profile and such a contract",
        ),
    ] {
        let yaml = with(
            &groups,
            &format!("{start}, b: {{at: 9s, who: {who}, do: deregister}}"),
        );
        rejects(&yaml, &[(word, message)]);
    }
    rejects(
        &with("", "b: {at: 9s, who: {of: a, contract: fast}, do: restart}"),
        &[(
            "fast",
            "only phones have a contract, and this step is not for them",
        )],
    );
}

/// Whoever chooses the contract that only one profile has means the phones with this profile, so all that is
/// checked about their steps is the same.
#[test]
fn a_contract_stands_for_the_profiles_that_have_it() {
    let messages = |keys: &str, timeline: &str, who: &str| {
        let timeline = timeline.replace("CHEAP", who);
        let yaml = format!(
            "format: 2
seed: 1
network:
  plmn: 999-70
  slices: [\"1\", \"2\"]
  servers: {{game: {{}}}}
  upfs: {{one: {{slices: [\"1\"]}}, two: {{slices: [\"2\"], servers: [internet]}}}}
gnbs: {{a: {{id: 000001/24, tracking_area: \"000001\"}}}}
phones: {{}}
contracts: {{basic: {{session_rate: {{downlink: 10Mbps}}}}, fast: {{session_rate: {{downlink: 20Mbps}}}}}}
profiles:
  cheap: {{contract: basic}}
  rich: {{contract: fast{keys}}}
  sliced: {{slice: \"2\", open_session_after: 70s}}
groups: {{g: {{first_supi: imsi-999700000000001, count: 9, gnbs: [a], profile: [cheap, rich, sliced]}}}}
capture: {{interfaces: []}}
stop: {{at: 1min}}
timeline: {{{timeline}}}
"
        );
        let problems = Scenario::parse_with_hints(&yaml).map_or_else(|all| all, |(_, hints)| hints);
        let messages = problems.into_iter().map(|problem| problem.message);
        messages.collect::<Vec<_>>()
    };
    let stream = ", traffic: {video: {every: 40s, downlink: {packets: 1, octets: 100}}}";
    let start = "a: {at: 1s, who: CHEAP, do: register}";
    for (keys, timeline, expected) in [
        // The others are still there.
        (
            "",
            "a: {at: 1s, who: {of: g, profile: [cheap, rich]}, do: register}, \
             b: {at: 9s, who: CHEAP, do: deregister}, \
             c: {at: 20s, who: {of: g, profile: rich}, do: deregister}"
                .to_owned(),
            None,
        ),
        // Only the others are not registered.
        (
            "",
            format!("{start}, b: {{at: 9s, who: {{of: g, profile: rich}}, do: open_session}}"),
            Some("g with the profile rich is not registered, so it cannot open a session"),
        ),
        // Only the others would wait for longer than the run takes.
        ("", start.to_owned(), None),
        // Nobody else has registered before.
        (
            "",
            format!("{start}, b: {{at: 2s, who: {{of: g, profile: sliced}}, do: register}}"),
            Some("the run stops before all of these phones open their data sessions"),
        ),
        // Only the others have no way to the server.
        (
            "",
            format!(
                "{start}, b: {{at: 2s, who: CHEAP, do: open_session}}, \
                 c: {{at: 9s, who: CHEAP, do: ping, server: game}}"
            ),
            None,
        ),
        // Only the others open a session early enough for the stream.
        (
            stream,
            "a: {at: 1s, who: {of: g, profile: [cheap, rich]}, do: register}, \
             b: {at: 2s, who: CHEAP, do: open_session}, \
             c: {at: 50s, who: {of: g, profile: rich}, do: open_session}"
                .to_owned(),
            Some(
                "the run is too short for the stream video: only about 1% or less of these phones begin \
                 it before the end. A longer run, an earlier data session or a shorter `every` helps",
            ),
        ),
    ] {
        let by_profile = messages(keys, &timeline, "{of: g, profile: cheap}");
        assert_eq!(Vec::from_iter(expected), by_profile, "{timeline}");
        let by_contract = messages(keys, &timeline, "{contract: basic}");
        assert_eq!(by_contract, by_profile, "{timeline}");
    }
}

/// Nobody gets another contract because somebody else comes.
#[test]
fn what_is_added_has_its_own_mix() {
    let yaml = with(&group("g", 1, 20, "profile: mixed"), "");
    let open = OpenScenario::parse(&yaml).unwrap();
    let before = kinds(&open.scenario());
    let mut open = open;
    for (name, first) in [("e", 1001), ("z", 2001)] {
        let piece = format!(
            "contracts: {{{name}-new: {{}}}}\n\
             groups: {{{}, {}}}\n\
             timeline: {{{name}-come: {{at: 1s, who: {{of: {name}, contract: fast}}, do: register}}}}",
            group(name, first, 20, "profile: mixed"),
            group(
                &format!("{name}x"),
                first + 100,
                2,
                &format!("contract: {name}-new")
            ),
        );
        let added = open.add(&piece, Duration::from_secs(1));
        let added = added.unwrap_or_else(|problems| panic!("{problems:?}"));
        let all = kinds(&added.grown.scenario());
        for (name, kind) in before.iter().chain(&kinds(&added.new)) {
            assert_eq!(all[name], *kind, "{name}");
        }
        let start = format!("{name}-");
        assert_eq!(count(&added.new, &start, Some("fast")), 5);
        assert_eq!(
            count(
                &added.new,
                &format!("{name}x-"),
                Some(&format!("{name}-new"))
            ),
            2
        );
        open = added.grown;
    }
    assert!(
        open.add(
            "contracts: {fast: {}}\nphones: {n: {supi: imsi-999700000007777, gnb: a}}",
            Duration::ZERO
        )
        .is_err()
    );
}

/// A scenario in which the contract `basic` includes data.
fn with_data(data: &str, groups: &str, timeline: &str) -> String {
    let basic = "basic: {session_rate: {uplink: 2Mbps, downlink: 10Mbps}";
    with(groups, timeline).replace(basic, &format!("{basic}, data: {{{data}}}"))
}

#[test]
fn a_contract_includes_data() {
    let data = |data: &str| parse(&with_data(data, "", "")).contracts["basic"].data;
    let stop = data("included: 2MB, then: stop").unwrap();
    assert_eq!((stop.included, stop.used_before), (2_000_000, 0));
    assert_eq!((stop.renews_every, stop.first_renewal), (None, None));
    assert_eq!(stop.then, Then::Stop);
    let slow = data(
        "included: 1GB, used_before: 1GB, renews_every: 720h, first_renewal: 5min, \
         then: {slow_down: {session_rate: {uplink: 1Mbps}, phone_rate: {downlink: 3Mbps}}}",
    )
    .unwrap();
    assert_eq!(
        (slow.included, slow.used_before),
        (1_000_000_000, 1_000_000_000)
    );
    assert_eq!(slow.renews_every, Some(Duration::from_hours(720)));
    let first = Duration::from_mins(5);
    assert_eq!(slow.first_renewal, Some(FirstRenewal::At(first)));
    let Then::SlowDown {
        session_rate,
        phone_rate,
    } = slow.then
    else {
        panic!("{:?}", slow.then);
    };
    assert_eq!(session_rate.uplink.unwrap().get(), 1_000_000);
    assert_eq!(session_rate.downlink, None);
    assert_eq!(phone_rate.uplink, None);
    assert_eq!(phone_rate.downlink.unwrap().get(), 3_000_000);
    assert_eq!(parse(&with("", "")).contracts["basic"].data, None);
}

/// Without data, the hash of a scenario stays as it was, and with data, every key counts.
#[test]
fn data_is_part_of_the_scenario() {
    let json = |data: &str| {
        let scenario = parse(&with_data(data, "", ""));
        serde_json::to_string(&scenario.contracts["basic"]).unwrap()
    };
    assert!(
        !serde_json::to_string(&parse(&with("", "")))
            .unwrap()
            .contains("data")
    );
    let all: BTreeSet<_> = [
        "included: 2MB, then: stop",
        "included: 3MB, then: stop",
        "included: 2MB, used_before: 1MB, then: stop",
        "included: 2MB, renews_every: 1min, then: stop",
        "included: 2MB, renews_every: 1min, first_renewal: 2s, then: stop",
        "included: 2MB, renews_every: 1min, first_renewal: random, then: stop",
        "included: 2MB, then: {slow_down: {session_rate: {uplink: 1Mbps}}}",
        "included: 2MB, then: {slow_down: {phone_rate: {uplink: 1Mbps}}}",
    ]
    .map(json)
    .into();
    assert_eq!(all.len(), 8, "{all:?}");
}

#[test]
fn each_phone_draws_its_own_first_renewal() {
    let first = |text: &str, phone: u32, seed| {
        let data = format!("included: 2MB, renews_every: 1min, {text}then: stop");
        let data = parse(&with_data(&data, "", "")).contracts["basic"]
            .data
            .unwrap();
        let supi = format!("imsi-99970{phone:010}").parse().unwrap();
        let name = |name: &str| Name::try_from(name.to_owned()).unwrap();
        let of = |contract| data.first_renewal_of(seed, supi, &name(contract)).unwrap();
        assert_eq!(
            of("basic") == of("other"),
            text != "first_renewal: random, "
        );
        of("basic")
    };
    assert_eq!(first("", 1, 1), Duration::from_mins(1));
    assert_eq!(first("first_renewal: 2min, ", 1, 1), Duration::from_mins(2));
    let random = "first_renewal: random, ";
    let drawn: BTreeSet<_> = (1..=50).map(|phone| first(random, phone, 1)).collect();
    assert_eq!(drawn.len(), 50);
    assert!(drawn.iter().all(|time| *time < Duration::from_mins(1)));
    assert_ne!(first(random, 1, 1), first(random, 1, 2));
    let never = parse(&with_data("included: 2MB, then: stop", "", ""));
    let never = never.contracts["basic"].data.unwrap();
    let supi = "imsi-999700000000001".parse().unwrap();
    let name = Name::try_from("basic".to_owned()).unwrap();
    assert_eq!(never.first_renewal_of(1, supi, &name), None);
}

#[test]
fn wrong_data_is_reported() {
    for (data, at, message) in [
        (
            "included: 1MB, used_before: 1001kB, then: stop",
            "1001kB",
            "`used_before` is more than `included`",
        ),
        (
            "included: 1MB, renews_every: 999ms, then: stop",
            "999ms",
            "`renews_every` has to be at least `1s`",
        ),
        (
            "included: 1MB, first_renewal: 1s, then: stop",
            "1s",
            "`first_renewal` needs `renews_every`",
        ),
        (
            "included: 1MB, renews_every: 1s, first_renewal: 0s, then: stop",
            "0s",
            "`first_renewal` has to be more than zero, because a period begins with the run anyway",
        ),
        (
            "included: 1MB, then: {slow_down: {}}",
            "{slow_down",
            "`slow_down` needs `session_rate`, `phone_rate` or both",
        ),
        (
            "included: 1MB, then: {slow_down: {session_rate: {}}}",
            "{}",
            "`session_rate` needs `uplink`, `downlink` or both",
        ),
        (
            "included: 1MB, then: {slow_down: {phone_rate: {}, session_rate: {uplink: 1Mbps}}}",
            "{}",
            "`phone_rate` needs `uplink`, `downlink` or both",
        ),
    ] {
        rejects(&with_data(data, "", ""), &[(at, message)]);
    }
    let edge = "included: 1MB, used_before: 1MB, renews_every: 1s, first_renewal: 1ns, then: stop";
    parse(&with_data(edge, "", ""));
}

#[test]
fn unreadable_data_says_what_is_expected() {
    for (data, expected) in [
        ("included: 1MB", "missing field `then`"),
        ("then: stop", "missing field `included`"),
        ("included: 1MB, then: halt", "`stop`, {slow_down: "),
        (
            "included: 1MB, then: 5",
            "or {pay: {price: 0.01, per: 1MB}}",
        ),
        (
            "included: 1MB, then: {pay: {per: 1MB}}",
            "missing field `price`",
        ),
        (
            "included: 1MB, then: {pay: {price: 1}}",
            "missing field `per`",
        ),
        (
            "included: 1MB, then: {pay: {price: 1, per: 5}}",
            "invalid size \"5\"",
        ),
        ("included: 1MB, then: {stop: }", "unknown field `stop`"),
        ("included: 0B, then: stop", "invalid size \"0B\""),
        (
            "included: 1MB, renews_every: 1min, first_renewal: soon, then: stop",
            "`random`",
        ),
        (
            "included: 1MB, renews_every: , then: stop",
            "null is not allowed",
        ),
    ] {
        let problems = Scenario::parse(&with_data(data, "", "")).expect_err(data);
        assert!(
            problems[0].message.contains(expected),
            "{data}: {problems:?}"
        );
    }
}

#[test]
fn data_needs_somebody_who_counts() {
    let yaml = with_data("included: 1MB, then: stop", "", "").replace(", pcf: {}", "");
    let message = "a contract with `data` needs `pcf: {}` in `network`, which decides what \
                   happens when the data is used up";
    rejects(&yaml, &[("{included", message)]);
}

#[test]
fn steps_change_the_data() {
    let yaml = with_data(
        "included: 1MB, then: stop",
        &group("g", 1, 4, "contract: basic"),
        "a: {at: 1s, who: g, do: add_data, amount: 5kB}, \
         b: {at: 2s, who: g-1, do: use_up_data}, \
         c: {at: 3s, who: g, over: 1s, do: use_up_data, amount: 1B}, \
         d: {at: 4s, who: {contract: basic}, do: renew_data}",
    );
    let scenario = parse(&yaml);
    let actions = scenario.timeline.values().map(|step| {
        assert!(!step.fault);
        match &step.what {
            What::Phones { action, .. } => action.clone(),
            what => panic!("{what:?}"),
        }
    });
    let expected = [
        Action::AddData(5_000),
        Action::UseUpData(None),
        Action::UseUpData(Some(1)),
        Action::RenewData,
    ];
    assert_eq!(actions.collect::<Vec<_>>(), expected);
}

#[test]
fn steps_about_data_have_their_keys() {
    let step = |step: &str| {
        let timeline = format!("a: {{at: 1s, who: g, {step}}}");
        let group = group("g", 1, 4, "contract: basic");
        with_data("included: 1MB, then: stop", &group, &timeline)
    };
    let missing = [("add_data", "this step needs the key `amount`")];
    rejects(&step("do: add_data"), &missing);
    let only = "`amount` only belongs to `add_data`, `use_up_data` and `add_money`";
    for word in ["renew_data", "register"] {
        rejects(&step(&format!("do: {word}, amount: 5kB")), &[("5kB", only)]);
    }
}

/// A step is right if one of its phones can have such a contract.
#[test]
fn steps_about_data_are_for_somebody_with_data() {
    let groups = [
        group("none", 1, 3, ""),
        group("other", 11, 3, "contract: fast"),
        group("basic", 21, 3, "contract: basic"),
        group("both", 31, 3, "contract: [basic, fast]"),
        group("tiny", 41, 1, "contract: {basic: 1%, fast: 99%}"),
        group("by-profile", 51, 8, "profile: [plain, mixed]"),
    ];
    let message = "none of these phones has a contract with `data`";
    let check = |who: &str, is_right: bool| {
        for step in [
            "do: renew_data",
            "do: use_up_data",
            "do: add_data, amount: 1B",
        ] {
            let timeline = format!("a: {{at: 1s, who: {who}, {step}}}");
            let yaml = with_data("included: 1MB, then: stop", &groups.join(", "), &timeline);
            if is_right {
                parse(&yaml);
            } else {
                rejects(&yaml, &[(&step[4..], message)]);
            }
        }
    };
    for who in [
        "basic",
        "basic-2",
        "both",
        "both-3",
        "by-profile",
        "[none, basic]",
        "{contract: basic}",
        "{at_gnb: a}",
        "{of: by-profile, profile: mixed}",
        "{of: both, contract: [basic, fast]}",
    ] {
        check(who, true);
    }
    for who in [
        "none",
        "none-1",
        "one",
        "two",
        "other",
        "tiny",
        "[none, other]",
        "{contract: fast}",
        "{of: both, contract: fast}",
        "{of: by-profile, profile: plain}",
    ] {
        check(who, false);
    }
    // One problem says enough.
    for (who, at, message) in [
        (
            "nobody",
            "nobody",
            "there is no phone or group named nobody",
        ),
        ("a", "a", "a is no phone or group of phones"),
        (
            "{of: none, contract: basic}",
            "basic",
            "nobody who could do this step has such a contract",
        ),
    ] {
        let timeline = format!("a: {{at: 1s, who: {who}, do: renew_data}}");
        let yaml = with_data("included: 1MB, then: stop", &groups.join(", "), &timeline);
        rejects(&yaml, &[(at, message)]);
    }
    // Nobody at all has data here.
    let timeline = "a: {at: 1s, who: {at_gnb: a}, do: renew_data}";
    rejects(&with("", timeline), &[("renew_data", message)]);
}

#[test]
fn what_does_not_slow_down_gets_a_hint() {
    let hints = |then: &str| {
        let data = format!("included: 1MB, then: {{slow_down: {{{then}}}}}");
        let yaml = with_data(&data, "", "").replace("  mixed: {contract", "  used: {contract");
        let (_, hints) = Scenario::parse_with_hints(&yaml).unwrap();
        let hints = hints.into_iter().map(|hint| hint.message);
        hints
            .filter(|hint| hint.contains("slow_down"))
            .collect::<Vec<_>>()
    };
    let hint = |direction: &str, key: &str| {
        format!(
            "`{direction}` in the `{key}` of `slow_down` is not less than before, so nothing gets slower"
        )
    };
    let nothing: [String; 0] = [];
    assert_eq!(
        hints("session_rate: {uplink: 1Mbps, downlink: 9Mbps}"),
        nothing
    );
    assert_eq!(
        hints("session_rate: {uplink: 2Mbps}"),
        [hint("uplink", "session_rate")]
    );
    assert_eq!(
        hints("session_rate: {downlink: 11Mbps}"),
        [hint("downlink", "session_rate")]
    );
    assert_eq!(hints("phone_rate: {uplink: 999Mbps}"), nothing);
    assert_eq!(
        hints("phone_rate: {uplink: 1Gbps}"),
        [hint("uplink", "phone_rate")]
    );
}

/// With this contract `basic`, in a network with three tracking areas.
fn with_areas(contract: &str) -> String {
    let yaml = with(&group("some", 1, 4, "contract: basic"), "");
    let yaml = yaml.replace(
        "gnbs: {a: {id: 000001/24, tracking_area: \"000001\"}}",
        "gnbs: {a: {id: 000001/24, tracking_area: \"000001\"}, b: {id: 000002/24, tracking_area: \"00000B\"}, \
         c: {id: 000003/24, tracking_area: \"000003\"}}",
    );
    yaml.replace(
        "{session_rate: {uplink: 2Mbps, downlink: 10Mbps}}",
        contract,
    )
}

#[test]
fn a_contract_leaves_out_areas() {
    for (contract, served) in [
        ("{}", [true; 3]),
        ("{not_served_in: [\"00000b\"]}", [true, false, true]),
        (
            "{not_served_in: [\"000001\", \"000003\"]}",
            [false, true, false],
        ),
        ("{served_only_in: [\"00000B\"]}", [false, true, false]),
    ] {
        let scenario = parse(&with_areas(contract));
        let areas = scenario.contracts["basic"].areas.as_ref();
        let gnbs = scenario.gnbs.values();
        let is_served = gnbs.map(|gnb| areas.is_none_or(|areas| areas.serves(gnb.tracking_area)));
        assert_eq!(is_served.collect::<Vec<_>>(), served, "{contract}");
    }
    // The order says nothing.
    let hash = |areas| parse(&with_areas(&format!("{{served_only_in: [{areas}]}}"))).hash();
    assert_eq!(
        hash("\"000001\", \"00000B\""),
        hash("\"00000b\", \"000001\"")
    );
    assert_ne!(hash("\"000001\""), hash("\"00000B\""));
}

#[test]
fn wrong_areas_are_reported() {
    let few = "this needs 1 to 16 tracking areas, because a phone cannot be told more";
    let many = vec!["\"000001\""; 17].join(", ");
    for (contract, expected) in [
        ("not_served_in: []", ("[]", few)),
        (&format!("served_only_in: [{many}]"), ("[\"000001\"", few)),
        (
            "served_only_in: [\"000001\", \"000004\"]",
            ("\"000004\"", "no gNB is in tracking area 000004"),
        ),
        (
            "not_served_in: [\"000001\"], served_only_in: [\"000003\"]",
            (
                "[\"000003\"]",
                "a contract has either `not_served_in` or `served_only_in`, not both",
            ),
        ),
    ] {
        rejects(&with_areas(&format!("{{{contract}}}")), &[expected]);
    }
    // 16 are not too many.
    let many: Vec<_> = (0x10..0x20)
        .map(|area| format!("\"0000{area:x}\""))
        .collect();
    let yaml = with_areas(&format!("{{served_only_in: [{}]}}", many.join(", ")));
    let problems = Scenario::parse(&yaml).unwrap_err();
    assert_eq!(problems.len(), 16, "{problems:?}");
    let yaml = with_areas("{not_served_in: [\"00000B\", \"00000b\"]}");
    let problems = Scenario::parse(&yaml).unwrap_err();
    assert!(
        problems[0]
            .message
            .starts_with("tracking area 00000B is already"),
        "{problems:?}"
    );
}

#[test]
fn a_contract_that_serves_nobody_gets_a_hint() {
    let hints = |contract| {
        let yaml = with_areas(contract);
        let (_, mut hints) = Scenario::parse_with_hints(&yaml).unwrap();
        hints.retain(|hint| !hint.message.contains("profile"));
        (yaml, hints)
    };
    let (yaml, found) = hints("{not_served_in: [\"000001\", \"00000B\", \"000003\"]}");
    let message = "these are the areas of all gNBs, so nobody with this contract is ever served";
    points(&yaml, &found, &[("[\"000001\"", message)]);
    let (_, found) = hints("{not_served_in: [\"000001\", \"00000B\"]}");
    assert_eq!(found, []);
}

/// A scenario in which one pays after the data of the contract `basic`.
fn with_pay(pay: &str, groups: &str, timeline: &str) -> String {
    let data = format!("included: 1MB, then: {{pay: {{{pay}}}}}");
    with_data(&data, groups, timeline).replace("pcf: {}", "pcf: {}, chf: {}")
}

#[test]
fn a_contract_says_what_data_costs() {
    let pay = |pay: &str| parse(&with_pay(pay, "", "")).contracts["basic"].data;
    let all = pay("price: 0.01, per: 1MB, balance: 5, when_empty: let_pass").unwrap();
    let expected = Then::Pay {
        price: Money(10_000),
        per: 1_000_000,
        balance: Some(Money(5_000_000)),
        when_empty: WhenEmpty::LetPass,
    };
    assert_eq!(all.then, expected);
    let Then::Pay {
        balance: None,
        when_empty: WhenEmpty::Stop,
        ..
    } = pay("price: 3, per: 3B").unwrap().then
    else {
        panic!("absent keys");
    };
    for (written, millionths) in [
        ("0", 0),
        ("0.0", 0),
        ("0.000001", 1),
        ("1e-6", 1),
        ("0.1", 100_000),
        ("0.7", 700_000),
        ("0.29", 290_000),
        ("4.35", 4_350_000),
        ("999999999.999999", 999_999_999_999_999),
        ("1000000000", 1_000_000_000_000_000),
    ] {
        let balance = match pay(&format!("price: 1, per: 1B, balance: {written}")) {
            Some(data) => data.then,
            None => panic!("{written}"),
        };
        assert!(
            matches!(balance, Then::Pay { balance: Some(Money(found)), .. } if found == millionths),
            "{written}: {balance:?}"
        );
    }
}

/// Every key counts, as for data.
#[test]
fn prices_are_part_of_the_scenario() {
    let json = |yaml: &str| serde_json::to_string(&parse(yaml)).unwrap();
    assert!(!json(&with("", "")).contains("chf"));
    let all: BTreeSet<_> = [
        "price: 1, per: 1MB",
        "price: 2, per: 1MB",
        "price: 1, per: 2MB",
        "price: 1, per: 1MB, balance: 0",
        "price: 1, per: 1MB, balance: 1",
        "price: 1, per: 1MB, balance: 1, when_empty: let_pass",
    ]
    .map(|pay| json(&with_pay(pay, "", "")))
    .into();
    assert_eq!(all.len(), 6, "{all:?}");
    let portion = with_pay("price: 1, per: 1MB", "", "");
    let of = |portion: &str| {
        json(&portion_of(
            &with_pay("price: 1, per: 1MB", "", ""),
            portion,
        ))
    };
    assert_eq!(of("10MB"), json(&portion));
    assert_ne!(of("1kB"), json(&portion));
}

fn portion_of(yaml: &str, portion: &str) -> String {
    yaml.replace("chf: {}", &format!("chf: {{portion: {portion}}}"))
}

#[test]
fn wrong_prices_are_reported() {
    let empty =
        "`when_empty` needs `balance`, because without it, the phone pays later and has no limit";
    rejects(
        &with_pay("price: 1, per: 1MB, when_empty: stop", "", ""),
        &[("stop", empty)],
    );
    let too_much =
        "`price` can be at most 1 for each octet of `per`, so that the cost never gets too large";
    rejects(
        &with_pay("price: 3.000001, per: 3B", "", ""),
        &[("3.000001", too_much)],
    );
    for (then, at) in [
        ("{}", "{}"),
        (
            "{pay: {price: 1, per: 1MB}, slow_down: {phone_rate: {uplink: 1Mbps}}}",
            "{pay",
        ),
    ] {
        let yaml = with_data(&format!("included: 1MB, then: {then}"), "", "");
        let yaml = yaml.replace("pcf: {}", "pcf: {}, chf: {}");
        rejects(&yaml, &[(at, "`then` needs either `slow_down` or `pay`")]);
    }
    let small = portion_of(&with_pay("price: 1, per: 1MB", "", ""), "999B");
    rejects(&small, &[("999B", "`portion` has to be at least `1kB`")]);

    let expected = "expected a number from 0 to 1000000000 with at most six decimals";
    for price in [
        "-1",
        "-0.5",
        "0.0000001",
        "0.0000015",
        "1.2345678",
        "1000000000.1",
        "1000000001",
        "1e300",
    ] {
        for yaml in [
            with_pay(&format!("price: {price}, per: 1MB"), "", ""),
            with_pay(&format!("price: 1, per: 1MB, balance: {price}"), "", ""),
        ] {
            let problems = Scenario::parse(&yaml).expect_err(price);
            assert!(
                problems[0].message.contains(expected),
                "{price}: {problems:?}"
            );
        }
    }
    for price in [".inf", ".nan"] {
        let yaml = with_pay(&format!("price: {price}, per: 1MB"), "", "");
        let message = format!("value `{price}` is not a finite number");
        rejects(&yaml, &[(price, &message)]);
    }
    for price in ["much", "\"1\"", "true", "[1]"] {
        let yaml = with_pay(&format!("price: {price}, per: 1MB"), "", "");
        Scenario::parse(&yaml).expect_err(price);
    }
}

#[test]
fn paying_needs_somebody_who_charges() {
    let message =
        "a contract with `pay` needs `chf: {}` in `network`, which knows how much money is left";
    let yaml = with_pay("price: 1, per: 1MB", "", "").replace(", chf: {}", "");
    rejects(&yaml, &[("{pay", message)]);
}

#[test]
fn steps_add_money() {
    let groups = [
        group("payer", 1, 4, "contract: basic"),
        group("other", 11, 4, "contract: fast"),
        group("both", 21, 4, "contract: [basic, fast]"),
    ]
    .join(", ");
    let pay = |step: &str| {
        let timeline = format!("a: {{at: 1s, {step}}}");
        with_pay("price: 1, per: 1MB", &groups, &timeline)
    };
    for who in ["payer", "payer-2", "both", "[other, payer]"] {
        let scenario = parse(&pay(&format!("who: {who}, do: add_money, amount: 0.25")));
        let What::Phones { action, .. } = &scenario.timeline.values().next().unwrap().what else {
            panic!("no step for phones");
        };
        assert_eq!(*action, Action::AddMoney(Money(250_000)));
    }
    let about_money = "this step is about money, so `amount` is a number without a unit, such as 5";
    let about_data =
        "this step is about data, so `amount` needs a unit (B, kB, MB, GB), such as 2MB";
    for (step, at, message) in [
        (
            "who: other, do: add_money, amount: 1",
            "add_money",
            "none of these phones has a contract with `pay`",
        ),
        (
            "who: payer, do: add_money",
            "add_money",
            "this step needs the key `amount`",
        ),
        ("who: payer, do: add_money, amount: 5MB", "5MB", about_money),
        ("who: payer, do: add_data, amount: 5", "5", about_data),
        (
            "who: payer, do: use_up_data, amount: 0.5",
            "0.5",
            about_data,
        ),
        (
            "who: payer, do: add_money, amount: 0",
            "0",
            "`amount` has to be more than zero, or nothing happens",
        ),
    ] {
        rejects(&pay(step), &[(at, message)]);
    }
    // Money is no use for somebody who gets slower. More data is.
    let slower = "included: 1MB, then: {slow_down: {phone_rate: {uplink: 1Mbps}}}";
    let steps = "a: {at: 1s, who: payer, do: add_data, amount: 1MB}, \
                 b: {at: 1s, who: payer, do: add_money, amount: 1}";
    rejects(
        &with_data(slower, &groups, steps),
        &[(
            "add_money",
            "none of these phones has a contract with `pay`",
        )],
    );
    for (amount, expected) in [
        ("much", "such as 2MB"),
        ("\"5\"", "such as 2MB, or money without quotes, such as 5"),
        ("-1", "expected a number from 0"),
        ("true", "expected a size such as 2MB, or a number from 0"),
    ] {
        let yaml = pay(&format!("who: payer, do: add_money, amount: {amount}"));
        let problems = Scenario::parse(&yaml).expect_err(amount);
        assert!(problems[0].message.contains(expected), "{problems:?}");
    }
    // What one step finds out about these phones does not count for another kind of step.
    let timeline = "a: {at: 1s, who: free, do: add_data, amount: 1B},
         b: {at: 2s, who: free, do: add_money, amount: 1}";
    let groups = group("free", 1, 4, "contract: basic");
    let yaml = with_data("included: 1MB, then: stop", &groups, timeline);
    let message = "none of these phones has a contract with `pay`";
    rejects(&yaml, &[("add_money", message)]);
}

/// Messages to and from the CHF are on the SBI.
#[test]
fn faults_can_strike_the_chf() {
    let step = "a: {at: 1s, for: 1s, who: {interface: sbi, to: chf}, do: drop}";
    parse(&with_pay("price: 1, per: 1MB", "", step));
    let restart = "a: {at: 1s, who: chf, do: restart}";
    parse(&with_pay("price: 1, per: 1MB", "", restart));
    Scenario::parse(&with("", restart)).expect_err("there is no CHF");
}
