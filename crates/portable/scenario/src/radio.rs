//! Radio conditions, where the gNBs are, and how phones move.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use rusty_core_radio::{A3Event, Cell, Environment, InvalidCell, Position, RadioMap, Route};
use rusty_core_types::{Gather as _, GnbId};
use serde::{Serialize, Serializer};

use crate::{Gnb, Name, Scenario, as_nanos};

/// How wide each cell is, which is 40 MHz: 106 resource blocks (TS 38.104 Table 5.3.2-1) with
/// subcarriers that are 30 kHz apart. This is our choice, because a common width of real
/// networks needs no setting yet.
const RESOURCE_BLOCKS: u16 = 106;
const SUBCARRIER_SPACING: u8 = 30;

/// What decides how well phones hear the gNBs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Radio {
    /// The kind of place.
    pub environment: Environment,
    /// Number of the channel that all cells use (NR-ARFCN).
    pub channel: u32,
    /// What each cell sends, in dBm.
    pub power: i8,
    /// The lowest level at which a phone can use a cell, in dBm.
    pub lowest_level: i16,
    /// How often a phone measures the cells.
    #[serde(serialize_with = "as_nanos")]
    pub measure_every: Duration,
    /// When a phone with a connection moves to another gNB.
    #[serde(serialize_with = "handover")]
    pub handover: A3Event,
}

/// In whole numbers with their units, like everything else that decides the hash.
#[derive(Serialize)]
struct Handover {
    offset_hundredths: i32,
    hysteresis_hundredths: u16,
    #[serde(serialize_with = "as_nanos")]
    time_to_trigger: Duration,
}

fn handover<S: Serializer>(event: &A3Event, serializer: S) -> Result<S::Ok, S::Error> {
    let handover = Handover {
        offset_hundredths: event.offset.hundredths(),
        hysteresis_hundredths: event.hysteresis,
        time_to_trigger: event.time_to_trigger,
    };
    handover.serialize(serializer)
}

/// Where the antenna of a gNB is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Site {
    /// The place on the ground.
    pub position: Position,
    /// Its height above the ground, in meters.
    pub height: u8,
}

/// How one phone moves, and which gNBs it can use.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Movement {
    /// Where it is at each time after it has registered for the first time, as if that was at the
    /// start of the run.
    pub route: Route,
    /// The gNBs that it may use: keys of [`Scenario::gnbs`]. All phones of a group share them.
    pub gnbs: Arc<[Name]>,
}

impl Radio {
    pub(crate) fn cell(&self, id: GnbId, site: Site) -> Cell {
        Cell {
            // IDs of different sizes can have the same value.
            id: u64::from(id.bits()) << 32 | u64::from(id.value()),
            position: site.position,
            height: site.height,
            arfcn: self.channel,
            power: self.power,
            resource_blocks: RESOURCE_BLOCKS,
            subcarrier_spacing: SUBCARRIER_SPACING,
        }
    }

    pub(crate) fn check(&self, id: GnbId, site: Site) -> Result<(), InvalidCell> {
        RadioMap::new(0, self.environment, vec![self.cell(id, site)]).map(|_| ())
    }
}

impl Scenario {
    /// The cells of all gNBs, in the order of [`Scenario::gnbs`], or nothing if the scenario
    /// does not say what the radio is like.
    ///
    /// # Panics
    ///
    /// Never for a scenario that comes unchanged from [`Scenario::parse`].
    #[must_use]
    pub fn radio_map(&self) -> Option<RadioMap> {
        let radio = self.radio.as_ref()?;
        let cell = |gnb: &Gnb| {
            let site = gnb.site.expect("every gNB of a valid scenario has a place");
            radio.cell(gnb.id, site)
        };
        let cells = self.gnbs.values().map(cell).collect();
        let map = RadioMap::new(self.seed, radio.environment, cells);
        Some(map.expect("a valid scenario only has cells that the model covers"))
    }

    /// The gNBs to which phones can go from this one, and whether the two are connected over Xn. Phones
    /// only go to the gNBs of their group.
    pub fn neighbors(&self, name: &Name) -> impl Iterator<Item = (&Name, bool)> {
        let groups = self.groups.values();
        let moving = groups.filter(|group| group.has_place() && group.gnbs.contains(name));
        let others: BTreeSet<&Name> = moving.flat_map(|group| &group.gnbs).gather();
        let wants = |one: &Name, other: &Name| {
            let wanted = self.gnbs.get(one).and_then(|gnb| gnb.xn.as_ref());
            wanted.is_none_or(|wanted| wanted.contains(other))
        };
        let others = others.into_iter().filter(move |other| *other != name);
        others.map(move |other| (other, wants(name, other) && wants(other, name)))
    }
}
