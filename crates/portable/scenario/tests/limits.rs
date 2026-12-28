//! Tests of limits against `scenarios/crowded-cell.yaml`.

use std::{collections::BTreeMap, time::Duration};

use rusty_core_codec::session::BitRate;
use rusty_core_scenario::{
    CellLimits, FaultInterface, LimitChange, LinkLimits, Name, NewLimit, Problem, Scenario, What,
};

const EXAMPLE: &str = include_str!("../../../../scenarios/crowded-cell.yaml");
/// A scenario without limits.
const TRAFFIC: &str = include_str!("../../../../scenarios/traffic.yaml");
const CELL: &str = "cell: {downlink: 400Mbps, uplink: 50Mbps, delay: 4ms, queue: 1MB}";
const N3: &str = "n3: {rate: 1Gbps, delay: 5ms, queue: 2MB}";

/// The example with this instead of that.
fn with(before: &str, after: &str) -> String {
    assert!(EXAMPLE.contains(before), "{before}");
    EXAMPLE.replacen(before, after, 1)
}

/// The example with more steps, one on each line.
fn steps(steps: &[&str]) -> String {
    let steps = (1..).zip(steps);
    let steps: Vec<_> = steps
        .map(|(number, step)| format!("  s{number}: {{{step}}}\n"))
        .collect();
    with("timeline:\n", &format!("timeline:\n{}", steps.concat()))
}

fn parse(yaml: &str) -> Scenario {
    Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}\n{yaml}"))
}

/// Expects one problem, at the word that is given.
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

fn name(name: &str) -> Name {
    name.parse().expect("a name")
}

const fn mbps(number: u64) -> Option<BitRate> {
    BitRate::new(number * 1_000_000)
}

const fn millis(number: u64) -> Duration {
    Duration::from_millis(number)
}

/// The numbers of a cell, in the order of [`CellLimits`].
type Numbers = (
    Option<BitRate>,
    Option<BitRate>,
    Option<Duration>,
    Option<u64>,
    Option<u32>,
);

const fn numbers(cell: &CellLimits) -> Numbers {
    (
        cell.downlink,
        cell.uplink,
        cell.delay,
        cell.queue,
        cell.phones,
    )
}

/// An interface, and the numbers of its links in the order of [`LinkLimits`].
type OfLinks = (
    FaultInterface,
    Option<BitRate>,
    Option<Duration>,
    Option<u64>,
);

fn link_numbers(links: &BTreeMap<FaultInterface, LinkLimits>) -> Vec<OfLinks> {
    let links = links.iter();
    let links = links.map(|(on, link)| (*on, link.rate, link.delay, link.queue));
    links.collect()
}

#[test]
fn reads_limits() {
    let scenario = parse(EXAMPLE);
    let limits = &scenario.limits;
    assert_eq!(limits.full_after, Duration::from_millis(100));
    let expected = (mbps(400), mbps(50), Some(millis(4)), Some(1_000_000), None);
    assert_eq!(numbers(&limits.all.cell), expected);
    let expected = [
        (FaultInterface::N2, None, Some(millis(5)), None),
        (
            FaultInterface::N3,
            mbps(1000),
            Some(millis(5)),
            Some(2_000_000),
        ),
    ];
    assert_eq!(link_numbers(&limits.all.links), expected);

    // Each number of its own counts alone.
    assert_eq!(scenario.gnbs["town"].limits, None);
    let own = scenario.gnbs["village"].limits.as_ref().unwrap();
    let expected = (
        mbps(80),
        mbps(5),
        Some(millis(4)),
        Some(1_000_000),
        Some(18),
    );
    assert_eq!(numbers(&own.cell), expected);
    assert_eq!(own.links, limits.all.links);
}

#[test]
fn none_takes_a_limit_away() {
    let own = "cell: {downlink: 80Mbps, uplink: 5Mbps, phones: 18}";
    let yaml = with(own, "cell: {uplink: none, delay: none, phones: none}");
    let scenario = parse(&yaml);
    let village = scenario.gnbs["village"].limits.as_ref().unwrap();
    let expected = (mbps(400), None, None, Some(1_000_000), None);
    assert_eq!(numbers(&village.cell), expected);
}

#[test]
fn reads_changes() {
    let change = "at: 1s, who: village, do: change_limits";
    let yaml = steps(&[
        &format!("{change}, for: 2s, uplink: \"50%\", queue: 20kB, phones: none"),
        "at: 1s, who: {interface: sbi}, do: change_limits, delay: 30ms",
    ]);
    let scenario = parse(&yaml);
    let change = |name: &str| match &scenario.timeline[name].what {
        What::ChangeLimits(change) => change,
        other => panic!("{other:?}"),
    };
    let LimitChange::Cell { gnb, change: cell } = change("s1") else {
        panic!("no cell")
    };
    assert_eq!(gnb, &name("village"));
    assert_eq!((cell.downlink, cell.delay), (None, None));
    assert_eq!(cell.uplink, Some(NewLimit::Share(50)));
    assert_eq!(cell.queue, Some(NewLimit::Is(20_000)));
    assert_eq!(cell.phones, Some(NewLimit::None));
    let step = &scenario.timeline["s1"];
    assert_eq!(step.lasts, Some(Duration::from_secs(2)));
    assert!(!step.fault);

    let LimitChange::Links {
        interface,
        from,
        to,
        change: link,
    } = change("digger")
    else {
        panic!("no link")
    };
    let ends = (from.clone(), to.clone());
    assert_eq!(*interface, FaultInterface::N3);
    assert_eq!(ends, (Some(name("upf")), Some(name("town"))));
    assert_eq!(link.rate, Some(NewLimit::Share(2)));
    assert_eq!((link.delay, link.queue), (None, None));
    assert!(scenario.timeline["digger"].fault);

    let LimitChange::Links {
        interface, from, ..
    } = change("s2")
    else {
        panic!("no link")
    };
    assert_eq!((*interface, from), (FaultInterface::Sbi, &None));
}

#[test]
fn the_hash_only_knows_limits_that_are_there() {
    let hash = |yaml: &str| parse(yaml).hash();
    let without = hash(TRAFFIC);
    for nothing in [
        "limits: {}\n",
        "limits: {full_after: 100ms}\n",
        "limits: {cell: {downlink: none, delay: 0s}, links: {n3: {rate: none}, sbi: {delay: 0s}}}\n",
    ] {
        let yaml = TRAFFIC.replacen("gnbs:\n", &format!("{nothing}gnbs:\n"), 1);
        assert_eq!(hash(&yaml), without, "{nothing}");
    }
    let yaml = TRAFFIC.replacen(
        "gnbs:\n",
        "limits: {links: {sbi: {delay: 1ms}}}\ngnbs:\n",
        1,
    );
    assert_ne!(hash(&yaml), without);

    // It makes no difference where a number is that comes to the same, and how it is written.
    let usual = hash(EXAMPLE);
    assert_eq!(
        hash(&with("uplink: 5Mbps", "uplink: 5000kbps, delay: 4ms")),
        usual
    );
    let empty = "    tracking_area: \"000001\"\n    limits: {cell: {delay: 4ms}}\n  village:";
    let yaml = with("    tracking_area: \"000001\"\n  village:", empty);
    assert_eq!(hash(&yaml), usual);
    assert_ne!(hash(&with("uplink: 5Mbps", "uplink: 6Mbps")), usual);
}

#[test]
fn rejects_limits_that_make_no_sense() {
    let small = "a queue needs at least 2kB, so that the longest packet has room";
    let share = "only a step with `change_limits` can say a share";
    let rate = "invalid rate \"0Mbps\", expected a whole number above zero and a unit (kbps, Mbps, \
                Gbps, Tbps), such as 10Mbps";
    let size = "invalid size \"2000\", expected a whole number above zero and a unit (B, kB, MB, \
                GB), such as 2MB";
    for (cell, word, message) in [
        ("cell: {downlink: 0Mbps}", "0Mbps", rate),
        ("cell: {downlink: \"50%\"}", "\"50%\"", share),
        ("cell: {downlink: 1Mbps, queue: 1999B}", "1999B", small),
        ("cell: {downlink: 1Mbps, queue: 2000}", "2000", size),
        (
            "cell: {queue: 2kB}",
            "2kB",
            "nothing ever waits here without `downlink` or `uplink`, so this queue does nothing",
        ),
    ] {
        rejects(&with(CELL, cell), word, message);
    }
    let zero = "`phones` has to be more than zero";
    rejects(&with("phones: 18", "phones: 0"), "0", zero);
    let xn = "`xn` needs the section `radio`, because only moving phones need it";
    let yaml = with(N3, &format!("{N3}\n    xn: {{delay: 1ms}}"));
    rejects(&yaml, "1ms", xn);
    let alone = "nothing ever waits here without `rate`, so this queue does nothing";
    rejects(&with("n2: {delay: 5ms}", "n2: {queue: 5kB}"), "5kB", alone);
}

#[test]
fn rejects_changes_that_make_no_sense() {
    const CELL: &str = "at: 1s, who: village, do: change_limits";
    let on = |who: &str, rest: &str| format!("at: 1s, who: {who}, do: change_limits{rest}");
    let no_gnb = |name: &str| {
        format!(
            "{name} is no gNB, and only a cell or a link such as `{{interface: n3}}` has limits"
        )
    };
    for (step, word, message) in [
        (
            CELL.to_owned(),
            "change_limits",
            "this changes nothing, so add one of `downlink`, `uplink`, `delay`, `queue`, `phones`"
                .to_owned(),
        ),
        (
            format!("{CELL}, rate: 1Mbps"),
            "1Mbps",
            "a cell has `downlink` and `uplink` instead of `rate`".to_owned(),
        ),
        (
            format!("{CELL}, uplink: \"0%\""),
            "\"0%\"",
            "invalid share \"0%\", expected a whole number from 1 to 1000 and a percent sign, such \
             as 50%"
                .to_owned(),
        ),
        (
            on("town", ", phones: \"50%\""),
            "\"50%\"",
            "the cell of town usually has no `phones`, so there is no share of it".to_owned(),
        ),
        (on("amf", ", delay: 1ms"), "amf", no_gnb("amf")),
        (
            on("[village, town]", ", delay: 1ms"),
            "[village",
            "this step is for one cell or for links, so write the name of a gNB here, or a link \
             such as `{interface: n3}`"
                .to_owned(),
        ),
        (
            on("village", ", delay: 1ms, every: 5s"),
            "5s",
            "`every` needs the key `for` here, or the first round would never be over".to_owned(),
        ),
        (
            on("townspeople-1", ", delay: 1ms"),
            "townspeople-1",
            no_gnb("townspeople-1"),
        ),
        (
            on("{interface: radio}", ", delay: 1ms"),
            "radio",
            "for the radio of a gNB, write only its name".to_owned(),
        ),
        (
            on("{interface: sbi}", ", rate: 1Mbps"),
            "1Mbps",
            "messages on `sbi` have no size, so they can only have a `delay`".to_owned(),
        ),
        (
            on("{interface: n3}", ", downlink: 1Mbps"),
            "1Mbps",
            "a link only has `rate`, `delay` and `queue`".to_owned(),
        ),
        (
            on("{interface: n6}", ", rate: \"50%\""),
            "\"50%\"",
            "this link usually has no `rate`, so there is no share of it".to_owned(),
        ),
    ] {
        rejects(&steps(&[&step]), word, &message);
    }
}

#[test]
fn a_number_changes_only_once_at_a_time() {
    let twice = "another step changes `downlink` here at that time already, on line 58";
    let first = "at: 1s, who: village, do: change_limits, downlink: 1Mbps";
    let second = "at: 2s, who: village, do: change_limits, downlink: 2Mbps";
    let yaml = steps(&[first]);
    let line = yaml.lines().position(|line| line.contains("s1:")).unwrap() + 1;
    let twice = twice.replace("58", &line.to_string());
    rejects(&steps(&[first, second]), "2Mbps", &twice);
    // One of them can end where the other begins, and other numbers are free.
    parse(&steps(&[&format!("{first}, for: 1s"), second]));
    let other = "at: 2s, who: village, do: change_limits, uplink: 2Mbps";
    parse(&steps(&[first, other]));

    // Links meet if a message can belong to both.
    let on_n2 = |ends: &str| {
        format!("at: 1s, who: {{interface: n2, {ends}}}, do: change_limits, delay: 9ms")
    };
    let twice = twice.replace("downlink", "delay");
    let yaml = steps(&[&on_n2("from: amf"), &on_n2("to: village")]);
    rejects(&yaml, "9ms", &twice);
    parse(&steps(&[&on_n2("to: town"), &on_n2("to: village")]));
    parse(&steps(&[&on_n2("from: amf"), &on_n2("to: amf")]));
    // No message on N2 goes from one gNB to another.
    parse(&steps(&[&on_n2("from: town"), &on_n2("to: village")]));
}

/// Each UPF has links of its own.
#[test]
fn a_step_can_name_a_upf() {
    let yaml = include_str!("../../../../scenarios/several-upfs.yaml");
    let with = |one: &str, other: &str| {
        let step = |name: &str, ends: &str| {
            format!("  {name}: {{at: 1s, who: {{{ends}}}, do: change_limits, delay: 9ms}}\n")
        };
        let steps = format!("timeline:\n{}{}", step("one", one), step("other", other));
        yaml.replacen("timeline:\n", &steps, 1)
    };
    for (one, other) in [
        ("interface: n4, from: edge", "interface: n4, to: central"),
        ("interface: n4, to: edge", "interface: n4, to: central"),
        ("interface: n6, from: edge", "interface: n6, to: edge"),
        ("interface: n3, from: edge", "interface: n3, from: west"),
        ("interface: n3, to: edge", "interface: n3, to: west"),
        ("interface: n3", "interface: n4"),
    ] {
        parse(&with(one, other));
    }
    for (one, other) in [
        ("interface: n4, from: smf", "interface: n4, to: central"),
        ("interface: n6, from: edge", "interface: n6, to: cache"),
        ("interface: n3, from: edge", "interface: n3, to: west"),
        ("interface: sbi, from: amf", "interface: sbi, to: smf"),
    ] {
        let problems = Scenario::parse(&with(one, other)).unwrap_err();
        assert_eq!(problems.len(), 1, "{one} and {other}: {problems:?}");
    }
}

/// Keys that also exist elsewhere.
#[test]
fn a_change_of_policy_needs_a_rate() {
    let policy = include_str!("../../../../scenarios/policy-changes.yaml");
    for wrong in ["\"50%\"", "none"] {
        let yaml = policy.replacen("uplink: 1Mbps", &format!("uplink: {wrong}"), 1);
        assert_ne!(yaml, policy);
        let problems = Scenario::parse(&yaml).unwrap_err();
        assert_eq!(problems.len(), 1, "{problems:?}");
    }
}
