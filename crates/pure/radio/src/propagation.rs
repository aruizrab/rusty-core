//! Path loss and line of sight, TR 38.901 §7.4.

use core::f64::consts::PI;

use libm::{exp, log10, sqrt};
use serde::{Deserialize, Serialize};

/// Height of a phone in meters, for which all formulas are valid (Table 7.4.1-1).
const PHONE_HEIGHT: f64 = 1.5;
/// The speed of light in m/s, as Table 7.4.1-1 rounds it.
const LIGHT: f64 = 3.0e8;
/// Average height of buildings and width of streets in the country, in meters. These are the
/// default values of Table 7.4.1-1.
const BUILDINGS: f64 = 5.0;
const STREETS: f64 = 20.0;

/// The kind of place, which decides how signals spread (§7.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Environment {
    /// `RMa`: the country, with antennas above everything.
    RuralMacro,
    /// `UMa`: a city, with antennas above the roofs.
    UrbanMacro,
    /// `UMi - Street Canyon`: a city, with antennas below the roofs.
    UrbanMicro,
}

/// What an obstacle, or its absence, does to the signal.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Loss {
    /// In dB.
    pub(crate) path_loss: f64,
    /// Standard deviation of the shadow in dB.
    pub(crate) shadow: f64,
}

impl Environment {
    /// The usual height of an antenna in meters, Table 7.4.1-1.
    #[must_use]
    pub const fn antenna_height(self) -> u8 {
        match self {
            Self::RuralMacro => 35,
            Self::UrbanMacro => 25,
            Self::UrbanMicro => 10,
        }
    }

    /// The highest frequency in GHz for which the formulas are valid, Note 2 of Table 7.4.1-1.
    pub(crate) const fn highest_frequency(self) -> u8 {
        match self {
            Self::RuralMacro => 30,
            Self::UrbanMacro | Self::UrbanMicro => 100,
        }
    }

    /// Correlation distance of the shadow in meters, Table 7.5-6.
    pub(crate) const fn shadow_correlation(self, line_of_sight: bool) -> f64 {
        match (self, line_of_sight) {
            (Self::RuralMacro | Self::UrbanMacro, true) => 37.0,
            (Self::RuralMacro, false) => 120.0,
            (Self::UrbanMacro, false) => 50.0,
            (Self::UrbanMicro, true) => 10.0,
            (Self::UrbanMicro, false) => 13.0,
        }
    }

    /// Correlation distance of being in line of sight in meters, Table 7.6.3.1-2.
    pub(crate) const fn sight_correlation(self) -> f64 {
        match self {
            Self::RuralMacro => 60.0,
            Self::UrbanMacro | Self::UrbanMicro => 50.0,
        }
    }

    /// The chance that nothing is in the way, Table 7.4.2-1. The part for tall phones does
    /// not apply at [`PHONE_HEIGHT`].
    pub(crate) fn chance_of_sight(self, ground: f64) -> f64 {
        let city = |decay: f64| {
            if ground <= 18.0 {
                1.0
            } else {
                18.0 / ground + exp(-ground / decay) * (1.0 - 18.0 / ground)
            }
        };
        match self {
            Self::RuralMacro if ground <= 10.0 => 1.0,
            Self::RuralMacro => exp(-(ground - 10.0) / 1000.0),
            Self::UrbanMacro => city(63.0),
            Self::UrbanMicro => city(36.0),
        }
    }

    /// The distance in whole meters from which on the [chance](Self::chance_of_sight) is at most
    /// this one, which gets smaller with the distance.
    pub(crate) fn distance_of_chance(self, chance: f64) -> u32 {
        let (mut near, mut far) = (0, u32::MAX);
        while near < far {
            let middle = near.midpoint(far);
            if self.chance_of_sight(f64::from(middle)) > chance {
                near = middle + 1;
            } else {
                far = middle;
            }
        }
        far
    }
}

/// The path loss of one cell, Table 7.4.1-1. What does not depend on the distance is worked out
/// once, because phones ask often.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PathLoss {
    environment: Environment,
    /// How much higher the antenna of the cell is than that of a phone, in meters.
    rise: f64,
    /// In GHz.
    frequency: f64,
    /// The distance in meters beyond which a signal in line of sight gets weaker faster.
    bend: f64,
    /// The terms without distance in line of sight before the bend. Zero in the country.
    clear: f64,
    /// In a city what the path loss after the bend has less, in the country that at the bend.
    after_bend: f64,
    /// The first terms without line of sight, and the factor of the distance.
    blocked: (f64, f64),
    /// The term with the frequency without line of sight.
    blocked_frequency: f64,
}

impl PathLoss {
    /// Of a cell with this height in meters and frequency in GHz.
    pub(crate) fn new(environment: Environment, height: f64, frequency: f64) -> Self {
        let hertz = frequency * 1.0e9;
        let rise = height - PHONE_HEIGHT;
        let logarithm = log10(frequency);
        let city = |start: f64, after_bend: f64, blocked, factor: f64| {
            // Note 1: at the height of our phones, the environment is always 1 m high.
            let bend = 4.0 * (height - 1.0) * (PHONE_HEIGHT - 1.0) * hertz / LIGHT;
            Self {
                environment,
                rise,
                frequency,
                bend,
                clear: start + 20.0 * logarithm,
                after_bend: after_bend * log10(bend * bend + rise * rise),
                // The terms for the height of the phone are zero at 1.5 m.
                blocked,
                blocked_frequency: factor * logarithm,
            }
        };
        match environment {
            Environment::UrbanMacro => city(28.0, 9.0, (13.54, 39.08), 20.0),
            Environment::UrbanMicro => city(32.4, 9.5, (22.4, 35.3), 21.3),
            Environment::RuralMacro => {
                // Note 5.
                let bend = 2.0 * PI * height * PHONE_HEIGHT * hertz / LIGHT;
                let ratio = BUILDINGS / height;
                let height = log10(height);
                let blocked = 161.04 - 7.1 * log10(STREETS) + 7.5 * log10(BUILDINGS)
                    - (24.37 - 3.7 * ratio * ratio) * height;
                Self {
                    environment,
                    rise,
                    frequency,
                    bend,
                    clear: 0.0,
                    after_bend: clear_in_the_country(bend, frequency),
                    blocked: (blocked, 43.42 - 3.1 * height),
                    blocked_frequency: 20.0 * logarithm,
                }
            }
        }
    }

    /// At this distance on the ground in meters.
    pub(crate) fn at(&self, ground: f64, line_of_sight: bool) -> Loss {
        let ground = ground.max(10.0);
        // Distance between the antennas, §7.4.1.
        let direct = sqrt(ground * ground + self.rise * self.rise);
        let logarithm = log10(direct);
        let clear = self.clear(ground, direct, logarithm);
        if line_of_sight {
            return clear;
        }
        let (blocked, shadow) = self.blocked(logarithm);
        Loss {
            path_loss: clear.path_loss.max(blocked),
            shadow,
        }
    }

    /// In line of sight.
    fn clear(&self, ground: f64, direct: f64, logarithm: f64) -> Loss {
        let is_near = ground <= self.bend;
        let city = |slope: f64| {
            let path_loss = if is_near {
                self.clear + slope * logarithm
            } else {
                self.clear + 40.0 * logarithm - self.after_bend
            };
            (path_loss, 4.0)
        };
        let (path_loss, shadow) = match self.environment {
            Environment::UrbanMacro => city(22.0),
            Environment::UrbanMicro => city(21.0),
            Environment::RuralMacro if is_near => {
                (clear_in_the_country(direct, self.frequency), 4.0)
            }
            Environment::RuralMacro => (self.after_bend + 40.0 * log10(direct / self.bend), 6.0),
        };
        Loss { path_loss, shadow }
    }

    /// Without line of sight: the path loss, unless that of [`clear`](Self::clear) is higher, and
    /// the shadow.
    fn blocked(&self, logarithm: f64) -> (f64, f64) {
        let (start, slope) = self.blocked;
        let city = start + slope * logarithm + self.blocked_frequency;
        match self.environment {
            Environment::UrbanMacro => (city, 6.0),
            Environment::UrbanMicro => (city, 7.82),
            Environment::RuralMacro => {
                let phone = log10(11.75 * PHONE_HEIGHT);
                let path_loss = start + slope * (logarithm - 3.0) + self.blocked_frequency
                    - (3.2 * phone * phone - 4.97);
                (path_loss, 8.0)
            }
        }
    }
}

/// The path loss of `RMa` in line of sight before the bend, at this distance in meters and
/// frequency in GHz.
fn clear_in_the_country(distance: f64, frequency: f64) -> f64 {
    let growth = libm::pow(BUILDINGS, 1.72);
    20.0 * log10(40.0 * PI * distance * frequency / 3.0)
        + (0.03 * growth).min(10.0) * log10(distance)
        - (0.044 * growth).min(14.77)
        + 0.002 * log10(BUILDINGS) * distance
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3GPP publishes no values to compare with. These were computed from Table 7.4.1-1 with a
    /// separate program in Python.
    #[test]
    fn follows_the_table_of_path_losses() {
        use Environment::{RuralMacro, UrbanMacro, UrbanMicro};
        for (environment, ground, frequency, clear, blocked) in [
            (RuralMacro, 100.0, 0.7, 70.2190, 78.6944),
            (RuralMacro, 3000.0, 3.5, 118.0210, 148.8488),
            (RuralMacro, 5000.0, 0.7, 121.3311, 143.4395),
            (UrbanMacro, 10.0, 3.5, 69.8399, 79.4150),
            (UrbanMacro, 100.0, 3.5, 83.1382, 103.0375),
            (UrbanMacro, 2000.0, 3.5, 121.4495, 153.4268),
            (UrbanMacro, 150.0, 28.0, 104.9330, 127.7306),
            (UrbanMicro, 10.0, 3.5, 66.7610, 73.4569),
            (UrbanMicro, 100.0, 3.5, 85.3142, 104.6438),
            (UrbanMicro, 2000.0, 3.5, 131.1938, 150.5151),
            (UrbanMicro, 150.0, 28.0, 107.0557, 130.0651),
        ] {
            let height = f64::from(environment.antenna_height());
            let loss = PathLoss::new(environment, height, frequency);
            for (line_of_sight, expected) in [(true, clear), (false, blocked)] {
                let found = loss.at(ground, line_of_sight).path_loss;
                assert!(
                    (found - expected).abs() < 1e-4,
                    "{environment:?} at {ground} m: {found} instead of {expected}"
                );
            }
        }
    }

    #[test]
    fn a_phone_below_the_antenna_loses_as_much_as_at_ten_meters() {
        let cell = PathLoss::new(Environment::UrbanMacro, 25.0, 3.5);
        let loss = |ground| cell.at(ground, true).path_loss;
        assert!((loss(0.0) - loss(10.0)).abs() < 1e-9);
    }

    #[test]
    fn line_of_sight_is_certain_near_a_cell_and_rare_far_away() {
        for (environment, near, chance) in [
            (Environment::RuralMacro, 10.0, 0.827),
            (Environment::UrbanMacro, 18.0, 0.128),
            (Environment::UrbanMicro, 18.0, 0.0935),
        ] {
            assert!((environment.chance_of_sight(near) - 1.0).abs() < 1e-9);
            assert!((environment.chance_of_sight(200.0) - chance).abs() < 1e-3);
        }
    }
}
