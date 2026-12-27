//! Tests of the traffic of groups against `scenarios/traffic.yaml` and `scenarios/push.yaml`.

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_codec::{load::Burst, push::Push};
use rusty_core_scenario::{
    Action, Device, Name, PushOrder, Scenario, Timing, Traffic, json_schema,
};
use rusty_core_types::PduSessionId;
use serde_json::Value;

const EXAMPLE: &str = include_str!("../../../../scenarios/traffic.yaml");
const PUSH: &str = include_str!("../../../../scenarios/push.yaml");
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

/// The traffic of each phone, and when it starts.
fn traffic(scenario: &Scenario) -> BTreeMap<Name, (Duration, Traffic)> {
    let steps = scenario.every_step().into_iter();
    let traffic = steps.filter_map(|step| match step.action {
        Action::StartTraffic(traffic) => Some((step.phone, (step.at, traffic))),
        _ => None,
    });
    traffic.collect()
}

/// The traffic of the phones in one group.
fn of_group(scenario: &Scenario, group: &str) -> BTreeMap<Name, (Duration, Traffic)> {
    let mut traffic = traffic(scenario);
    let prefix = format!("{group}-");
    traffic.retain(|phone, _| phone.as_str().starts_with(&prefix));
    traffic
}

/// How many phones of a group send real packets.
fn real(scenario: &Scenario, group: &str) -> usize {
    let traffic = of_group(scenario, group);
    traffic.values().filter(|(_, traffic)| traffic.real).count()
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
    let phones = traffic(&scenario);
    assert_eq!(phones.len(), 54);
    let burst = |packets, octets| Burst::new(packets, octets).unwrap();
    for (phone, every, timing, uplink, downlink) in [
        (
            "people-1",
            20,
            Timing::Random,
            burst(20, 100),
            Some(burst(100, 1358)),
        ),
        (
            "cameras-4",
            1,
            Timing::Steady,
            burst(100, 1358),
            Some(burst(5, 60)),
        ),
        ("meters-30", 5, Timing::Steady, burst(2, 200), None),
    ] {
        let (at, traffic) = &phones[phone];
        assert_eq!(traffic.session, PduSessionId::new(1).unwrap());
        assert_eq!(traffic.every, Duration::from_secs(every), "{phone}");
        assert_eq!(traffic.timing, timing, "{phone}");
        assert_eq!(traffic.uplink, uplink, "{phone}");
        assert_eq!(traffic.downlink, downlink, "{phone}");
        assert_eq!(traffic.until, Duration::from_secs(29), "{phone}");
        // It starts with the data session.
        let steps = scenario.every_step();
        let mut steps = steps.iter().filter(|step| step.phone.as_str() == phone);
        let open = steps.find(|step| matches!(step.action, Action::OpenSession(_)));
        assert_eq!(open.unwrap().at, *at, "{phone}");
    }
    assert_eq!(scenario.groups["cameras"].device, Some(Device::Camera));
    assert_eq!(scenario.groups["meters"].device, None);
}

#[test]
fn a_group_can_change_the_traffic_of_its_device() {
    let yaml = edited("    traffic:\n", "    device: sensor\n    traffic:\n");
    let changed = parse(&yaml);
    assert_eq!(changed.groups["meters"].device, Some(Device::Sensor));
    assert_eq!(traffic(&changed), traffic(&parse(EXAMPLE)));

    let sensor = edited("device: camera", "device: sensor");
    let (_, sensor) = &traffic(&parse(&sensor))["cameras-1"];
    assert_eq!(sensor.every, Duration::from_secs(60));
    assert_eq!(sensor.timing, Timing::Random);
    assert_eq!(sensor.uplink, Burst::new(1, 100).unwrap());
    assert_eq!(sensor.downlink, Some(Burst::new(1, 60).unwrap()));

    // Random if the file does not say it.
    let random = edited("      timing: steady\n", "");
    let (_, random) = &traffic(&parse(&random))["meters-1"];
    assert_eq!(random.timing, Timing::Random);
}

#[test]
fn a_group_without_traffic_sends_none() {
    let quiet = edited("    device: camera\n    real_packets: \"0%\"\n", "");
    let quiet = parse(&quiet);
    assert_eq!(quiet.every_phone().len(), 54);
    assert_eq!(of_group(&quiet, "cameras"), BTreeMap::new());
    assert_eq!(traffic(&quiet).len(), 50);
}

/// With 4,000 phones, a tenth is 400, give or take 19 (one standard deviation).
#[test]
fn the_share_of_real_packets_is_kept() {
    let many = |share: &str| {
        let yaml = edited("count: 20", "count: 4000").replace("\"10%\"", share);
        // The other groups need identities that are still free.
        let yaml = yaml.replace("000001001", "000009001");
        parse(&yaml.replace("000002001", "000009101"))
    };
    let tenth = many("\"10%\"");
    let count = real(&tenth, "people");
    assert!((320..=480).contains(&count), "{count}");
    assert_eq!(real(&many("\"0%\""), "people"), 0);
    assert_eq!(real(&many("\"100%\""), "people"), 4000);

    // Whoever sends real packets also does with a larger share.
    let half = of_group(&many("\"50%\""), "people");
    let tenth = of_group(&tenth, "people");
    let chosen = tenth.iter().filter(|(_, (_, traffic))| traffic.real);
    for (phone, _) in chosen {
        assert!(half[phone].1.real, "{phone}");
    }

    let absent = edited("    real_packets: \"10%\"\n", "");
    assert_eq!(real(&parse(&absent), "people"), 20);
}

/// Which phones do so is part of the result of a seed, so change it only on purpose.
/// Computed with Python.
#[test]
fn the_choice_of_phones_stays_the_same_between_versions() {
    let phones = of_group(&parse(EXAMPLE), "people");
    let chosen = phones.iter().filter(|(_, (_, traffic))| traffic.real);
    let chosen: Vec<_> = chosen.map(|(phone, _)| phone.as_str()).collect();
    assert_eq!(chosen, ["people-13", "people-17"]);
}

#[test]
fn changing_one_group_leaves_the_traffic_of_the_others() {
    let original = of_group(&parse(EXAMPLE), "people");
    for (from, to) in [
        ("count: 30", "count: 3"),
        ("device: camera", "device: sensor"),
        ("\"0%\"", "\"50%\""),
        ("every: 5s", "every: 1ms"),
        ("cameras", "aliens"),
    ] {
        assert!(EXAMPLE.contains(from), "{from}");
        let changed = parse(&EXAMPLE.replace(from, to));
        assert_eq!(of_group(&changed, "people"), original, "{to}");
    }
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
    let timing = default("PushFile/properties/timing");
    assert_eq!(timing, Some(&"random".into()));
    for key in ["device", "traffic", "push"] {
        assert_eq!(default(&format!("GroupFile/properties/{key}")), None);
    }
}

#[test]
fn rejects_traffic_that_cannot_be() {
    const LIMITS: &str = "a burst has 1 to 10000 packets of 40 to 1358 octets";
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
            "needs the key `device`, `traffic` or `push`",
        ),
        ("every: 5s", "every: 0s", "every: 0s", "more than zero"),
        ("packets: 2", "packets: 0", "uplink:", LIMITS),
        ("packets: 2", "packets: 10001", "uplink:", LIMITS),
        ("octets: 200", "octets: 39", "uplink:", LIMITS),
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
    let again = |at: &str| {
        let steps = format!(
            "  zz-leave: {{at: 20s, who: cameras, do: deregister}}\n  \
             zz-return: {{at: {at}, who: cameras, do: register}}\n"
        );
        let yaml = edited("timeline:\n", &format!("timeline:\n{steps}"));
        let steps = parse(&yaml).every_step().into_iter();
        let late = steps.filter(|step| step.phone.as_str() == "cameras-1");
        let late = late.filter(|step| step.at > Duration::from_secs(20));
        late.map(|step| match step.action {
            Action::Register => "register",
            Action::OpenSession(_) => "open",
            Action::StartTraffic(_) => "send",
            action => panic!("{action:?}"),
        })
        .collect::<Vec<_>>()
    };
    // They open their sessions after one second.
    assert_eq!(again("27999ms"), ["register", "open", "send"]);
    assert_eq!(again("28s"), ["register", "open"]);
    assert_eq!(again("28999ms"), ["register", "open"]);
    assert_eq!(again("29s"), ["register"]);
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
}

/// The scenario in which a host sends on its own, with one piece of text replaced.
fn push_edited(from: &str, to: &str) -> String {
    assert!(PUSH.contains(from), "the example does not contain {from:?}");
    PUSH.replacen(from, to, 1)
}

/// What each phone orders, and when.
fn orders(scenario: &Scenario) -> BTreeMap<String, (Duration, PushOrder)> {
    let steps = scenario.every_step().into_iter();
    let orders = steps.filter_map(|step| match step.action {
        Action::OrderPush(order) => Some((step.phone.as_str().to_owned(), (step.at, order))),
        _ => None,
    });
    orders.collect()
}

#[test]
fn phones_order_what_their_group_says() {
    let scenario = parse(PUSH);
    let orders = orders(&scenario);
    assert_eq!(orders.len(), 15);
    for (phone, packets, octets, every, is_random) in [
        ("phones-10", 3, 500, 20, true),
        ("meters-5", 1, 60, 30, false),
    ] {
        let (at, order) = &orders[phone];
        let burst = Burst::new(packets, octets).unwrap();
        let push = Push::new(burst, Duration::from_secs(every)).unwrap();
        assert_eq!(order.push, push, "{phone}");
        assert_eq!(order.random.is_some(), is_random, "{phone}");
        assert_eq!(order.session, PduSessionId::new(1).unwrap());
        assert_eq!(order.until, Duration::from_secs(119));
        assert!(order.real);
        let steps = scenario.every_step();
        let mut steps = steps.iter().filter(|step| step.phone.as_str() == phone);
        let open = steps.find(|step| matches!(step.action, Action::OpenSession(_)));
        assert_eq!(open.unwrap().at, *at, "{phone}");
    }
    // Each phone has times of its own.
    assert_ne!(orders["phones-1"].1.random, orders["phones-2"].1.random);
    // The sensors still have the traffic of their device.
    assert_eq!(traffic(&scenario).len(), 5);
    let examples = push_edited("    push:", "    real_packets: \"0%\"\n    push:");
    assert!(!self::orders(&parse(&examples))["phones-1"].1.real);
}

#[test]
fn hash_covers_what_the_host_sends() {
    let original = parse(PUSH).hash();
    for (from, to) in [
        ("every: 20s", "every: 21s"),
        ("timing: steady", "timing: random"),
        ("packets: 3", "packets: 4"),
        ("octets: 500", "octets: 501"),
        ("    push:", "    real_packets: \"1%\"\n    push:"),
        (
            "    push:\n      every: 20s\n      packets: 3\n      octets: 500\n",
            "",
        ),
    ] {
        assert_ne!(parse(&push_edited(from, to)).hash(), original, "{to}");
    }
    let spelled_out = push_edited("packets: 3", "timing: random\n      packets: 3");
    assert_eq!(parse(&spelled_out).hash(), original);
}

#[test]
fn rejects_what_a_host_cannot_send() {
    let packets = "a burst from the host has 1 to 32 packets";
    let octets = "a burst from the host has 40 to 1358 octets in each packet";
    let every = "at least 1 ms";
    for (from, to, line, message) in [
        ("packets: 3", "packets: 0", "packets: 0", packets),
        ("packets: 3", "packets: 33", "packets: 33", packets),
        ("octets: 500", "octets: 39", "octets: 39", octets),
        ("octets: 500", "octets: 1359", "octets: 1359", octets),
        ("every: 20s", "every: 0s", "every: 0s", every),
        ("every: 20s", "every: 999us", "every: 999us", every),
        ("every: 20s", "each: 20s", "each: 20s", "unknown field"),
        (
            "    open_session_after: 1s\n    push:",
            "    push:",
            "every: 20s",
            "`push` needs the key `open_session_after`",
        ),
        (
            "at: 2min",
            "at: 12s",
            "phones-start:",
            "not all of these phones can send traffic",
        ),
    ] {
        rejects(&push_edited(from, to), line, message);
    }
    for (from, to) in [
        ("packets: 3", "packets: 32"),
        ("octets: 500", "octets: 40"),
        ("every: 20s", "every: 1ms"),
    ] {
        parse(&push_edited(from, to));
    }
}
