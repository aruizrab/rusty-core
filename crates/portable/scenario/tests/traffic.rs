//! Tests of the traffic of groups against `scenarios/traffic.yaml`.

use rusty_core_scenario::{
    Action, BurstSize, FirstBurst, GroupStream, GroupTraffic, Name, Scenario, Source, Value, What,
    json_schema,
};
use rusty_core_types::{PduSessionId, Random, Supi};
use serde_json::Value as Json;

const EXAMPLE: &str = include_str!("../../../../scenarios/traffic.yaml");
const UPLINK: &str = "uplink: {packets: 2, octets: 200}";

/// The example with one piece of text, which must exist, replaced.
fn edited(from: &str, to: &str) -> String {
    assert!(
        EXAMPLE.contains(from),
        "the example does not contain {from:?}"
    );
    EXAMPLE.replacen(from, to, 1)
}

fn parse(yaml: &str) -> Scenario {
    Scenario::parse(yaml).expect("a valid scenario")
}

fn traffic(scenario: &Scenario, group: &str) -> Option<GroupTraffic> {
    scenario.groups[group].portions[0].profile.traffic.clone()
}

/// Expects one problem, at the line that starts like this and with this in its message.
fn rejects(yaml: &str, line: &str, message: &str) {
    let problems = Scenario::parse(yaml).expect_err("the scenario should be rejected");
    let [problem] = &problems[..] else {
        panic!("{problems:?}")
    };
    let at = usize::try_from(problem.line).expect("a line number") - 1;
    let text = yaml.lines().nth(at).unwrap_or_default().trim();
    assert!(text.starts_with(line), "{problem} is at {text:?}");
    assert!(problem.message.contains(message), "{problem}");
}

/// What the only stream of a group is like.
fn stream(scenario: &Scenario, group: &str) -> (Name, GroupStream) {
    let traffic = traffic(scenario, group).expect("this group has traffic");
    assert_eq!(traffic.streams.len(), 1, "{group}");
    traffic.streams.into_iter().next().expect("a stream")
}

/// The meters of the example with this instead of their stream.
fn with_stream(stream: &str) -> String {
    let streams = "readings:\n        every: 5s\n        uplink: {packets: 2, octets: 200}";
    edited(streams, stream)
}

const SECOND: u64 = 1_000_000_000;

#[test]
fn phones_send_what_their_group_or_preset_says() {
    let scenario = parse(EXAMPLE);
    let burst = |packets, octets| {
        Some(BurstSize::Packets {
            packets: Value::Fixed(packets),
            octets: Value::Fixed(octets),
        })
    };
    let about = |seconds: u64| {
        let to = 2 * seconds * SECOND;
        Value::EachTime(Random::Uniform { from: 0, to })
    };
    let sensors = parse(&edited("simple_camera/1", "simple_sensor/1"));
    let steady = Value::Fixed(SECOND);
    for (scenario, group, name, every, uplink, downlink) in [
        (
            &scenario,
            "people",
            "app",
            about(20),
            burst(20, 100),
            burst(100, 1358),
        ),
        (
            &scenario,
            "cameras",
            "video",
            steady,
            burst(100, 1358),
            burst(5, 60),
        ),
        (
            &scenario,
            "meters",
            "readings",
            Value::Fixed(5 * SECOND),
            burst(2, 200),
            None,
        ),
        (
            &sensors,
            "cameras",
            "readings",
            about(60),
            burst(1, 100),
            burst(1, 60),
        ),
    ] {
        let (found, stream) = stream(scenario, group);
        assert_eq!(found.as_str(), name, "{group}");
        assert_eq!(stream.every, every, "{group}");
        assert_eq!(stream.first, FirstBurst::Every, "{group}");
        assert_eq!(stream.uplink, uplink, "{group}");
        assert_eq!(stream.downlink, downlink, "{group}");
        assert_eq!(stream.session, PduSessionId::new(1).unwrap(), "{group}");
    }
    let shares = ["people", "cameras", "meters"]
        .map(|group| traffic(&scenario, group).unwrap().real_percent);
    assert_eq!(shares, [10, 0, 100]);
}

/// Three streams with every way to write a number.
const MANY: &str = "video:
        every: {each_time: {average: 5s, at_most: 1min}}
        first: random
        uplink: {packets: 1, octets: {from: 60, to: 100}}
        downlink: {rate: {one_of: {4Mbps: \"60%\", 12Mbps: \"40%\"}}}
      photos:
        every: {from: 30s, to: 2min}
        first: {from: 0s, to: 10s}
        uplink: {size: {each_time: {median: 200kB, average: 1MB, at_most: 10MB}}}
      messages:
        every: {each_time: {from: 1s, to: 9s}}
        first: 0s
        session: 2
        downlink: {packets: {each_time: {from: 1, to: 5}}, octets: 1358}";

fn many() -> String {
    let yaml = with_stream(MANY);
    let second = "timeline:\n  more: {at: 10s, who: meters, do: open_session, session: 2}\n";
    yaml.replacen("timeline:\n", second, 1)
}

#[test]
fn numbers_can_be_drawn_in_many_ways() {
    let streams = traffic(&parse(&many()), "meters").unwrap().streams;
    let video = &streams["video"];
    let every = Random::Exponential {
        average: 5 * SECOND,
        at_most: Some(60 * SECOND),
    };
    assert_eq!(video.every, Value::EachTime(every));
    assert_eq!(video.first, FirstBurst::Random);
    let uplink = BurstSize::Packets {
        packets: Value::Fixed(1),
        octets: Value::Range(60, 100),
    };
    assert_eq!(video.uplink, Some(uplink));
    let rates = Value::OneOf(vec![(4_000_000, 60), (12_000_000, 40)]);
    assert_eq!(video.downlink, Some(BurstSize::Rate(rates)));

    let photos = &streams["photos"];
    assert_eq!(photos.every, Value::Range(30 * SECOND, 120 * SECOND));
    let first = Value::Range(0, 10 * SECOND);
    assert_eq!(photos.first, FirstBurst::After(first));
    let size = Random::LogNormal {
        median: 200_000,
        average: 1_000_000,
        at_most: Some(10_000_000),
    };
    let size = BurstSize::Size(Value::EachTime(size));
    assert_eq!((&photos.uplink, &photos.downlink), (&Some(size), &None));

    let messages = &streams["messages"];
    assert_eq!(messages.first, FirstBurst::After(Value::Fixed(0)));
    assert_eq!(messages.session.get(), 2);
    assert_eq!(messages.uplink, None);
    let downlink = BurstSize::Packets {
        packets: Value::EachTime(Random::Uniform { from: 1, to: 5 }),
        octets: Value::Fixed(1358),
    };
    assert_eq!(messages.downlink, Some(downlink));
}

#[test]
fn each_phone_keeps_what_it_drew() {
    let scenario = parse(&many());
    let drawn = |scenario: &Scenario, seed, supi: &str| {
        let supi: Supi = supi.parse().unwrap();
        let traffic = traffic(scenario, "meters").unwrap();
        assert!(!traffic.is_the_same_for_all());
        traffic.drawn(Source::Own, seed, supi).collect::<Vec<_>>()
    };
    let first = "imsi-999700000002001";
    let one = drawn(&scenario, 1, first);
    let keys: Vec<_> = one.iter().map(|(key, _)| key.as_str()).collect();
    let expected = [
        "traffic/photos/every",
        "traffic/photos/first",
        "traffic/video/uplink/octets",
        "traffic/video/downlink/rate",
        "traffic/video/first",
    ];
    assert_eq!(keys, expected);
    assert!((60..=100).contains(&one[2].1), "{one:?}");
    assert!([4_000_000, 12_000_000].contains(&one[3].1), "{one:?}");
    assert_ne!(drawn(&scenario, 1, "imsi-999700000002002"), one);
    assert_ne!(drawn(&scenario, 2, first), one);
    // Whatever else is in the file.
    let without = MANY.split("      messages:").next().unwrap().trim_end();
    let more = with_stream(without).replace("count: 30", "count: 31");
    assert_eq!(drawn(&parse(&more), 1, first), one);

    let traffic = traffic(&scenario, "meters").unwrap();
    let streams: Vec<_> = traffic
        .of_phone(Source::Own, 1, first.parse().unwrap())
        .collect();
    let (name, session, video) = &streams[2];
    assert_eq!((name.as_str(), session.get()), ("video", 1));
    let octets = Random::Fixed(one[2].1);
    let uplink = rusty_core_codec::stream::Size::Packets(Random::Fixed(1), octets);
    assert_eq!(video.uplink, Some(uplink));

    let same = parse(EXAMPLE).groups["people"].portions[0]
        .profile
        .traffic
        .clone()
        .unwrap();
    assert!(same.is_the_same_for_all());
    assert_eq!(
        same.drawn(Source::Own, 1, first.parse().unwrap()).count(),
        0
    );
}

#[test]
fn a_group_without_traffic_sends_none() {
    let quiet = edited(
        "    profile: simple_camera/1\n    real_packets: \"0%\"\n",
        "",
    );
    let quiet = parse(&quiet);
    assert_eq!(quiet.every_phone().len(), 54);
    assert_eq!(traffic(&quiet, "cameras"), None);
    assert!(traffic(&quiet, "people").is_some());
}

#[test]
fn hash_covers_traffic() {
    let original = parse(EXAMPLE).hash();
    let with_downlink = format!("{UPLINK}\n        downlink: {{packets: 1, octets: 60}}");
    for (from, to) in [
        ("simple_camera/1", "simple_phone/1"),
        ("\"0%\"", "\"1%\""),
        ("every: 5s", "every: 6s"),
        ("every: 5s", "every: {from: 5s, to: 6s}"),
        ("readings:", "other:"),
        ("packets: 2", "packets: 3"),
        ("octets: 200", "octets: 201"),
        (UPLINK, &with_downlink),
    ] {
        assert_ne!(parse(&edited(from, to)).hash(), original, "{to}");
    }
    for spelled_out in [
        edited("    traffic:", "    real_packets: \"100%\"\n    traffic:"),
        edited("every: 5s", "every: 5s\n        session: 1"),
        edited("every: 5s", "every: 5s\n        first: every"),
        edited("every: 5s", "every: 5000ms"),
    ] {
        assert_eq!(parse(&spelled_out).hash(), original);
    }
}

/// A tool may write the defaults of the schema into a file.
#[test]
fn the_defaults_in_the_schema_are_real() {
    let schema: Json = serde_json::from_str(&json_schema()).unwrap();
    let default = |place: &str| schema.pointer(&format!("/$defs/{place}/default"));
    let share = default("GroupFile/properties/real_packets");
    assert_eq!(share, Some(&"100%".into()));
    let session = default("Stream/properties/session");
    assert_eq!(session, Some(&1.into()));
    let first = default("Stream/properties/first");
    assert_eq!(first, Some(&"every".into()));
    assert_eq!(default("GroupFile/properties/traffic"), None);
}

#[test]
fn rejects_traffic_that_cannot_be() {
    const LIMITS: &str = "a burst has 1 to 10000 packets of 40 to 1358 octets";
    for (from, to, line, message) in [
        ("\"0%\"", "\"101%\"", "real_packets:", "invalid share"),
        ("\"0%\"", "\"010%\"", "real_packets:", "invalid share"),
        ("\"0%\"", "\"%\"", "real_packets:", "invalid share"),
        ("\"0%\"", "\"+5%\"", "real_packets:", "invalid share"),
        ("\"0%\"", "\"0.5%\"", "real_packets:", "invalid share"),
        ("\"0%\"", "50", "real_packets:", "invalid share"),
        (
            "    profile: simple_camera/1\n",
            "",
            "real_packets:",
            "needs the key `traffic`",
        ),
        ("every: 5s", "every: 0s", "every: 0s", "more than zero"),
        ("packets: 2", "packets: 0", "uplink:", LIMITS),
        ("packets: 2", "packets: 10001", "uplink:", LIMITS),
        ("octets: 200", "octets: 39", "uplink:", LIMITS),
        ("octets: 200", "octets: 1359", "uplink:", LIMITS),
        (
            UPLINK,
            "uplink: {packets: 1, octets: 60}\n        downlink: {packets: 0, octets: 60}",
            "downlink:",
            LIMITS,
        ),
        ("every: 5s", "often: 5s", "often: 5s", "unknown field"),
    ] {
        rejects(&edited(from, to), line, message);
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table with one entry per mistake")]
fn rejects_numbers_that_cannot_be() {
    let average = "only go inside of `each_time`";
    let order = "`from` has to be less than `to`";
    for (from, to, message) in [
        ("every: 5s", "every: {from: 5s, to: 5s}", order),
        ("every: 5s", "every: {each_time: {from: 6s, to: 5s}}", order),
        ("every: 5s", "every: {average: 5s}", average),
        ("every: 5s", "every: {average: 5s, at_most: 9s}", average),
        ("every: 5s", "every: {from: 5s}", "either `from` and `to`"),
        (
            "every: 5s",
            "every: {from: 5s, average: 6s}",
            "either `from` and `to`",
        ),
        ("every: 5s", "every: {}", "either `from` and `to`"),
        (
            "every: 5s",
            "every: {each_time: 5s}",
            "expected a map with keys",
        ),
        ("every: 5s", "every: {each_time: {}}", "`each_time` holds"),
        (
            "every: 5s",
            "every: {each_time: {median: 5s}}",
            "`each_time` holds",
        ),
        (
            "every: 5s",
            "every: {each_time: {from: 1s, to: 5s, at_most: 4s}}",
            "`each_time` holds",
        ),
        (
            "every: 5s",
            "every: {each_time: {each_time: {average: 1s}}}",
            "`each_time` holds",
        ),
        (
            "every: 5s",
            "every: {each_time: {median: 5s, average: 5s}}",
            "less than `average`",
        ),
        (
            "every: 5s",
            "every: {each_time: {median: 0s, average: 5s}}",
            "more than zero",
        ),
        (
            "every: 5s",
            "every: {each_time: {average: 5s, at_most: 5s}}",
            "more than `average`",
        ),
        (
            "every: 5s",
            "every: {each_time: {average: 0s}}",
            "more than zero",
        ),
        ("every: 5s", "every: {from: 0s, to: 5s}", "more than zero"),
        (
            "every: 5s",
            "every: {one_of: {1s: \"50%\", 2s: \"49%\"}}",
            "add up to 99%",
        ),
        ("every: 5s", "every: {one_of: {}}", "add up to 0%"),
        (
            "every: 5s",
            "every: {one_of: {1s: 50, 2s: 50}}",
            "invalid share",
        ),
        (
            "every: 5s",
            "every: {from: {from: 1s, to: 2s}, to: 5s}",
            "inside of each other",
        ),
        ("every: 5s", "every: 5", "invalid time"),
        ("every: 5s", "every: [5s]", "expected a value, or a map"),
        ("every: 5s", "every:", "`every` has no value"),
        (
            "every: 5s",
            "every: {one_of: 5s}",
            "values with their shares",
        ),
        (
            "every: 5s",
            "every: {one_of: {5s: [100%]}}",
            "expected a share",
        ),
        ("packets: 2", "packets: true", "invalid number"),
        (
            "uplink: {",
            "uplink: 5kB\n        downlink: {",
            "expected a map with keys",
        ),
        ("every: 5s", "every: 500kB", "invalid time"),
        ("packets: 2", "packets: 2.5", "invalid number"),
        ("packets: 2", "packets: -2", "invalid number"),
        ("packets: 2", "packets: 2s", "invalid number"),
        (
            "packets: 2",
            "packets: {from: 0, to: 5}",
            "1 to 10000 packets",
        ),
        (
            "packets: 2",
            "packets: {each_time: {average: 10001}}",
            "1 to 10000 packets",
        ),
        (
            "packets: 2",
            "packets: {each_time: {average: 100, at_most: 10001}}",
            "1 to 10000 packets",
        ),
        (
            UPLINK,
            "uplink: {size: {each_time: {median: 1kB, average: 2kB, at_most: 14MB}}}",
            "40 to 13580000 octets",
        ),
        (
            UPLINK,
            "uplink: {packets: 2}",
            "either `packets` and `octets`",
        ),
        (UPLINK, "uplink: {}", "either `packets` and `octets`"),
        (
            UPLINK,
            "uplink: {size: 5kB, packets: 1}",
            "either `packets` and `octets`",
        ),
        (UPLINK, "uplink: {size: 5}", "invalid size \"5\""),
        (UPLINK, "uplink: {size: 5kb}", "invalid size \"5kb\""),
        (UPLINK, "uplink: {size: 0B}", "invalid size"),
        (UPLINK, "uplink: {size: 1.5MB}", "invalid size"),
        (UPLINK, "uplink: {size: 99999999999GB}", "too large"),
        (UPLINK, "uplink: {size: 39B}", "40 to 13580000 octets"),
        (UPLINK, "uplink: {size: 14MB}", "40 to 13580000 octets"),
        (UPLINK, "uplink: {rate: 22Mbps}", "can give 13750000 octets"),
        (UPLINK, "uplink: {rate: 100}", "invalid rate"),
        (
            UPLINK,
            "uplink: {packets: 1, octets: 60}\n        first: {each_time: {average: 1s}}",
            "leave out `each_time`",
        ),
        (
            UPLINK,
            "uplink: {packets: 1, octets: 60}\n        first: soon",
            "invalid time",
        ),
        (UPLINK, "first: 1s", "needs `uplink` or `downlink`"),
        (
            "every: 5s",
            "every: 5s\n        session: 16",
            "from 1 to 15",
        ),
        ("every: 5s", "session: 1", "needs the key `every`"),
        (
            "every: 5s",
            "every: 5s\n        session: 2",
            "needs a step with `do: open_session` for data session 2",
        ),
    ] {
        let yaml = edited(from, to);
        let problems = Scenario::parse(&yaml).expect_err(to);
        let [problem] = &problems[..] else {
            panic!("{to}: {problems:?}")
        };
        assert!(problem.message.contains(message), "{to}: {problem}");
        // Close to what is wrong, and never at the start of the file.
        let lines = 40..=60;
        assert!(lines.contains(&problem.line), "{to}: {problem}");
    }
    let often = with_stream("a: {every: 999us, downlink: {packets: 1, octets: 40}}");
    rejects(&often, "a:", "at most every `1ms`");
    let often = often.replace("999us", "{each_time: {median: 999us, average: 1s}}");
    rejects(&often, "a:", "at most every `1ms`");
    assert!(Scenario::parse(&often.replace("999us", "1ms")).is_ok());
}

#[test]
fn a_group_has_1_to_32_streams() {
    let streams = |count: u32| {
        let each = (0..count).map(|i| format!("s{i}: {{every: 5s, {UPLINK}}}"));
        with_stream(&each.collect::<Vec<_>>().join("\n      "))
    };
    assert_eq!(
        traffic(&parse(&streams(32)), "meters")
            .unwrap()
            .streams
            .len(),
        32
    );
    rejects(&streams(33), "s0:", "`traffic` holds 1 to 32 streams");
    let none = edited("traffic:\n", "traffic: {}\n").replace(
        "      readings:\n        every: 5s\n        uplink: {packets: 2, octets: 200}\n",
        "",
    );
    rejects(&none, "traffic: {}", "`traffic` holds 1 to 32 streams");
}

/// Files of version 0.3.0 had one stream without a name, and it was random unless they said `steady`.
#[test]
fn says_how_to_write_what_changed() {
    let example = with_stream("OLD");
    for (old, new) in [
        (
            "every: 5s\n      uplink: {packets: 2, octets: 200}",
            "{data: {every: {each_time: {from: 0s, to: 10s}}, uplink: {packets: 2, octets: 200}}}",
        ),
        (
            "every: 45s\n      timing: steady\n      uplink: {packets: 2, octets: 200}\n      \
             downlink: {packets: 1, octets: 60}",
            "{data: {every: 45s, uplink: {packets: 2, octets: 200}, downlink: {packets: 1, octets: 60}}}",
        ),
        (
            "every: 45s\n      timing: steady\n      uplink: {packets: 2, octets: 40}\n      \
             downlink: {packets: 1, octets: 39}",
            "{data: {every: 45s, uplink: {packets: 2, octets: 40}, downlink: {packets: 1, octets: 40}}}",
        ),
    ] {
        rejects(
            &example.replace("OLD", old),
            "every:",
            &format!("Write `traffic: {new}`"),
        );
        let says_why = "The shortest packet has 40 octets now";
        let problems = Scenario::parse(&example.replace("OLD", old)).unwrap_err();
        let is_said = problems.iter().any(|it| it.message.contains(says_why));
        assert_eq!(is_said, old.contains("octets: 39"));
        let block = format!("    traffic:\n      {old}\n");
        let changed = edited(
            "    traffic:\n      readings:\n        every: 5s\n        uplink: {packets: 2, octets: 200}\n",
            &block,
        );
        let changed = changed.replace(&block, &format!("    traffic: {new}\n"));
        assert!(Scenario::parse(&changed).is_ok(), "{changed}");
    }
}

/// Until version 0.4.0, a group could say what kind of device its phones are.
#[test]
fn says_which_preset_a_device_is_now() {
    let phones = |keys: &str| {
        let camera = "    profile: simple_camera/1\n    real_packets: \"0%\"\n";
        edited(camera, &format!("    {}\n", keys.replace("; ", "\n    ")))
    };
    for (old, advice, new) in [
        (
            "open_session_after: 1s; device: camera",
            "Write `profile: simple_camera/1` instead, and remove `open_session_after`",
            "profile: simple_camera/1",
        ),
        (
            "device: sensor; open_session_after: 2s; area: {from: {x: 0, y: 0}, to: {x: 9, y: 9}}; \
             mobility: {model: still}",
            "Write `profile: cameras` instead, remove `open_session_after` and `mobility` here, and \
             in the section `profiles`, write `cameras: {preset: simple_sensor/1, \
             open_session_after: 2s, mobility: {model: still}}`",
            "profile: cameras",
        ),
        (
            "device: smartphone",
            "Write `profile: cameras` instead, and in the section `profiles`, write `cameras: \
             {preset: simple_phone/1, open_session_after: none}`",
            "profile: cameras",
        ),
        (
            "open_session_after: 1s; device: camera; traffic: {a: {every: 1s, uplink: {size: 1kB}}}",
            "Remove it, because `traffic` says it already",
            "open_session_after: 1s; traffic: {a: {every: 1s, uplink: {size: 1kB}}}",
        ),
    ] {
        rejects(&phones(old), "device:", advice);
        let profile = advice.split_once("write `cameras").map(|(_, it)| {
            let step = "timeline:\n  opens: {at: 9s, who: cameras, do: open_session}\n";
            (
                format!("profiles:\n  cameras{}\n", it.trim_end_matches('`')),
                step,
            )
        });
        let mut changed = phones(new);
        if let Some((profile, step)) = profile {
            changed = changed.replace("profiles:\n", &profile);
            changed = changed.replace("timeline:\n", step);
        }
        assert!(Scenario::parse(&changed).is_ok(), "{changed}");
    }
    let profile = |keys: &str| edited("{preset: simple_phone/1, open_session_after: 500ms}", keys);
    for (keys, advice) in [
        (
            "{device: smartphone, open_session_after: 500ms}",
            "Write `preset: simple_phone/1` instead",
        ),
        (
            "{device: smartphone}",
            "Write `preset: simple_phone/1` and `open_session_after: none` instead",
        ),
    ] {
        rejects(&profile(keys), "person:", advice);
    }
    rejects(
        &edited(
            "    profile: simple_camera/1\n",
            "    profile: person\n    device: camera\n",
        ),
        "device:",
        "Remove it here. The profile of these phones can have `preset: simple_camera/1`",
    );
    // No version knew this.
    rejects(&phones("device: car"), "device:", "unknown field `device`");
}

#[test]
fn traffic_needs_a_data_session() {
    rejects(
        &edited("500ms}", "none}"),
        "profile: person",
        "`traffic` of the profile person needs the key `open_session_after`, or a step with `do: open_session`",
    );
    let meters = EXAMPLE.replace("slice: \"3\"\n    open_session_after: 1s", "slice: \"3\"");
    let message = "`traffic` needs the key `open_session_after`";
    rejects(&meters, "every: 5s", message);
    let step = "timeline:\n  zz: {at: 9s, who: meters, do: open_session}\n";
    assert!(Scenario::parse(&meters.replacen("timeline:\n", step, 1)).is_ok());
    rejects(
        &edited("500ms}", "0s}"),
        "person:",
        "at the moment that it starts to register",
    );
    assert!(Scenario::parse(&edited("500ms}", "1ns}")).is_ok());
}

/// The cameras open their sessions after two seconds, and the last meter after 5.9.
#[test]
fn traffic_needs_time() {
    let message = "not all of these phones can send traffic";
    let quick = |stop: &str| {
        let yaml = edited("over: 5s", "over: 1s");
        yaml.replace("at: 30s", &format!("at: {stop}"))
    };
    rejects(&quick("6900ms"), "meters-start:", message);
    assert!(Scenario::parse(&quick("6900001us")).is_ok());
    rejects(&quick("5900ms"), "meters-start:", "the run stops before");
}

/// Phones that come back shortly before the end do what there is still time for.
#[test]
fn a_later_registration_needs_no_time() {
    for again in [
        "zz-return: {at: 29s, who: cameras, do: register}",
        "zz-return: {at: 29s, who: [cameras-1, people-2], do: register}",
        "zz-return: {at: 29s, who: {of: cameras, share: \"50%\"}, do: register}",
        "zz-return: {at: 29s, who: {at_gnb: gnb-1}, do: register}",
    ] {
        let yaml = edited("timeline:\n", &format!("timeline:\n  {again}\n"));
        let found = Scenario::parse(&yaml);
        assert!(found.is_ok(), "{again}: {found:?}");
    }
}

/// Neither the only registration of a phone nor the first of its group is a later one.
#[test]
fn a_first_registration_needs_time() {
    let yaml = edited(
        "timeline:\n",
        "timeline:\n  zz: {at: 29s, who: WHO, do: register}\n",
    );
    assert!(Scenario::parse(&yaml.replace("WHO", "cameras-2")).is_ok());
    let start = "  cameras-start:";
    let without = yaml.lines().filter(|line| !line.starts_with(start));
    let without = without.collect::<Vec<_>>().join("\n");
    for who in ["cameras", "cameras-2"] {
        rejects(&without.replace("WHO", who), "zz:", "the run stops before");
    }
    // But not those who did a step in which they registered, or who are at a gNB.
    let some = "aa: {at: 5s, who: {of: cameras, share: \"50%\"}, do: register}\n  zz:";
    for who in ["{step: aa}", "{at_gnb: gnb-1}"] {
        let yaml = without.replace("WHO", who).replacen("zz:", some, 1);
        let found = Scenario::parse(&yaml);
        assert!(found.is_ok(), "{who}: {found:?}");
    }
    // Two steps can be for all of them together.
    let rest = "aa: {at: 5s, who: {of: cameras, share: \"50%\"}, do: register}\n  \
                bb: {at: 6s, who: {of: cameras, except: aa}, do: register}\n  zz:";
    let yaml = without.replace("WHO", "cameras");
    let found = Scenario::parse(&yaml.replacen("zz:", rest, 1));
    assert!(found.is_ok(), "{found:?}");
    // But not if those whom the second leaves out did something else.
    let first = "{of: cameras, share: \"50%\"}, do: register}";
    let other = rest.replace(first, "{of: cameras, share: \"50%\"}, do: ping}");
    rejects(
        &yaml.replacen("zz:", &other, 1),
        "zz:",
        "the run stops before",
    );
    // Some of them may not have registered before.
    for step in [
        "aa: {at: 5s, who: {of: cameras, share: \"50%\"}, do: register}",
        "aa: {at: 5s, who: cameras, do: register, stages: [{share: \"50%\"}]}",
    ] {
        let yaml = without.replace("WHO", "cameras");
        let yaml = yaml.replacen("  zz:", &format!("  {step}\n  zz:"), 1);
        rejects(&yaml, "zz:", "the run stops before");
    }
}

/// Bursts that come soon by chance can be too small for a rate, but not all of them.
#[test]
fn a_rate_has_to_fit_the_average_time() {
    let rate = |every: &str, rate: &str| {
        with_stream(&format!(
            "a:\n        every: {every}\n        uplink: {{rate: {rate}}}"
        ))
    };
    // As much as the largest burst.
    parse(&rate("2s", "54320kbps"));
    rejects(
        &rate("2s", "54321kbps"),
        "uplink:",
        "this rate can give 13580250",
    );
    parse(&rate("{each_time: {from: 0s, to: 2s}}", "1kbps"));
    rejects(
        &rate("{from: 1ms, to: 2s}", "1kbps"),
        "uplink:",
        "this rate can give 0",
    );
    // Nobody can tell what a rate gives in such a time.
    let order = "`from` has to be less than `to`";
    rejects(&rate("{from: 5s, to: 2s}", "100Mbps"), "every:", order);
}

const VIDEO: &str = "traffic: {video: {every: 1s, uplink: {packets: 1, octets: 90}}}";

/// The example with one more step at 10 s.
fn with_step(step: &str) -> String {
    let timeline = format!("timeline:\n  new: {{at: 10s, {step}}}\n");
    edited("timeline:\n", &timeline)
}

/// What the new step does.
fn action(yaml: &str) -> Action {
    match &parse(yaml).timeline["new"].what {
        What::Phones { action, .. } => action.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn steps_can_change_traffic() {
    let changed = |step: &str| action(&with_step(&format!("who: meters, do: {step}")));
    let Action::ChangeTraffic(Some(traffic)) = changed(&format!("change_traffic, {VIDEO}")) else {
        panic!("no traffic");
    };
    let names: Vec<_> = traffic.streams.keys().map(Name::as_str).collect();
    assert_eq!(names, ["video"]);
    assert_eq!(traffic.streams["video"].every, Value::Fixed(SECOND));
    assert_eq!(traffic.server, None);
    let none = changed("change_traffic, traffic: none, for: 5s");
    assert_eq!(none, Action::ChangeTraffic(None));
    assert_eq!(changed("resume_habits"), Action::ResumeHabits);
}

#[test]
fn a_step_draws_other_numbers_than_the_group() {
    let every = "every: {from: 1s, to: 9s}, uplink: {packets: 1, octets: 90}";
    let step = with_step(&format!(
        "who: meters, do: change_traffic, traffic: {{readings: {{{every}}}}}"
    ));
    let Action::ChangeTraffic(Some(traffic)) = action(&step) else {
        panic!("no traffic");
    };
    let phone: Supi = "imsi-999700000002001".parse().unwrap();
    let every = |step| {
        let (.., stream) = traffic.of_phone(step, 1, phone).next().unwrap();
        stream.every
    };
    let drawn = [
        every(Source::Own),
        every(Source::Step("new")),
        every(Source::Step("newer")),
    ];
    assert!(drawn[0] != drawn[1] && drawn[1] != drawn[2] && drawn[0] != drawn[2]);
    assert_eq!(every(Source::Step("new")), drawn[1]);
}

#[test]
fn wrong_changes_of_traffic_are_refused() {
    let stream = "{every: 1s, uplink: {packets: 1, octets: 90}}";
    let many: Vec<_> = (0..33).map(|n| format!("s{n}: {stream}")).collect();
    let many = many.join(", ");
    let many = format!("who: meters, do: change_traffic, traffic: {{{many}}}");
    for (step, message) in [
        ("who: meters, do: change_traffic", "needs the key `traffic`"),
        (
            "who: meters, do: change_traffic, traffic: {}",
            "1 to 32 streams",
        ),
        (
            "who: meters, do: change_traffic, traffic: some",
            "`traffic` is `none`, or holds streams by their names",
        ),
        (
            "who: meters, do: change_traffic, traffic: none, server: internet",
            "leave this out",
        ),
        (
            "who: meters, do: change_traffic, traffic: {a: {every: 1s}}",
            "`uplink` or `downlink`",
        ),
        (
            "who: meters, do: change_traffic, traffic: {a: {every: 1s, session: 3, uplink: {packets: 1, octets: 90}}}",
            "nobody opens data session 3",
        ),
        ("who: gnb-1, do: change_traffic, traffic: none", "gnb-1"),
        (
            "who: meters, do: ping, traffic: none",
            "`change_traffic`, phones, groups and profiles",
        ),
        (
            "who: meters, do: resume_habits, for: 5s",
            "`change_traffic`",
        ),
        (&many, "32"),
    ] {
        rejects(&with_step(step), "new:", message);
    }
    let elsewhere = format!("who: meters, do: change_traffic, server: tv, {VIDEO}");
    rejects(&with_step(&elsewhere), "new:", "tv");
}
