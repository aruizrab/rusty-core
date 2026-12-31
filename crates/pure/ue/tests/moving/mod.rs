//! A phone that goes back and forth between two gNBs, for the tests in which it moves.

use std::sync::Arc;
use std::time::Duration;

use rusty_core_codec::{
    nas::{Message as Nas, RegistrationAccept},
    ngap::NasPdu,
};
use rusty_core_node::{NodeId, Time};
use rusty_core_radio::{A3Event, Cell, Environment, Level, Mobility, Position, RadioMap, Route};
use rusty_core_types::Tai;
use rusty_core_ue::{Cells, Config, Downlink, Message, Movement};

use crate::common::{Bench, Did, GNB, OTHER_GNB, accept, config};

pub(crate) const WEST: NodeId = GNB;
pub(crate) const EAST: NodeId = OTHER_GNB;
/// The identity that the cell in the east broadcasts.
pub(crate) const EAST_CELL: u64 = 0x2001;
/// It has a cell on the way, but the phone may not use it.
pub(crate) const PRIVATE: NodeId = NodeId::new(1, 3);

/// It goes 1000 m from the gNB in the west to the one in the east in 100 s, and back. It
/// measures every ten seconds.
pub(crate) fn moving_config() -> Config {
    let place = |x: i32| Position { x: x * 100, y: 0 };
    let cell = |id, x| Cell {
        id,
        position: place(x),
        height: 25,
        arfcn: 632_628,
        power: 46,
        resource_blocks: 106,
        subcarrier_spacing: 30,
    };
    let cells = vec![cell(1, 0), cell(2, 500), cell(3, 1000)];
    let mobility = Mobility::Path {
        places: vec![place(0), place(1000)],
        speed: 10_000,
    };
    let movement = Movement {
        can_use_two: true,
        second: None,
        route: Route::new(mobility, 1, Time::ZERO),
        cells: Arc::new(Cells {
            map: RadioMap::new(1, Environment::UrbanMacro, cells).unwrap(),
            gnbs: vec![Some(WEST), None, Some(EAST)],
            senders: Vec::new(),
            // The phone can use each of them everywhere.
            lowest: Level::from_hundredths(-20_000),
            areas: vec![area(1); 3],
            identities: vec![1, 2, 3],
            cell_identities: vec![EAST_CELL - 2, EAST_CELL - 1, EAST_CELL]
                .into_iter()
                .map(|cell| cell.try_into().unwrap())
                .collect(),
        }),
        measure_every: Duration::from_secs(10),
        handover: A3Event {
            offset: Level::from_hundredths(300),
            hysteresis: 100,
            time_to_trigger: Duration::from_secs(10),
        },
    };
    Config {
        gnb: PRIVATE,
        movement: Some(movement),
        ..config()
    }
}

pub(crate) fn area(number: u32) -> Tai {
    format!("999-70-{number:06x}").parse().unwrap()
}

/// The gNB in the east is in the second area, and the phone is registered in the first.
pub(crate) fn two_areas(measure_every: u64) -> Bench {
    let mut bench = Bench::registering_with(two_area_config(measure_every)).secure();
    bench.protected(accept_in(1, accept()));
    bench
}

pub(crate) fn two_area_config(measure_every: u64) -> Config {
    let mut config = moving_config();
    let movement = config.movement.as_mut().unwrap();
    let cells = Cells {
        areas: vec![area(1), area(1), area(2)],
        ..(*movement.cells).clone()
    };
    movement.cells = Arc::new(cells);
    movement.measure_every = Duration::from_secs(measure_every);
    config
}

pub(crate) fn accept_in(number: u32, accept: RegistrationAccept) -> RegistrationAccept {
    RegistrationAccept {
        tracking_areas: Some(vec![area(number)]),
        ..accept
    }
}

/// The core sends a message with protection through the gNB in the east.
pub(crate) fn from_east(bench: &mut Bench, message: impl Into<Nas>) -> Vec<Did> {
    let network = bench.network.as_mut().unwrap();
    let octets = network.protect(&message.into()).unwrap();
    bench.send(EAST, Message::Downlink(Downlink::Nas(NasPdu(octets))))
}

/// Waits until the phone connects. Returns how many seconds that took, and what it did last.
pub(crate) fn until_it_connects(bench: &mut Bench) -> (u64, Vec<Did>) {
    for seconds in 1..200 {
        let did = bench.wait(Duration::from_secs(1));
        if did.iter().any(|did| matches!(did, Did::Connected(..))) {
            return (seconds, did);
        }
    }
    panic!("it did not connect");
}
