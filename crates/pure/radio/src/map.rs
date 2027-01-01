use alloc::{sync::Arc, vec::Vec};
use core::fmt;

use libm::{exp10, log10, sqrt};
use rusty_core_types::{Gather as _, collections::BTreeSet};
use serde::{Deserialize, Serialize};

use crate::{
    Area,
    field::{Around, Corners, Field, Spot, chance_below},
    propagation::{Environment, PathLoss},
};

/// Thermal noise at room temperature in dBm per Hz.
const NOISE: f64 = -174.0;
/// Noise that the receiver of a phone adds in dB, TR 38.901 Table 7.8-1.
const NOISE_FIGURE: f64 = 9.0;
/// The largest distance in meters that [`RadioMap::reach`] returns.
const FARTHEST: i32 = 100_000;

/// A place on the ground, in centimeters east and north of an origin that the scenario chooses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Position {
    /// To the east.
    pub x: i32,
    /// To the north.
    pub y: i32,
}

impl Position {
    /// How far apart two places are, in centimeters, rounded down.
    #[must_use]
    pub fn distance(self, other: Self) -> u64 {
        let [x, y] = [(self.x, other.x), (self.y, other.y)]
            .map(|(a, b)| (i64::from(a) - i64::from(b)).unsigned_abs());
        // The sum of two squares below 2^64 needs one bit more.
        let square = u128::from(x) * u128::from(x) + u128::from(y) * u128::from(y);
        u64::try_from(square.isqrt()).unwrap_or(u64::MAX)
    }

    fn meters(self) -> (f64, f64) {
        (f64::from(self.x) / 100.0, f64::from(self.y) / 100.0)
    }
}

/// In whole meters.
impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [x, y] = [self.x, self.y].map(|centimeters| centimeters / 100);
        write!(f, "({x}, {y})")
    }
}

/// A power in dBm, or a ratio in dB, in hundredths.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Level(i32);

impl Level {
    /// This many hundredths of dB or dBm.
    #[must_use]
    pub const fn from_hundredths(value: i32) -> Self {
        Self(value)
    }

    /// The number of hundredths.
    #[must_use]
    pub const fn hundredths(self) -> i32 {
        self.0
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "a cast saturates, and levels are far smaller"
    )]
    fn round(decibels: f64) -> Self {
        Self(libm::round(decibels * 100.0) as i32)
    }

    fn decibels(self) -> f64 {
        f64::from(self.0) / 100.0
    }

    /// This much lower, in hundredths of a dB.
    #[must_use]
    pub fn lowered(self, by: u16) -> Self {
        Self(self.0.saturating_sub(by.into()))
    }

    /// Of a power in dBm.
    fn milliwatts(self) -> f64 {
        milliwatts(self.decibels())
    }
}

/// With two decimals, such as `-97.05`.
impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.0 < 0 { "-" } else { "" };
        let value = self.0.unsigned_abs();
        write!(f, "{sign}{}.{:02}", value / 100, value % 100)
    }
}

/// The antenna of a gNB and what it sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell {
    /// Tells it apart from the other cells. The obstacles around it depend on this, so it keeps
    /// them when other cells come or go.
    pub id: u64,
    /// Where the antenna is.
    pub position: Position,
    /// Its height above the ground in meters, from 10 to 150.
    pub height: u8,
    /// Number of the channel (NR-ARFCN), TS 38.104 §5.4.2.1.
    pub arfcn: u32,
    /// Power of all resource blocks together, in dBm.
    pub power: i8,
    /// How many resource blocks the cell has, from 1 to 275 (TS 38.331 §6.4).
    pub resource_blocks: u16,
    /// Distance between subcarriers in kHz: 15, 30, 60 or 120.
    pub subcarrier_spacing: u8,
}

/// The model does not cover a cell like this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InvalidCell {
    /// The antenna is too low or too high.
    Height,
    /// The channel does not exist, or the formulas are not valid at its frequency.
    Frequency,
    /// No carrier has this many resource blocks.
    ResourceBlocks,
    /// Subcarriers cannot have this distance.
    SubcarrierSpacing,
    /// Another cell has the same number, so the same obstacles would be around both.
    Id,
}

impl fmt::Display for InvalidCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Height => "the antenna must be 10 to 150 m high",
            Self::Frequency => "the radio model does not cover this frequency",
            Self::ResourceBlocks => "a cell has 1 to 275 resource blocks",
            Self::SubcarrierSpacing => "the subcarrier spacing must be 15, 30, 60 or 120 kHz",
            Self::Id => "two cells have the same number",
        })
    }
}

impl core::error::Error for InvalidCell {}

/// All cells, and what is between them and the phones.
///
/// A map that is read from a file is checked in the same way as a [new](Self::new) one.
#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "Unchecked")]
pub struct RadioMap {
    seed: u64,
    environment: Environment,
    cells: Vec<Cell>,
    /// The same cells, with what follows from the values above.
    #[serde(skip)]
    transmitters: Vec<Transmitter>,
    #[serde(skip)]
    sight: Sight,
    /// One for each kind of [`Field`], if somebody [prepared](Self::prepare) it.
    #[serde(skip)]
    corners: [Option<Arc<Corners>>; FIELDS],
    /// The [`milliwatts`] of each level from [`WEAKEST`] up to 0 dBm, if somebody prepared it.
    #[serde(skip)]
    milliwatts: Arc<[f64]>,
}

/// Phones hardly ever hear less than this from a cell, in hundredths of a dBm.
const WEAKEST: i32 = -20_000;

/// Each cell has one field for the line of sight, one shadow with it and another without.
const FIELDS: usize = 3;
const SIGHT: usize = 0;
const CLEAR_SHADOW: usize = 1;
const BLOCKED_SHADOW: usize = 2;

/// What a cell sends, and what is around it.
#[derive(Clone, Copy)]
struct Transmitter {
    /// In meters.
    position: (f64, f64),
    /// Power of one resource element in dBm.
    power: f64,
    loss: PathLoss,
    fields: [Field; FIELDS],
}

/// Everything else follows from these three.
impl PartialEq for RadioMap {
    fn eq(&self, other: &Self) -> bool {
        (self.seed, self.environment) == (other.seed, other.environment)
            && self.cells == other.cells
    }
}

impl Eq for RadioMap {}

impl fmt::Debug for RadioMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RadioMap")
            .field("seed", &self.seed)
            .field("environment", &self.environment)
            .field("cells", &self.cells)
            .finish_non_exhaustive()
    }
}

/// A map as it is read, which can have cells that the model does not cover.
#[derive(Deserialize)]
#[serde(rename = "RadioMap")]
struct Unchecked {
    seed: u64,
    environment: Environment,
    cells: Vec<Cell>,
}

impl TryFrom<Unchecked> for RadioMap {
    type Error = InvalidCell;

    fn try_from(map: Unchecked) -> Result<Self, InvalidCell> {
        Self::new(map.seed, map.environment, map.cells)
    }
}

impl RadioMap {
    /// The cells keep their order, which gives them their numbers from 0 on.
    ///
    /// # Errors
    ///
    /// If the model does not cover one of the cells, or two have the same [`Cell::id`].
    pub fn new(seed: u64, environment: Environment, cells: Vec<Cell>) -> Result<Self, InvalidCell> {
        for cell in &cells {
            cell.check(environment)?;
        }
        let ids: BTreeSet<u64> = cells.iter().map(|cell| cell.id).gather();
        if ids.len() < cells.len() {
            return Err(InvalidCell::Id);
        }
        let transmitters = cells.iter().map(|cell| Transmitter {
            position: cell.position.meters(),
            power: cell.element_power(),
            loss: PathLoss::new(environment, f64::from(cell.height), cell.frequency()),
            fields: [0, 1, 2].map(|part| Field::new(seed, [cell.id, part])),
        });
        Ok(Self {
            seed,
            environment,
            transmitters: transmitters.collect(),
            sight: Sight::new(environment),
            cells,
            corners: [const { None }; FIELDS],
            milliwatts: Arc::new([]),
        })
    }

    /// Works out what phones in this area need again and again, so that [`rsrp`](Self::rsrp),
    /// [`all_rsrp`](Self::all_rsrp) and [`sinr`](Self::sinr) take less time. Their results stay
    /// the same.
    ///
    /// For the area, this keeps at most `limit` values of eight octets. What does not fit is left out.
    pub fn prepare(&mut self, area: Area, limit: usize) {
        let ends = (area.from.meters(), area.to.meters());
        let levels = WEAKEST..=0;
        self.milliwatts = levels.map(|value| Level(value).milliwatts()).collect();
        let mut left = limit;
        // Far from most cells there is no line of sight, so its shadow comes last.
        for part in [SIGHT, BLOCKED_SHADOW, CLEAR_SHADOW] {
            let fields: Vec<Field> = self
                .transmitters
                .iter()
                .map(|cell| cell.fields[part])
                .collect();
            let corners = Corners::new(&fields, self.spacings()[part], ends, left);
            left -= corners.as_ref().map_or(0, Corners::len);
            self.corners[part] = corners.map(Arc::new);
        }
    }

    /// The size of the squares of each kind of field, in meters.
    const fn spacings(&self) -> [f64; FIELDS] {
        let environment = self.environment;
        [
            environment.sight_correlation(),
            environment.shadow_correlation(true),
            environment.shadow_correlation(false),
        ]
    }

    /// The cells, in the order of their numbers.
    #[must_use]
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// The power of one resource element of the cell with this number as a phone receives it, TS 38.215
    /// §5.1.1, or nothing if there is no such cell.
    #[must_use]
    pub fn rsrp(&self, number: usize, at: Position) -> Option<Level> {
        Some(View::new(self, at).rsrp(number, self.transmitters.get(number)?))
    }

    /// The [`rsrp`](Self::rsrp) of all cells, in the order of their numbers.
    pub fn all_rsrp(&self, at: Position) -> impl Iterator<Item = Level> {
        let view = View::new(self, at);
        let cells = self.transmitters.iter().enumerate();
        cells.map(move |(number, cell)| view.rsrp(number, cell))
    }

    fn milliwatts(&self, level: Level) -> f64 {
        let index = level.0.checked_sub(WEAKEST);
        let index = index.and_then(|index| usize::try_from(index).ok());
        let known = index.and_then(|index| self.milliwatts.get(index));
        known.copied().unwrap_or_else(|| level.milliwatts())
    }

    /// How far from the cell with this number its level has fallen to this one, on average, in centimeters
    /// on the ground. It is nothing if there is no such cell, or if it is weaker everywhere.
    ///
    /// The average is over all obstacles that there could be: those of this map can make the cell
    /// stronger or weaker in any direction.
    #[must_use]
    pub fn reach(&self, number: usize, level: Level) -> Option<i32> {
        let cell = self.transmitters.get(number)?;
        let is_reached = |meters: i32| self.average(cell, f64::from(meters)) >= level.decibels();
        // The average only falls with the distance, so this halves what is left each time.
        let (mut reached, mut beyond) = (0, FARTHEST + 1);
        if !is_reached(reached) {
            return None;
        }
        while beyond - reached > 1 {
            let middle = i32::midpoint(reached, beyond);
            if is_reached(middle) {
                reached = middle;
            } else {
                beyond = middle;
            }
        }
        Some(reached * 100)
    }

    /// The level of a cell at this distance in meters on the ground, in dBm, averaged over all obstacles.
    /// The average of a shadow is zero, TR 38.901 §7.4.4.
    fn average(&self, cell: &Transmitter, ground: f64) -> f64 {
        let loss = |clear| cell.loss.at(ground, clear).path_loss;
        let sight = self.environment.chance_of_sight(ground);
        cell.power - sight * loss(true) - (1.0 - sight) * loss(false)
    }

    /// How much stronger the serving cell is than the noise and all other cells of its channel,
    /// TS 38.215 §5.1.5.
    ///
    /// `rsrp` has the levels of all cells that the phone hears, with their numbers. The result is
    /// nothing if the serving cell is not among them.
    #[must_use]
    pub fn sinr(&self, serving: usize, rsrp: &[(usize, Level)]) -> Option<Level> {
        let cell = self.cells.get(serving)?;
        let (_, signal) = rsrp.iter().find(|(number, _)| *number == serving)?;
        let spacing = f64::from(cell.subcarrier_spacing) * 1000.0;
        let noise = NOISE + 10.0 * log10(spacing) + NOISE_FIGURE;
        let others = rsrp
            .iter()
            .filter(|(number, _)| *number != serving)
            .filter(|(number, _)| {
                self.cells
                    .get(*number)
                    .is_some_and(|other| other.arfcn == cell.arfcn)
            });
        let unwanted = others.fold(milliwatts(noise), |sum, (_, level)| {
            sum + self.milliwatts(*level)
        });
        Some(Level::round(signal.decibels() - 10.0 * log10(unwanted)))
    }
}

/// What all cells have in common for a phone at one place.
struct View<'a> {
    sight: Sight,
    /// The place in meters.
    at: (f64, f64),
    /// Where that is in each kind of field, and the corners around it if they are known.
    fields: [(Spot, Option<Around<'a>>); FIELDS],
}

impl<'a> View<'a> {
    fn new(map: &'a RadioMap, at: Position) -> Self {
        let (x, y) = at.meters();
        let spacings = map.spacings();
        Self {
            sight: map.sight,
            at: (x, y),
            fields: [SIGHT, CLEAR_SHADOW, BLOCKED_SHADOW].map(|part| {
                let spot = Spot::new(spacings[part], x, y);
                let corners = map.corners[part].as_ref();
                (spot, corners.and_then(|corners| corners.around(&spot)))
            }),
        }
    }

    fn rsrp(&self, number: usize, cell: &Transmitter) -> Level {
        let ((x, y), (cell_x, cell_y)) = (self.at, cell.position);
        let (east, north) = (x - cell_x, y - cell_y);
        let ground = sqrt(east * east + north * north);

        let field = |part: usize| {
            let (spot, corners) = &self.fields[part];
            let known = corners.and_then(|corners| corners.blend(spot, number));
            known.unwrap_or_else(|| cell.fields[part].at(spot))
        };
        let clear = self.sight.is_clear(field(SIGHT), ground);
        let shadow = field(if clear { CLEAR_SHADOW } else { BLOCKED_SHADOW });
        let loss = cell.loss.at(ground, clear);
        // A positive shadow means more power, TR 38.901 Table 7.5-6, Note 2.
        Level::round(cell.power - loss.path_loss + loss.shadow * shadow)
    }
}

/// Finds out whether cells are in line of sight.
///
/// The exact answer takes long, and most cells are so far away that it is clear without it.
#[derive(Clone, Copy)]
struct Sight {
    environment: Environment,
    /// Values of the field and distances in meters. A cell with at least one of these values and at
    /// least the distance next to it is not in line of sight.
    blocked: [(f64, u32); 3],
}

impl Sight {
    fn new(environment: Environment) -> Self {
        // The chance that a value is smaller than each of these is a little higher than the second
        // number.
        let blocked = [(0.0, 0.499), (-1.0, 0.158), (-2.0, 0.022)];
        Self {
            environment,
            blocked: blocked.map(|(value, chance)| (value, environment.distance_of_chance(chance))),
        }
    }

    /// `value` is that of the field at the place of the phone.
    fn is_clear(&self, value: f64, ground: f64) -> bool {
        let is_blocked =
            |(least, distance): &(f64, u32)| value >= *least && ground >= f64::from(*distance);
        !self.blocked.iter().any(is_blocked) && self.is_clear_exactly(value, ground)
    }

    fn is_clear_exactly(&self, value: f64, ground: f64) -> bool {
        chance_below(value) < self.environment.chance_of_sight(ground)
    }
}

impl Cell {
    fn check(&self, environment: Environment) -> Result<(), InvalidCell> {
        let highest = f64::from(environment.highest_frequency());
        if !(10..=150).contains(&self.height) {
            Err(InvalidCell::Height)
        } else if self.arfcn > 3_279_165 || !(0.5..=highest).contains(&self.frequency()) {
            Err(InvalidCell::Frequency)
        } else if !(1..=275).contains(&self.resource_blocks) {
            Err(InvalidCell::ResourceBlocks)
        } else if !matches!(self.subcarrier_spacing, 15 | 30 | 60 | 120) {
            Err(InvalidCell::SubcarrierSpacing)
        } else {
            Ok(())
        }
    }

    /// In GHz, TS 38.104 Table 5.4.2.1-1.
    fn frequency(&self) -> f64 {
        // The start of the range in kHz, the step in kHz, and the first number.
        let (start, step, first) = match self.arfcn {
            0..600_000 => (0, 5, 0),
            600_000..2_016_667 => (3_000_000, 15, 600_000),
            _ => (24_250_080, 60, 2_016_667),
        };
        f64::from(start + step * (self.arfcn - first)) / 1.0e6
    }

    /// Power of one resource element in dBm. Each block has twelve.
    fn element_power(&self) -> f64 {
        f64::from(self.power) - 10.0 * log10(12.0 * f64::from(self.resource_blocks))
    }
}

fn milliwatts(dbm: f64) -> f64 {
    exp10(dbm / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    const CELL: Cell = Cell {
        id: 1,
        position: Position { x: 0, y: 0 },
        height: 25,
        arfcn: 632_628,
        power: 49,
        resource_blocks: 51,
        subcarrier_spacing: 30,
    };

    #[test]
    fn knows_the_frequency_of_a_channel() {
        let frequency = |arfcn| Cell { arfcn, ..CELL }.frequency();
        for (arfcn, expected) in [
            (0, 0.0),
            (599_999, 2.999_995),
            (600_000, 3.0),
            (632_628, 3.489_42),
            (2_016_666, 24.249_99),
            (2_016_667, 24.250_08),
            (3_279_165, 99.999_96),
        ] {
            assert!((frequency(arfcn) - expected).abs() < 1e-9, "{arfcn}");
        }
    }

    #[test]
    fn refuses_cells_that_the_model_does_not_cover() {
        let check = |environment, cell| RadioMap::new(1, environment, vec![cell]).err();
        let urban = Environment::UrbanMacro;
        assert_eq!(check(urban, CELL), None);
        assert_eq!(
            check(urban, Cell { height: 9, ..CELL }),
            Some(InvalidCell::Height)
        );
        for arfcn in [99_999, 3_279_166, u32::MAX] {
            assert_eq!(
                check(urban, Cell { arfcn, ..CELL }),
                Some(InvalidCell::Frequency)
            );
        }
        let high = Cell {
            arfcn: 2_300_000,
            ..CELL
        };
        assert_eq!(check(urban, high), None);
        assert_eq!(
            check(Environment::RuralMacro, high),
            Some(InvalidCell::Frequency)
        );
        let blocks = Cell {
            resource_blocks: 0,
            ..CELL
        };
        assert_eq!(check(urban, blocks), Some(InvalidCell::ResourceBlocks));
        let spacing = Cell {
            subcarrier_spacing: 45,
            ..CELL
        };
        assert_eq!(check(urban, spacing), Some(InvalidCell::SubcarrierSpacing));
        let twice = RadioMap::new(1, urban, vec![CELL, CELL]);
        assert_eq!(twice, Err(InvalidCell::Id));
    }

    /// The shortcut must not change the answer.
    #[test]
    fn finds_the_line_of_sight_with_and_without_a_shortcut() {
        for environment in [
            Environment::RuralMacro,
            Environment::UrbanMacro,
            Environment::UrbanMicro,
        ] {
            let sight = Sight::new(environment);
            for value in (-300..=300).map(|value| f64::from(value) / 100.0) {
                for ground in (0..500).map(|step| f64::from(step * step) / 20.0) {
                    let (found, expected) = (
                        sight.is_clear(value, ground),
                        sight.is_clear_exactly(value, ground),
                    );
                    assert_eq!(found, expected, "{environment:?}, {value}, {ground} m");
                }
            }
        }
    }

    #[test]
    fn displays_two_decimals() {
        for (value, text) in [(-9705, "-97.05"), (-5, "-0.05"), (1230, "12.30")] {
            assert_eq!(std::format!("{}", Level::from_hundredths(value)), text);
        }
    }
}
