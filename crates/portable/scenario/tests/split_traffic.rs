//! Tests of `split_traffic` against `scenarios/split-traffic.yaml`.

use std::time::Duration;

use rusty_core_scenario::{Problem, Protocol, Scenario, TrafficSplit, What};

const EXAMPLE: &str = include_str!("../../../../scenarios/split-traffic.yaml");

/// The keys of the only split in the example.
const KEYS: &str = "slice: \"1\", through: edge, server: cache}";

/// The example with other keys in its split.
fn with(keys: &str) -> String {
    assert!(EXAMPLE.contains(KEYS));
    EXAMPLE.replace(KEYS, &format!("{keys}}}"))
}

fn split(yaml: &str) -> TrafficSplit {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    match &scenario.timeline["short-way"].what {
        What::SplitTraffic(split) => split.clone(),
        other => panic!("{other:?}"),
    }
}

/// Expects one problem, at the word that is given.
#[track_caller]
fn rejects(yaml: &str, word: &str, message: &str) {
    let problems = Scenario::parse(yaml).expect_err(message);
    let [
        Problem {
            line,
            column,
            message: found,
        },
    ] = &problems[..]
    else {
        panic!("{message}: {problems:?}")
    };
    let line = usize::try_from(*line).expect("a line number") - 1;
    let column = usize::try_from(*column).expect("a column number") - 1;
    let text = yaml.lines().nth(line).unwrap_or_default();
    let at = text.get(column..).unwrap_or_default();
    assert!(at.starts_with(word), "{message}: points at {at:?}");
    assert_eq!(found, message);
}

#[test]
fn reads_a_split() {
    let scenario = Scenario::parse(EXAMPLE).unwrap();
    let step = &scenario.timeline["short-way"];
    let seconds = Duration::from_secs;
    assert_eq!((step.at, step.lasts), (seconds(5), Some(seconds(5))));
    assert!(!step.fault && !step.interferes());
    let all = split(EXAMPLE);
    assert_eq!(all.slice, "1".parse().unwrap());
    assert_eq!(
        (all.through.as_str(), all.server.as_str()),
        ("edge", "cache")
    );
    assert_eq!((all.protocol, all.ports), (None, None));

    for (keys, protocol, ports) in [
        ("protocol: icmp", Protocol::Icmp, None),
        ("protocol: tcp", Protocol::Tcp, None),
        ("protocol: udp, ports: 53", Protocol::Udp, Some((53, 53))),
        (
            "protocol: tcp, ports: \"0-65535\"",
            Protocol::Tcp,
            Some((0, 65535)),
        ),
    ] {
        let some = split(&with(&format!(
            "slice: 1, through: edge, server: cache, {keys}"
        )));
        assert_eq!((some.protocol, some.ports), (Some(protocol), ports));
    }
}

#[test]
fn refuses_a_split_that_can_never_work() {
    let needs_protocol = "`ports` needs `protocol: tcp` or `protocol: udp`";
    let ports = |text| {
        format!(
            "invalid ports {text:?}, expected a number up to 65535, or the first and the last one, \
             such as 1000-1999"
        )
    };
    for (keys, word, message) in [
        (
            "through: edge, server: cache",
            "split_traffic",
            "this step needs the key `slice`",
        ),
        (
            "slice: 1, server: cache",
            "split_traffic",
            "this step needs the key `through`",
        ),
        (
            "slice: 1, through: edge",
            "split_traffic",
            "this step needs the key `server`",
        ),
        (
            "slice: 9, through: edge, server: cache",
            "9",
            "the network has no slice 9",
        ),
        (
            "slice: 1, through: north, server: cache",
            "north",
            "there is no UPF named north",
        ),
        (
            "slice: 1, through: east, server: cache",
            "east",
            "there is no UPF named east",
        ),
        (
            "slice: 1, through: edge, server: shop",
            "shop",
            "there is no server named shop",
        ),
        (
            "slice: 1, through: edge, server: internet",
            "edge",
            "edge does not reach internet",
        ),
        (
            "slice: 1, through: near-west, server: cache",
            "near-west",
            "near-west does not reach cache",
        ),
        (
            "slice: 1, through: edge, server: cache, ports: 53",
            "53",
            needs_protocol,
        ),
        (
            "slice: 1, through: edge, server: cache, protocol: icmp, ports: 53",
            "53",
            needs_protocol,
        ),
        (
            "slice: 1, through: edge, server: cache, uplink: 1Mbps",
            "1Mbps",
            "`uplink` only belongs to `change_policy`",
        ),
        (
            "slice: 1, through: edge, server: cache, protocol: udp, ports: 9-8",
            "9-8",
            &ports("9-8"),
        ),
        (
            "slice: 1, through: edge, server: cache, protocol: udp, ports: 65536",
            "65536",
            &ports("65536"),
        ),
        (
            "slice: 1, through: edge, server: cache, protocol: udp, ports: +5",
            "+5",
            &ports("+5"),
        ),
    ] {
        rejects(&with(keys), word, message);
    }
}

/// Each other step says that the keys are not for it.
#[test]
fn only_a_split_has_these_keys() {
    for (key, word) in [
        ("through: edge", "edge"),
        ("protocol: udp", "udp"),
        ("ports: \"53\"", "\"53"),
    ] {
        let ping = "during: {at: 7s,";
        let yaml = EXAMPLE.replace(ping, &format!("{ping} {key},"));
        let key = key.split(':').next().unwrap();
        let message = format!("`{key}` only belongs to `split_traffic`");
        rejects(&yaml, word, &message);
    }
}

#[test]
fn a_split_needs_a_upf_on_the_way_to_another_one() {
    let alone = EXAMPLE
        .replace("upfs: [edge, near-west]", "upfs: [near-west]")
        .replace(
            "servers: [cache], weight: 0}",
            "servers: [cache, internet]}",
        );
    let message =
        "edge is not connected to other UPFs, so all packets that pass it leave there anyway";
    rejects(&alone, "edge", message);

    let other_slice = EXAMPLE
        .replace("slices: [\"1\"]", "slices: [\"1\", \"2\"]")
        .replace("weight: 0}", "weight: 0, slices: [\"2\"]}")
        .replace(
            "edge: {gnbs: [east]",
            "near-east: {gnbs: [east], servers: [], upfs: [central]}\n    edge: {gnbs: [east]",
        );
    rejects(
        &other_slice,
        "edge",
        "edge takes no data sessions of slice 1",
    );

    // The usual UPF is alone.
    let start = EXAMPLE.find("  upfs:\n").unwrap();
    let end = EXAMPLE.find("  pcf: {}").unwrap();
    let usual = format!("{}{}", &EXAMPLE[..start], &EXAMPLE[end..]);
    let usual = usual.replace("through: edge", "through: upf");
    let problems = Scenario::parse(&usual).unwrap_err();
    let messages: Vec<_> = problems.iter().map(|it| it.message.as_str()).collect();
    assert!(
        messages.contains(&message.replace("edge", "upf").as_str()),
        "{messages:?}"
    );
}

#[test]
fn a_slice_has_one_split_at_a_time() {
    let second = |at: &str| {
        let step = format!(
            "  second: {{at: {at}, who: pcf, do: split_traffic, slice: 1, through: edge, server: cache}}"
        );
        EXAMPLE.replace("  during:", &format!("{step}\n  during:"))
    };
    let line = EXAMPLE.lines().position(|line| line.contains("short-way"));
    let line = line.unwrap() + 1;
    let message = format!("slice 1 has another change at that time already, on line {line}");
    rejects(&second("6s"), "1, through", &message);
    assert!(Scenario::parse(&second("10s")).is_ok());

    // A change of the policy is something else.
    let slower =
        "  slower: {at: 6s, who: pcf, do: change_policy, slice: 1, uplink: 1Mbps}\n  during:";
    assert!(Scenario::parse(&EXAMPLE.replace("  during:", slower)).is_ok());
}

#[test]
fn the_hash_covers_a_split() {
    let texts = [
        "slice: 1, through: edge, server: cache",
        "slice: 1, through: edge, server: cache, protocol: tcp",
        "slice: 1, through: edge, server: cache, protocol: udp",
        "slice: 1, through: edge, server: cache, protocol: udp, ports: 53",
        "slice: 1, through: edge, server: cache, protocol: udp, ports: 53-54",
    ];
    let hashes = texts.map(|keys| Scenario::parse(&with(keys)).unwrap().hash());
    let mut different = hashes.to_vec();
    different.sort();
    different.dedup();
    assert_eq!(different.len(), texts.len());
}

#[test]
fn too_many_upfs_are_reported_once() {
    let more = (0..254).map(|number| format!("    upf-{number}: {{}}\n"));
    let upfs = format!("  upfs:\n{}", more.collect::<String>());
    let problems = Scenario::parse(&EXAMPLE.replace("  upfs:\n", &upfs)).unwrap_err();
    let messages: Vec<_> = problems.iter().map(|it| it.message.as_str()).collect();
    assert_eq!(messages, ["a network has at most 256 UPFs"]);
}
