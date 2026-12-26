//! Random values that change slowly from place to place, for TR 38.901 §7.4.4 and §7.6.3.1.

use core::f64::consts::PI;

/// A random value at each point of a plane, normally distributed with mean 0 and variance 1.
///
/// The corners of a square grid have independent values. In between, they are blended, and
/// scaled so that the variance is the same everywhere.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Field {
    key: u64,
    /// Size of a square, in meters.
    spacing: f64,
}

impl Field {
    /// `parts` tell the fields of one seed apart.
    pub(crate) fn new(seed: u64, parts: [u64; 2], spacing: f64) -> Self {
        let key = parts.iter().fold(mix(seed), |key, part| mix(key ^ part));
        Self { key, spacing }
    }

    /// The value at a point, given in meters.
    pub(crate) fn at(&self, x: f64, y: f64) -> f64 {
        let (column, right) = split(x / self.spacing);
        let (row, up) = split(y / self.spacing);
        let (left, down) = (1.0 - right, 1.0 - up);
        let corners = [
            (left * down, self.corner(column, row)),
            (right * down, self.corner(column + 1, row)),
            (left * up, self.corner(column, row + 1)),
            (right * up, self.corner(column + 1, row + 1)),
        ];
        let (sum, squares) = corners
            .iter()
            .fold((0.0, 0.0), |(sum, squares), (weight, value)| {
                (sum + weight * value, squares + weight * weight)
            });
        sum / libm::sqrt(squares)
    }

    /// The Box-Muller transform of 64 random bits.
    fn corner(&self, column: i64, row: i64) -> f64 {
        let bits = mix(mix(self.key ^ column.cast_unsigned()) ^ row.cast_unsigned());
        // In the middle of 2^32 equal steps, so never 0, which has no logarithm.
        #[expect(clippy::cast_possible_truncation, reason = "takes the lower half")]
        let unit = |bits: u64| (f64::from(bits as u32) + 0.5) / 4_294_967_296.0;
        let radius = libm::sqrt(-2.0 * libm::log(unit(bits >> 32)));
        radius * libm::cos(2.0 * PI * unit(bits))
    }
}

/// The whole part, rounded down, and the rest.
#[expect(
    clippy::cast_possible_truncation,
    reason = "positions are at most 2^31 centimeters from the origin"
)]
fn split(value: f64) -> (i64, f64) {
    let whole = libm::floor(value);
    (whole as i64, value - whole)
}

/// One step of the generator `SplitMix64`, which makes unrelated numbers of similar ones.
pub(crate) fn mix(value: u64) -> u64 {
    let mut z = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The chance that a normally distributed value is smaller than this one.
pub(crate) fn chance_below(value: f64) -> f64 {
    libm::erfc(-value / core::f64::consts::SQRT_2) / 2.0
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

    /// The mean of the products of values this far apart, in units of the spacing.
    fn correlation(distance: f64) -> f64 {
        let count = 40_000;
        let field = Field::new(1, [2, 3], 50.0);
        let products = (0..count).map(|i| {
            // Far enough apart to be independent, and anywhere in a square.
            let (x, y) = (f64::from(i) * 173.3, f64::from(i % 211) * 31.7);
            field.at(x, y) * field.at(x + distance * 50.0, y)
        });
        products.sum::<f64>() / f64::from(count)
    }

    #[test]
    fn has_variance_one_and_forgets_over_distance() {
        // Along an axis, this follows from the weights of the corners.
        for (distance, expected) in [
            (0.0, 1.0),
            (0.25, 0.92),
            (1.0, 0.29),
            (2.0, 0.0),
            (9.0, 0.0),
        ] {
            let found = correlation(distance);
            // Five standard errors of 40,000 products are about 0.04.
            assert!((found - expected).abs() < 0.04, "{distance}: {found}");
        }
    }

    #[test]
    fn has_no_steps() {
        let field = Field::new(1, [0, 0], 10.0);
        let values: Vec<f64> = (-3000..3000)
            .map(|i| field.at(f64::from(i) / 100.0, 3.0))
            .collect();
        assert!(
            values
                .windows(2)
                .all(|pair| (pair[0] - pair[1]).abs() < 0.02)
        );
    }

    #[test]
    fn differs_for_each_seed_and_part() {
        let value = |seed, parts| Field::new(seed, parts, 10.0).at(1.0, 1.0);
        let all = [
            value(1, [0, 0]),
            value(2, [0, 0]),
            value(1, [1, 0]),
            value(1, [0, 1]),
        ];
        for (i, one) in all.iter().enumerate() {
            assert!(all[i + 1..].iter().all(|other| (one - other).abs() > 1e-6));
        }
    }

    #[test]
    fn knows_the_normal_distribution() {
        for (value, chance) in [(0.0, 0.5), (1.0, 0.841_345), (-1.96, 0.024_998)] {
            assert!((chance_below(value) - chance).abs() < 1e-6);
        }
    }
}
