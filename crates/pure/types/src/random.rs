//! Numbers that look random and depend only on what they are made of.

use core::f64::consts::{FRAC_1_SQRT_2, PI};

use serde::{Deserialize, Serialize};

/// One step of the generator `SplitMix64`, which makes unrelated numbers of similar ones.
#[must_use]
pub const fn mix(value: u64) -> u64 {
    let mut z = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Makes a number from zero up to `limit` of 64 random bits, but not `limit` itself unless that is
/// zero.
#[must_use]
pub fn below(limit: u64, bits: u64) -> u64 {
    let number = (u128::from(bits) * u128::from(limit)) >> 64;
    u64::try_from(number).unwrap_or(u64::MAX)
}

/// How a number is drawn, such as a time in nanoseconds or a length in octets.
///
/// Whoever has the same bits draws the same number, on every machine: what is not exact in IEEE 754
/// comes from `libm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Random {
    /// Always the same.
    Fixed(u64),
    /// Each number from the first to the last one has the same chance.
    Uniform {
        /// The lowest.
        from: u64,
        /// The highest.
        to: u64,
    },
    /// Exponential: like the time between events that do not depend on each other.
    Exponential {
        /// The average, without a limit.
        average: u64,
        /// What is larger becomes this.
        at_most: Option<u64>,
    },
    /// Log-normal: mostly small, with a few very large ones.
    LogNormal {
        /// Half of the numbers are lower.
        median: u64,
        /// The average, without a limit. More than the median.
        average: u64,
        /// What is larger becomes this.
        at_most: Option<u64>,
    },
}

/// Always zero.
impl Default for Random {
    fn default() -> Self {
        Self::Fixed(0)
    }
}

impl Random {
    /// The number that these bits stand for.
    #[must_use]
    pub fn draw(self, bits: u64) -> u64 {
        match self {
            Self::Fixed(value) => value,
            Self::Uniform { from, to } => {
                // Only the range of all numbers has too many for this.
                let count = to.saturating_sub(from).saturating_add(1);
                from.saturating_add(below(count, bits))
            }
            Self::Exponential { average, at_most } => {
                let [first, _] = units(bits);
                cut(-libm::log(first) * float(average), at_most)
            }
            Self::LogNormal { .. } => self.of_normal(normal(bits)),
        }
    }

    /// The number that is larger than as many others as `normal` is in a normal distribution with mean 0 and
    /// variance 1. So of numbers that change slowly and are distributed normally, it makes some that change slowly
    /// and are distributed like this.
    #[must_use]
    pub fn of_normal(self, normal: f64) -> u64 {
        // The share of larger numbers.
        let above = || libm::erfc(normal * FRAC_1_SQRT_2) / 2.0;
        match self {
            Self::Fixed(value) => value,
            Self::Uniform { from, to } => {
                let range = float(to.saturating_sub(from));
                from.saturating_add(cut(range * (1.0 - above()), None))
                    .min(to)
            }
            Self::Exponential { average, at_most } => {
                cut(-libm::log(above()) * float(average), at_most)
            }
            Self::LogNormal {
                median,
                average,
                at_most,
            } => {
                let median = float(median.max(1));
                // The average of the distribution is `median * exp(spread² / 2)`.
                let spread = libm::sqrt(2.0 * libm::log(float(average) / median).max(0.0));
                cut(median * libm::exp(spread * normal), at_most)
            }
        }
    }

    /// The standard deviation of what is drawn, or more if there is a limit.
    #[must_use]
    pub fn deviation(self) -> u64 {
        let (deviation, at_most) = match self {
            Self::Fixed(_) => return 0,
            Self::Uniform { from, to } => (float(to.saturating_sub(from)) / libm::sqrt(12.0), None),
            Self::Exponential { average, at_most } => (float(average), at_most),
            Self::LogNormal {
                median,
                average,
                at_most,
            } => {
                let ratio = float(average) / float(median.max(1));
                let square = (ratio * ratio - 1.0).max(0.0);
                (float(average) * libm::sqrt(square), at_most)
            }
        };
        // Numbers from zero to a limit cannot deviate by more than half of it.
        cut(deviation, at_most.map(|at_most| at_most / 2))
    }

    /// Whether the limits and averages fit together, so that numbers really come out like that.
    #[must_use]
    pub fn is_possible(self) -> bool {
        match self {
            Self::Fixed(_) => true,
            Self::Uniform { from, to } => from <= to,
            Self::Exponential { average, at_most } => at_most.is_none_or(|most| most > average),
            Self::LogNormal {
                median,
                average,
                at_most,
            } => median > 0 && median < average && at_most.is_none_or(|most| most > average),
        }
    }

    /// The average of what is drawn, or a little more if there is a limit.
    #[must_use]
    pub fn average(self) -> u64 {
        match self {
            Self::Fixed(value) => value,
            Self::Uniform { from, to } => from.midpoint(to),
            Self::Exponential { average, at_most }
            | Self::LogNormal {
                average, at_most, ..
            } => average.min(at_most.unwrap_or(u64::MAX)),
        }
    }
}

/// A number between 0 and 1, without these two.
#[must_use]
pub fn unit(bits: u64) -> f64 {
    units(bits)[0]
}

/// Two independent numbers between 0 and 1, each in the middle of one of 2^32 equal steps. So none is
/// 0, which has no logarithm.
fn units(bits: u64) -> [f64; 2] {
    #[expect(clippy::cast_possible_truncation, reason = "takes the lower half")]
    let unit = |bits: u64| (f64::from(bits as u32) + 0.5) / 4_294_967_296.0;
    [unit(bits >> 32), unit(bits)]
}

/// A normally distributed number with mean 0 and variance 1, by the Box-Muller transform.
#[must_use]
pub fn normal(bits: u64) -> f64 {
    let [first, second] = units(bits);
    libm::sqrt(-2.0 * libm::log(first)) * libm::cos(2.0 * PI * second)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "16 digits are enough for something random"
)]
const fn float(value: u64) -> f64 {
    value as f64
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the numbers are positive, and too large ones become the largest"
)]
fn cut(value: f64, at_most: Option<u64>) -> u64 {
    (libm::round(value) as u64).min(at_most.unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// The first output for the seed 0, as in the reference code of Sebastiano Vigna.
    #[test]
    fn mixes_like_splitmix64() {
        assert_eq!(mix(0), 0xe220_a839_7b1d_cdaf);
    }

    const COUNT: u64 = 200_000;

    /// Many numbers, the lowest first.
    fn many(random: Random) -> Vec<u64> {
        let mut drawn: Vec<_> = (0..COUNT).map(|n| random.draw(mix(n))).collect();
        drawn.sort_unstable();
        drawn
    }

    /// Expects about this many of 1000.
    fn assert_about(found: u64, expected: u64, of_1000: u64) {
        let most = expected * of_1000 / 1000;
        assert!(found.abs_diff(expected) <= most, "{found} vs {expected}");
    }

    fn average(drawn: &[u64]) -> u64 {
        drawn.iter().sum::<u64>() / COUNT
    }

    #[test]
    fn a_range_has_both_ends_and_all_between_alike() {
        let drawn = many(Random::Uniform { from: 3, to: 7 });
        for value in 3..=7 {
            let found = drawn.iter().filter(|&&drawn| drawn == value).count();
            assert_about(found as u64, COUNT / 5, 20);
        }
        assert_eq!((drawn[0], drawn.last()), (3, Some(&7)));
        let all = Random::Uniform {
            from: 0,
            to: u64::MAX,
        };
        assert!(all.draw(u64::MAX) >= u64::MAX - 1);
        assert_eq!(Random::Uniform { from: 5, to: 5 }.draw(u64::MAX), 5);
        assert_eq!(Random::Fixed(9).draw(1), 9);
    }

    #[test]
    fn an_exponential_number_has_its_average_and_shape() {
        let average_of = 5_000_000_000;
        let random = Random::Exponential {
            average: average_of,
            at_most: None,
        };
        let drawn = many(random);
        assert_about(average(&drawn), average_of, 10);
        // Half are below the average times ln 2.
        assert_about(drawn[drawn.len() / 2], 3_465_735_903, 10);
        // And one in e^3 is above three times the average.
        let above = drawn.iter().filter(|&&drawn| drawn > 3 * average_of);
        assert_about(above.count() as u64, 9957, 50);
    }

    #[test]
    fn a_log_normal_number_has_its_median_and_average() {
        let random = Random::LogNormal {
            median: 50_000,
            average: 500_000,
            at_most: None,
        };
        let drawn = many(random);
        assert_about(drawn[drawn.len() / 2], 50_000, 20);
        assert_about(average(&drawn), 500_000, 100);
        let cut = Random::LogNormal {
            median: 50_000,
            average: 500_000,
            at_most: Some(1_000_000),
        };
        let cut = many(cut);
        assert_eq!(cut.last(), Some(&1_000_000));
        assert_eq!(cut[drawn.len() / 2], drawn[drawn.len() / 2]);
    }

    #[test]
    fn some_random_numbers_are_impossible() {
        let uniform = |from, to| Random::Uniform { from, to };
        let exponential = |average, at_most| Random::Exponential { average, at_most };
        let log_normal = |median, average, at_most| Random::LogNormal {
            median,
            average,
            at_most,
        };
        for (random, expected) in [
            (Random::Fixed(0), true),
            (uniform(0, 5), true),
            (uniform(5, 5), true),
            (uniform(6, 5), false),
            (exponential(5, None), true),
            (exponential(5, Some(6)), true),
            (exponential(5, Some(5)), false),
            (log_normal(1, 5, None), true),
            (log_normal(4, 5, Some(6)), true),
            (log_normal(4, 5, Some(5)), false),
            (log_normal(0, 5, None), false),
            (log_normal(5, 5, None), false),
        ] {
            assert_eq!(random.is_possible(), expected, "{random:?}");
        }
    }

    /// So that a dataset can be made again on another machine and with another version.
    #[test]
    fn numbers_never_change() {
        let bits = mix(1);
        let found = [
            Random::Uniform { from: 1, to: 1000 },
            Random::Exponential {
                average: 1000,
                at_most: None,
            },
            Random::LogNormal {
                median: 1000,
                average: 3000,
                at_most: None,
            },
        ]
        .map(|random| random.draw(bits));
        assert_eq!(found, [567, 568, 214]);
    }

    #[test]
    fn extreme_numbers_are_no_problem() {
        for bits in [0, u64::MAX, u64::MAX >> 32, u64::MAX << 32] {
            let limits = [None, Some(1), Some(u64::MAX)];
            for (value, at_most) in [0, 1, u64::MAX]
                .into_iter()
                .flat_map(|value| limits.map(|limit| (value, limit)))
            {
                let most = at_most.unwrap_or(u64::MAX);
                let average = value;
                let drawn = [
                    Random::Exponential { average, at_most },
                    Random::LogNormal {
                        median: value,
                        average,
                        at_most,
                    },
                ];
                for random in drawn {
                    assert!(random.draw(bits) <= most && random.average() <= most);
                }
            }
        }
    }
}
