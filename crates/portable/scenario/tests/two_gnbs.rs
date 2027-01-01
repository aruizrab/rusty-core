//! Tests of phones that can use two gNBs at once against `scenarios/two-gnbs.yaml`.

use std::time::Duration;

use rusty_core_radio::{Level, SecondCellEvents};
use rusty_core_scenario::{Name, Problem, Scenario, What};

const EXAMPLE: &str = include_str!("../../../../scenarios/two-gnbs.yaml");
const RADIO: &str = "environment: urban_macro";

/// The example with the usual limits for second gNBs.
fn usual() -> String {
    let limits = "  second_gnb: {add_above: -108, drop_below: -114} # dBm\n";
    assert!(EXAMPLE.contains(limits));
    EXAMPLE.replacen(limits, "", 1)
}

/// The same with one piece of text, which must exist, replaced.
fn edited(from: &str, to: &str) -> String {
    let usual = usual();
    assert!(usual.contains(from), "there is no {from:?}");
    usual.replacen(from, to, 1)
}

fn parse(yaml: &str) -> Scenario {
    Scenario::parse(yaml).expect("a valid scenario")
}

/// Expects a problem with each of these messages.
fn rejects(yaml: &str, messages: &[&str]) {
    let problems = Scenario::parse(yaml).expect_err("problems");
    let found: Vec<_> = problems.iter().map(Problem::to_string).collect();
    assert_eq!(found.len(), messages.len(), "{messages:?}: {found:?}");
    for (found, message) in found.iter().zip(messages) {
        assert!(found.contains(message), "{message}: {found}");
    }
}

/// Which phones of the tram can use two gNBs.
fn who_can(yaml: &str) -> Vec<bool> {
    let phones = parse(yaml).every_phone();
    let mut numbers = 1..;
    let phones = numbers.by_ref().map_while(|number| {
        let name: Name = format!("tram-{number}").parse().expect("a name");
        phones.get(&name)
    });
    phones
        .map(|phone| phone.movement.as_ref().expect("it moves").can_use_two)
        .collect()
}

#[test]
fn a_share_of_the_phones_can_use_two_gnbs() {
    let can = who_can(&edited("count: 10", "count: 1000"));
    let share = can.iter().filter(|can| **can).count();
    assert!((450..550).contains(&share), "{share}");
    // Whatever else there is, the same ones can.
    let more = edited("speed: 50km/h", "speed: 10km/h");
    assert_eq!(who_can(&more), can[..10]);
    assert_ne!(who_can(&edited("seed: 1", "seed: 2")), can[..10]);
    assert_eq!(
        who_can(&edited("two_gnbs: 50%", "two_gnbs: 100%")),
        [true; 10]
    );
    for nobody in ["", "two_gnbs: 0%"] {
        assert_eq!(who_can(&edited("two_gnbs: 50%", nobody)), [false; 10]);
    }
}

#[test]
fn the_radio_decides_unless_the_file_says_otherwise() {
    let radio = |keys: &str| {
        let radio = format!("{RADIO}\n  second_gnb: {{{keys}}}");
        parse(&edited(RADIO, &radio))
            .radio
            .expect("a radio")
            .second_gnb
    };
    let level = |decibels: i32| Level::from_hundredths(decibels * 100);
    let limits = SecondCellEvents {
        add_above: level(-100),
        drop_below: level(-110),
        swap_offset: level(3),
        hysteresis: 100,
        time_to_trigger: Duration::from_millis(320),
    };
    assert_eq!(
        parse(&usual()).radio.expect("a radio").second_gnb,
        Some(limits)
    );
    assert_eq!(radio(""), Some(limits));
    assert_eq!(radio("automatic: true"), Some(limits));
    assert_eq!(radio("automatic: false"), None);
    let all = "add_above: -90, drop_below: -95, offset: 5, hysteresis: 2, time_to_trigger: 1s";
    let expected = SecondCellEvents {
        add_above: level(-90),
        drop_below: level(-95),
        swap_offset: level(5),
        hysteresis: 200,
        time_to_trigger: Duration::from_secs(1),
    };
    assert_eq!(radio(all), Some(expected));
}

#[test]
fn each_choice_changes_the_hash() {
    let hash = parse(&usual()).hash();
    let second = |keys: &str| format!("{RADIO}\n  second_gnb: {{{keys}}}");
    for (from, to) in [
        (RADIO, second("automatic: false")),
        (RADIO, second("add_above: -99")),
        (RADIO, second("drop_below: -111")),
        (RADIO, second("offset: 4")),
        (RADIO, second("hysteresis: 0")),
        (RADIO, second("time_to_trigger: 0ms")),
        ("channel: 650000", "channel: 650001".to_owned()),
        ("channel: 650000", String::new()),
        ("two_gnbs: 50%", "two_gnbs: 51%".to_owned()),
        ("two_gnbs: 50%", String::new()),
        ("do: add_second_gnb", "do: hand_over".to_owned()),
    ] {
        assert_ne!(parse(&edited(from, &to)).hash(), hash, "{to}");
    }
    let usual = second("automatic: true, add_above: -100, hysteresis: 1");
    assert_eq!(parse(&edited(RADIO, &usual)).hash(), hash);
    // The channel that all cells have changes nothing.
    let without = edited("channel: 650000", "");
    let same = edited("channel: 650000", "channel: 632628");
    assert_eq!(parse(&same).hash(), parse(&without).hash());
    let nobody = edited("two_gnbs: 50%", "two_gnbs: 0%");
    assert_eq!(
        parse(&nobody).hash(),
        parse(&edited("two_gnbs: 50%", "")).hash()
    );
}

/// Cells on two channels do not disturb each other.
#[test]
fn a_gnb_has_a_channel_of_its_own() {
    let channels = |yaml: &str| {
        let scenario = parse(yaml);
        let radio = scenario.radio.expect("a radio");
        let sites = (scenario.gnbs.values()).map(|gnb| gnb.site.expect("a place").channel);
        (radio.channel, sites.collect::<Vec<_>>())
    };
    assert_eq!(channels(&usual()), (632_628, vec![Some(650_000), None]));
    let other = edited(RADIO, "environment: urban_macro\n  channel: 650000");
    assert_eq!(channels(&other), (650_000, vec![None, None]));
}

#[test]
fn rejects_what_cannot_be() {
    let second = |keys: &str| edited(RADIO, &format!("{RADIO}\n  second_gnb: {{{keys}}}"));
    for (keys, messages) in [
        (
            "add_above: -29, drop_below: -157, offset: -1, hysteresis: 16, time_to_trigger: 6s",
            &[
                "`add_above` has to be -156 to -30 dBm",
                "`drop_below` has to be -156 to -30 dBm",
                "`offset` has to be 0 to 15 dB",
                "`hysteresis` has to be 0 to 15 dB",
                "at most `5120ms`",
            ][..],
        ),
        ("drop_below: -99", &["must not be more than `add_above`"]),
        ("add_above: -111", &["must not be more than `add_above`"]),
        (
            "automatic: false, add_above: -90, drop_below: -95, offset: 5, hysteresis: 2, time_to_trigger: 1s",
            &["means nothing if the radio does not decide"; 5],
        ),
    ] {
        rejects(&second(keys), messages);
    }
    parse(&second("add_above: -110"));
    rejects(
        &edited("channel: 650000", "channel: 99999"),
        &["the channel must be 100000 to 875000"],
    );
    let alone = &["these phones can use only one gNB"];
    let one = usual().replace(
        "gnbs: [west, east]\n    two_gnbs: 50%",
        "gnbs: [west]\n    two_gnbs: 50%",
    );
    rejects(&one, alone);
}

#[test]
fn only_phones_with_a_place_can_use_two_gnbs() {
    let yaml = include_str!("../../../../scenarios/two-groups.yaml");
    let nowhere = yaml.replacen("    count:", "    two_gnbs: 1%\n    count:", 1);
    rejects(&nowhere, &["because the others always hear only one"]);
    parse(&nowhere.replace("1%", "0%"));
    let channel = yaml.replacen("gnb-1:\n", "gnb-1:\n    channel: 632628\n", 1);
    rejects(&channel, &["`channel` needs the section `radio`"]);
}

/// The example with this step.
fn with_step(step: &str) -> String {
    edited("timeline:", &format!("timeline:\n  x: {{at: 9s, {step}}}"))
}

#[test]
fn steps_decide_about_the_second_gnb() {
    let name: Name = "x".parse().expect("a name");
    let what = |step: &str| parse(&with_step(step)).timeline[&name].what.clone();
    let What::AddSecondGnb { who, gnb } = what("who: tram-1, do: add_second_gnb, to: west") else {
        panic!("a second gNB");
    };
    assert_eq!((who.of[0].as_str(), gnb.as_str()), ("tram-1", "west"));
    let What::ReleaseSecondGnb(who) = what("who: tram, do: release_second_gnb") else {
        panic!("no second gNB");
    };
    assert_eq!(who.of[0].as_str(), "tram");
    what("who: {at_gnb: west}, do: add_second_gnb, to: east");
}

#[test]
fn rejects_steps_that_cannot_be() {
    for (step, message) in [
        ("who: tram, do: add_second_gnb", "needs the name of a gNB"),
        (
            "who: tram, do: add_second_gnb, to: {x: 1, y: 1}",
            "needs the name of a gNB",
        ),
        (
            "who: tram, do: add_second_gnb, to: nowhere",
            "there is no gNB named nowhere",
        ),
        (
            "who: tram, do: release_second_gnb, to: east",
            "`to` only belongs to `move`, `hand_over` and `add_second_gnb`",
        ),
    ] {
        rejects(&with_step(step), &[message]);
    }
    for word in ["add_second_gnb, to: east", "release_second_gnb"] {
        let step = with_step(&format!("who: tram, do: {word}"));
        for (share, reason) in [
            ("", "its group does not say so with `two_gnbs`"),
            ("two_gnbs: 0%", "`two_gnbs` of its group is 0%"),
        ] {
            rejects(
                &step.replacen("two_gnbs: 50%", share, 1),
                &[&format!("tram cannot use two gNBs, because {reason}")],
            );
        }
    }
    let third = with_step("who: camera, do: add_second_gnb, to: north").replacen(
        "gnbs:\n",
        "gnbs:\n  north: {id: 000003/24, tracking_area: \"000001\", position: {x: 9, y: 9}}\n",
        1,
    );
    rejects(&third, &["camera cannot use north"]);
}

#[test]
fn a_second_gnb_needs_a_phone_with_a_session() {
    let unregistered = "camera is not registered, so it cannot have a second gNB";
    rejects(&edited("[tram, camera]", "tram"), &[unregistered; 2]);
    let yaml = edited(
        "to: {x: 100, y: 20}}\n    open_session_after: 1s",
        "to: {x: 100, y: 20}}",
    );
    let traffic = "    traffic:
      video:
        every: 10ms
        uplink: {packets: 1, octets: 1000}
        downlink: {packets: 1, octets: 100}
";
    let yaml = yaml.replacen(traffic, "", 1);
    rejects(
        &yaml,
        &["camera has no data session, and only phones with one"; 2],
    );
}

#[test]
fn the_gnbs_have_to_be_connected() {
    let xn = |west: &str| edited("  west:\n", &format!("  west:\n    xn: {west}\n"));
    parse(&xn("[east]"));
    let alone = "because `xn` of the others does not connect any two of them";
    // The tram and the camera.
    rejects(&xn("[]"), &[alone; 2]);
}
