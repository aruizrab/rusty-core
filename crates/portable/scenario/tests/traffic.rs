//! Tests of the traffic of groups against `scenarios/traffic.yaml`.

use std::time::Duration;

use rusty_core_codec::load::Burst;
use rusty_core_scenario::{Device, GroupTraffic, Scenario, Timing, json_schema};
use serde_json::Value;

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

#[test]
fn phones_send_what_their_group_or_device_says() {
    let scenario = parse(EXAMPLE);
    let burst = |packets, octets| Burst::new(packets, octets).unwrap();
    for (group, every, timing, uplink, downlink, real_percent) in [
        (
            "people",
            20,
            Timing::Random,
            burst(20, 100),
            Some(burst(100, 1358)),
            10,
        ),
        (
            "cameras",
            1,
            Timing::Steady,
            burst(100, 1358),
            Some(burst(5, 60)),
            0,
        ),
        ("meters", 5, Timing::Steady, burst(2, 200), None, 100),
    ] {
        let traffic = traffic(&scenario, group).expect("this group has traffic");
        assert_eq!(traffic.every, Duration::from_secs(every), "{group}");
        assert_eq!(traffic.timing, timing, "{group}");
        assert_eq!(traffic.uplink, uplink, "{group}");
        assert_eq!(traffic.downlink, downlink, "{group}");
        assert_eq!(traffic.real_percent, real_percent, "{group}");
    }
    assert_eq!(
        scenario.groups["cameras"].portions[0].profile.device,
        Some(Device::Camera)
    );
    assert_eq!(scenario.groups["meters"].portions[0].profile.device, None);
}

#[test]
fn a_group_can_change_the_traffic_of_its_device() {
    let yaml = edited("    traffic:\n", "    device: sensor\n    traffic:\n");
    let changed = parse(&yaml);
    assert_eq!(
        changed.groups["meters"].portions[0].profile.device,
        Some(Device::Sensor)
    );
    let original = parse(EXAMPLE);
    assert_eq!(traffic(&changed, "meters"), traffic(&original, "meters"));

    let sensor = edited("device: camera", "device: sensor");
    let sensor = traffic(&parse(&sensor), "cameras").unwrap();
    assert_eq!(sensor.every, Duration::from_secs(60));
    assert_eq!(sensor.timing, Timing::Random);
    assert_eq!(sensor.uplink, Burst::new(1, 100).unwrap());
    assert_eq!(sensor.downlink, Some(Burst::new(1, 60).unwrap()));

    // Random if the file does not say it.
    let random = edited("      timing: steady\n", "");
    let random = traffic(&parse(&random), "meters").unwrap();
    assert_eq!(random.timing, Timing::Random);
}

#[test]
fn a_group_without_traffic_sends_none() {
    let quiet = edited("    device: camera\n    real_packets: \"0%\"\n", "");
    let quiet = parse(&quiet);
    assert_eq!(quiet.every_phone().len(), 54);
    assert_eq!(traffic(&quiet, "cameras"), None);
    assert!(traffic(&quiet, "people").is_some());
}

#[test]
fn hash_covers_traffic() {
    let original = parse(EXAMPLE).hash();
    let with_downlink = format!("{UPLINK}\n      downlink: {{packets: 1, octets: 60}}");
    for (from, to) in [
        ("device: camera", "device: smartphone"),
        ("    traffic:", "    device: sensor\n    traffic:"),
        ("\"0%\"", "\"1%\""),
        ("every: 5s", "every: 6s"),
        ("timing: steady", "timing: random"),
        ("packets: 2", "packets: 3"),
        ("octets: 200", "octets: 201"),
        (UPLINK, &with_downlink),
    ] {
        assert_ne!(parse(&edited(from, to)).hash(), original, "{to}");
    }
    let spelled_out = edited("    traffic:", "    real_packets: \"100%\"\n    traffic:");
    assert_eq!(parse(&spelled_out).hash(), original);
    let random = edited("timing: steady", "timing: random");
    let default = edited("      timing: steady\n", "");
    assert_eq!(parse(&random).hash(), parse(&default).hash());
}

/// A tool may write the defaults of the schema into a file.
#[test]
fn the_defaults_in_the_schema_are_real() {
    let schema: Value = serde_json::from_str(&json_schema()).unwrap();
    let default = |place: &str| schema.pointer(&format!("/$defs/{place}/default"));
    let share = default("GroupFile/properties/real_packets");
    assert_eq!(share, Some(&"100%".into()));
    let timing = default("TrafficFile/properties/timing");
    assert_eq!(timing, Some(&"random".into()));
    for key in ["device", "traffic"] {
        assert_eq!(default(&format!("GroupFile/properties/{key}")), None);
    }
}

#[test]
fn rejects_traffic_that_cannot_be() {
    const LIMITS: &str = "a burst has 1 to 10000 packets of 32 to 1358 octets";
    for (from, to, line, message) in [
        (
            "device: camera",
            "device: car",
            "device:",
            "unknown variant",
        ),
        ("device: camera", "device:", "device:", ""),
        ("\"0%\"", "\"101%\"", "real_packets:", "invalid share"),
        ("\"0%\"", "\"010%\"", "real_packets:", "invalid share"),
        ("\"0%\"", "\"%\"", "real_packets:", "invalid share"),
        ("\"0%\"", "\"+5%\"", "real_packets:", "invalid share"),
        ("\"0%\"", "\"0.5%\"", "real_packets:", "invalid share"),
        ("\"0%\"", "50", "real_packets:", "invalid share"),
        (
            "    device: camera\n",
            "",
            "real_packets:",
            "needs the key `device` or `traffic`",
        ),
        ("every: 5s", "every: 0s", "every: 0s", "more than zero"),
        ("packets: 2", "packets: 0", "uplink:", LIMITS),
        ("packets: 2", "packets: 10001", "uplink:", LIMITS),
        ("octets: 200", "octets: 31", "uplink:", LIMITS),
        ("octets: 200", "octets: 1359", "uplink:", LIMITS),
        (
            UPLINK,
            "uplink: {packets: 1, octets: 60}\n      downlink: {packets: 0, octets: 60}",
            "downlink:",
            LIMITS,
        ),
        ("timing: steady", "timing: often", "timing: often", ""),
        ("timing: steady", "rate: 5", "rate: 5", "unknown field"),
    ] {
        rejects(&edited(from, to), line, message);
    }
}

#[test]
fn traffic_needs_a_data_session() {
    let without = |text: &str| edited("    open_session_after: 1s\n", text);
    rejects(
        &without(""),
        "device: camera",
        "`device` needs the key `open_session_after`",
    );
    let meters = EXAMPLE.replace("slice: \"3\"\n    open_session_after: 1s", "slice: \"3\"");
    let message = "`traffic` needs the key `open_session_after`";
    rejects(&meters, "every: 5s", message);
    rejects(
        &without("    open_session_after: 0s\n"),
        "open_session_after: 0s",
        "at the moment that it starts to register",
    );
    assert!(Scenario::parse(&without("    open_session_after: 1ns\n")).is_ok());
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
