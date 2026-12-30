//! Where the gNBs of a scenario are, and how far they reach.

use std::collections::BTreeMap;

use rusty_core_node::NodeId;
use rusty_core_radio::{Level, Position};
use rusty_core_scenario::Scenario;
use rusty_core_types::Gather as _;
use serde::Serialize;

use crate::simulation::gnb_node;

/// The levels for which [`Antenna::coverage`] has a distance, in hundredths of dBm.
const LEVELS: [i32; 6] = [-7000, -8000, -9000, -10_000, -11_000, -12_000];

/// The antenna of a gNB, for people who look at a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Antenna {
    /// Where it is.
    pub position: Position,
    /// Its height above the ground in meters.
    pub height: u8,
    /// How it gets weaker with the distance, without the levels that it has nowhere. This is an
    /// average, because the obstacles of a run are random.
    pub coverage: Vec<Reach>,
}

/// How far a level reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Reach {
    /// What a phone receives, on average.
    pub rsrp: Level,
    /// Up to this distance on the ground, in centimeters.
    pub distance: i32,
}

/// The antennas of all gNBs. There are none if the scenario does not say what the radio is like.
#[must_use]
pub fn antennas(scenario: &Scenario) -> BTreeMap<NodeId, Antenna> {
    let Some(map) = scenario.radio_map() else {
        return BTreeMap::new();
    };
    let gnbs = scenario.gnbs.values().zip(map.cells()).enumerate();
    let antennas = gnbs.map(|(number, (gnb, cell))| {
        let reach = |hundredths| {
            let rsrp = Level::from_hundredths(hundredths);
            let distance = map.reach(number, rsrp)?;
            Some(Reach { rsrp, distance })
        };
        let antenna = Antenna {
            position: cell.position,
            height: cell.height,
            coverage: LEVELS.into_iter().filter_map(reach).collect(),
        };
        (gnb_node(gnb.id), antenna)
    });
    antennas.gather()
}
