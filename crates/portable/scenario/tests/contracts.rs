//! Tests of contracts, and of who has which one.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_codec::session::{ArpPriority, PriorityLevel};
use rusty_core_scenario::{
    Action, FirstRenewal, Growth, Name, OpenScenario, Problem, Scenario, Then, What,
};
use rusty_core_types::collections::{BTreeMap, BTreeSet};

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

/// The scenario of [`with`] whose contract `basic` has this `slice_rate`.
fn with_slice_rate(rates: &str) -> String {
    with("", "").replace("  basic: {", &format!("  basic: {{slice_rate: {rates}, "))
}

#[test]
fn a_contract_says_rates_of_slices() {
    let scenario = parse(&with_slice_rate(
        "{\"2\": {downlink: 5Mbps}, \"1\": {downlink: 7Mbps, uplink: 1Mbps}}",
    ));
    let rates = scenario.contracts["basic"].slice_rate.iter();
    let rates: Vec<_> = rates
        .map(|(slice, rates)| {
            let rates = [rates.uplink, rates.downlink];
            (
                slice.sst(),
                rates.map(|rate| rate.map(|rate| rate.get() / 1_000_000)),
            )
        })
        .collect();
    assert_eq!(rates, [(1, [Some(1), Some(7)]), (2, [None, Some(5)])]);
    assert!(scenario.contracts["fast"].slice_rate.is_empty());
}

#[test]
fn rejects_rates_of_slices_that_cannot_be() {
    for (rates, expected) in [
        ("{}", &[("{}", "`slice_rate` needs at least one slice")][..]),
        (
            "{\"1\": {uplink: 1Mbps}, \"3\": {uplink: 1Mbps}}",
            &[("\"3\"", "the network has no slice 3")],
        ),
        (
            "{\"1\": {}}",
            &[(
                "{}",
                "the rate of slice 1 needs `uplink`, `downlink` or both",
            )],
        ),
        (
            "{\"1\": {uplink: 1Mbps}, \"01\": {uplink: 2Mbps}}",
            &[("\"01\"", "the rate of slice 1 is already on line 7")],
        ),
    ] {
        rejects(&with_slice_rate(rates), expected);
    }
    // A gNB takes no more than eight, so it would not know what holds in the others.
    let with_rates = |count: u32| {
        let all: Vec<_> = (1..=count).map(|it| format!("\"{it}\"")).collect();
        let rates: Vec<_> = (all
            .iter()
            .map(|slice| format!("{slice}: {{uplink: 1Mbps}}")))
        .collect();
        let yaml = with_slice_rate(&format!("{{{}}}", rates.join(", ")));
        yaml.replace(
            "slices: [\"1\", \"2\"]",
            &format!("slices: [{}]", all.join(", ")),
        )
    };
    parse(&with_rates(8));
    let message =
        "`slice_rate` has 9 slices, but a gNB takes the rates of at most 8 (TS 38.413 §9.3.1.231)";
    rejects(&with_rates(9), &[("{\"1\": {uplink", message)]);
    // The flow gets 2 Mbit/s to the phone and 1 Mbit/s from it.
    let with_call = |rates: &str| {
        let yaml = with_flows(STREAMS, CALL, "");
        yaml.replace("  caller: {", &format!("  caller: {{slice_rate: {rates}, "))
    };
    parse(&with_call("{\"1\": {downlink: 1Mbps}}"));
    parse(&with_call(
        "{\"1\": {downlink: 1Mbps}, \"2\": {downlink: 2Mbps, uplink: 1Mbps}}",
    ));
    rejects(
        &with_call("{\"1\": {downlink: 1999kbps}, \"2\": {uplink: 999kbps}}"),
        &[(
            "{streams: [a, c]",
            "the flow call is guaranteed more than `slice_rate` allows in any slice, so nobody can get it",
        )],
    );
}

#[test]
fn hints_say_which_guaranteed_rates_a_slice_never_has_room_for() {
    // Each flow is guaranteed 2 Mbit/s to the phone and 1 Mbit/s from it.
    let two = CALL.replace("[a, c]", "[a]");
    let two = format!(
        "{two}, {}",
        two.replace("call:", "other:").replace("[a]", "[c]")
    );
    let hints_for = |requested: &str, rates: &str, flows: &str, step: &str| {
        let yaml = with_flows(STREAMS, flows, step);
        let yaml = yaml.replace(
            " contract: caller",
            &format!(" {requested}contract: caller"),
        );
        let yaml = yaml.replace("  caller: {", &format!("  caller: {{slice_rate: {rates}, "));
        let (_, hints) = Scenario::parse_with_hints(&yaml).unwrap_or_else(|it| panic!("{it:?}"));
        let about = hints
            .into_iter()
            .filter(|hint| hint.message.contains("`slice_rate`"));
        let kinds = about.map(|hint| hint.message.contains("together"));
        kinds.collect::<Vec<_>>()
    };
    let hints = |rates: &str, flows: &str, step: &str| {
        hints_for("requested_slices: [\"1\", \"2\"], ", rates, flows, step)
    };
    let (most, less) = ("{downlink: 4Mbps, uplink: 2Mbps}", "{downlink: 3Mbps}");
    let none: [bool; 0] = [];
    assert_eq!(
        hints(&format!("{{\"1\": {most}, \"2\": {less}}}"), &two, ""),
        none
    );
    assert_eq!(hints(&format!("{{\"1\": {less}}}"), &two, ""), none);
    let both = format!("{{\"1\": {less}, \"2\": {less}}}");
    assert_eq!(hints(&both, &two, ""), [true]);

    let step = |slice: &str, rate: &str| {
        let flow = CALL.replace("downlink: 2Mbps", rate);
        format!("s: {{at: 1s, who: pcf, do: change_policy, {slice}flows: {{{flow}}}}}")
    };
    let one = format!("{{\"1\": {less}}}");
    for (rates, slice, rate, expected) in [
        (&both, "", "downlink: 3Mbps", &[][..]),
        (&both, "", "downlink: 3001kbps", &[false]),
        (&one, "", "downlink: 4Mbps", &[]),
        (&one, "slice: \"1\", ", "downlink: 4Mbps", &[false]),
        (&one, "slice: \"2\", ", "downlink: 4Mbps", &[]),
    ] {
        assert_eq!(
            hints(rates, GAME, &step(slice, rate)),
            expected,
            "{rates} {slice}{rate}"
        );
    }

    // Nobody asks for slice 2, so all are in slice 1.
    let small = "{\"1\": {downlink: 1Mbps}}";
    assert_eq!(hints(small, CALL, ""), none);
    assert_eq!(hints_for("", small, CALL, ""), [false]);
    assert_eq!(hints_for("", &one, &two, ""), [true]);
    let much = step("", "downlink: 4Mbps");
    assert_eq!(hints_for("", &one, GAME, &much), [false]);
    // No phone with this contract sends the stream of the step.
    let of_others = group(
        "h",
        9,
        1,
        "open_session_after: 1s, traffic: {z: {every: 1s, uplink: {size: 1kB}}}",
    );
    let yaml = with_flows(STREAMS, GAME, &much.replace("[a, c]", "[z]"));
    let yaml = yaml.replace("  caller: {", &format!("  caller: {{slice_rate: {one}, "));
    let yaml = yaml.replace("groups: {", &format!("groups: {{{of_others}, "));
    let (_, hints) = Scenario::parse_with_hints(&yaml).unwrap_or_else(|it| panic!("{it:?}"));
    assert!(
        !hints
            .iter()
            .any(|hint| hint.message.contains("`slice_rate`")),
        "{hints:?}"
    );
}

/// Without a cell that gets full, the rate of a slice still decides who gets in.
#[test]
fn a_priority_can_matter_because_of_the_rate_of_a_slice() {
    let call = CALL.replace(
        "five_qi: 1",
        "five_qi: 1, admission_priority: 3, serving_priority: 5",
    );
    let yaml = with_flows(STREAMS, &call, "");
    let about = |yaml: &str| {
        let (_, hints) = Scenario::parse_with_hints(yaml).unwrap_or_else(|it| panic!("{it:?}"));
        let about = hints
            .iter()
            .filter(|hint| hint.message.contains("no cell ever gets full"));
        about.count()
    };
    assert_eq!(about(&yaml), 2);
    let slice = "  caller: {slice_rate: {\"1\": {downlink: 5Mbps}}, ";
    // Who goes first is still only about cells.
    assert_eq!(about(&yaml.replace("  caller: {", slice)), 1);
}

/// The scenario of [`with`], where the phones of a group send these streams and `caller` has these flows.
fn with_flows(streams: &str, flows: &str, timeline: &str) -> String {
    let group = group(
        "g",
        1,
        2,
        &format!("open_session_after: 1s, contract: caller, traffic: {{{streams}}}"),
    );
    let contract = format!("contracts:\n  caller: {{flows: {{{flows}}}}}\n");
    with(&group, timeline).replace("contracts:\n", &contract)
}

const STREAMS: &str = "a: {every: 1s, uplink: {size: 1kB}}, b: {every: 1s, uplink: {size: 1kB}}, \
                       c: {every: 1s, uplink: {size: 1kB}}";
const CALL: &str = "call: {streams: [a, c], five_qi: 1, guaranteed: {uplink: 1Mbps, downlink: 2Mbps}, \
                    highest: {uplink: 3Mbps, downlink: 4Mbps}}";
const GAME: &str = "game: {streams: [b], five_qi: 80}";

#[test]
fn a_contract_and_a_step_can_have_flows() {
    let step = format!(
        "s: {{at: 1s, who: pcf, do: change_policy, flows: {{{GAME}}}}}, \
                        t: {{at: 2s, for: 1s, who: pcf, do: change_policy, slice: \"2\", flows: {{{CALL}}}}}"
    );
    let yaml = with_flows(STREAMS, &format!("{CALL}, {GAME}"), &step);
    let scenario = parse(&yaml);
    let flows = &scenario.contracts["caller"].flows;
    let rates = flows["call"].rates.unwrap();
    let rates = [
        rates.guaranteed_uplink,
        rates.guaranteed_downlink,
        rates.maximum_uplink,
        rates.maximum_downlink,
    ];
    assert_eq!(rates.map(|rate| rate.get() / 1_000_000), [1, 2, 3, 4]);
    let streams: Vec<_> = flows["call"].streams.iter().map(Name::as_str).collect();
    assert_eq!(streams, ["a", "c"]);
    assert_eq!(
        (flows["call"].five_qi.get(), flows["game"].five_qi.get()),
        (1, 80)
    );
    assert_eq!(flows["game"].rates, None);
    let changes = scenario.timeline.values().map(|step| match &step.what {
        What::ChangeFlows(change) => (
            change.slice.map(rusty_core_types::Snssai::sst),
            change.flows.clone(),
        ),
        other => panic!("{other:?}"),
    });
    let of = |name: &str| BTreeMap::from([(name.parse::<Name>().unwrap(), flows[name].clone())]);
    let expected = [(None, of("game")), (Some(2), of("call"))];
    assert_eq!(changes.collect::<Vec<_>>(), expected);
    let hints = Scenario::parse_with_hints(&yaml).unwrap().1;
    assert!(
        !hints.iter().any(|hint| hint.message.contains("flow")),
        "{hints:?}"
    );
}

#[test]
fn a_step_with_flows_turns_the_rates_on() {
    let step = format!("s: {{at: 1s, who: pcf, do: change_policy, flows: {{{GAME}}}}}");
    let yaml = with(
        &group(
            "g",
            1,
            2,
            &format!("open_session_after: 1s, traffic: {{{STREAMS}}}"),
        ),
        &step,
    );
    let start = yaml.find("contracts:").unwrap();
    let end = yaml.find("profiles:").unwrap();
    let without = format!("{}{}", &yaml[..start], &yaml[end..]);
    let without = without.replace(", contract: fast", "");
    let without = without.replace("contract: {basic: 75%, fast: 25%}", "");
    assert!(parse(&without).enforces_rates());
}

#[test]
fn rejects_flows_that_cannot_be() {
    let flow = |keys: &str| with_flows(STREAMS, &format!("f: {{{keys}}}"), "");
    rejects(
        &flow("streams: [a, x], five_qi: 80"),
        &[("x", "no `traffic` has a stream named x")],
    );
    rejects(
        &flow("streams: [], five_qi: 80"),
        &[("[]", "a flow needs at least one stream")],
    );
    rejects(
        &flow("streams: [a, a], five_qi: 80"),
        &[(
            "a]",
            "a stream is in one flow only, and a is already on line 7",
        )],
    );
    rejects(
        &flow("streams: [a], five_qi: 80, highest: {uplink: 1Mbps, downlink: 1Mbps}"),
        &[(
            "{uplink",
            "5QI 80 has no guaranteed rate, so leave out `highest`",
        )],
    );
    rejects(
        &flow("streams: [a], five_qi: 1, highest: {uplink: 1Mbps}"),
        &[
            (
                "1,",
                "5QI 1 has a guaranteed rate, so it needs `guaranteed`",
            ),
            ("{uplink", "`highest` needs `uplink` and `downlink`"),
        ],
    );
    rejects(
        &flow(
            "streams: [a], five_qi: 1, guaranteed: {uplink: 1Mbps, downlink: 2Mbps}, highest: \
             {uplink: 1Mbps, downlink: 1Mbps}",
        ),
        &[(
            "{uplink: 1Mbps, downlink: 1Mbps}",
            "`highest` is less than `guaranteed`",
        )],
    );
    let two = "f: {streams: [a], five_qi: 80}, g: {streams: [b, a], five_qi: 7}";
    rejects(
        &with_flows(STREAMS, two, ""),
        &[(
            "a]",
            "a stream is in one flow only, and a is already on line 7",
        )],
    );
    rejects(
        &with_flows(STREAMS, "", ""),
        &[("{}", "`flows` holds at least one flow")],
    );
    let without_pcf = with_flows(STREAMS, GAME, "").replace(", pcf: {}", "");
    let message =
        "`flows` need the function that decides about them, so add `pcf: {}` to `network`";
    rejects(&without_pcf, &[("{game", message)]);

    let many = |count: u8| {
        let streams = (0..count).map(|it| format!("s{it}: {{every: 1s, uplink: {{size: 1kB}}}}"));
        let streams: Vec<_> = streams.collect();
        let names: Vec<_> = (0..count).map(|it| format!("s{it}")).collect();
        let flow = format!("f: {{streams: [{}], five_qi: 80}}", names.join(", "));
        with_flows(&streams.join(", "), &flow, "")
    };
    parse(&many(15));
    let message = "at most 15 streams of a data session can be in `flows`, and those of all contracts and steps count together";
    rejects(&many(16), &[("{s0", message)]);
}

#[test]
fn a_step_with_flows_leaves_the_rest_alone() {
    let step = |keys: &str| {
        let step = format!("s: {{at: 1s, who: pcf, do: change_policy, {keys}, flows: {{{GAME}}}}}");
        with_flows(STREAMS, CALL, &step)
    };
    let message = "`flows` leaves the ordinary flow of data sessions as it is, so it needs a step without \
                   `session_rate`, `five_qi` and `serving_priority`";
    rejects(&step("slice: \"1\", five_qi: 7"), &[("{game", message)]);
    let message = "`phone_rate` is about all data sessions of a phone, so it needs a step without \
                   `slice`, `session_rate`, `five_qi`, `serving_priority` and `flows`";
    rejects(
        &step("phone_rate: {uplink: 1Mbps}"),
        &[("{uplink", message)],
    );
    let yaml = with_flows(
        STREAMS,
        CALL,
        &format!("s: {{at: 1s, who: g, do: register, flows: {{{GAME}}}}}"),
    );
    rejects(
        &yaml,
        &[(
            "{game",
            "`flows` only belongs to `change_policy` and to contracts",
        )],
    );
}

/// Where a phone may use several slices, nobody knows which one it takes.
#[test]
fn says_which_flow_of_a_step_nobody_gets() {
    let step = |keys: &str| format!("s: {{at: 1s, who: pcf, do: change_policy, {keys}}}");
    let hints = |yaml: &str| {
        let hints = Scenario::parse_with_hints(yaml).unwrap().1;
        let hints = hints.into_iter().filter(|it| it.message.contains("flow"));
        hints.collect::<Vec<_>>()
    };
    let game = |slice: &str| step(&format!("{slice}flows: {{{GAME}}}"));
    assert_eq!(
        hints(&with_flows(STREAMS, CALL, &game("slice: \"2\", "))),
        []
    );
    let one_slice = |slice: &str| {
        let own = format!("open_session_after: 1s, traffic: {{{STREAMS}}}, slice: \"1\"");
        with(&group("g", 1, 2, &own), &game(slice))
    };
    assert_eq!(hints(&one_slice("")), []);
    assert_eq!(hints(&one_slice("slice: \"1\", ")), []);
    let yaml = one_slice("slice: \"2\", ");
    let message = "nobody gets the flow game, because no phone in slice 2 has one of its streams";
    points(&yaml, &hints(&yaml), &[("{streams: [b]", message)]);
    let unused = with_flows(
        "a: {every: 1s, uplink: {size: 1kB}}",
        "x: {streams: [a], five_qi: 80}",
        &game(""),
    );
    let profile =
        format!("profiles:\n  spare: {{open_session_after: 1s, traffic: {{{STREAMS}}}}}\n");
    let yaml = unused.replace("profiles:\n", &profile);
    let message = "nobody gets the flow game, because no phone has one of its streams";
    points(&yaml, &hints(&yaml), &[("{streams: [b]", message)]);
}

/// The place is in what is added, because the rest was right without it.
#[test]
fn flows_that_a_live_run_cannot_take_are_reported_where_they_are_added() {
    let streams =
        |range: std::ops::Range<u32>| range.map(|number| format!("s{number}")).collect::<Vec<_>>();
    let traffic = streams(0..16).join(": {every: 1s, uplink: {size: 1kB}}, ")
        + ": {every: 1s, uplink: {size: 1kB}}";
    let flow = |range| {
        format!(
            "f: {{streams: [{}], five_qi: 80}}",
            streams(range).join(", ")
        )
    };
    let yaml = with_flows(&traffic, &flow(0..10), "");
    let more = format!(
        "timeline:\n  s: {{at: 1s, who: pcf, do: change_policy, flows: {{{}}}}}",
        flow(10..16)
    );
    let found = |yaml: &str, piece: &str| {
        let open = OpenScenario::parse(yaml).unwrap();
        open.add(piece, Duration::from_secs(1)).err().unwrap()
    };
    let message = "at most 15 streams of a data session can be in `flows`, and those of all contracts and steps count together";
    points(&more, &found(&yaml, &more), &[("{f: {streams", message)]);

    let without_pcf = with(
        &group(
            "g",
            1,
            2,
            &format!("open_session_after: 1s, traffic: {{{STREAMS}}}"),
        ),
        "",
    )
    .replace(", pcf: {}", "");
    let contract = format!(
        "contracts: {{new: {{flows: {{{GAME}}}}}}}\nphones: {{n: {{supi: imsi-999700000007777, gnb: a}}}}"
    );
    let message = "`flows` need a `pcf`, but the run has none, and that cannot change";
    points(
        &contract,
        &found(&without_pcf, &contract),
        &[("{game", message)],
    );
}

#[test]
fn says_which_flow_nobody_gets() {
    let yaml = with_flows(STREAMS, CALL, "")
        .replace("  basic: {", &format!("  basic: {{flows: {{{GAME}}}, "));
    let yaml = yaml.replace(
        "imsi-999700000009998",
        "imsi-999700000009998, contract: basic",
    );
    let hints = Scenario::parse_with_hints(&yaml).unwrap().1;
    let message = "nobody gets the flow game, because no phone with the contract basic has one of its streams";
    let hints: Vec<_> = hints
        .into_iter()
        .filter(|it| it.message.contains("flow"))
        .collect();
    points(&yaml, &hints, &[("{streams: [b]", message)]);
}

/// The lowest number goes first in a full cell, and there are 127 (TS 23.501 §5.7.3.3).
#[test]
fn contracts_flows_and_steps_say_what_goes_first() {
    let priority = |level: Option<PriorityLevel>| level.map(PriorityLevel::get);
    let game = GAME.replace("five_qi: 80", "five_qi: 80, serving_priority: 127");
    assert_ne!(game, GAME);
    let step = "t: {at: 1s, who: pcf, do: change_policy, slice: \"1\", serving_priority: 1}";
    let yaml = with_flows(STREAMS, &game, step)
        .replace("  basic: {", "  basic: {five_qi: 6, serving_priority: 30, ");
    let (scenario, hints) = Scenario::parse_with_hints(&yaml).unwrap();
    let contract = &scenario.contracts["basic"];
    assert_eq!(contract.five_qi.unwrap().get(), 6);
    assert_eq!(priority(contract.serving_priority), Some(30));
    let caller = &scenario.contracts["caller"];
    assert_eq!((caller.five_qi, caller.serving_priority), (None, None));
    assert_eq!(priority(caller.flows["game"].serving_priority), Some(127));
    let What::ChangePolicy(change) = &scenario.timeline["t"].what else {
        panic!("another step");
    };
    assert_eq!((change.uplink, change.five_qi), (None, None));
    assert_eq!(priority(change.serving_priority), Some(1));

    // It says once that no cell can get full.
    let is_useless = |hints: &[Problem]| {
        let hints = hints
            .iter()
            .filter(|hint| hint.message.contains("no cell ever gets full"));
        hints.count()
    };
    assert_eq!(is_useless(&hints), 1);
    let limited = [
        yaml.replacen("gnbs: {", "limits: {cell: {uplink: 1Mbps}}\ngnbs: {", 1),
        yaml.replace(
            step,
            &format!("{step}, l: {{at: 1s, who: a, do: change_limits, downlink: 1Mbps}}"),
        ),
    ];
    for yaml in limited {
        let (_, hints) = Scenario::parse_with_hints(&yaml).unwrap_or_else(|it| panic!("{it:?}"));
        assert_eq!(is_useless(&hints), 0, "{hints:?}");
    }

    for (key, message) in [
        ("serving_priority: 0", "no priority 0, expected 1 to 127"),
        (
            "serving_priority: 128",
            "no priority 128, expected 1 to 127",
        ),
        ("five_qi: 1", "no 5QI 1 without a guaranteed rate"),
    ] {
        let yaml =
            with_flows(STREAMS, CALL, "").replace("  basic: {", &format!("  basic: {{{key}, "));
        let problems = Scenario::parse(&yaml).unwrap_err();
        assert!(problems[0].message.contains(message), "{problems:?}");
    }
}

/// Nobody would get such a flow.
#[test]
fn a_hint_says_that_no_cell_carries_a_guaranteed_rate() {
    let is_too_much = |limits: &str, step: &str| {
        let yaml = with_flows(STREAMS, CALL, step);
        let yaml = yaml.replacen("gnbs: {", &format!("{limits}gnbs: {{"), 1);
        let (_, hints) = Scenario::parse_with_hints(&yaml).unwrap_or_else(|it| panic!("{it:?}"));
        let mut hints = hints.iter();
        hints.any(|hint| hint.message.contains("no cell ever carries that much"))
    };
    let (small, large) = (
        "limits: {cell: {uplink: 10kbps}}\n",
        "limits: {cell: {uplink: 1Gbps, downlink: 1Gbps}}\n",
    );
    assert!(!is_too_much("", ""));
    assert!(is_too_much(small, ""));
    assert!(!is_too_much(large, ""));
    // For a while, it can.
    let step = |what: &str| format!("t: {{at: 1s, who: a, do: change_limits, {what}}}");
    assert!(!is_too_much(small, &step("uplink: 1Gbps")));
    assert!(!is_too_much(small, &step("uplink: none")));
    assert!(is_too_much(small, &step("uplink: 50%")));
    assert!(is_too_much(small, &step("downlink: 1Gbps")));
}

/// The lowest number gets in first, and there are 15 (TS 23.501 §5.7.2.2).
#[test]
fn contracts_and_flows_say_who_gets_in_first() {
    let priority = |level: Option<ArpPriority>| level.map(ArpPriority::get);
    let call = CALL.replace("five_qi: 1", "five_qi: 1, admission_priority: 15");
    assert_ne!(call, CALL);
    let yaml =
        with_flows(STREAMS, &call, "").replace("  basic: {", "  basic: {admission_priority: 1, ");
    let (scenario, hints) = Scenario::parse_with_hints(&yaml).unwrap();
    assert_eq!(
        priority(scenario.contracts["basic"].admission_priority),
        Some(1)
    );
    let caller = &scenario.contracts["caller"];
    assert_eq!(caller.admission_priority, None);
    assert_eq!(priority(caller.flows["call"].admission_priority), Some(15));

    let useless = |hints: Vec<Problem>, why: &str| {
        let hints = hints.into_iter().filter(|hint| hint.message.contains(why));
        hints.count()
    };
    assert_eq!(useless(hints, "no cell ever gets full"), 1);
    let limited = yaml.replacen("gnbs: {", "limits: {cell: {uplink: 1Mbps}}\ngnbs: {", 1);
    let (_, hints) = Scenario::parse_with_hints(&limited).unwrap();
    assert_eq!(useless(hints, "this changes nothing"), 0);
    let game =
        with_flows(STREAMS, GAME, "").replace("  basic: {", "  basic: {admission_priority: 1, ");
    let (_, hints) = Scenario::parse_with_hints(&game).unwrap();
    assert_eq!(useless(hints, "no flow has a guaranteed rate"), 1);

    let game = GAME.replace("five_qi: 80", "five_qi: 80, admission_priority: 3");
    let call = |priority: &str| {
        CALL.replace(
            "five_qi: 1",
            &format!("five_qi: 1, admission_priority: {priority}"),
        )
    };
    for (flows, message) in [
        (call("0"), "no priority 0, expected 1 to 15"),
        (call("16"), "no priority 16, expected 1 to 15"),
        (
            game,
            "5QI 80 has no guaranteed rate, so it always gets in. Leave out `admission_priority`",
        ),
    ] {
        let problems = Scenario::parse(&with_flows(STREAMS, &flows, "")).unwrap_err();
        assert!(problems[0].message.contains(message), "{problems:?}");
    }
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
        five_qi: None,
        serving_priority: None,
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
            "`slow_down` needs at least one of `session_rate`, `phone_rate`, `five_qi` and `serving_priority`",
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
        (
            "included: 1MB, then: halt",
            "`stop`, or what is different then, such as",
        ),
        (
            "included: 1MB, then: 5",
            "`stop`, or what is different then, such as",
        ),
        ("included: 1MB, then: {pay: {}}", "unknown field `pay`"),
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
    let only = "`amount` only belongs to `add_data` and `use_up_data`";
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

#[test]
fn after_the_data_a_phone_can_be_less_important() {
    let hints = |contract: &str, then: &str| {
        let data = format!("included: 1MB, then: {{slow_down: {{{then}}}}}");
        let yaml = with_data(&data, "", "").replace("  mixed: {contract", "  used: {contract");
        let yaml = yaml.replace(
            "data: {included: 1MB",
            &format!("{contract}data: {{included: 1MB"),
        );
        let (_, hints) = Scenario::parse_with_hints(&yaml).unwrap();
        let hints = hints.into_iter().map(|hint| hint.message);
        let hints: Vec<_> = hints.collect();
        let about_cells = hints
            .iter()
            .any(|hint| hint.contains("no cell ever gets full"));
        assert_eq!(
            about_cells,
            format!("{contract}{then}").contains("serving_priority")
        );
        hints
            .into_iter()
            .find(|hint| hint.contains("no later than before"))
    };
    let hint = |before: u8, after: u8| {
        Some(format!(
            "with this in `slow_down`, its traffic goes no later than before in a full cell, because its \
             `serving_priority` was {before} and is {after} then"
        ))
    };
    for (contract, then, expected) in [
        ("", "serving_priority: 100", None),
        ("", "serving_priority: 90", hint(90, 90)),
        ("", "serving_priority: 80", hint(90, 80)),
        ("", "five_qi: 8", hint(90, 80)),
        ("five_qi: 8, ", "five_qi: 9", None),
        ("five_qi: 8, ", "serving_priority: 85", None),
        // A priority of its own also counts for another 5QI.
        ("serving_priority: 50, ", "five_qi: 9", hint(50, 50)),
        (
            "serving_priority: 50, ",
            "five_qi: 9, serving_priority: 60",
            None,
        ),
    ] {
        assert_eq!(hints(contract, then), expected, "{contract}{then}");
    }
}
