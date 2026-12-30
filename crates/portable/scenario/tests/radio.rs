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

/// Where a phone is each second after it leaves.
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
    assert_eq!(places[0], Position { x: 0, y: 3_000 });
    // 50 km/h are 13.888 m/s.
    let place = Position {
        x: 13_888,
        y: 3_000,
    };
    assert_eq!(places[10], place);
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
        ("height: 40", "xn: [west]"),
        ("height: 40", "height: 40\n    xn: []"),
    ] {
        assert_ne!(parse(&edited(from, to)).hash(), hash, "{to}");
    }
    for (from, to) in [
        ("urban_macro", "urban_macro\n  power: 46"),
        ("urban_macro", "urban_macro\n  handover: {offset: 3}"),
        ("{x: 500, y: 0}", "{x: 500, y: 0}\n    height: 25"),
        ("pause: 10s", "pause: 10000ms"),
        ("height: 40", "height: 40\n    xn: [middle, west]"),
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
                "`area` needs the section `radio`",
                "`points` needs the section `radio`",
                "`area` needs the section `radio`",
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
                "`area` means nothing here",
                "`path` needs the key `speed`",
                "`path`, so the group needs the key `points`",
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
        rejects(from, to, messages);
    }
}

#[test]
fn rejects_connections_that_cannot_be() {
    for (from, to, messages) in [
        (
            "height: 40",
            "xn: [west, east, west, north]",
            &[
                "a gNB has no connection to itself",
                "west is already on line 29",
                "there is no gNB named north",
            ][..],
        ),
        (
            "{x: 500, y: 0}",
            "{x: 500, y: 0}\n    xn: []\n  other:\n    id: 000004/24\n    tracking_area: \"000001\"\n    position: {x: 9, y: 0}\n    xn: [middle]",
            &["both gNBs have to want the connection, but middle does not name other"],
        ),
        (
            "{x: 500, y: 0}",
            "{x: 500, y: 0}\n  other:\n    id: 000004/24\n    tracking_area: \"000001\"\n    position: {x: 9, y: 0}\n    xn: [middle]",
            &[
                "no group with `area` or `points` has both other and middle, so they need no connection",
            ],
        ),
    ] {
        rejects(from, to, messages);
    }
}

/// Expects a problem with each of these messages in the example with this change.
fn rejects(from: &str, to: &str, messages: &[&str]) {
    let problems = Scenario::parse(&edited(from, to)).expect_err(to);
    let found: Vec<_> = problems.iter().map(Problem::to_string).collect();
    assert_eq!(found.len(), messages.len(), "{to}: {found:?}");
    for (found, message) in found.iter().zip(messages) {
        assert!(found.contains(message), "{to}: {found}");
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

#[test]
fn gnbs_that_share_moving_phones_are_neighbors() {
    let neighbors = |yaml: &str, name: &str| {
        let scenario = parse(yaml);
        let name = name.parse().expect("a name");
        let neighbors = scenario.neighbors(&name);
        neighbors
            .map(|(other, has_xn)| (other.to_string(), has_xn))
            .collect::<Vec<_>>()
    };
    let named = |name: &str, has_xn| (name.to_owned(), has_xn);
    let expected = [named("east", true), named("west", true)];
    assert_eq!(neighbors(EXAMPLE, "middle"), expected);
    // One that does not want it is enough.
    let some = edited("height: 40", "xn: [middle]");
    assert_eq!(
        neighbors(&some, "west"),
        [named("east", false), named("middle", true)]
    );
    let two = EXAMPLE.replace("gnbs: [west, middle, east]", "gnbs: [west, middle]");
    assert_eq!(neighbors(&two, "west"), [named("middle", true)]);
    assert_eq!(neighbors(&two, "east"), []);
}

#[test]
fn xn_needs_a_radio() {
    let yaml = include_str!("../../../../scenarios/two-groups.yaml");
    let step = "\ntimeline:\n  a: {at: 1s, do: drop, who: {interface: xn}}";
    let yaml = yaml.replacen("\ntimeline:", step, 1);
    let yaml = yaml.replacen("gnb-1:\n", "gnb-1:\n    xn: []\n", 1);
    let problems = Scenario::parse(&yaml).expect_err("no radio");
    let found: Vec<_> = problems.iter().map(|it| it.message.as_str()).collect();
    assert_eq!(
        found,
        ["`xn` needs the section `radio`, because only moving phones need it"; 2]
    );
}

#[test]
fn messages_on_xn_are_between_two_gnbs() {
    let parse = |ends: &str| {
        let step = format!("timeline:\n  a: {{at: 1s, do: drop, who: {{interface: xn{ends}}}}}");
        Scenario::parse(&edited("timeline:", &step))
    };
    for ends in ["", ", from: west", ", from: west, to: middle"] {
        parse(ends).expect(ends);
    }
    for (ends, message) in [
        (
            ", from: west, to: west",
            "no message goes from such a node to another one here",
        ),
        (", to: amf", "amf is not on this interface"),
    ] {
        let problems = parse(ends).expect_err(ends);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].message, message);
    }
}
