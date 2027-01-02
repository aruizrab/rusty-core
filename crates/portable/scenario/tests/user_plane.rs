//! Tests of networks with several UPFs and servers.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_scenario::{Action, Scenario, What};

/// Two gNBs with a phone each, a group on both, and a moving one.
const NETWORK: &str = r#"
format: 2
seed: 1
network:
  plmn: 999-70
  slices: ["1"]
gnbs:
  west: {id: "000001/24", tracking_area: "000001"}
  east: {id: "000002/24", tracking_area: "000001"}
phones:
  ann: {supi: imsi-999700000000001, gnb: west}
  bob: {supi: imsi-999700000000002, gnb: east}
groups:
  many: {count: 4, first_supi: imsi-999700000000011, gnbs: [west, east]}
timeline:
  start: {at: 1s, who: ann, do: register}
capture: {interfaces: []}
stop: {at: 60s}
"#;

/// The network with these lines in the section `network`, and these steps.
fn network(lines: &str, steps: &[&str]) -> String {
    let lines = lines.lines().map(|line| format!("  {line}\n"));
    let steps = steps.iter().map(|step| format!("  {step}\n"));
    let steps = format!("\ntimeline:\n{}", steps.collect::<String>());
    NETWORK
        .replacen("gnbs:\n", &(lines.collect::<String>() + "gnbs:\n"), 1)
        .replacen("\ntimeline:\n", &steps, 1)
}

/// Two UPFs: one in the center, and one near a gNB and a server.
const TWO: &str = "upfs:
  central: {servers: [internet]}
  edge: {gnbs: [west]}
servers:
  cache: {}";

fn parse(yaml: &str) -> Scenario {
    Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?} in {yaml}"))
}

/// The problems, each with the text from its place to the end of the line.
fn problems(yaml: &str) -> Vec<(String, String)> {
    let found = Scenario::parse(yaml).expect_err(yaml).into_iter();
    let found = found.map(|problem| {
        let line = usize::try_from(problem.line).unwrap() - 1;
        let column = usize::try_from(problem.column).unwrap() - 1;
        let at = yaml.lines().nth(line).unwrap().get(column..).unwrap();
        (at.to_owned(), problem.message)
    });
    found.collect()
}

#[track_caller]
fn rejects(yaml: &str, expected: &[(&str, &str)]) {
    let found = problems(yaml);
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for ((at, message), (expected_at, expected_message)) in found.iter().zip(expected) {
        assert!(at.starts_with(expected_at), "{message} points at {at:?}");
        assert_eq!(message, expected_message);
    }
}

fn json(scenario: &Scenario) -> serde_json::Value {
    serde_json::to_value(scenario).unwrap()
}

#[test]
fn upfs_say_what_they_reach() {
    let scenario = parse(&network(
        &TWO.replace("[west]", "[west], upfs: [central]"),
        &[],
    ));
    let network = &json(&scenario)["network"];
    let expected = serde_json::json!({
        "central": {"gnbs": ["east", "west"], "servers": ["internet"], "upfs": ["edge"]},
        "edge": {"gnbs": ["west"], "servers": ["cache", "internet"], "upfs": ["central"]},
    });
    assert_eq!(network["upfs"], expected);
    assert_eq!(network["servers"], serde_json::json!(["cache"]));
}

/// Datasets of files without UPFs stay the same, so nothing about them may be in what is hashed.
#[test]
fn a_network_without_upfs_says_nothing_about_them() {
    let steps = ["p: {at: 2s, who: ann, do: ping}"];
    let scenario = parse(&network("", &steps));
    let json = json(&scenario);
    assert!(json["network"].get("upfs").is_none());
    assert!(json["network"].get("servers").is_none());
    assert!(!json.to_string().contains("server"), "{json}");
}

#[test]
fn spelling_out_a_default_changes_nothing() {
    let hash = |lines: &str, steps: &[&str]| parse(&network(lines, steps)).hash();
    let usual = hash("", &["p: {at: 2s, who: ann, do: ping}"]);
    for (upfs, step) in [
        ("upfs: {upf: {}}", "do: ping"),
        ("upfs: {upf: {gnbs: [east, west]}}", "do: ping"),
        ("upfs: {upf: {servers: [internet], upfs: []}}", "do: ping"),
        ("upfs: {upf: {slices: [\"1\"], weight: 5}}", "do: ping"),
        ("upfs: {upf: {}}\nupf_choice: weighted", "do: ping"),
        ("", "do: ping, server: internet"),
        ("servers: {}", "do: ping"),
    ] {
        let step = format!("p: {{at: 2s, who: ann, {step}}}");
        assert_eq!(hash(upfs, &[&step]), usual, "{upfs} {step}");
    }
    let two = hash("upfs: {a: {}, b: {}}", &[]);
    for same in [
        "upfs: {a: {weight: 1}, b: {slices: [\"1\"]}}",
        "upfs: {a: {}, b: {}}\nupf_choice: nearest",
    ] {
        assert_eq!(hash(same, &[]), two, "{same}");
    }
    assert_eq!(
        hash("upfs: {a: {weight: 5}}", &[]),
        hash("upfs: {a: {}}", &[])
    );
    let one_side = hash("upfs: {a: {upfs: [b]}, b: {}}", &[]);
    assert_eq!(hash("upfs: {a: {}, b: {upfs: [a]}}", &[]), one_side);
    assert_eq!(
        hash("upfs: {a: {upfs: [b]}, b: {upfs: [a]}}", &[]),
        one_side
    );
}

#[test]
fn every_difference_changes_the_hash() {
    let step = "p: {at: 2s, who: ann, do: ping}";
    let near = "p: {at: 2s, who: ann, do: ping, server: cache}";
    let all = [
        ("", step),
        ("servers: {cache: {}}", step),
        ("servers: {cache: {}}", near),
        ("upfs: {a: {}, b: {}}", step),
        ("upfs: {a: {}, b: {weight: 0}}", step),
        ("upfs: {a: {}, b: {weight: 2}}", step),
        ("upfs: {a: {}, b: {}}\nupf_choice: weighted", step),
        ("upfs: {other: {}}", step),
        ("upfs: {upf: {}, other: {}}", step),
        ("upfs: {upf: {}, other: {gnbs: [west]}}", step),
        ("upfs: {upf: {}, other: {upfs: [upf]}}", step),
        ("upfs: {upf: {}, other: {servers: [], upfs: [upf]}}", step),
        (TWO, step),
    ];
    let hashes = all.map(|(lines, step)| parse(&network(lines, &[step])).hash());
    let different: rusty_core_types::collections::BTreeSet<_> = hashes.iter().collect();
    assert_eq!(different.len(), all.len());
}

#[test]
fn refuses_what_is_not_there() {
    let lines = "upfs:
  a: {gnbs: [west, north, west], servers: [internet, shop], upfs: [a, c, b, b]}
  b: {}";
    rejects(
        &network(lines, &[]),
        &[
            ("north", "there is no gNB named north"),
            ("west]", "west is already on line 8"),
            ("shop", "there is no server named shop"),
            ("a, c", "a UPF has no connection to itself"),
            ("c, b", "there is no UPF named c"),
            ("b]", "b is already on line 8"),
        ],
    );
}

#[test]
fn a_network_needs_a_upf() {
    let message = "a network needs a UPF, so leave out the key `upfs` for the usual one";
    rejects(&network("upfs: {}", &[]), &[("{}", message)]);
}

#[test]
fn every_gnb_needs_a_upf_and_every_upf_a_way_out() {
    let message = "no UPF reaches east, so add it to `gnbs` of one";
    rejects(
        &network("upfs: {a: {gnbs: [west]}, b: {gnbs: []}}", &[]),
        &[("\"000002/24\"", message)],
    );
    rejects(
        &network("upfs: {a: {}, b: {servers: []}}", &[]),
        &[("{servers", "no packet gets from b to a server")],
    );
    // Over two others, whoever names the connection.
    let chain = "upfs: {a: {}, b: {servers: [], upfs: [a, c]}, c: {servers: []}}";
    parse(&network(chain, &[]));
    // Two that only reach each other.
    let island = "upfs:
  a: {}
  b: {servers: [], upfs: [c]}
  c: {servers: []}";
    rejects(
        &network(island, &[]),
        &[
            ("{servers", "no packet gets from b to a server"),
            ("{servers", "no packet gets from c to a server"),
        ],
    );
    // The gNB is not to blame.
    rejects(
        &network(
            "upfs: {a: {gnbs: [west]}, b: {gnbs: [east], servers: []}}",
            &[],
        ),
        &[("{gnbs: [east]", "no packet gets from b to a server")],
    );
}

#[test]
fn a_gnb_can_need_a_chain_of_upfs() {
    let chain = "upfs:
  edge: {gnbs: [west], servers: []}
  between: {gnbs: [], servers: [], upfs: [edge, far]}
  far: {gnbs: [east]}
servers: {cache: {}}";
    let step = "p: {at: 2s, who: many, do: ping, server: cache}";
    parse(&network(chain, &[step]));
    let cut = chain.replace("upfs: [edge, far]", "upfs: [far]");
    let message = "no UPF brings packets from west to cache";
    let found = problems(&network(&cut, &[step]));
    assert!(
        found.contains(&("cache}".to_owned(), message.to_owned())),
        "{found:?}"
    );

    // Each of them has to take the slice.
    let slices = |between: &str| {
        let slices = format!("between: {{slices: [{between}], ");
        let chain = chain.replace("between: {", &slices);
        two_slices(&chain, &[step]).replacen("count: 4", "count: 4, slice: \"2\"", 1)
    };
    parse(&slices("\"2\""));
    let message = "no UPF for slice 2 brings packets from west to cache";
    rejects(&slices("\"1\""), &[("cache", message)]);

    // The same goes for traffic. With one slice, there is no need to name it.
    let traffic = "count: 4, profile: simple_sensor/1, server: cache";
    let sends = |yaml: &str| yaml.replacen("count: 4", traffic, 1);
    let yaml =
        sends(&slices("\"1\"")).replace("  p: {at: 2s, who: many, do: ping, server: cache}\n", "");
    rejects(&yaml, &[("cache", message)]);
    let one = network(&cut, &[]).replacen("count: 4", "count: 4, slice: \"1\"", 1);
    let found = problems(&sends(&one));
    let message = "no UPF brings packets from west to cache";
    assert!(found.iter().any(|(_, it)| it == message), "{found:?}");
}

#[test]
fn every_server_needs_a_upf() {
    let lines = "upfs: {upf: {servers: [internet]}}\nservers: {cache: {}}";
    let message = "no UPF reaches cache, so add it to `servers` of one";
    rejects(&network(lines, &[]), &[("{}", message)]);
}

#[test]
fn names_are_unique() {
    let part = |name, kind| {
        format!("`{name}` is the name of a part of every run, so give this {kind} another one")
    };
    let both = |kind, name| format!("this {kind} and something else are both called {name}");
    for (lines, message) in [
        ("upfs: {smf: {}}", part("smf", "UPF")),
        ("upfs: {internet: {}}", part("internet", "UPF")),
        ("upfs: {west: {}}", both("UPF", "west")),
        ("upfs: {ann: {}}", both("UPF", "ann")),
        ("upfs: {many: {}}", both("UPF", "many")),
        (
            "upfs: {many-3: {}}",
            "this UPF is called many-3, like a phone in the group many".to_owned(),
        ),
        ("servers: {internet: {}}", part("internet", "server")),
        ("servers: {upf: {}}", part("upf", "server")),
        ("servers: {east: {}}", both("server", "east")),
        ("servers: {a: {}}\nupfs: {a: {}}", both("server", "a")),
    ] {
        let found = problems(&network(lines, &[]));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].1, message, "{lines}");
        assert_eq!(&found[0].0[..2], "{}", "{lines}");
    }
    let gnb = network("upfs: {a: {}}", &[]).replace("east", "upf");
    assert_eq!(problems(&gnb)[0].1, part("upf", "gNB"));
}

#[test]
fn there_are_limits() {
    let upfs = |count| {
        let upfs: Vec<_> = (0..count)
            .map(|number| format!("u{number}: {{}}"))
            .collect();
        format!("upfs: {{{}}}", upfs.join(", "))
    };
    parse(&network(&upfs(256), &[]));
    let found = problems(&network(&upfs(257), &[]));
    assert_eq!(found[0].1, "a network has at most 256 UPFs");
    // This one is the last by name and the only one that reaches west, but only the number is reported.
    let last = upfs(257).replace("{}", "{gnbs: [east]}");
    let last = last.replace("u99: {gnbs: [east]}", "u99: {}");
    let found = problems(&network(&last, &["p: {at: 2s, who: ann, do: ping}"]));
    assert_eq!(found.len(), 1, "{found:?}");
    let servers = |count| upfs(count).replace("upfs", "servers");
    parse(&network(&servers(253), &[]));
    let found = problems(&network(&servers(254), &[]));
    assert_eq!(found[0].1, "a network has at most 253 servers");
}

/// `serve` answers nobody meanwhile. This test takes minutes if the time grows with the steps times
/// what all UPFs list, or times the number of the phone.
#[test]
fn a_file_with_many_steps_and_long_lists_is_checked_soon() {
    const GNBS: usize = 2000;
    const STEPS: usize = 8000;
    let gnbs = (3..GNBS)
        .map(|gnb| format!("  g{gnb}: {{id: \"{gnb:06x}/24\", tracking_area: \"000001\"}}\n"));
    let names = (3..GNBS).map(|gnb| format!("g{gnb}"));
    let names = names.collect::<Vec<_>>().join(", ");
    // Only the last UPFs reach `internet` and `far`, and that one from another gNB.
    let upfs = (0..60)
        .map(|upf| format!("  u{upf:02}: {{gnbs: [west, east, {names}], servers: [cache]}}\n"));
    let lines = format!(
        "upfs:\n{}  u98: {{gnbs: [west], servers: [far]}}\n  \
         u99: {{gnbs: [{names}], servers: [internet]}}\n\
         servers:\n  cache: {{}}\n  far: {{}}",
        upfs.collect::<String>()
    );
    let file = |step: &dyn Fn(usize) -> String, more: &str| {
        let steps = (0..STEPS).map(|number| format!("s{number}: {{at: 2s, {}}}", step(number)));
        let steps = steps.collect::<Vec<_>>();
        let steps: Vec<_> = steps.iter().map(String::as_str).collect();
        let group = format!(
            "  big: {{count: 499000, first_supi: imsi-999700000100000, gnbs: [{names}]{more}}}\n"
        );
        network(&lines, &steps)
            .replace("\ntimeline:\n", &format!("\n{group}timeline:\n"))
            .replace(
                "phones:\n",
                &(gnbs.clone().collect::<String>() + "phones:\n"),
            )
    };
    parse(&file(&|_| "who: big, do: ping".to_owned(), ""));
    let member = |number| format!("who: big-{}, do: ping", 490_000 + number);
    parse(&file(&member, ""));
    let lost = "for: 1ms, do: drop, who: {interface: n3, from: g1999, to: u59}";
    parse(&file(&|_| lost.to_owned(), ""));

    let far = |number| format!("who: big-{}, do: ping, server: far", number + 1);
    let found = problems(&file(
        &far,
        ", area: {from: {x: 0, y: 0}, to: {x: 1, y: 1}}",
    ));
    let message = "no UPF brings packets from a gNB of these phones to far";
    let found = found.iter().filter(|problem| problem.1 == message);
    assert_eq!(found.count(), STEPS);
}

/// A long file is refused before it is checked, also if its lists are not written out.
#[test]
fn the_size_counts_what_the_upfs_reach() {
    let listed = |lines| Scenario::size(&network(lines, &[])).unwrap().listed_gnbs;
    let without = listed("");
    assert_eq!(listed("upfs: {a: {}}"), without + 3);
    assert_eq!(
        listed("upfs: {a: {}, b: {gnbs: [], upfs: [a]}}"),
        without + 5
    );
    assert_eq!(listed("upfs: {a: {}}\nservers: {cache: {}}"), without + 4);
}

/// It is called like the usual UPF, but does not reach everything as that one does.
#[test]
fn a_upf_keeps_its_servers_if_it_is_called_like_the_usual_one() {
    let servers = "servers: {cache: {}}";
    let found = |upf: &str| parse(&network(&format!("upfs: {{{upf}}}\n{servers}"), &[]));
    let upfs = found("upf: {servers: [cache]}").network.upfs;
    let upf = upfs.values().next().unwrap();
    assert_eq!(upf.servers.len(), 1, "{upfs:?}");
    for everything in ["upf: {}", "upf: {servers: [internet, cache]}"] {
        assert_eq!(found(everything).network.upfs.len(), 0, "{everything}");
    }
}

#[test]
fn a_ping_can_be_for_a_server() {
    let steps = [
        "a: {at: 2s, who: ann, do: ping, server: cache, session: 2}",
        "b: {at: 3s, who: many-3, do: ping, server: cache}",
    ];
    let scenario = parse(&network(TWO, &steps));
    let What::Phones {
        action: Action::Ping(ping),
        ..
    } = &scenario.timeline["a"].what
    else {
        panic!("{scenario:?}")
    };
    assert_eq!(ping.session.get(), 2);
    assert_eq!(ping.server.as_ref().unwrap().as_str(), "cache");
}

#[test]
fn refuses_a_ping_to_a_server_without_a_way() {
    for (step, at, message) in [
        (
            "who: ann, do: ping, server: shop",
            "shop",
            "there is no server named shop",
        ),
        (
            "who: bob, do: ping, server: cache",
            "cache",
            "no UPF brings packets from east to cache",
        ),
        (
            "who: many, do: ping, server: cache",
            "cache",
            "no UPF brings packets from east to cache",
        ),
        (
            "who: many-2, do: ping, server: cache",
            "cache",
            "no UPF brings packets from east to cache",
        ),
        (
            "who: many-4, do: ping, server: cache",
            "cache",
            "no UPF brings packets from east to cache",
        ),
        (
            "who: ann, do: register, server: cache",
            "cache",
            "`server` only belongs to `ping`, `change_traffic`, and the traffic of phones, groups and profiles",
        ),
        (
            "who: [ann, bob], do: ping, server: cache",
            "cache",
            "no UPF brings packets from east to cache",
        ),
        // Whoever it is.
        (
            "who: {of: [ann, bob], count: 1}, do: ping, server: shop",
            "shop",
            "there is no server named shop",
        ),
        (
            "who: {of: [bob, many-2], count: 1}, do: ping, server: cache",
            "cache",
            "no UPF brings packets from east to cache",
        ),
        (
            "who: {at_gnb: east}, do: ping, server: cache",
            "cache",
            "no UPF brings packets from east to cache",
        ),
    ] {
        let step = format!("p: {{at: 2s, {step}}}");
        rejects(&network(TWO, &[&step]), &[(at, message)]);
    }
    // The same for traffic.
    let steps = [
        "o: {at: 1s, who: bob, do: register}",
        "o2: {at: 2s, who: bob, do: open_session}",
        "p: {at: 3s, who: {at_gnb: east}, do: change_traffic, server: cache, \
         traffic: {a: {every: 1s, uplink: {packets: 1, octets: 90}}}}",
    ];
    let message = "no UPF brings packets from east to cache";
    rejects(&network(TWO, &steps), &[("cache", message)]);
    // Those who are chosen may be the others.
    for who in [
        "{of: [ann, bob], count: 1}",
        "{of: many, share: \"50%\"}",
        "{at_gnb: [west, east]}",
        "{of: many, at_gnb: west}",
    ] {
        let step = format!("p: {{at: 2s, who: {who}, do: ping, server: cache}}");
        parse(&network(TWO, &[&step]));
    }
    let lines = "upfs: {a: {gnbs: [east]}, b: {servers: [cache]}}\nservers: {cache: {}}";
    parse(&network(lines, &["p: {at: 2s, who: bob, do: ping}"]));
    rejects(
        &network(lines, &["p: {at: 2s, who: ann, do: ping}"]),
        &[("ping", "no UPF brings packets from west to internet")],
    );
}

/// The network with more in the group.
fn with_group(lines: &str, group: &str) -> String {
    network(lines, &[]).replace(
        "gnbs: [west, east]}",
        &format!("gnbs: [west, east], {group}}}"),
    )
}

#[test]
fn groups_send_to_a_server() {
    let everywhere = "servers: {cache: {}}";
    for sends in [
        "profile: simple_sensor/1",
        "open_session_after: 1s, traffic: {app: {every: 1s, uplink: {packets: 1, octets: 100}}}",
    ] {
        let group = format!("{sends}, server: cache");
        let scenario = parse(&with_group(everywhere, &group));
        let group = scenario.groups.values().next().unwrap();
        let server = group.portions[0]
            .profile
            .traffic
            .as_ref()
            .unwrap()
            .server
            .as_ref();
        assert_eq!(server.unwrap().as_str(), "cache");
        let yaml = with_group(TWO, &format!("{sends}, server: cache"));
        rejects(
            &yaml,
            &[("cache", "no UPF brings packets from east to cache")],
        );
    }
    rejects(
        &with_group(everywhere, "open_session_after: 1s, server: cache"),
        &[(
            "cache",
            "`server` needs the key `traffic`, or `behaviors` of which one has `traffic`",
        )],
    );
    let hash = |group| parse(&with_group(everywhere, group)).hash();
    assert_eq!(
        hash("profile: simple_sensor/1, server: internet"),
        hash("profile: simple_sensor/1"),
    );
}

/// The network with a group that moves and exchanges traffic with the server `cache`.
fn moving(lines: &str) -> String {
    with_group(
            lines,
            "open_session_after: 1s, traffic: {app: {every: 1min, uplink: {packets: 1, octets: 100}}}, server: cache, points: [{x: 0, y: 0}, {x: 500, y: 0}], mobility: {model: path, speed: 5km/h}",
        )
        .replace(
            "gnbs:\n  west",
            "radio: {environment: urban_macro}\ngnbs:\n  west",
        )
        .replace(
            "\"000001\"}\n  east",
            "\"000001\", position: {x: 0, y: 0}}\n  east",
        )
        .replace(
            "\"000001\"}\nphones",
            "\"000001\", position: {x: 500, y: 0}}\nphones",
        )
}

/// They can reach it somewhere, at least.
#[test]
fn moving_phones_need_a_way_from_one_gnb() {
    parse(&moving(TWO));
    let nowhere = "upfs:
  a: {}
  b: {gnbs: [], servers: [cache]}
servers: {cache: {}}";
    let nowhere = nowhere.replace("a: {}", "a: {servers: [internet]}");
    let message = "no UPF brings packets from a gNB of these phones to cache";
    rejects(&moving(&nowhere), &[("cache", message)]);
}

/// A missing gNB is one mistake, not also one of the server.
#[test]
fn a_mistake_with_gnbs_is_reported_once() {
    let step = "p: {at: 2s, who: ann, do: ping, server: cache}";
    let unknown = network(TWO, &[step]).replace("gnb: west", "gnb: north");
    assert_eq!(problems(&unknown).len(), 1, "{:?}", problems(&unknown));
    let none = moving(TWO).replace("gnbs: [west, east]", "gnbs: []");
    assert_eq!(problems(&none).len(), 1, "{:?}", problems(&none));
}

#[test]
fn steps_name_upfs_and_servers() {
    let link = |link: &str| format!("l: {{at: 1s, do: drop, who: {{{link}}}}}");
    for step in [
        "r: {at: 1s, who: edge, do: restart}".to_owned(),
        link("interface: n3, from: west, to: edge"),
        link("interface: n3, from: central, to: east"),
        link("interface: n4, from: edge, to: smf"),
        link("interface: n6, from: cache, to: edge"),
        link("interface: n6, from: internet"),
    ] {
        parse(&network(TWO, &[&step]));
    }
    for (step, at, message) in [
        (
            "r: {at: 1s, who: cache, do: restart}".to_owned(),
            "cache",
            "cache is no gNB or core function, so it cannot restart",
        ),
        (
            "r: {at: 1s, who: upf, do: restart}".to_owned(),
            "upf",
            "upf is no gNB or core function, so it cannot restart",
        ),
        (
            link("interface: n3, from: east, to: edge"),
            "edge",
            "edge does not reach east",
        ),
        (
            link("interface: n6, from: cache, to: central"),
            "central",
            "central does not reach cache",
        ),
        (
            link("interface: n4, to: upf"),
            "upf",
            "there is no node named upf",
        ),
        (
            link("interface: n3, from: central, to: edge"),
            "edge",
            "no message goes from such a node to another one here",
        ),
        (
            link("interface: n6, to: west"),
            "west",
            "west is not on this interface",
        ),
        (
            link("interface: n6, from: cache, to: internet"),
            "internet",
            "no message goes from such a node to another one here",
        ),
    ] {
        rejects(&network(TWO, &[&step]), &[(at, message)]);
    }
}

#[test]
fn faults_can_strike_connected_upfs() {
    let upfs = "upfs: {a: {}, b: {upfs: [a]}, c: {upfs: [b]}}";
    let step = |link: &str| format!("l: {{at: 1s, do: drop, who: {{interface: n9, {link}}}}}");
    for link in [
        "from: a, to: b",
        "from: b, to: a",
        "from: b, to: c",
        "to: c",
    ] {
        parse(&network(upfs, &[&step(link)]));
    }
    for (link, at, message) in [
        ("from: a, to: c", "c", "a does not reach c"),
        (
            "from: a, to: a",
            "a",
            "no message goes from such a node to another one here",
        ),
        ("from: west", "west", "west is not on this interface"),
    ] {
        let found = problems(&network(upfs, &[&step(link)]));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].0.contains(at));
        assert_eq!(found[0].1, message);
    }
}

#[test]
fn n9_needs_connected_upfs() {
    let step = "l: {at: 1s, do: drop, who: {interface: n9}}";
    let message = "`n9` needs a UPF whose key `upfs` names another one, because only they use it";
    for upfs in ["", "upfs: {a: {}, b: {upfs: []}}"] {
        rejects(&network(upfs, &[step]), &[("n9", message)]);
    }
    parse(&network("upfs: {a: {}, b: {upfs: [a]}}", &[step]));
}

/// The network with a second slice.
fn two_slices(lines: &str, steps: &[&str]) -> String {
    network(lines, steps).replacen(r#"slices: ["1"]"#, r#"slices: ["1", "2"]"#, 1)
}

#[test]
fn upfs_can_have_slices_and_weights() {
    let lines = "upfs:
  a: {slices: [\"2\"], weight: 3}
  b: {slices: [\"2\", \"1\"], weight: 0}
upf_choice: weighted";
    let scenario = parse(&two_slices(lines, &[]));
    let network = &json(&scenario)["network"];
    let (gnbs, servers) = (["east", "west"], ["internet"]);
    let only_two = serde_json::to_value([&scenario.network.slices[1]]).unwrap();
    let expected = serde_json::json!({
        "a": {"gnbs": gnbs, "servers": servers, "slices": only_two, "weight": 3},
        "b": {"gnbs": gnbs, "servers": servers, "weight": 0},
    });
    assert_eq!(network["upfs"], expected);
    assert_eq!(network["upf_choice"], "weighted");
}

#[test]
fn every_slice_needs_a_upf_with_a_gnb_and_a_server() {
    let missing = "no UPF or chain of UPFs for slice 2 connects a gNB with a server";
    for upfs in [
        "upfs: {a: {slices: [\"1\"]}}",
        "upfs: {a: {slices: [\"1\"]}, b: {servers: [], upfs: [a]}}",
        "upfs: {a: {slices: [\"1\"]}, b: {slices: [\"2\"], gnbs: []}}",
        "upfs: {a: {slices: [\"1\"]}, b: {slices: [\"2\"], gnbs: [], upfs: [a]}}",
    ] {
        rejects(&two_slices(upfs, &[]), &[("\"2\"]", missing)]);
    }
}

#[test]
fn refuses_slices_and_weights_without_a_meaning() {
    rejects(
        &network("upfs: {a: {}, b: {slices: []}}", &[]),
        &[("[]", "without a slice, the UPF has nothing to do")],
    );
    rejects(
        &network("upfs: {a: {}, b: {slices: [\"3\"]}}", &[]),
        &[("\"3\"", "the network has no slice 3")],
    );
    rejects(
        &network("upfs: {a: {}, b: {slices: [\"1\", \"1\"]}}", &[]),
        &[("\"1\"]", "slice 1 is already on line 7")],
    );
    rejects(
        &network("upfs: {a: {}, b: {servers: [], upfs: [a], weight: 2}}", &[]),
        &[(
            "2}",
            "a UPF that reaches no server gets no data sessions to share",
        )],
    );
    rejects(
        &network("upf_choice: weighted", &[]),
        &[(
            "weighted",
            "without the key `upfs`, there is only one UPF to choose",
        )],
    );
    for wrong in ["weight: -1", "weight: 65536", "weight: 1.5", "weight:"] {
        let yaml = network(&format!("upfs: {{a: {{{wrong}}}}}"), &[]);
        assert_eq!(problems(&yaml).len(), 1, "{wrong}");
    }
}

/// All data sessions of the group are in its slice, so another UPF does not help.
#[test]
fn a_group_with_a_slice_needs_a_way_for_that() {
    let upfs = "upfs:
  center: {servers: [internet]}
  near: {slices: [\"2\"], gnbs: [west]}
servers:
  cache: {}";
    let traffic = "traffic: {app: {every: 1s, uplink: {packets: 1, octets: 100}}}, open_session_after: 1s, server: cache,";
    // A step for one phone, one for all of them, and the traffic of the group.
    for (step, keys) in [
        ("p: {at: 2s, who: many-1, do: ping, server: cache}", ""),
        ("p: {at: 2s, who: many, do: ping, server: cache}", ""),
        (
            "p: {at: 2s, who: {of: many, count: 2}, do: ping, server: cache}",
            "",
        ),
        (
            "p: {at: 2s, who: {of: many, at_gnb: west}, do: ping, server: cache}",
            "",
        ),
        (
            "p: {at: 2s, who: {of: many-1, at_gnb: west}, do: ping, server: cache}",
            "",
        ),
        ("", traffic),
    ] {
        let group = |slice: &str| {
            let yaml =
                two_slices(upfs, &[step]).replacen("gnbs: [west, east]}", "gnbs: [west]}", 1);
            let keys = format!("count: 4, slice: \"{slice}\", {keys}");
            yaml.replacen("count: 4,", &keys, 1)
        };
        parse(&group("2"));
        let message = "no UPF for slice 1 brings packets from west to cache";
        rejects(&group("1"), &[("cache", message)]);
    }
    // Of two groups, only one has no way, whichever comes first.
    for (first, second) in [("1", "2"), ("2", "1")] {
        let others = format!(
            "groups:\n  others: {{count: 1, slice: \"{second}\", first_supi: \
             imsi-999700000000031, gnbs: [west]}}"
        );
        let yaml = |who: &str| {
            let step = format!("p: {{at: 2s, who: {who}, do: ping, server: cache}}");
            two_slices(upfs, &[&step])
                .replacen("gnbs: [west, east]}", "gnbs: [west]}", 1)
                .replacen("count: 4", &format!("count: 4, slice: \"{first}\""), 1)
                .replacen("groups:", &others, 1)
        };
        let message = "no UPF for slice 1 brings packets from west to cache";
        rejects(&yaml("[many, others]"), &[("cache", message)]);
        // Here, the other one can do it.
        parse(&yaml("{of: [many, others], count: 1}"));
        parse(&yaml("{of: [many, others], at_gnb: west}"));
    }
    // Phones of the slice are elsewhere.
    let step = "p: {at: 2s, who: {of: WHO, at_gnb: east}, do: ping, server: cache}";
    let yaml = |who| {
        let yaml = two_slices(upfs, &[&step.replace("WHO", who)]);
        yaml.replacen("count: 4", "count: 4, slice: \"2\"", 1)
    };
    let message = "no UPF for slice 2 brings packets from east to cache";
    rejects(&yaml("many"), &[("cache", message)]);
    // The profiles of a group can have different slices.
    let mixed = |step: &str| {
        let profiles = "profiles: {one: {slice: \"1\"}, two: {slice: \"2\"}}\ngroups:\n  many: {profile: {one: \"50%\", two: \"50%\"},";
        let step = format!("p: {{at: 2s, who: {step}, do: ping, server: cache}}");
        let yaml = two_slices(upfs, &[&step]).replacen("gnbs: [west, east]}", "gnbs: [west]}", 1);
        yaml.replacen("groups:\n  many: {", profiles, 1)
    };
    let message = "no UPF for slice 1 brings packets from west to cache";
    parse(&mixed("{of: many, at_gnb: west}"));
    parse(&mixed("{of: many, at_gnb: west, profile: two}"));
    rejects(
        &mixed("{of: many, at_gnb: west, profile: one}"),
        &[("cache", message)],
    );
    // With only one slice, the message does not name it.
    let upfs = "upfs: {center: {servers: [internet]}, near: {gnbs: [west]}}\nservers: {cache: {}}";
    let yaml = network(upfs, &["p: {at: 2s, who: many-2, do: ping, server: cache}"]);
    let yaml = yaml.replacen("count: 4", "count: 4, slice: \"1\"", 1);
    rejects(
        &yaml,
        &[("cache", "no UPF brings packets from east to cache")],
    );
}

/// The hints about a file, each with what is at its place.
fn hints(yaml: &str) -> Vec<String> {
    let (_, hints) = Scenario::parse_with_hints(yaml).unwrap_or_else(|it| panic!("{it:?}"));
    hints.into_iter().map(|hint| hint.message).collect()
}

/// What such phones send.
const APP: &str = "traffic: {app: {every: 1min, uplink: {packets: 1, octets: 100}}}";
const PATH: &str = "points: [{x: 0, y: 0}, {x: 500, y: 0}]";

/// A data session keeps its UPF, so phones that move away from it should be meant.
#[test]
fn a_hint_says_that_phones_can_leave_their_upf() {
    let internet = |lines: &str| moving(lines).replace(", server: cache", "");
    let leaves = |from: &str, upf: &str, to: &str| {
        vec![format!(
            "these phones can move from {from} to {to}. If they open a data session at {from}, it \
             carries nothing at {to}, because its UPF {upf} does not reach {to}"
        )]
    };
    let nothing = Vec::<String>::new();
    let west = leaves("west", "edge", "east");
    let at_edge = internet("upfs: {all: {}, edge: {gnbs: [west]}}");
    for (yaml, expected) in [
        (at_edge.clone(), west.clone()),
        // Phones that stay, or never have a data session.
        (
            at_edge
                .replace("model: path, speed: 5km/h", "model: still")
                .replace(PATH, "area: {from: {x: 0, y: 0}, to: {x: 500, y: 9}}"),
            nothing.clone(),
        ),
        (
            at_edge.replace(&format!("open_session_after: 1s, {APP}, "), ""),
            nothing.clone(),
        ),
        (
            at_edge
                .replace(&format!("open_session_after: 1s, {APP}, "), "")
                .replace(
                    "timeline:",
                    "timeline:\n  open: {at: 5s, who: many, do: open_session}",
                )
                .replace("who: ann, do: register", "who: many, do: register"),
            west.clone(),
        ),
        (at_edge.replace(&format!(", {APP}"), ""), west.clone()),
        // Every UPF that the core could choose reaches both.
        (internet("upfs: {one: {}, two: {}}"), nothing.clone()),
        (
            internet("upfs: {all: {}, edge: {gnbs: [west], weight: 0}}"),
            nothing.clone(),
        ),
        (
            internet("upfs: {all: {}, edge: {gnbs: [west], servers: [], upfs: [all]}}"),
            nothing.clone(),
        ),
        // The spare is the only one there.
        (
            internet("upfs: {e: {gnbs: [east]}, edge: {gnbs: [west], weight: 0}}"),
            west.clone(),
        ),
        (
            internet("upfs: {e: {gnbs: [east]}, edge: {gnbs: [west]}}"),
            west.clone(),
        ),
        // Without a preference for the nearest one, all count.
        (
            internet("upf_choice: weighted\nupfs: {all: {}, east-only: {gnbs: [east]}}"),
            leaves("east", "east-only", "west"),
        ),
        // Without `mobility` or a place, they do not move.
        (
            network("upfs: {all: {}, edge: {gnbs: [west]}}", &[]),
            nothing.clone(),
        ),
    ] {
        assert_eq!(hints(&yaml), expected, "{yaml}");
    }
}

/// Only profiles that some phone gets count, and only in a group with a place.
#[test]
fn a_hint_about_a_upf_goes_by_the_profiles() {
    let yaml = moving("upfs: {all: {}, edge: {gnbs: [west]}}");
    let keys = format!("open_session_after: 1s, {APP}");
    let of_group =
        format!("{keys}, server: cache, {PATH}, mobility: {{model: path, speed: 5km/h}}");
    assert!(yaml.contains(&of_group), "{yaml}");
    let hints = |group: &str| {
        let profiles = format!(
            "profiles:\n  car: {{{keys}, mobility: {{model: path, speed: 5km/h}}}}\n  \
             home: {{{keys}}}\ngroups:"
        );
        let yaml = yaml.replace("groups:", &profiles).replace(&of_group, group);
        let hints = hints(&yaml).into_iter();
        hints
            .filter(|hint| hint.starts_with("these phones can move"))
            .count()
    };
    let half = r#"profile: {car: "50%", home: "50%"}"#;
    let none = r#"profile: {car: "1%", home: "99%"}"#;
    let place = format!("{PATH}, area: {{from: {{x: 0, y: 0}}, to: {{x: 500, y: 9}}}}");
    assert_eq!(hints(&format!("{half}, {place}")), 1);
    assert_eq!(hints(&format!("{none}, {place}")), 0);
    assert_eq!(hints(half), 0);
}

/// The core decides on the slice of a phone without the key `slice`, so all have to be alike.
#[test]
fn a_hint_about_a_upf_goes_by_the_slice() {
    let upfs = "upfs: {all: {}, edge: {gnbs: [west], slices: [\"2\"]}}";
    let yaml = moving(upfs).replace(", server: cache", "");
    let yaml = yaml.replacen(r#"slices: ["1"]"#, r#"slices: ["1", "2"]"#, 1);
    let with = |slice: &str| yaml.replace(APP, &format!("{APP}, {slice}"));
    assert_eq!(hints(&yaml).len(), 0);
    assert_eq!(hints(&with("slice: \"1\"")).len(), 0);
    assert_eq!(hints(&with("slice: \"2\"")).len(), 1);
    let both = yaml.replace(", slices: [\"2\"]", "");
    assert_eq!(hints(&both).len(), 1);
}
