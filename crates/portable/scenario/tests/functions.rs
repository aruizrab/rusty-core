//! Tests of the limits of core functions against `scenarios/busy-core.yaml`.

use std::time::Duration;

use rusty_core_codec::session::BitRate;
use rusty_core_scenario::{LimitChange, NewLimit, Problem, Scenario, What};

const EXAMPLE: &str = include_str!("../../../../scenarios/busy-core.yaml");
const AMF: &str = "amf: {at_once: 1, time: 4ms, times: {InitialUeMessage: 10ms}, queue: 80, back_off: none, ask_gnbs: none}";
const CHANGE: &str = "user_plane: {packets: \"20%\"}";

/// The example with this instead of that.
fn with(before: &str, after: &str) -> String {
    assert!(EXAMPLE.contains(before), "{before}");
    EXAMPLE.replacen(before, after, 1)
}

/// The example with one more step.
fn step(step: &str) -> String {
    with(
        "timeline:\n",
        &format!("timeline:\n  s: {{at: 1s, do: change_limits, {step}}}\n"),
    )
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

const fn millis(number: u64) -> Duration {
    Duration::from_millis(number)
}

#[test]
fn reads_functions() {
    let scenario = parse(EXAMPLE);
    let functions = &scenario.limits.functions;
    let names: Vec<_> = functions.keys().map(ToString::to_string).collect();
    assert_eq!(names, ["amf", "udm", "upf"]);
    let amf = &functions["amf"];
    let numbers = (amf.at_once, amf.time, amf.queue);
    assert_eq!(numbers, (Some(1), Some(millis(4)), Some(80)));
    assert_eq!(amf.times, [("InitialUeMessage".to_owned(), millis(10))]);
    assert_eq!(functions["udm"].at_once, None);
    let upf = &functions["upf"];
    // One at a time, if the file does not say it.
    assert_eq!(upf.at_once, Some(1));
    let packets = upf.user_plane;
    let numbers = (packets.packets, packets.rate, packets.queue);
    let expected = (Some(20_000), BitRate::new(1_000_000_000), Some(2_000_000));
    assert_eq!(numbers, expected);
}

#[test]
fn reads_changes() {
    let of = |yaml: &str, name: &str| match &parse(yaml).timeline[name].what {
        What::ChangeLimits(LimitChange::Function { function, change }) => {
            (function.to_string(), change.clone())
        }
        other => panic!("{other:?}"),
    };
    let (function, change) = of(EXAMPLE, "noisy-neighbor");
    assert_eq!(function, "upf");
    assert_eq!(change.user_plane.packets, Some(NewLimit::Share(20)));
    assert_eq!((change.time, change.queue), (None, None));

    let yaml = step("who: amf, at_once: 2, time: \"500%\", queue: 7");
    let (function, change) = of(&yaml, "s");
    assert_eq!(function, "amf");
    assert_eq!(change.at_once, Some(NewLimit::Is(2)));
    assert_eq!(change.time, Some(NewLimit::Share(500)));
    assert_eq!(change.queue, Some(NewLimit::Is(7)));
    let (_, change) = of(&step("who: amf, at_once: none"), "s");
    assert_eq!(change.at_once, Some(NewLimit::None));

    // Also with a name of its own.
    let several = include_str!("../../../../scenarios/several-upfs.yaml");
    let step = "  s: {at: 1s, who: edge, do: change_limits, time: 1ms}\n";
    let yaml = several.replacen("timeline:\n", &format!("timeline:\n{step}"), 1);
    assert_eq!(of(&yaml, "s").0, "edge");
}

#[test]
fn the_hash_only_knows_functions_with_limits() {
    let hash = |functions: &str| {
        let (start, rest) = EXAMPLE.split_once("limits:\n").unwrap();
        let (_, rest) = rest.split_once("\ngnbs:").unwrap();
        parse(&format!("{start}{functions}\ngnbs:{rest}").replace(CHANGE, "time: 1ms")).hash()
    };
    let without = hash("");
    for nothing in [
        "{}",
        "{amf: {}}",
        "{amf: {at_once: 1, time: 0s, queue: none}}",
    ] {
        let limits = format!("limits: {{functions: {nothing}}}\n");
        assert_eq!(hash(&limits), without, "{nothing}");
    }
    // The example has limits because of its step too.
    let traffic = include_str!("../../../../scenarios/traffic.yaml");
    let limits = "limits: {functions: {smf: {time: 1ms}}}\ngnbs:\n";
    assert!(!parse(traffic).has_limits());
    assert!(parse(&traffic.replacen("gnbs:\n", limits, 1)).has_limits());
    assert_ne!(hash("limits: {functions: {amf: {time: 1ms}}}\n"), without);
}

#[test]
fn reads_how_long_phones_are_turned_away() {
    let read = |amf: &str| parse(&with(AMF, amf));
    let time = |amf: &str| read(amf).limits.functions["amf"].back_off;
    assert_eq!(time("amf: {time: 1ms}"), None);
    assert_eq!(
        time("amf: {time: 1ms, back_off: 2s}"),
        Some(Duration::from_secs(2))
    );
    assert_eq!(
        time("amf: {time: 1ms, back_off: 186min}"),
        Some(Duration::from_mins(186))
    );
    assert_eq!(
        time("amf: {time: 1ms, back_off: none}"),
        Some(Duration::ZERO)
    );
    let asks = |amf: &str| read(amf).limits.functions["amf"].ask_gnbs;
    assert_eq!(asks("amf: {time: 1ms}"), None);
    assert_eq!(
        asks("amf: {time: 1ms, ask_gnbs: 10ms}"),
        Some(Duration::from_millis(10))
    );
    assert_eq!(
        asks("amf: {time: 1ms, ask_gnbs: none}"),
        Some(Duration::ZERO)
    );
    // It makes no difference whether a file spells out what holds anyway.
    assert_eq!(
        read("amf: {time: 1ms, back_off: 30min, ask_gnbs: 1s}").hash(),
        read("amf: {time: 1ms}").hash()
    );
    let tells = |ausf: &str| read(ausf).limits.functions["ausf"].tell_others;
    assert_eq!(tells("ausf: {time: 1ms}"), None);
    assert_eq!(
        tells("ausf: {time: 1ms, tell_others: 10ms}"),
        Some(Duration::from_millis(10))
    );
    assert_eq!(
        tells("ausf: {time: 1ms, tell_others: none}"),
        Some(Duration::ZERO)
    );
    assert_eq!(
        read("ausf: {time: 1ms, tell_others: 1s}").hash(),
        read("ausf: {time: 1ms}").hash()
    );
    let of_smf = |smf: &str| read(smf).limits.functions["smf"].back_off;
    assert_eq!(of_smf("smf: {time: 1ms}"), None);
    let longest = Some(Duration::from_hours(31));
    assert_eq!(of_smf("smf: {time: 1ms, back_off: 31h}"), longest);
    assert_ne!(
        read("amf: {time: 1ms, back_off: none}").hash(),
        read("amf: {time: 1ms}").hash()
    );
}

#[test]
fn rejects_functions_that_make_no_sense() {
    let useless = |needs: &str| {
        format!("nothing ever waits here without {needs}, so this queue does nothing")
    };
    let time = "`time` or `times`, or with `at_once: none`";
    for (amf, word, message) in [
        (
            "nssf: {time: 1ms}",
            "{time",
            "the network has no function named nssf, only amf, ausf, udm, smf, upf".to_owned(),
        ),
        (
            "town: {time: 1ms}",
            "{time",
            "the network has no function named town, only amf, ausf, udm, smf, upf".to_owned(),
        ),
        (
            "amf: {at_once: 0}",
            "0",
            "this has to be more than zero".to_owned(),
        ),
        ("amf: {queue: 5}", "5", useless(time)),
        ("amf: {at_once: none, time: 1ms, queue: 5}", "5", useless(time)),
        (
            "amf: {time: 1ms, queue: 5kB}",
            "5kB",
            "invalid number \"5kB\", expected a whole one".to_owned(),
        ),
        (
            "amf: {user_plane: {rate: 1Gbps}}",
            "{rate",
            "amf handles no user packets, only a UPF does".to_owned(),
        ),
        (
            "ausf: {back_off: 1min}",
            "1min",
            "ausf turns no phones away, only the AMF and the SMF do".to_owned(),
        ),
        (
            "smf: {back_off: 1s}",
            "1s",
            "phones can be told to wait for `2s` to `31h`, or `none`".to_owned(),
        ),
        (
            "smf: {back_off: 1861min}",
            "1861min",
            "phones can be told to wait for `2s` to `31h`, or `none`".to_owned(),
        ),
        (
            "smf: {ask_gnbs: 1s}",
            "1s",
            "smf asks no gNBs, only the AMF does".to_owned(),
        ),
        (
            "amf: {ask_gnbs: 9ms}",
            "9ms",
            "the AMF asks the gNBs again after `10ms` at least, or `none`".to_owned(),
        ),
        (
            "amf: {tell_others: 1s}",
            "1s",
            "the AMF tells no functions to hold back, but asks the gNBs with `ask_gnbs`".to_owned(),
        ),
        (
            "ausf: {tell_others: 9ms}",
            "9ms",
            "ausf asks others again after `10ms` at least, or `none`".to_owned(),
        ),
        (
            "amf: {back_off: 1999ms}",
            "1999ms",
            "phones can be told to stay away for `2s` to `186min`, or `none`".to_owned(),
        ),
        (
            "amf: {back_off: 187min}",
            "187min",
            "phones can be told to stay away for `2s` to `186min`, or `none`".to_owned(),
        ),
        (
            "ausf: {times: {Confirmed: 1ms}}",
            "1ms",
            "ausf gets no message named Confirmed, only Authenticate, Confirm, ConfirmAuthResponse, ContinueEap, GenerateAuthDataResponse"
                .to_owned(),
        ),
    ] {
        rejects(&with(AMF, amf), word, &message);
    }
    let packets = with("packets: 20000, rate: 1Gbps, ", "");
    let packets = packets.replace(CHANGE, "time: 1ms");
    rejects(&packets, "2MB", &useless("`packets` or `rate`"));
}

#[test]
fn rejects_changes_that_make_no_sense() {
    for (change, word, message) in [
        (
            "who: amf",
            "change_limits",
            "this changes nothing, so add one of `at_once`, `time`, `queue`",
        ),
        (
            "who: upf",
            "change_limits",
            "this changes nothing, so add one of `at_once`, `time`, `queue`, `user_plane`",
        ),
        (
            "who: upf, user_plane: {}",
            "{}",
            "this changes nothing, so add one of `packets`, `rate`, `queue`",
        ),
        (
            "who: amf, user_plane: {packets: 5}",
            "{packets",
            "a function only has `at_once`, `time`, `queue` and, if it is a UPF, `user_plane`",
        ),
        (
            "who: amf, delay: 1ms",
            "1ms",
            "a function only has `at_once`, `time`, `queue` and, if it is a UPF, `user_plane`",
        ),
        (
            "who: upf, delay: 1ms",
            "1ms",
            "a UPF itself has no `delay`, but its links have, such as `who: {interface: n3, from: upf}`",
        ),
        (
            "who: town, time: 1ms",
            "1ms",
            "a cell only has `downlink`, `uplink`, `delay`, `queue` and `phones`",
        ),
        (
            "who: pcf, time: 1ms",
            "pcf",
            "the network has no pcf, so add `pcf: {}` to `network`",
        ),
        (
            "who: amf, queue: 5kB",
            "5kB",
            "the queue of a function is a number of messages, such as 5000",
        ),
        (
            "who: town, downlink: 1Mbps, queue: 5000",
            "5000",
            "the queue of a cell or link needs a unit (B, kB, MB, GB), such as 2MB",
        ),
        (
            "who: smf, time: \"50%\"",
            "\"50%\"",
            "smf usually has no `time`, so there is no share of it",
        ),
        (
            "who: smf, queue: 5",
            "5}",
            "nothing ever waits here without `time` or `times`, or with `at_once: none`, so this \
             queue does nothing",
        ),
    ] {
        rejects(&step(change), word, message);
    }
}

/// Messages wait for time, and user packets for a speed. Both can come from another step.
#[test]
fn a_queue_in_a_step_needs_something_that_waits_there() {
    let with = |change, other| {
        let other = format!("timeline:\n  other: {{at: 1s, do: change_limits, {other}}}\n");
        step(change).replacen("timeline:\n", &other, 1)
    };
    parse(&with("who: smf, queue: 5", "who: smf, time: 1ms"));
    parse(&with(
        "who: upf, user_plane: {queue: 5kB}",
        "who: upf, user_plane: {packets: 5}",
    ));
    // Another step can set again what this one takes away.
    parse(&with(
        "who: amf, at_once: none, queue: 5",
        "who: amf, at_once: 1",
    ));
    parse(&with(
        "who: amf, time: none, queue: 5",
        "who: amf, time: 1ms",
    ));
    parse(&with(
        "who: upf, user_plane: {packets: none, rate: none, queue: 5kB}",
        "who: upf, user_plane: {packets: 100}",
    ));

    let useless =
        |needs| format!("nothing ever waits here without {needs}, so this queue does nothing");
    let time = useless("`time` or `times`, or with `at_once: none`");
    let speed = useless("`packets` or `rate`");
    for yaml in [
        // Nothing is ever handled there for long.
        step("who: ausf, at_once: 3, queue: 5"),
        with("who: smf, queue: 5", "who: smf, time: 0s"),
        with("who: smf, queue: 5", "who: ausf, time: 1ms"),
        // The step takes away itself what makes them wait.
        step("who: amf, at_once: none, queue: 5"),
        step("who: amf, time: none, queue: 5"),
        step("who: amf, time: 0s, queue: 5"),
        // A maximum speed is only for user packets.
        with("who: upf, queue: 5", "who: upf, user_plane: {packets: 5}")
            .replace("time: 1ms", "time: 0s"),
    ] {
        rejects(&yaml, "5}", &time);
    }
    let yaml = with("who: upf, user_plane: {queue: 5kB}", "who: upf, time: 1ms");
    let yaml = yaml.replace(
        ", user_plane: {packets: 20000, rate: 1Gbps, queue: 2MB}",
        "",
    );
    let yaml = yaml.replace("\"20%\"", "none");
    rejects(&yaml, "5kB", &speed);
    let one = "who: upf, user_plane: {packets: none, queue: 5kB}";
    parse(&step(one));
    let both = one.replace("none,", "none, rate: none,");
    // The step of the example gives it a share of its usual speed again.
    parse(&step(&both));
    rejects(&step(&both).replace("\"20%\"", "none"), "5kB", &speed);
}

/// Everything that all phones share is so much smaller, and what one phone has for itself is not.
#[test]
fn a_part_of_the_phones_gets_a_part_of_the_limits() {
    let scaled = |scale: &str, change: &str| {
        let yaml = with("limits:\n", &format!("limits:\n  scale: {scale}\n"));
        let step = format!("timeline:\n  s: {{at: 1s, do: change_limits, {change}}}\n");
        parse(&yaml.replacen("timeline:\n", &step, 1))
    };
    let whole = parse(EXAMPLE);
    let scenario = scaled(
        "\"0.25%\"",
        "who: upf, queue: 400, user_plane: {packets: 10000, rate: 400Mbps, queue: 10kB}",
    );
    assert_eq!(
        (whole.limits.scale.parts(), scenario.limits.scale.parts()),
        (100_000, 250)
    );
    let amf = &scenario.limits.functions["amf"];
    // At least one message can wait.
    let numbers = (amf.at_once, amf.time, amf.queue);
    assert_eq!(numbers, (Some(1), Some(millis(4)), Some(1)));
    assert_eq!(amf.times, whole.limits.functions["amf"].times);
    let packets = scenario.limits.functions["upf"].user_plane;
    let numbers = (packets.packets, packets.rate, packets.queue);
    assert_eq!(numbers, (Some(50), BitRate::new(2_500_000), Some(5_000)));
    let What::ChangeLimits(LimitChange::Function { change, .. }) = &scenario.timeline["s"].what
    else {
        panic!("{:?}", scenario.timeline["s"]);
    };
    assert_eq!(change.queue, Some(NewLimit::Is(1)));
    let packets = change.user_plane;
    // The longest packet still fits.
    let numbers = (packets.packets, packets.rate, packets.queue);
    assert_eq!(
        numbers,
        (
            Some(NewLimit::Is(25)),
            BitRate::new(1_000_000).map(NewLimit::Is),
            Some(NewLimit::Is(2_000))
        )
    );

    // A share is of what is smaller already.
    let scenario = scaled("5%", "who: upf, user_plane: {packets: \"50%\"}");
    let What::ChangeLimits(LimitChange::Function { change, .. }) = &scenario.timeline["s"].what
    else {
        panic!("{:?}", scenario.timeline["s"]);
    };
    assert_eq!(change.user_plane.packets, Some(NewLimit::Share(50)));

    // All of them is the same as nothing.
    for scale in ["100%", "100.000%"] {
        let all = parse(&with("limits:\n", &format!("limits:\n  scale: {scale}\n")));
        assert_eq!(all.limits, whole.limits);
        // Recordings without it stay as they are.
        assert!(
            !serde_json::to_string(&all.limits)
                .unwrap()
                .contains("scale")
        );
    }
}

#[test]
fn rejects_scales_that_mean_nothing() {
    for scale in [
        "0%", "0.000%", "101%", "100.001%", "5", "05%", ".5%", "5.%", "1.2345%", "-5%", "x",
    ] {
        let yaml = with("limits:\n", &format!("limits:\n  scale: \"{scale}\"\n"));
        let message = format!(
            "invalid scale {scale:?}, expected a percentage above zero and up to 100%, such as 5% or 0.25%"
        );
        rejects(&yaml, &format!("\"{scale}\""), &message);
    }
}
