use core::fmt;

use serde::{Deserialize, Serialize};

/// An amount of money in millionths, without a currency. So sums of prices are exact.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Money(pub u64);

impl Money {
    /// How many millionths one is.
    pub const ONE: Self = Self(1_000_000);

    /// Both together. It stops at the highest amount.
    #[must_use]
    pub const fn plus(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }

    /// What is left without the other one, at least nothing.
    #[must_use]
    pub const fn minus(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }

    /// So many times this. It stops at the highest amount.
    #[must_use]
    pub const fn times(self, count: u64) -> Self {
        Self(self.0.saturating_mul(count))
    }
}

/// With as many decimals as it needs, such as `0.01` or `5`.
impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (whole, mut decimals) = (self.0 / Self::ONE.0, self.0 % Self::ONE.0);
        write!(f, "{whole}")?;
        if decimals == 0 {
            return Ok(());
        }
        let mut width = 6;
        while decimals % 10 == 0 {
            decimals /= 10;
            width -= 1;
        }
        write!(f, ".{decimals:0width$}")
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    #[test]
    fn shows_only_the_decimals_that_it_has() {
        for (millionths, text) in [
            (0, "0"),
            (1, "0.000001"),
            (10_000, "0.01"),
            (5_000_000, "5"),
            (12_340_500, "12.3405"),
        ] {
            assert_eq!(Money(millionths).to_string(), text);
        }
    }

    #[test]
    fn stops_at_the_ends() {
        let all = Money(u64::MAX);
        assert_eq!(all.plus(Money::ONE), all);
        assert_eq!(all.times(2), all);
        assert_eq!(Money(1).minus(Money(2)), Money(0));
        assert_eq!(Money(3).times(2).plus(Money(1)).minus(Money(2)), Money(5));
    }
}
