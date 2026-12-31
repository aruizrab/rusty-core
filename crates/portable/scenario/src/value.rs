//! Numbers that each phone draws for itself.

use rusty_core_types::{Random, Supi, below};
use serde::{Deserialize, Serialize};

use crate::chance;

/// Where a number of a phone comes from: a time in nanoseconds, a size in octets, a rate in bits per
/// second or a count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Value {
    /// Always the same.
    Fixed(u64),
    /// Each phone draws one from the lowest to the highest, and keeps it.
    Range(u64, u64),
    /// Each phone draws one of these and keeps it. They have chances in percent, which add up to 100.
    OneOf(Vec<(u64, u8)>),
    /// Drawn anew each time.
    EachTime(Random),
}

impl Value {
    /// How this phone gets the number. `purpose` says what it is for, so that no two numbers of a
    /// phone depend on each other.
    #[must_use]
    pub fn of_phone(&self, purpose: &str, seed: u64, phone: Supi) -> Random {
        let bits = || chance::bits(purpose, seed, &phone);
        match self {
            Self::Fixed(value) => Random::Fixed(*value),
            Self::Range(from, to) => {
                let (from, to) = (*from, *to);
                Random::Fixed(Random::Uniform { from, to }.draw(bits()))
            }
            Self::OneOf(all) => {
                let mut left = below(100, bits());
                let drawn = all.iter().find(|(_, percent)| {
                    let is_it = left < u64::from(*percent);
                    left = left.saturating_sub(u64::from(*percent));
                    is_it
                });
                Random::Fixed(drawn.or(all.last()).map_or(0, |(value, _)| *value))
            }
            Self::EachTime(random) => *random,
        }
    }

    /// Whether each phone keeps a number of its own.
    #[must_use]
    pub const fn is_drawn_once(&self) -> bool {
        matches!(self, Self::Range(..) | Self::OneOf(_))
    }

    /// The lowest and the highest number. For a distribution without an end, both are the average,
    /// because what is too much for a burst is cut there.
    pub(crate) fn extremes(&self) -> (u64, u64) {
        match self {
            Self::Fixed(value) => (*value, *value),
            Self::Range(from, to) | Self::EachTime(Random::Uniform { from, to }) => (*from, *to),
            Self::OneOf(all) => {
                let values = || all.iter().map(|(value, _)| *value);
                (values().min().unwrap_or(0), values().max().unwrap_or(0))
            }
            Self::EachTime(random) => (random.average(), random.average()),
        }
    }

    /// The average of this over the numbers that phones draw, from a sample that is always the same.
    pub(crate) fn average_of(&self, what: impl Fn(u64) -> u128) -> u128 {
        const SAMPLE: u32 = 1000;
        // Spread over all bits. Some distributions take two numbers from them, which is why these
        // steps are no simple fraction.
        let bits = (1..=u64::from(SAMPLE)).map(|step| step.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let of_random = |random: Random| {
            let all = bits.map(|bits| what(random.draw(bits)));
            all.sum::<u128>() / u128::from(SAMPLE)
        };
        match self {
            Self::Fixed(value) => what(*value),
            Self::Range(from, to) => of_random(Random::Uniform {
                from: *from,
                to: *to,
            }),
            Self::EachTime(random) => of_random(*random),
            Self::OneOf(all) => {
                let shares = all
                    .iter()
                    .map(|(value, percent)| what(*value) * u128::from(*percent));
                shares.sum::<u128>() / 100
            }
        }
    }

    /// What the file says as the most of a distribution.
    pub(crate) const fn limit(&self) -> Option<u64> {
        match self {
            Self::EachTime(
                Random::Exponential { at_most, .. } | Random::LogNormal { at_most, .. },
            ) => *at_most,
            _ => None,
        }
    }

    /// The lowest average that a phone can have.
    pub(crate) fn least_average(&self) -> u64 {
        self.most_often().average()
    }

    /// How a phone that has the lowest average draws.
    pub(crate) fn most_often(&self) -> Random {
        match self {
            Self::EachTime(random) => *random,
            _ => Random::Fixed(self.extremes().0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What so many phones draw.
    fn drawn(value: &Value, phones: u32) -> Vec<u64> {
        let first: Supi = "imsi-999700000000001".parse().unwrap();
        let phones = (0..phones).map(|index| {
            let phone = first.plus(index).unwrap();
            match value.of_phone("test", 1, phone) {
                Random::Fixed(value) => value,
                other => panic!("{other:?}"),
            }
        });
        phones.collect()
    }

    #[test]
    fn phones_draw_with_the_chances_of_the_file() {
        let some = Value::OneOf(vec![(7, 40), (8, 0), (9, 60)]);
        let all = drawn(&some, 10_000);
        let count = |value| all.iter().filter(|&&drawn| drawn == value).count();
        assert!(count(7).abs_diff(4000) < 200, "{}", count(7));
        assert_eq!((count(8), count(9)), (0, 10_000 - count(7)));

        let range = drawn(&Value::Range(10, 20), 10_000);
        let sum: u64 = range.iter().sum();
        assert!(sum.abs_diff(150_000) < 1500, "{sum}");
        assert_eq!(
            (range.iter().min(), range.iter().max()),
            (Some(&10), Some(&20))
        );
    }
}
