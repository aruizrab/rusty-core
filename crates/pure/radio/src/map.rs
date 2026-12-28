use alloc::{collections::BTreeSet, vec::Vec};
use core::fmt;

use libm::{exp10, log10, sqrt};
use serde::{Deserialize, Serialize};

use crate::{
    field::{Field, chance_below},
    propagation::{Environment, Path},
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

/// A power in dBm, or a ratio in dB, in hundredths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Unchecked")]
pub struct RadioMap {
    seed: u64,
    environment: Environment,
    cells: Vec<Cell>,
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
        let ids: BTreeSet<u64> = cells.iter().map(|cell| cell.id).collect();
        if ids.len() < cells.len() {
            return Err(InvalidCell::Id);
        }
        Ok(Self {
            seed,
            environment,
            cells,
        })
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
        let cell = self.cells.get(number)?;
        let ((x, y), (cell_x, cell_y)) = (at.meters(), cell.position.meters());
        let (east, north) = (x - cell_x, y - cell_y);
        let path = Path {
            ground: sqrt(east * east + north * north),
            height: f64::from(cell.height),
            frequency: cell.frequency(),
        };

        let environment = self.environment;
        // One field for the line of sight, and one shadow with it and another without.
        let field = |part, spacing| Field::new(self.seed, [cell.id, part], spacing).at(x, y);
        let obstacle = chance_below(field(0, environment.sight_correlation()));
        let clear = obstacle < environment.chance_of_sight(path.ground);
        let shadow = field(
            if clear { 1 } else { 2 },
            environment.shadow_correlation(clear),
        );
        let loss = environment.loss(path, clear);
        // A positive shadow means more power, TR 38.901 Table 7.5-6, Note 2.
        Some(Level::round(
            cell.element_power() - loss.path_loss + loss.shadow * shadow,
        ))
    }

    /// How far from the cell with this number its level has fallen to this one, on average, in centimeters
    /// on the ground. It is nothing if there is no such cell, or if it is weaker everywhere.
    ///
    /// The average is over all obstacles that there could be: those of this map can make the cell
    /// stronger or weaker in any direction.
    #[must_use]
    pub fn reach(&self, number: usize, level: Level) -> Option<i32> {
        let cell = self.cells.get(number)?;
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
    fn average(&self, cell: &Cell, ground: f64) -> f64 {
        let path = Path {
            ground,
            height: f64::from(cell.height),
            frequency: cell.frequency(),
        };
        let loss = |clear| self.environment.loss(path, clear).path_loss;
        let sight = self.environment.chance_of_sight(ground);
        cell.element_power() - sight * loss(true) - (1.0 - sight) * loss(false)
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
            sum + milliwatts(level.decibels())
        });
        Some(Level::round(signal.decibels() - 10.0 * log10(unwanted)))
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

    #[test]
    fn displays_two_decimals() {
        for (value, text) in [(-9705, "-97.05"), (-5, "-0.05"), (1230, "12.30")] {
            assert_eq!(std::format!("{}", Level::from_hundredths(value)), text);
        }
    }
}
