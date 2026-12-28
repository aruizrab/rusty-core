//! What phones receive from one or more cells.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use core::{iter, time::Duration};

use rusty_core_node::Time;
use rusty_core_radio::{A3Event, A3Monitor, Area, Cell, Environment, Level, Position, RadioMap};

const CELL: Cell = Cell {
    id: 1,
    position: Position { x: 0, y: 0 },
    height: 25,
    arfcn: 632_628, // 3.48942 GHz
    power: 49,
    resource_blocks: 51,
    subcarrier_spacing: 30,
};

fn map(seed: u64, cells: &[Cell]) -> RadioMap {
    RadioMap::new(seed, Environment::UrbanMacro, cells.to_vec()).unwrap()
}

/// A position in meters.
fn at(x: i32, y: i32) -> Position {
    Position {
        x: x * 100,
        y: y * 100,
    }
}

fn level(hundredths: i32) -> Level {
    Level::from_hundredths(hundredths)
}

/// The level of the cell 300 m away, with each of many seeds, in dBm.
fn levels_at_300_meters() -> impl Iterator<Item = f64> {
    (0..20_000).map(|seed| {
        let level = map(seed, &[CELL]).rsrp(0, at(300, 0)).unwrap();
        f64::from(level.hundredths()) / 100.0
    })
}

/// TR 38.901 §7.4.1 and §7.4.2: at 300 m, 6.8% have line of sight and a path loss of 93.38 dB, with a
/// shadow of 4 dB. The others lose 121.26 dB with a shadow of 6 dB. The cell sends 21.13 dBm in each
/// resource element.
#[test]
fn the_spread_of_levels_is_that_of_the_model() {
    let (clear, blocked) = (0.0680, 1.0 - 0.0680);
    let (clear_level, blocked_level) = (21.13 - 93.38, 21.13 - 121.26);
    let mean = clear * clear_level + blocked * blocked_level;
    let square = clear * (clear_level * clear_level + 16.0)
        + blocked * (blocked_level * blocked_level + 36.0);

    let count = 20_000.0;
    let found_mean = levels_at_300_meters().sum::<f64>() / count;
    let found_square = levels_at_300_meters()
        .map(|level| level * level)
        .sum::<f64>()
        / count;
    // Three standard errors.
    assert!((found_mean - mean).abs() < 0.2, "{found_mean}, not {mean}");
    let (deviation, found) = (
        (square - mean * mean).sqrt(),
        (found_square - found_mean * found_mean).sqrt(),
    );
    assert!((found - deviation).abs() < 0.2, "{found}, not {deviation}");
}

/// The same average as in the test above, at 300 m.
#[test]
fn a_level_reaches_as_far_as_its_average() {
    // 0.068 * (21.13 - 93.38) + 0.932 * (21.13 - 121.26) = -98.23
    let map = map(1, &[CELL]);
    let reach = |hundredths| map.reach(0, level(hundredths));
    let found = reach(-9823).unwrap();
    assert!((29_800..=30_200).contains(&found), "{found}");

    let distances: Vec<_> = (-120..=-70).filter_map(|dbm| reach(dbm * 100)).collect();
    assert_eq!(distances.len(), 51);
    assert!(distances.is_sorted_by(|a, b| a > b), "{distances:?}");
    assert_eq!(reach(0), None, "it is weaker everywhere");
    assert_eq!(reach(-100_000), Some(10_000_000), "it ends somewhere");
    assert_eq!(map.reach(1, level(-9000)), None, "there is no such cell");
}

#[test]
fn a_place_stays_as_it_is() {
    let one = map(1, &[CELL]);
    let two = map(1, &[Cell { id: 2, ..CELL }, CELL]);
    let place = at(120, -340);
    assert_eq!(one.rsrp(0, place), one.rsrp(0, place));
    assert_eq!(
        one.rsrp(0, place),
        two.rsrp(1, place),
        "another cell changes nothing"
    );
    assert_ne!(
        two.rsrp(0, place),
        two.rsrp(1, place),
        "each cell has its own obstacles"
    );
    assert_ne!(one.rsrp(0, place), map(2, &[CELL]).rsrp(0, place));
    assert_eq!(one.rsrp(1, place), None);
}

/// Phones hear the same whether or not the map was prepared, also outside the area, at its edges, and
/// if only a part fits.
#[test]
fn a_prepared_map_says_the_same() {
    let other = Cell {
        id: 2,
        position: at(-300, 200),
        ..CELL
    };
    let area = Area {
        from: at(-400, -150),
        to: at(400, 250),
    };
    let edges = [
        -60_000, -40_001, -40_000, -5000, -1, 0, 4999, 40_000, 40_001,
    ];
    let places = || {
        let all = edges.iter().flat_map(|x| edges.map(|y| (*x, y)));
        all.chain((-600..600).map(|i| (i * 97, i * 53)))
            .map(|(x, y)| Position { x, y })
    };
    for environment in [
        Environment::RuralMacro,
        Environment::UrbanMacro,
        Environment::UrbanMicro,
    ] {
        let plain = RadioMap::new(3, environment, vec![CELL, other]).unwrap();
        for limit in [0, 200, 400, 5000, usize::MAX] {
            let mut prepared = plain.clone();
            prepared.prepare(area, limit);
            assert_eq!(prepared, plain);
            // Also below and above the levels that it knows.
            for other in [-30_000, -20_001, -20_000, -19_999, -1, 0, 1, 5000] {
                let heard = [(0, level(-9000)), (1, level(other))];
                assert_eq!(prepared.sinr(0, &heard), plain.sinr(0, &heard));
            }
            for place in places() {
                let one_by_one: Vec<_> =
                    (0..2).filter_map(|cell| plain.rsrp(cell, place)).collect();
                let together: Vec<_> = prepared.all_rsrp(place).collect();
                assert_eq!(together, one_by_one, "{environment:?}, {limit}, {place:?}");
                let heard: Vec<_> = together.into_iter().enumerate().collect();
                assert_eq!(prepared.sinr(0, &heard), plain.sinr(0, &heard));
            }
        }
    }
}

/// The noise in a resource element is -174 + 10 lg 30000 + 9 = -120.23 dBm.
#[test]
fn the_ratio_counts_noise_and_the_cells_of_the_same_channel() {
    let other = Cell { id: 2, ..CELL };
    let elsewhere = Cell {
        id: 3,
        arfcn: 640_000,
        ..CELL
    };
    let map = map(1, &[CELL, other, elsewhere]);
    let alone = [(0, level(-8000))];
    assert_eq!(map.sinr(0, &alone), Some(level(4023)));
    let same_channel = [(0, level(-8000)), (1, level(-8300))];
    assert_eq!(map.sinr(0, &same_channel), Some(level(300)));
    let other_channel = [(0, level(-8000)), (2, level(-8300))];
    assert_eq!(map.sinr(0, &other_channel), Some(level(4023)));
    assert_eq!(map.sinr(1, &alone), None);
}

/// Obstacles move the place to either side, so only the middle of many runs is near the middle
/// between the cells.
#[test]
fn a_phone_that_goes_to_another_cell_triggers_the_event_near_the_middle() {
    let there = Cell {
        id: 2,
        position: at(1000, 0),
        ..CELL
    };
    let event = A3Event {
        offset: level(300),
        hysteresis: 100,
        time_to_trigger: Duration::from_millis(320),
    };
    let mut places: Vec<i32> = (0..101)
        .map(|seed| {
            let map = map(seed, &[CELL, there]);
            let mut monitor = A3Monitor::default();
            let mut now = Time::ZERO;
            // 10 m/s, measured every 200 ms.
            let triggers = |x: &i32| {
                now = now.after(Duration::from_millis(200));
                let [serving, neighbor] = [0, 1].map(|number| map.rsrp(number, at(*x, 0)).unwrap());
                let changes = monitor.measured(&event, now, serving, iter::once((1, neighbor)));
                !changes.is_empty()
            };
            (0..=1000).step_by(2).find(triggers).unwrap()
        })
        .collect();
    places.sort_unstable();
    assert!((400..600).contains(&places[50]), "{places:?}");
}

/// A saved run can come from a stranger, so a map in it must keep the same rules as a new one.
#[test]
fn a_saved_map_is_checked() {
    let map = map(1, &[CELL]);
    let saved = serde_json::to_string(&map).unwrap();
    let read: RadioMap = serde_json::from_str(&saved).unwrap();
    assert_eq!(read.rsrp(0, at(100, 0)), map.rsrp(0, at(100, 0)));

    for (from, to, message) in [
        ("\"arfcn\":632628", "\"arfcn\":4294967295", "frequency"),
        (
            "\"resource_blocks\":51",
            "\"resource_blocks\":0",
            "resource blocks",
        ),
        ("\"height\":25", "\"height\":0", "antenna"),
    ] {
        assert!(saved.contains(from), "{saved}");
        let error = serde_json::from_str::<RadioMap>(&saved.replace(from, to)).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
}
