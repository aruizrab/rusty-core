//! Tests of the radio and of groups that move against `scenarios/moving-phones.yaml`.

use std::time::Duration;

use rusty_core_node::Time;
use rusty_core_radio::{A3Event, Environment, Level, Position};
use rusty_core_scenario::{Movement, Name, Problem, Scenario};

const EXAMPLE: &str = include_str!("../../../../scenarios/moving-phones.yaml");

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

fn movement(scenario: &Scenario, phone: &str) -> Movement {
    let phone: Name = phone.parse().expect("a valid name");
    let movement = scenario.every_phone()[&phone].movement.clone();
    *movement.expect("the phone moves")
}

/// Where a phone is each second.
fn places(scenario: &Scenario, phone: &str) -> Vec<Position> {
    let mut route = movement(scenario, phone).route;
    let seconds = (0..30).map(|second| Time::ZERO.after(Duration::from_secs(second)));
    seconds.map(|now| route.position(now)).collect()
}

#[test]
fn reads_the_example() {
    let scenario = parse(EXAMPLE);
    let radio = scenario.radio.as_ref().expect("a radio");
    assert_eq!(radio.environment, Environment::UrbanMacro);
    assert_eq!(radio.channel, 632_628);
    assert_eq!(radio.power, 46);
    assert_eq!(radio.measure_every, Duration::from_millis(200));
    let usual = A3Event {
        offset: Level::from_hundredths(300),
        hysteresis: 100,
        time_to_trigger: Duration::from_millis(320),
    };
    assert_eq!(radio.handover, usual);

    // In the order of the names: east, middle and west.
    let map = scenario.radio_map().expect("a map");
    let cells = map.cells().iter();
    let cells: Vec<_> = cells
        .map(|cell| (cell.id, cell.position.x, cell.height))
        .collect();
    let id = |number: u64| 24 << 32 | number;
    assert_eq!(
        cells,
        [(id(3), 100_000, 40), (id(2), 50_000, 25), (id(1), 0, 25)]
    );

    let walker = movement(&scenario, "walkers-2");
    let names: Vec<_> = walker.gnbs.iter().map(Name::as_str).collect();
    assert_eq!(names, ["west", "middle", "east"]);
}

#[test]
fn a_bus_drives_at_its_speed() {
    let places = places(&parse(EXAMPLE), "bus-3");
    assert_eq!(places[1], Position { x: 0, y: 3_000 });
    // It leaves when it registers, and 50 km/h are 13.888 m/s.
    let place = Position {
        x: 13_888,
        y: 3_000,
    };
    assert_eq!(places[11], place);
}

#[test]
fn a_phone_moves_the_same_whatever_else_there_is() {
    let before = parse(EXAMPLE);
    let after = parse(&edited("count: 20", "count: 21").replace("speed: 50km/h", "speed: 9m/s"));
    assert_eq!(places(&before, "walkers-7"), places(&after, "walkers-7"));
    assert_eq!(places(&before, "sensors-5"), places(&after, "sensors-5"));
    assert_ne!(places(&before, "bus-1"), places(&after, "bus-1"));

    assert_ne!(places(&before, "walkers-7"), places(&before, "walkers-8"));
    let other_seed = parse(&edited("seed: 1", "seed: 2"));
    assert_ne!(
        places(&before, "walkers-7"),
        places(&other_seed, "walkers-7")
    );
}

#[test]
fn a_scenario_without_radio_has_none() {
    let scenario = include_str!("../../../../scenarios/two-groups.yaml");
    let scenario = parse(scenario);
    assert!(scenario.radio_map().is_none());
    let mut phones = scenario.every_phone().into_values();
    assert!(phones.all(|phone| phone.movement.is_none()));
}

#[test]
fn a_changed_radio_changes_the_hash() {
    let hash = parse(EXAMPLE).hash();
    for (from, to) in [
        ("urban_macro", "urban_micro"),
        ("urban_macro", "urban_macro\n  power: 30"),
        ("urban_macro", "urban_macro\n  channel: 500000"),
        ("urban_macro", "urban_macro\n  measure_every: 1s"),
        ("urban_macro", "urban_macro\n  handover: {offset: -1}"),
        ("urban_macro", "urban_macro\n  handover: {hysteresis: 2}"),
        (
            "urban_macro",
            "urban_macro\n  handover: {time_to_trigger: 0ms}",
        ),
        ("height: 40", "height: 41"),
        ("{x: 500, y: 0}", "{x: 501, y: 0}"),
        ("50km/h", "51km/h"),
        ("pause: 10s", "pause: 11s"),
    ] {
        assert_ne!(parse(&edited(from, to)).hash(), hash, "{to}");
    }
    for (from, to) in [
        ("urban_macro", "urban_macro\n  power: 46"),
        ("urban_macro", "urban_macro\n  handover: {offset: 3}"),
        ("{x: 500, y: 0}", "{x: 500, y: 0}\n    height: 25"),
        ("pause: 10s", "pause: 10000ms"),
    ] {
        assert_eq!(parse(&edited(from, to)).hash(), hash, "{to}");
    }
}

#[test]
fn rejects_what_cannot_be() {
    let radio = "radio:\n  environment: urban_macro\n";
    let without_radio = "`position` needs the section `radio`";
    for (from, to, messages) in [
        (
            radio,
            "",
            &[
                without_radio,
                without_radio,
                without_radio,
                "`height` needs the section `radio`",
                "`mobility` needs the section `radio`",
                "`mobility` needs the section `radio`",
                "`mobility` needs the section `radio`",
            ][..],
        ),
        (
            "    position: {x: 0, y: 0}\n",
            "",
            &["every gNB needs the key `position`"],
        ),
        ("x: 500,", "x: 100001,", &["more than 100000 meters"]),
        ("x: 500,", "x: -2147483648,", &["more than 100000 meters"]),
        ("height: 40", "height: 9", &["10 to 150 m"]),
        (
            "urban_macro",
            "urban_macro\n  channel: 875001",
            &["must be 100000 to 875000"],
        ),
        (
            "urban_macro",
            "urban_macro\n  measure_every: 999us",
            &["at least `1ms`"],
        ),
        (
            "urban_macro",
            "urban_macro\n  handover: {offset: -16, hysteresis: -1, time_to_trigger: 6s}",
            &[
                "`offset` has to be -15 to 15 dB",
                "`hysteresis` has to be 0 to 15 dB",
                "at most `5120ms`",
            ],
        ),
        (
            "speed: 5km/h\n      ",
            "",
            &["`random_waypoint` needs the key `speed`"],
        ),
        (
            "model: still",
            "model: path",
            &[
                "`path` needs the key `points`",
                "`path` needs the key `speed`",
                "`area` means nothing for the model `path`",
            ],
        ),
        (
            "speed: 50km/h",
            "speed: 50km/h\n      pause: 1s",
            &["`pause` means nothing for the model `path`"],
        ),
        ("speed: 50km/h", "speed: 501km/h", &["up to 500km/h"]),
        ("speed: 50km/h", "speed: 0m/s", &["up to 500km/h"]),
        ("speed: 50km/h", "speed: 50mph", &["invalid speed"]),
        ("speed: 50km/h", "speed: km/h", &["invalid speed"]),
        (
            "{x: 1200, y: 200}",
            "{x: 1200, y: -201}",
            &["in the south-west"],
        ),
        (
            "{x: 1200, y: 200}",
            "{x: -200, y: -200}",
            &["nowhere to go"],
        ),
        (
            ", {x: 700, y: 30}, {x: 1000, y: -30}",
            "",
            &["at least two points"],
        ),
        ("{x: 700, y: 30}", "{x: 0, y: 30}", &["the same point"]),
    ] {
        let problems = Scenario::parse(&edited(from, to)).expect_err(to);
        let found: Vec<_> = problems.iter().map(Problem::to_string).collect();
        assert_eq!(found.len(), messages.len(), "{to}: {found:?}");
        for (found, message) in found.iter().zip(messages) {
            assert!(found.contains(message), "{to}: {found}");
        }
    }
}

/// Phones that stay can be told where exactly.
#[test]
fn an_area_can_be_one_point_for_phones_that_stay() {
    let yaml = edited(
        "from: {x: 0, y: -200}, to: {x: 1000, y: 200}",
        "from: {x: 7, y: 7}, to: {x: 7, y: 7}",
    );
    let place = Position { x: 700, y: 700 };
    assert_eq!(places(&parse(&yaml), "sensors-1")[0], place);
}
