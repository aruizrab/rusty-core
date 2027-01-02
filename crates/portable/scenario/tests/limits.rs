//! Tests of limits against `scenarios/crowded-cell.yaml`.

use std::time::Duration;

use rusty_core_codec::session::BitRate;
use rusty_core_scenario::{
    CellLimits, FaultInterface, LimitChange, LinkLimits, Name, NewLimit, Problem, Quantity,
    Scenario, Span, What,
};
use rusty_core_types::{Random, collections::BTreeMap};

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

/// A delay that is always the same.
const fn millis(number: u64) -> Random {
    Random::Fixed(number * 1_000_000)
}

/// The numbers of a cell, in the order of [`CellLimits`].
type Numbers = (
    Option<BitRate>,
    Option<BitRate>,
    Option<Random>,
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
type OfLinks = (FaultInterface, Option<BitRate>, Option<Random>, Option<u64>);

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
    assert_eq!(step.lasts, Some(Span::fixed(Duration::from_secs(2))));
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
fn a_delay_can_vary() {
    let yaml = with(
        "n2: {delay: 5ms}",
        "n2: {delay: {each_time: {from: 4ms, to: 9ms}}}",
    );
    let yaml = yaml.replacen("delay: 4ms", "delay: {each_time: {average: 3ms}}", 1);
    let step = "timeline:\n  s: {at: 1s, who: {interface: sbi}, do: change_limits, \
         delay: {each_time: {median: 1ms, average: 2ms, at_most: 400ms}}}\n";
    let scenario = parse(&yaml.replacen("timeline:\n", step, 1));
    let range = Random::Uniform {
        from: 4_000_000,
        to: 9_000_000,
    };
    let limits = &scenario.limits.all;
    assert_eq!(limits.links[&FaultInterface::N2].delay, Some(range));
    let exponential = Random::Exponential {
        average: 3_000_000,
        at_most: None,
    };
    assert_eq!(limits.cell.delay, Some(exponential));
    let own = scenario.gnbs["village"].limits.as_ref().unwrap();
    assert_eq!(own.cell.delay, Some(exponential));
    let What::ChangeLimits(LimitChange::Links { change, .. }) = &scenario.timeline["s"].what else {
        panic!("no link")
    };
    let expected = Random::LogNormal {
        median: 1_000_000,
        average: 2_000_000,
        at_most: Some(400_000_000),
    };
    assert_eq!(change.delay, Some(NewLimit::Is(expected)));
    assert!(
        LimitChange::Links {
            interface: FaultInterface::Sbi,
            from: None,
            to: None,
            change: *change,
        }
        .sets_limit()
    );
    assert_ne!(scenario.hash(), parse(EXAMPLE).hash());
}

#[test]
fn a_share_of_a_delay_that_varies_keeps_its_form() {
    let delay = Random::LogNormal {
        median: 10,
        average: 20,
        at_most: Some(100),
    };
    let half = Random::LogNormal {
        median: 5,
        average: 10,
        at_most: Some(50),
    };
    assert_eq!(delay.share(50), half);
    let range = Random::Uniform { from: 3, to: 8 };
    assert_eq!(range.share(200), Random::Uniform { from: 6, to: 16 });
}

#[test]
fn rejects_delays_that_make_no_sense() {
    let one_way = "a delay that varies does so all the time, so write it as {each_time: {from: 4ms, to: 9ms}}";
    for (delay, message) in [
        ("{from: 4ms, to: 9ms}", one_way),
        ("{one_of: {4ms: 50%, 9ms: 50%}}", one_way),
        (
            "{each_time: {from: 9ms, to: 4ms}}",
            "`from` has to be less than `to`",
        ),
        (
            "{each_time: {average: 5ms, at_most: 5ms}}",
            "`at_most` has to be more than `average`",
        ),
        (
            "{each_time: {average: 0s}}",
            "`average` has to be more than zero",
        ),
    ] {
        let yaml = with("n2: {delay: 5ms}", &format!("n2: {{delay: {delay}}}"));
        rejects(&yaml, "{", message);
    }
    let yaml = with(
        "n3: {rate: 1Gbps",
        "n3: {rate: {each_time: {average: 1Gbps}}",
    );
    rejects(&yaml, "{", "invalid type: map, expected a limit or `none`");
}

/// Files with delays that are always the same had these hashes before others were possible.
#[test]
fn a_fixed_delay_keeps_its_hash() {
    let step = "at: 1s, who: {interface: n2}, do: change_limits, delay: 9ms";
    let hash = |yaml: &str| parse(yaml).hash();
    assert_eq!(
        hash(EXAMPLE),
        "485f323791060af17b486842af9fe96365f5b24da6b920f69c2b1528f40db5fe"
    );
    assert_eq!(
        hash(&steps(&[step])),
        "6f18aedce0d3521c7f9e836fec2cb7e2e1e8f16f6703d6ba13e2397f7b3b3d5a"
    );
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
    let n9 = "`n9` needs a UPF whose key `upfs` names another one, because only they use it";
    let yaml = with(N3, &format!("{N3}\n    n9: {{delay: 1ms}}"));
    rejects(&yaml, "1ms", n9);
    let alone = "nothing ever waits here without `rate`, so this queue does nothing";
    rejects(&with("n2: {delay: 5ms}", "n2: {queue: 5kB}"), "5kB", alone);
}

#[test]
fn rejects_changes_that_make_no_sense() {
    const CELL: &str = "at: 1s, who: village, do: change_limits";
    let on = |who: &str, rest: &str| format!("at: 1s, who: {who}, do: change_limits{rest}");
    let no_gnb = |name: &str| {
        format!(
            "{name} is no gNB or core function, and besides them only links such as `{{interface: n3}}` have \
             limits"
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
            "a cell only has `downlink`, `uplink`, `delay`, `queue` and `phones`".to_owned(),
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
        (on("internet", ", delay: 1ms"), "internet", no_gnb("internet")),
        // It says nothing about the keys of a cell, because this is none.
        (on("internet", ", rate: 5Mbps"), "internet", no_gnb("internet")),
        (
            on("[village, town]", ", delay: 1ms"),
            "[village",
            "this step is for one cell, one core function or for links, so write the name of a gNB or \
             function here, or a link such as `{interface: n3}`"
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

/// What counts then is decided in the run, because only that knows when some steps begin.
#[test]
fn steps_can_change_the_same_number_at_the_same_time() {
    let change = "who: village, do: change_limits, downlink";
    let first = format!("at: 1s, {change}: 1Mbps");
    parse(&steps(&[&first, &format!("at: 2s, {change}: 2Mbps")]));
    parse(&steps(&[
        &first,
        &format!("after: s1, for: {{from: 1s, to: 2s}}, {change}: 2Mbps"),
    ]));
    // The queue is useful while another step sets the rate.
    let n6 = "at: 1s, who: {interface: n6}, do: change_limits";
    let queue = format!("{n6}, queue: 10kB");
    parse(&steps(&[&format!("{n6}, rate: 1Mbps"), &queue]));
    for useless in [&queue, &format!("{queue}, rate: none")] {
        Scenario::parse(&steps(&[useless])).unwrap_err();
    }
}

#[test]
fn only_what_can_make_a_difference_sets_a_limit() {
    let sets_limit = |who: &str, change: &str| {
        let step = format!("at: 1s, who: {who}, do: change_limits, {change}");
        let steps = parse(&steps(&[&step])).named_steps();
        let step = steps.iter().find(|step| step.name == "s1").unwrap();
        step.limits.as_ref().unwrap().sets_limit()
    };
    for (who, change, expected) in [
        ("town", "delay: 0s", false),
        ("town", "queue: 10kB", false),
        ("town", "phones: none", false),
        ("town", "delay: 100ms", false),
        ("town", "delay: 101ms", true),
        ("town", "delay: \"100%\"", false),
        ("town", "delay: \"101%\"", true),
        ("town", "delay: {each_time: {from: 1ms, to: 90ms}}", false),
        ("town", "delay: {each_time: {from: 1ms, to: 200ms}}", true),
        ("town", "delay: {each_time: {average: 6ms}}", false),
        ("town", "delay: {each_time: {average: 7ms}}", true),
        (
            "town",
            "delay: {each_time: {average: 7ms, at_most: 100ms}}",
            false,
        ),
        ("town", "phones: 5", true),
        ("town", "uplink: 1Mbps", true),
        ("{interface: n6}", "delay: 0s", false),
        ("{interface: n6}", "delay: 1ms", false),
        ("{interface: n6}", "delay: 1s", true),
        ("{interface: n6}", "rate: 1Mbps", true),
        ("amf", "time: 0s", false),
        ("amf", "at_once: 2", false),
        ("amf", "time: 1ms", true),
        ("upf", "user_plane: {rate: none}", false),
        ("upf", "user_plane: {packets: 5}", true),
    ] {
        assert_eq!(sets_limit(who, change), expected, "{who} {change}");
    }
}

#[test]
fn a_step_can_name_a_upf() {
    let yaml = include_str!("../../../../scenarios/several-upfs.yaml");
    for ends in [
        "interface: n4, from: edge",
        "interface: n4, from: smf, to: central",
        "interface: n6, from: edge, to: cache",
        "interface: n3, to: west",
    ] {
        let step = format!("  one: {{at: 1s, who: {{{ends}}}, do: change_limits, delay: 9ms}}");
        parse(&yaml.replacen("timeline:", &format!("timeline:\n{step}"), 1));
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

/// From 64 times the average and 16 times the longest, so 80 times a delay that is always the same.
#[test]
fn the_longest_delay_says_how_long_everything_takes() {
    let within = |yaml: &str| parse(yaml).settles_within();
    assert_eq!(within(TRAFFIC), Duration::ZERO);
    let with_limits =
        |limits: &str| TRAFFIC.replacen("\ngnbs:", &format!("\nlimits: {limits}\ngnbs:"), 1);
    let millis = |millis: u64| Duration::from_millis(80 * millis);
    assert_eq!(within(&with_limits("{cell: {delay: 3ms}}")), millis(3));
    let links = with_limits("{cell: {delay: 3ms}, links: {n2: {delay: 4ms}, sbi: {delay: 2ms}}}");
    assert_eq!(within(&links), millis(4));
    let own = "    limits: {links: {n3: {delay: 5ms}}}\n";
    let area = "    tracking_area: \"000001\"\n";
    assert!(links.contains(area));
    let own = links.replacen(area, &format!("{area}{own}"), 1);
    assert_eq!(within(&own), millis(5));
    let step = "  slow: {at: 1s, who: {interface: n4}, do: change_limits, delay: 6ms}\n";
    let step = own.replacen("timeline:\n", &format!("timeline:\n{step}"), 1);
    assert_eq!(within(&step), millis(6));
    // Steps that limit the network later change nothing about the time before.
    for later in ["delay: 101ms", "delay: \"110%\"", "rate: 1Mbps"] {
        let slow =
            format!("  slow: {{at: 1s, who: {{interface: n2}}, do: change_limits, {later}}}\n");
        let later = own.replacen("timeline:\n", &format!("timeline:\n{slow}"), 1);
        assert!(parse(&later).has_limits());
        assert_eq!(within(&later), millis(5), "{slow}");
    }
    // Others that hold from the start do.
    for limits in [
        "{cell: {delay: 3ms, downlink: 9Mbps}}",
        "{cell: {delay: 101ms}}",
    ] {
        assert_eq!(within(&with_limits(limits)), Duration::ZERO, "{limits}");
    }
    // At most 9 ms, and 5 ms on average.
    let range = with_limits("{links: {n2: {delay: {each_time: {from: 1ms, to: 9ms}}}}}");
    let range = within(&range).as_micros();
    assert!((463_999..=464_000).contains(&range), "{range}");
}

/// On Xn, the limits are those of the gNB that sends.
#[test]
fn a_share_on_xn_is_of_what_the_sender_has() {
    let yaml = include_str!("../../../../scenarios/moving-phones.yaml");
    let scenario = Scenario::parse(yaml).unwrap();
    let mut names = scenario.gnbs.keys();
    let (one, other) = (names.next().unwrap(), names.next().unwrap());
    let share = |from: &Name, to: &Name| {
        let limits = format!("\n  {one}:\n    limits: {{links: {{xn: {{delay: 1ms}}}}}}\n");
        let who = format!("{{interface: xn, from: {from}, to: {to}}}");
        let step = format!(
            "\ntimeline:\n  more: {{at: 1s, who: {who}, do: change_limits, delay: \"200%\"}}\n"
        );
        let yaml = yaml.replacen(&format!("\n  {one}:\n"), &limits, 1);
        Scenario::parse(&yaml.replacen("\ntimeline:\n", &step, 1))
    };
    share(one, other).unwrap();
    let problems = share(other, one).unwrap_err();
    assert_eq!(
        problems[0].message,
        format!("this link of {other} usually has no `delay`, so there is no share of it")
    );
}

#[test]
fn a_part_of_the_phones_gets_a_part_of_each_cell_and_link() {
    let step =
        "at: 1s, who: town, do: change_limits, uplink: 10Mbps, phones: 7, delay: 1ms, queue: 3kB";
    let other = "at: 1s, who: village, do: change_limits, downlink: 20Mbps";
    let wire =
        "at: 1s, who: {interface: n3}, do: change_limits, rate: 300Mbps, delay: 2ms, queue: 1MB";
    let yaml = steps(&[step, other, wire]).replacen("limits:\n", "limits:\n  scale: 10%\n", 1);
    let scenario = parse(&yaml);
    let cell = scenario.limits.all.cell;
    assert_eq!((cell.downlink, cell.uplink), (mbps(40), mbps(5)));
    // One phone has these for itself.
    assert_eq!((cell.delay, cell.queue), (Some(millis(4)), Some(1_000_000)));
    let link = scenario.limits.all.links[&FaultInterface::N3];
    let expected = (mbps(100), Some(millis(5)), Some(200_000));
    assert_eq!((link.rate, link.delay, link.queue), expected);
    // Its own limits, and those that it has from all, are each made smaller once.
    let village = scenario.gnbs["village"].limits.as_ref().expect("its own");
    let cell = village.cell;
    assert_eq!(
        (cell.downlink, cell.uplink, cell.phones),
        (mbps(8), BitRate::new(500_000), Some(1))
    );
    assert_eq!(village.links[&FaultInterface::N3], link);
    // So are those of each gNB of a group.
    let group = "gnb_groups:\n  masts: {count: 2, first_id: 000101/24, tracking_area: \"000001\", \
                 limits: {cell: {downlink: 80Mbps, phones: 20}}}\ntimeline:\n";
    let masts = parse(&yaml.replacen("timeline:\n", group, 1));
    let of_mast = masts.gnbs["masts-2"].limits.as_ref().expect("its own");
    let cell = of_mast.cell;
    assert_eq!((cell.downlink, cell.phones), (mbps(8), Some(2)));
    let What::ChangeLimits(LimitChange::Cell { change, .. }) = &scenario.timeline["s1"].what else {
        panic!("{:?}", scenario.timeline["s1"]);
    };
    let is = |number| Some(NewLimit::Is(number));
    assert_eq!(
        (change.uplink, change.phones),
        (mbps(1).map(NewLimit::Is), Some(NewLimit::Is(1)))
    );
    assert_eq!(
        (change.delay, change.queue),
        (Some(NewLimit::Is(millis(1))), is(3_000))
    );
    let What::ChangeLimits(LimitChange::Cell { change, .. }) = &scenario.timeline["s2"].what else {
        panic!("{:?}", scenario.timeline["s2"]);
    };
    assert_eq!(change.downlink, mbps(2).map(NewLimit::Is));
    let What::ChangeLimits(LimitChange::Links { change, .. }) = &scenario.timeline["s3"].what
    else {
        panic!("{:?}", scenario.timeline["s3"]);
    };
    assert_eq!(
        (change.rate, change.delay, change.queue),
        (
            mbps(30).map(NewLimit::Is),
            Some(NewLimit::Is(millis(2))),
            is(100_000)
        )
    );
}

#[test]
fn a_part_of_the_phones_gets_a_part_of_the_links_of_a_upf() {
    let yaml = include_str!("../../../../scenarios/several-upfs.yaml")
        .replacen(
            "\n    edge:\n",
            "\n    edge:\n      limits: {links: {n3: {rate: 600Mbps}, n6: {rate: 400Mbps, queue: 1MB}}}\n",
            1,
        )
        .replacen(
            "\n  west:\n",
            "\n  west:\n    limits: {links: {n3: {queue: 500kB}}}\n",
            1,
        );
    let limits = "limits: {scale: 10%, links: {n3: {rate: 1Gbps, delay: 5ms, queue: 2MB}}}";
    let scenario = Scenario::parse(&format!("{yaml}\n{limits}\n")).unwrap();
    let own = scenario.network.upfs["edge"].limits.as_ref().unwrap();
    let of = |link: &LinkLimits| (link.rate, link.delay, link.queue);
    let n3 = (mbps(60), Some(millis(5)), Some(200_000));
    assert_eq!(of(&own.links[&FaultInterface::N3]), n3);
    let n6 = (mbps(40), None, Some(100_000));
    assert_eq!(of(&own.links[&FaultInterface::N6]), n6);
    // What the gNB says counts first.
    let to_west = (mbps(60), Some(millis(5)), Some(50_000));
    assert_eq!(of(&own.n3_to["west"]), to_west);
}
