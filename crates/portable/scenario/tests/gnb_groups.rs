//! Tests of groups of gNBs.

use rusty_core_radio::Position;
use rusty_core_scenario::{Growth, Name, OpenScenario, Scenario};

/// One gNB in a town, and five in two rows at a stadium.
const NETWORK: &str = r#"format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_macro}
gnbs:
  town: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}}
gnb_groups:
  masts: {count: 5, first_id: 0000ff/24, tracking_area: "000002", grid: {from: {x: -100, y: 50}, spacing: 200, columns: 3}}
phones: {}
groups:
  fans: {count: 7, first_supi: imsi-999700000000001, gnbs: [masts, town], area: {from: {x: 0, y: 0}, to: {x: 100, y: 100}}}
timeline:
  arrive: {at: 0s, who: fans, do: register}
capture: {interfaces: []}
stop: {at: 10s}
"#;

fn edited(edits: &[(&str, &str)]) -> String {
    edits.iter().fold(NETWORK.to_owned(), |yaml, (from, to)| {
        assert!(yaml.contains(from), "{from}");
        yaml.replacen(from, to, 1)
    })
}

fn problems(edits: &[(&str, &str)]) -> Vec<(u64, String)> {
    let found = Scenario::parse(&edited(edits)).expect_err("this is wrong");
    let found = found.into_iter();
    found
        .map(|problem| (problem.line, problem.message))
        .collect()
}

/// Phones can use two gNBs of a group, which have a channel together.
#[test]
fn phones_can_use_two_gnbs_of_a_group() {
    let channel = ("count: 5", "count: 5, channel: 650000");
    let both = ("gnbs: [masts, town]", "gnbs: [masts], two_gnbs: 100%");
    let scenario = Scenario::parse(&edited(&[channel, both])).expect("valid");
    let channels = scenario
        .gnbs
        .values()
        .map(|gnb| gnb.site.expect("a place").channel);
    assert_eq!(
        channels.collect::<Vec<_>>(),
        [vec![Some(650_000); 5], vec![None]].concat()
    );
    // The name of the group says all that is wrong, once.
    let alone = ("columns: 3}", "columns: 3}, xn: []");
    let message = "these phones can use only one gNB, because `xn` of the others does not connect any two of them";
    assert_eq!(problems(&[both, alone]), [(11, message.to_owned())]);
    let outside = ("count: 5", "count: 5, channel: 99999");
    let message = "the channel must be 100000 to 875000";
    assert_eq!(problems(&[outside]), [(8, message.to_owned())]);
}

fn with_step(step: &str) -> String {
    let steps = format!("timeline:\n  extra: {step}\n");
    edited(&[("timeline:\n", &steps)])
}

#[test]
fn a_group_is_as_many_gnbs_in_rows() {
    let scenario = Scenario::parse(NETWORK).expect("valid");
    let names: Vec<_> = scenario.gnbs.keys().map(Name::as_str).collect();
    assert_eq!(
        names,
        [
            "masts-1", "masts-2", "masts-3", "masts-4", "masts-5", "town"
        ]
    );
    let gnbs = scenario.gnbs.values().map(|gnb| {
        let Position { x, y } = gnb.site.expect("a place").position;
        (gnb.id.to_string(), x / 100, y / 100)
    });
    let places = [
        (-100, 50),
        (100, 50),
        (300, 50),
        (-100, 250),
        (100, 250),
        (0, 0),
    ];
    let ids = [
        "0000FF/24",
        "000100/24",
        "000101/24",
        "000102/24",
        "000103/24",
        "000001/24",
    ];
    let expected = ids
        .iter()
        .zip(places)
        .map(|(id, (x, y))| ((*id).to_owned(), x, y));
    assert_eq!(gnbs.collect::<Vec<_>>(), expected.collect::<Vec<_>>());
    let listed: Vec<_> = scenario.groups[&"fans".parse::<Name>().unwrap()]
        .gnbs
        .iter()
        .map(Name::as_str)
        .collect();
    assert_eq!(
        listed,
        [
            "masts-1", "masts-2", "masts-3", "masts-4", "masts-5", "town"
        ]
    );
    // Without `gnb_groups`, the hash of a scenario stays as it was.
    let json = serde_json::to_string(&scenario).unwrap();
    assert!(json.contains("gnb_groups"));
    let none = edited(&[
        ("gnb_groups:\n  masts:", "gnb_groups: {}\nprofiles: {}\n#"),
        ("[masts, town]", "[town]"),
    ]);
    let json = serde_json::to_string(&Scenario::parse(&none).expect("valid")).unwrap();
    assert!(!json.contains("gnb_groups"));
}

#[test]
fn phones_can_rest_at_each_gnb_of_a_group() {
    let rests = edited(&[
        ("count: 5", "count: 5, rest_after: 2s"),
        ("slices: [\"1\"]", "slices: [\"1\"], report_rests: true"),
    ]);
    let scenario = Scenario::parse(&rests).expect("valid");
    let rest_after = |gnb: &str| scenario.gnbs[gnb].rest_after;
    assert_eq!(
        rest_after("masts-5"),
        Some(std::time::Duration::from_secs(2))
    );
    assert_eq!(rest_after("town"), None);
}

#[test]
fn a_single_phone_can_use_all_gnbs_of_a_group() {
    let phone =
        "phones: {a: {supi: imsi-999700000000100, gnbs: [masts, town], position: {x: 0, y: 0}}}";
    let scenario = Scenario::parse(&edited(&[("phones: {}", phone)])).expect("valid");
    let gnbs = |name: &str| scenario.groups[&name.parse::<Name>().unwrap()].gnbs.clone();
    assert_eq!(gnbs("a"), gnbs("fans"));
}

fn step_with_sessions(step: &str) -> String {
    with_step(step).replace("fans: {", "fans: {open_session_after: 1s, ")
}

/// Also those for whose gNB a step looks.
#[test]
fn steps_name_a_group_or_its_members() {
    for step in [
        "{at: 1s, who: masts, do: restart, gap: 1s}",
        "{at: 1s, who: [masts, town], do: disconnect}",
        "{at: 1s, who: masts-5, do: restart}",
        "{at: 1s, who: {of: masts, count: 2}, do: restart}",
        "{at: 1s, who: {of: masts, share: \"40%\"}, do: restart}",
        "{at: 1s, who: {at_gnb: masts}, do: ping}",
        "{at: 1s, who: fans, do: hand_over, to: masts-2}",
        "{when: {kind: sent, node: masts, peer: masts, interface: xn}, who: amf, do: restart, optional: true}",
    ] {
        let found = Scenario::parse(&step_with_sessions(step));
        assert!(found.is_ok(), "{step}: {found:?}");
    }
    for (step, message) in [
        (
            "{at: 1s, who: masts-6, do: restart}",
            "masts-6 is no gNB or core function, so it cannot restart",
        ),
        (
            "{at: 1s, who: {of: masts, count: 6}, do: restart}",
            "there are only 5 to choose from",
        ),
        (
            "{at: 1s, who: [masts-2, masts], do: restart}",
            "masts-2 is in one of these groups already",
        ),
        (
            "{at: 1s, for: 1s, who: {interface: n2, to: masts}, do: drop}",
            "masts is a group of gNBs, so write one of them, such as masts-1",
        ),
        (
            "{at: 1s, who: masts, do: register}",
            "masts is no phone or group of phones",
        ),
        (
            "{at: 1s, who: fans, do: hand_over, to: masts}",
            "masts is a group of gNBs, so write one of them, such as masts-1",
        ),
    ] {
        let found = Scenario::parse(&step_with_sessions(step)).expect_err(step);
        let found: Vec<_> = found
            .iter()
            .map(|problem| problem.message.as_str())
            .collect();
        assert_eq!(found, [message], "{step}");
    }
}

/// What to put for what in [`NETWORK`], and on which line which message says that it is wrong.
const WRONG: &[(&str, &str, u64, &str)] = &[
    ("count: 5", "count: 0", 8, "a group needs at least one gNB"),
    (
        "count: 5",
        "count: 1001",
        8,
        "all groups together have at most 1000 gNBs",
    ),
    (
        "0000ff/24",
        "fffffd/24",
        8,
        "there are too few gNB IDs of 24 bits after this one for all gNBs",
    ),
    (
        "0000ff/24",
        "000000/24",
        8,
        "gNB ID 000001/24 of masts-2 is already used on line 6",
    ),
    (
        "000002",
        "000000",
        8,
        "000000 is reserved and cannot be the code of a tracking area",
    ),
    (
        ", grid: {from: {x: -100, y: 50}, spacing: 200, columns: 3}",
        "",
        8,
        "with the section `radio`, every group of gNBs needs the key `grid`",
    ),
    (
        "spacing: 200",
        "spacing: 0",
        8,
        "`spacing` has to be more than zero",
    ),
    (
        "columns: 3",
        "columns: 1001",
        8,
        "`columns` can be at most 1000",
    ),
    (
        "count: 5, first_id: 0000ff/24, tracking_area: \"000002\", grid: {from: {x: -100, y: 50}, spacing: 200",
        "count: 1, first_id: 0000ff/24, tracking_area: \"000002\", grid: {from: {x: -100, y: 50}, spacing: 200001",
        8,
        "`spacing` can be at most 200000",
    ),
    (
        "timeline:\n",
        "timeline:\n  c: {at: 1s, who: masts, do: change_limits, phones: 3}\n",
        13,
        "masts is a group of gNBs, so write one of them, such as masts-1",
    ),
    (
        "columns: 3",
        "columns: 0",
        8,
        "`columns` has to be more than zero",
    ),
    (
        "spacing: 200",
        "spacing: 99999",
        8,
        "some of these gNBs are more than 100000 meters from the origin",
    ),
    (
        "columns: 3}",
        "columns: 3}, inactivity_timer: 1ms",
        8,
        "`inactivity_timer` has to be at least `1s`",
    ),
    (
        "columns: 3}",
        "columns: 3}, inactivity_timer: 5s, rest_after: 5s",
        8,
        "`rest_after` has to be less than the `inactivity_timer`",
    ),
    (
        "  town:",
        "  masts-3:",
        8,
        "this group has a gNB called masts-3, like the one on line 6",
    ),
    (
        "[masts, town]",
        "[town, masts, masts-3]",
        11,
        "masts-3 is already on line 11",
    ),
    (
        "[masts, town]",
        "[masts, town, masts]",
        11,
        "masts-1 is already on line 11",
    ),
    (
        "[masts, town]",
        "[mast, town]",
        11,
        "there is no gNB named mast",
    ),
    (
        "phones: {}",
        "phones: {a: {supi: imsi-999700000000100, gnb: masts}}",
        9,
        "masts is a group of gNBs, so write one of them, such as masts-1",
    ),
    (
        "phones: {}",
        "phones: {a: {supi: imsi-999700000000100, gnb: masts, position: {x: 0, y: 0}}}",
        9,
        "masts is a group of gNBs, so write one of them, such as masts-1",
    ),
    (
        "phones: {}",
        "phones: {masts: {supi: imsi-999700000000100, gnb: town}}",
        8,
        "this group of gNBs and something else are both called masts",
    ),
    (
        "phones: {}",
        "phones: {masts-4: {supi: imsi-999700000000100, gnb: town}}",
        8,
        "this gNB and something else are both called masts-4",
    ),
    (
        "slices: [\"1\"]",
        "slices: [\"1\"], upfs: {upf: {gnbs: [town]}}",
        8,
        "no UPF reaches masts-1, so add it to `gnbs` of one",
    ),
    (
        "slices: [\"1\"]",
        "slices: [\"1\"], upfs: {upf: {gnbs: [town], upfs: [e]}, e: {gnbs: [masts], servers: []}}",
        8,
        "masts-1 gets to a server only through a second UPF, and the core cannot send packets from \
         one UPF to another yet",
    ),
    (
        "  masts:",
        "  fans:",
        8,
        "this gNB is called fans-1, like a phone in the group fans",
    ),
    (
        "  masts: {",
        "  masts: {xn: [masts, town, masts-2], ",
        8,
        "masts-2 is already on line 8",
    ),
    (
        "  town: {",
        "  town: {xn: [], id: 000009/24, tracking_area: \"000001\", position: {x: 9, y: 0}}\n  other: {xn: [masts, town], ",
        7,
        "no group with `area` or `points` has both other and masts-1, so they need no connection",
    ),
    (
        "  masts: {",
        "  masts: {xn: [nowhere], ",
        8,
        "there is no gNB named nowhere",
    ),
];

/// Each is reported once, not for each gNB.
#[test]
fn rejects_groups_that_cannot_be() {
    for &(from, to, line, message) in WRONG {
        let found = problems(&[(from, to)]);
        let first = found
            .first()
            .map(|(line, message)| (*line, message.as_str()));
        assert_eq!(first, Some((line, message)), "{to}");
        let same = found.iter().filter(|(_, other)| other == message);
        assert_eq!(same.count(), 1, "{to}: {found:?}");
    }
    let found = problems(&[("radio: {environment: urban_macro}\n", "")]);
    assert!(
        found.contains(&(7, "`grid` needs the section `radio`".to_owned())),
        "{found:?}"
    );
}

#[test]
fn groups_count_with_all_their_gnbs() {
    let size = Scenario::size(NETWORK).unwrap();
    assert_eq!((size.gnbs, size.listed_gnbs), (6, 6));
    assert_eq!(size.neighbors, 6 * 6);
    let upfs = edited(&[(
        "slices: [\"1\"]",
        "slices: [\"1\"], upfs: {a: {gnbs: [masts], servers: []}, b: {servers: []}}",
    )]);
    assert_eq!(Scenario::size(&upfs).unwrap().listed_gnbs, 6 + 5 + 6);
    let piece = "groups: {more: {count: 1, first_supi: imsi-999700000000100, gnbs: [masts], area: {from: {x: 0, y: 0}, to: {x: 1, y: 1}}}}\ncopies: {copy: {of: fans, count: 2}}";
    let grown = Growth::start(NETWORK).unwrap().with(piece).unwrap();
    assert_eq!(grown.size().listed_gnbs, 6 + 5 + 6);
    let steps = with_step("{at: 1s, who: masts, do: restart, every: 1s, times: 4}");
    let phone_steps = |yaml: &str| Scenario::size(yaml).unwrap().phone_steps;
    assert_eq!(phone_steps(&steps), phone_steps(NETWORK) + 5 * 4);

    let open = OpenScenario::parse(NETWORK).unwrap_or_else(|_| panic!());
    let added = open.add(piece, std::time::Duration::from_secs(1));
    let grown = added
        .unwrap_or_else(|problems| panic!("{problems:?}"))
        .grown
        .scenario();
    let listed = |group: &str| grown.groups[&group.parse::<Name>().unwrap()].gnbs.len();
    assert_eq!((listed("more"), listed("copy")), (5, 6));
}

/// Also with the most gNBs there can be. Looking through a list for each pair of them would take minutes.
#[test]
fn a_group_says_to_whom_it_is_connected() {
    let xn = |list: &str| {
        let with = format!("  masts: {{xn: {list}, ");
        let scenario = Scenario::parse(&edited(&[("  masts: {", &with)])).expect("valid");
        let xn = scenario.gnbs["masts-2"].xn.clone();
        xn.map(|others| others.iter().map(ToString::to_string).collect::<Vec<_>>())
    };
    assert_eq!(xn("[]"), Some(vec![]));
    assert_eq!(xn("[town]"), Some(vec!["town".to_owned()]));
    let others = ["masts-1", "masts-3", "masts-4", "masts-5"].map(str::to_owned);
    assert_eq!(xn("[masts]"), Some(others.to_vec()));
    // As without the key.
    assert_eq!(xn("[town, masts]"), None);

    let many = [("  masts: {count: 5", "  masts: {xn: [masts], count: 1000")];
    let many = edited(&many);
    assert_eq!(
        Scenario::size(&many).unwrap().listed_gnbs,
        1001 + 1000 * 1000
    );
    Scenario::parse(&many).expect("valid");
}

/// Phones may use only some gNBs of a group. A name is wrong only if nobody goes anywhere there.
#[test]
fn the_name_of_a_group_means_those_that_need_a_connection() {
    let some = "gnbs: [masts-1, masts-2, town]";
    let xn = |xn: &str| format!("tracking_area: \"000002\", xn: {xn}");
    for (wanted, town) in [("[masts]", false), ("[masts, town]", true)] {
        let edits = [
            ("gnbs: [masts, town]", some),
            ("tracking_area: \"000002\"", &xn(wanted)),
        ];
        let scenario = Scenario::parse(&edited(&edits)).expect("valid");
        let neighbors = scenario.neighbors();
        let of = |name: &str| {
            let name: Name = name.parse().expect("a name");
            let of = neighbors.of(&name);
            of.map(|(other, has_xn)| (other.to_string(), has_xn))
                .collect::<Vec<_>>()
        };
        let named = |name: &str, has_xn| (name.to_owned(), has_xn);
        assert_eq!(of("masts-1"), [named("masts-2", true), named("town", town)]);
        assert_eq!(of("masts-3"), []);
    }
    let edits = [
        ("gnbs: [masts, town]", "gnbs: [masts-1, town]"),
        ("tracking_area: \"000002\"", &xn("[masts, town]")),
    ];
    let message =
        "no group with `area` or `points` has both masts-1 and masts-2, so they need no connection";
    assert_eq!(problems(&edits), [(8, message.to_owned())]);
}

/// Whether the other one wants it too only matters for those that need a connection.
#[test]
fn both_sides_have_to_name_only_those_that_need_a_connection() {
    let town = |others: &str| {
        let xn = format!("position: {{x: 0, y: 0}}, xn: {others}");
        edited(&[
            ("gnbs: [masts, town]", "gnbs: [masts-1, masts-2, town]"),
            (
                "tracking_area: \"000002\"",
                "tracking_area: \"000002\", xn: [masts, town]",
            ),
            ("position: {x: 0, y: 0}", &xn),
        ])
    };
    for others in ["[masts-1, masts-2]", "[masts]"] {
        assert_eq!(Scenario::parse(&town(others)).err(), None, "{others}");
    }
    let found = Scenario::parse(&town("[masts-1]")).expect_err("one is missing");
    let found: Vec<_> = found.iter().map(|it| it.message.as_str()).collect();
    let message = "both gNBs have to want the connection, but town does not name masts-2";
    assert_eq!(found, [message]);
}

/// Each of many groups can have all gNBs. This takes about 2 s, and minutes if each gNB goes
/// through all of them again.
#[test]
fn neighbors_of_many_groups_are_found_quickly() {
    let group = |number| {
        format!(
            "  g{number}: {{count: 1, first_supi: imsi-9997000001{number:05}, gnbs: [masts], area: {{from: {{x: 0, y: 0}}, to: {{x: 100, y: 100}}}}}}"
        )
    };
    let groups = (0..300).map(group).collect::<Vec<_>>().join("\n");
    let yaml = edited(&[
        ("count: 5", "count: 999"),
        ("columns: 3", "columns: 30"),
        (
            "tracking_area: \"000002\"",
            "tracking_area: \"000002\", xn: []",
        ),
        ("groups:\n  fans", &format!("groups:\n{groups}\n  fans")),
    ]);
    let scenario = Scenario::parse(&yaml).expect("valid");
    let neighbors = scenario.neighbors();
    let pairs = scenario.gnbs.keys().map(|name| neighbors.of(name).count());
    assert_eq!(pairs.sum::<usize>(), 1000 * 999);
}

#[test]
fn a_long_list_is_refused_before_each_gnb_gets_a_copy() {
    let list = vec!["integrity"; 1000].join(", ");
    let group = format!(
        "first_id: 000101/22, inactivity_timer: 1ms, cannot_protect: [{list}], tracking_area"
    );

    let found = problems(&[
        ("count: 5", "count: 900"),
        ("first_id: 0000ff/24, tracking_area", &group),
    ]);

    // The timer is too short as well, but only the gNBs themselves are checked for that.
    assert_eq!(found.len(), 999);
    let place = "this protection is already on line 8";
    assert!(
        found.iter().all(|(_, message)| message.starts_with(place)),
        "{:?}",
        found.first()
    );
}

#[test]
fn each_gnb_of_a_group_has_its_limits() {
    let with = |limits: &str| edited(&[("count: 5", &format!("count: 5, limits: {limits}"))]);
    let scenario = Scenario::parse(&with("{cell: {phones: 2}}")).expect("valid");
    let phones = |gnb: &str| scenario.gnbs[gnb].limits.as_ref()?.cell.phones;
    assert_eq!(phones("masts-1"), Some(2));
    assert_eq!(phones("masts-5"), Some(2));
    assert_eq!(phones("town"), None);

    // What is wrong is said once, also if two things are.
    for (limits, mistakes) in [("{cell: {queue: 1MB}}", 1), ("{cell: {queue: 1kB}}", 2)] {
        let found = Scenario::parse(&with(limits)).expect_err("wrong");
        assert_eq!(found.len(), mistakes, "{found:?}");
    }
}

/// Phones of ten groups can move between a thousand gNBs, which all twenty UPFs reach. Comparing each pair
/// of them would take a minute.
#[test]
fn whether_phones_leave_their_upf_is_found_out_quickly() {
    let upfs: Vec<_> = (0..20)
        .map(|n| format!("u{n}: {{gnbs: [masts, town]}}"))
        .collect();
    let groups = (1..=10).map(|n| {
        format!(
            "  g{n}: {{count: 1, first_supi: imsi-9997000000001{n:02}, gnbs: [masts], open_session_after: 1s, \
             mobility: {{model: random_waypoint, speed: 5km/h}}, area: {{from: {{x: 0, y: 0}}, to: {{x: 9, y: 9}}}}}}\n"
        )
    });
    let yaml = edited(&[
        (
            "plmn: 999-70",
            &format!("plmn: 999-70, upfs: {{{}}}", upfs.join(", ")),
        ),
        ("count: 5", "xn: [], count: 1000"),
        ("gnbs: [masts, town]", "gnbs: [masts]"),
        (
            "\ngroups:\n",
            &format!("\ngroups:\n{}", groups.collect::<Vec<_>>().concat()),
        ),
    ]);
    let (_, hints) = Scenario::parse_with_hints(&yaml).expect("valid");
    assert_eq!(hints.len(), 0);
}

/// Before each gNB of a group gets a copy of its list.
#[test]
fn each_wrong_name_of_a_long_list_is_said_once() {
    let names: Vec<_> = (0..500)
        .map(|number| format!("q{}", number % 300))
        .collect();
    let group = format!("count: 900, xn: [{}, masts, masts]", names.join(", "));
    let found = problems(&[("count: 5", &group)]);
    let count = |part: &str| found.iter().filter(|(_, it)| it.contains(part)).count();
    assert_eq!(count("there is no gNB named q"), 300);
    assert_eq!(count(" is already on line 8"), 201);
    assert_eq!(found.len(), 501, "{found:?}");
}

/// What is wrong with a group does not hide what else is wrong, but it is not said in two ways.
#[test]
fn everything_wrong_is_said_at_once() {
    let edits = [
        ("0000ff/24", "000000/24"),
        (
            "phones: {}",
            "phones: {a: {supi: imsi-999700000000100, gnb: nope}}",
        ),
        ("[masts, town]", "[town, masts, masts-3]"),
        ("who: fans", "who: nobody"),
    ];
    let expected = [
        (8, "gNB ID 000001/24 of masts-2 is already used on line 6"),
        (9, "there is no gNB named nope"),
        (11, "masts-3 is already on line 11"),
        (13, "there is no phone or group named nobody"),
    ];
    let found = problems(&edits);
    let found: Vec<_> = (found.iter())
        .map(|(line, it)| (*line, it.as_str()))
        .collect();
    assert_eq!(found, expected);
}

/// The same word is for phones and for gNBs.
#[test]
fn switches_gnbs_on_and_off() {
    let what = |step: &str| {
        let scenario =
            Scenario::parse(&with_step(step)).unwrap_or_else(|error| panic!("{error:?}"));
        let steps = scenario.timeline.into_iter();
        let mut steps = steps.filter(|(name, _)| name.as_str() != "arrive");
        let step = steps.next().expect("the new step").1;
        assert!(!step.fault && !step.interferes());
        format!("{:?}", step.what)
    };
    for (who, is_for_gnbs) in [
        ("masts", true),
        ("masts-2", true),
        ("[town, masts]", true),
        ("{of: masts, count: 2}", true),
        ("fans", false),
        ("fans-1", false),
        ("{at_gnb: masts}", false),
    ] {
        let off = what(&format!("{{at: 1s, who: {who}, do: switch_off}}"));
        assert_eq!(off.starts_with("SwitchOff"), is_for_gnbs, "{who}: {off}");
    }
    assert!(what("{at: 1s, for: 1s, who: masts, do: switch_off}").starts_with("SwitchOff"));
    assert!(what("{at: 1s, for: 1s, who: town, do: switch_on}").starts_with("SwitchOn"));
    for (step, message) in [
        (
            "{at: 1s, who: [masts, fans], do: switch_off}",
            "there is no gNB named fans",
        ),
        (
            "{at: 1s, who: [masts, towm], do: switch_off}",
            "there is no gNB named towm",
        ),
        (
            "{at: 1s, who: [towm, masts], do: switch_off}",
            "there is no phone, gNB or group named towm",
        ),
        (
            "{at: 1s, who: amf, do: switch_off}",
            "there is no phone, gNB or group named amf",
        ),
        (
            "{at: 1s, who: fans, do: switch_on}",
            "there is no gNB named fans",
        ),
        (
            "{at: 1s, for: 1s, who: fans, do: switch_off}",
            "`for` only belongs to `vanish`, `change_traffic`, `fail`, `disconnect`, `weaken`, `switch_on` and `switch_off` of gNBs, \
             `drop`, `delay`, `change`, `duplicate`, `withdraw_slice`, `change_policy` and `change_limits`",
        ),
    ] {
        let found = Scenario::parse(&with_step(step)).expect_err(step);
        let found: Vec<_> = found.iter().map(|it| it.message.as_str()).collect();
        assert_eq!(found, [message], "{step}");
    }

    let off = edited(&[
        ("  masts: {", "  masts: {on_at_start: false, "),
        ("  town: {", "  town: {on_at_start: true, "),
    ]);
    let off = Scenario::parse(&off).expect("valid");
    assert!(off.gnbs["masts-3"].off_at_start && !off.gnbs["town"].off_at_start);
}
