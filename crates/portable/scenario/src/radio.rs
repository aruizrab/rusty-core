//! Radio conditions, where the gNBs are, and how phones move.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use rusty_core_radio::{
    A3Event, Cell, Environment, InvalidCell, Level, Position, RadioMap, Route, SecondCellEvents,
};
use rusty_core_types::{Gather as _, GnbId};
use serde::{Serialize, Serializer};

use crate::{Gnb, Group, Name, Scenario, as_nanos};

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
    /// Number of the channel that cells use (NR-ARFCN), unless their [`Site`] has another one.
    pub channel: u32,
    /// What each cell sends, in dBm.
    pub power: i8,
    /// The level above which a phone can use a cell, in dBm.
    pub lowest_level: i16,
    /// How often a phone measures the cells.
    #[serde(serialize_with = "as_nanos")]
    pub measure_every: Duration,
    /// When a phone with a connection moves to another gNB.
    #[serde(serialize_with = "handover")]
    pub handover: A3Event,
    /// When a phone with a connection gets a second gNB, and when it gets another one or none. `None` if
    /// only steps of the timeline decide that.
    #[serde(
        serialize_with = "second_gnb",
        skip_serializing_if = "is_usual_second_gnb"
    )]
    pub second_gnb: Option<SecondCellEvents>,
}

/// When phones use a second gNB if the file does not say it. TS 38.331 leaves the values to the network,
/// so they are our choice. The time and the hysteresis are those of handovers.
pub(crate) const USUAL_SECOND_GNB: SecondCellEvents = SecondCellEvents {
    add_above: Level::from_hundredths(-10_000),
    drop_below: Level::from_hundredths(-11_000),
    swap_offset: Level::from_hundredths(300),
    hysteresis: 100,
    time_to_trigger: Duration::from_millis(320),
};

#[expect(clippy::ref_option, reason = "serde passes a reference to the field")]
fn is_usual_second_gnb(events: &Option<SecondCellEvents>) -> bool {
    *events == Some(USUAL_SECOND_GNB)
}

#[expect(clippy::ref_option, reason = "serde passes a reference to the field")]
fn second_gnb<S: Serializer>(
    events: &Option<SecondCellEvents>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct SecondGnb {
        add_above_hundredths: i32,
        drop_below_hundredths: i32,
        offset_hundredths: i32,
        hysteresis_hundredths: u16,
        #[serde(serialize_with = "as_nanos")]
        time_to_trigger: Duration,
    }

    let events = events.map(|events| SecondGnb {
        add_above_hundredths: events.add_above.hundredths(),
        drop_below_hundredths: events.drop_below.hundredths(),
        offset_hundredths: events.swap_offset.hundredths(),
        hysteresis_hundredths: events.hysteresis,
        time_to_trigger: events.time_to_trigger,
    });
    events.serialize(serializer)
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
    /// Its channel, if that is not [`Radio::channel`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<u32>,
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
    /// Whether it can use two of them at once.
    pub can_use_two: bool,
}

impl Radio {
    /// The channel of the cell of the gNB at this site.
    #[must_use]
    pub fn channel_of(&self, site: Site) -> u32 {
        site.channel.unwrap_or(self.channel)
    }

    pub(crate) fn cell(&self, id: GnbId, site: Site) -> Cell {
        Cell {
            // IDs of different sizes can have the same value.
            id: u64::from(id.bits()) << 32 | u64::from(id.value()),
            position: site.position,
            height: site.height,
            arfcn: self.channel_of(site),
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

    /// Between which gNBs phones can go. It takes time, so ask once for all gNBs.
    #[must_use]
    pub fn neighbors(&self) -> Neighbors<'_> {
        let names: Vec<&Name> = self.gnbs.keys().collect();
        let moving = self.groups.values().filter(|group| group.has_place());
        let list = |group: &Group| {
            let places = group.gnbs.iter();
            let mut places: Vec<_> = places
                .filter_map(|name| names.binary_search(&name).ok())
                .collect();
            places.sort_unstable();
            places
        };
        // Many groups can have the same gNBs.
        let lists: BTreeSet<_> = moving.map(list).gather();
        Neighbors {
            scenario: self,
            names,
            lists: lists.into_iter().collect(),
        }
    }
}

/// Between which gNBs phones can go. Phones only go to the gNBs of their group.
#[derive(Debug, Clone)]
pub struct Neighbors<'a> {
    scenario: &'a Scenario,
    /// All gNBs, in order.
    names: Vec<&'a Name>,
    /// The places in `names` of those that the same phones can use, in order.
    lists: Vec<Vec<usize>>,
}

impl<'a> Neighbors<'a> {
    /// The gNBs to which phones can go from this one, in order, and whether the two are connected over Xn.
    pub fn of(&self, name: &Name) -> impl Iterator<Item = (&'a Name, bool)> {
        let mut is_other = vec![false; self.names.len()];
        if let Ok(place) = self.names.binary_search(&name) {
            for list in &self.lists {
                if list.binary_search(&place).is_ok() {
                    for other in list {
                        is_other[*other] = true;
                    }
                }
            }
            is_other[place] = false;
        }
        let wants = |one: &Name, other: &Name| {
            let wanted = self.scenario.gnbs.get(one).and_then(|gnb| gnb.xn.as_ref());
            wanted.is_none_or(|wanted| wanted.contains(other))
        };
        let others = self.names.iter().zip(is_other);
        let others = others.filter(|(_, is_other)| *is_other);
        others.map(move |(other, _)| (*other, wants(name, other) && wants(other, name)))
    }
}
