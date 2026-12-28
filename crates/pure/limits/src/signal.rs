//! How much of a cell a phone needs, by the signal that it has.

use serde::{Deserialize, Serialize};

/// Which way something goes over the radio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Direction {
    /// From the gNB to the phone.
    Down,
    /// From the phone to the gNB.
    Up,
}

impl Direction {
    /// The signal from which on more of it does not help, in dB. ADR 22 names the source.
    const fn best(self) -> i8 {
        match self {
            Self::Down => 30,
            Self::Up => 22,
        }
    }
}

/// How well a phone and its cell hear each other: the signal to noise and interference, in whole dB.
///
/// The throughput is about a share of what Shannon allows, `log2(1 + SINR)`, between -10 dB and a best value. This
/// comes from a report of 3GPP that ETSI does not publish. ADR 22 links it. Below, nothing arrives. Here, it is
/// as at -10 dB, because no message gets lost by a weak signal in this model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signal {
    db: i8,
    direction: Direction,
}

/// `log2(1 + SINR)` in thousandths, from -10 to 30 dB. A test computes them again.
const EFFICIENCY: [u16; 41] = [
    138, 171, 212, 262, 323, 396, 483, 586, 706, 843, 1000, 1176, 1370, 1583, 1812, 2057, 2316,
    2588, 2870, 3161, 3459, 3764, 4075, 4389, 4707, 5028, 5351, 5676, 6002, 6330, 6658, 6987, 7317,
    7648, 7978, 8309, 8641, 8972, 9304, 9635, 9967,
];

impl Signal {
    /// A signal of so many dB, rounded down to a whole number.
    #[must_use]
    pub const fn new(db: i8, direction: Direction) -> Self {
        Self { db, direction }
    }

    /// The best that counts.
    #[must_use]
    pub const fn best(direction: Direction) -> Self {
        Self::new(direction.best(), direction)
    }

    /// What the cell carries with this signal and with the best one, as a fraction.
    pub(crate) fn share(self) -> (u16, u16) {
        let best = self.direction.best();
        (efficiency(self.db.min(best)), efficiency(best))
    }
}

fn efficiency(db: i8) -> u16 {
    let index = usize::try_from(db.saturating_add(10)).unwrap_or(0);
    let [.., last] = EFFICIENCY;
    EFFICIENCY.get(index).copied().unwrap_or(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_that_of_the_formula() {
        for (value, db) in EFFICIENCY.into_iter().zip(-10_i8..) {
            let exact = 1000.0 * (1.0 + 10_f64.powf(f64::from(db) / 10.0)).log2();
            assert!((f64::from(value) - exact).abs() <= 0.5, "{db} dB: {exact}");
        }
    }

    #[test]
    fn a_signal_counts_between_the_ends_of_the_table() {
        let share = |db, direction| Signal::new(db, direction).share();
        assert_eq!(share(i8::MIN, Direction::Down), (138, 9967));
        assert_eq!(share(-10, Direction::Down), (138, 9967));
        assert_eq!(share(0, Direction::Down), (1000, 9967));
        assert_eq!(share(i8::MAX, Direction::Down), (9967, 9967));
        assert_eq!(share(25, Direction::Up), (7317, 7317));
        assert_eq!(Signal::best(Direction::Up).share(), (7317, 7317));
    }
}
