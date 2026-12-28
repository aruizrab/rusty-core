//! Random values that change slowly from place to place, for TR 38.901 §7.4.4 and §7.6.3.1.

use alloc::vec::Vec;
use core::f64::consts::PI;

/// A random value at each point of a plane, normally distributed with mean 0 and variance 1.
///
/// The corners of a square grid have independent values. In between, they are blended, and
/// scaled so that the variance is the same everywhere.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Field {
    key: u64,
}

impl Field {
    /// `parts` tell the fields of one seed apart.
    pub(crate) fn new(seed: u64, parts: [u64; 2]) -> Self {
        let key = parts.iter().fold(mix(seed), |key, part| mix(key ^ part));
        Self { key }
    }

    /// The value at a point.
    pub(crate) fn at(self, spot: &Spot) -> f64 {
        spot.blend(spot.corners().map(|(column, row)| self.corner(column, row)))
    }

    /// The Box-Muller transform of 64 random bits.
    fn corner(self, column: i64, row: i64) -> f64 {
        let bits = mix(mix(self.key ^ column.cast_unsigned()) ^ row.cast_unsigned());
        // In the middle of 2^32 equal steps, so never 0, which has no logarithm.
        #[expect(clippy::cast_possible_truncation, reason = "takes the lower half")]
        let unit = |bits: u64| (f64::from(bits as u32) + 0.5) / 4_294_967_296.0;
        let radius = libm::sqrt(-2.0 * libm::log(unit(bits >> 32)));
        radius * libm::cos(2.0 * PI * unit(bits))
    }
}

/// Where a point is in a grid. All fields with this grid can use it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Spot {
    column: i64,
    row: i64,
    /// How much each corner of the square counts.
    weights: [f64; 4],
    /// What makes the variance the same everywhere.
    scale: f64,
}

impl Spot {
    /// The point and the size of a square are in meters.
    pub(crate) fn new(spacing: f64, x: f64, y: f64) -> Self {
        let (column, right) = split(x / spacing);
        let (row, up) = split(y / spacing);
        let (left, down) = (1.0 - right, 1.0 - up);
        let weights = [left * down, right * down, left * up, right * up];
        let squares = weights
            .iter()
            .fold(0.0, |sum, weight| sum + weight * weight);
        Self {
            column,
            row,
            weights,
            scale: libm::sqrt(squares),
        }
    }

    /// The columns and rows of the corners, in the order that [`blend`](Self::blend) expects.
    fn corners(&self) -> [(i64, i64); 4] {
        let Self { column, row, .. } = *self;
        [
            (column, row),
            (column + 1, row),
            (column, row + 1),
            (column + 1, row + 1),
        ]
    }

    fn blend(&self, corners: [f64; 4]) -> f64 {
        let corners = self.weights.iter().zip(corners);
        corners.fold(0.0, |sum, (weight, value)| sum + weight * value) / self.scale
    }
}

/// The corners of many fields in a part of the plane, worked out in advance.
pub(crate) struct Corners {
    column: i64,
    row: i64,
    columns: usize,
    /// How many fields there are.
    fields: usize,
    /// Row by row from the first one, and for each corner the values of all fields, because a
    /// phone needs those of all cells at once.
    values: Vec<f64>,
}

impl Corners {
    /// Of all squares from one point to the other, in meters. Nothing if these are more than
    /// `limit` values.
    pub(crate) fn new(
        fields: &[Field],
        spacing: f64,
        (from, to): ((f64, f64), (f64, f64)),
        limit: usize,
    ) -> Option<Self> {
        let [column, row] = [from.0, from.1].map(|start| split(start / spacing).0);
        let [last_column, last_row] = [to.0, to.1].map(|end| split(end / spacing).0 + 1);
        let columns = usize::try_from(last_column - column + 1).ok()?;
        let rows = usize::try_from(last_row - row + 1).ok()?;
        let count = columns.checked_mul(rows)?.checked_mul(fields.len())?;
        if count > limit {
            return None;
        }
        let mut values = Vec::with_capacity(count);
        for row in row..=last_row {
            for column in column..=last_column {
                values.extend(fields.iter().map(|field| field.corner(column, row)));
            }
        }
        Some(Self {
            column,
            row,
            columns,
            fields: fields.len(),
            values,
        })
    }

    /// How many values this holds.
    pub(crate) fn len(&self) -> usize {
        self.values.len()
    }

    /// The values of all fields at the corners around a point, unless it is outside.
    pub(crate) fn around(&self, spot: &Spot) -> Option<Around<'_>> {
        let column = usize::try_from(spot.column.checked_sub(self.column)?).ok()?;
        let row = usize::try_from(spot.row.checked_sub(self.row)?).ok()?;
        if column + 1 >= self.columns {
            return None;
        }
        let at = |column: usize, row: usize| {
            let start = row.checked_mul(self.columns)?.checked_add(column)?;
            let start = start.checked_mul(self.fields)?;
            self.values.get(start..start.checked_add(self.fields)?)
        };
        Some(Around([
            at(column, row)?,
            at(column + 1, row)?,
            at(column, row + 1)?,
            at(column + 1, row + 1)?,
        ]))
    }
}

/// The values at the four corners around a point, for all fields.
#[derive(Clone, Copy)]
pub(crate) struct Around<'a>([&'a [f64]; 4]);

impl Around<'_> {
    /// The value at this point of the field with this number.
    pub(crate) fn blend(&self, spot: &Spot, field: usize) -> Option<f64> {
        let [a, b, c, d] = self.0;
        Some(spot.blend([
            *a.get(field)?,
            *b.get(field)?,
            *c.get(field)?,
            *d.get(field)?,
        ]))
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

    /// The first output for the seed 0, as in the reference code of Sebastiano Vigna.
    #[test]
    fn mixes_like_splitmix64() {
        assert_eq!(mix(0), 0xe220_a839_7b1d_cdaf);
    }

    /// The mean of the products of values this far apart, in units of the spacing.
    fn correlation(distance: f64) -> f64 {
        let count = 40_000;
        let field = Field::new(1, [2, 3]);
        let at = |x, y| field.at(&Spot::new(50.0, x, y));
        let products = (0..count).map(|i| {
            // Far enough apart to be independent, and anywhere in a square.
            let (x, y) = (f64::from(i) * 173.3, f64::from(i % 211) * 31.7);
            at(x, y) * at(x + distance * 50.0, y)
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
        let field = Field::new(1, [0, 0]);
        let values: Vec<f64> = (-3000..3000)
            .map(|i| field.at(&Spot::new(10.0, f64::from(i) / 100.0, 3.0)))
            .collect();
        assert!(
            values
                .windows(2)
                .all(|pair| (pair[0] - pair[1]).abs() < 0.02)
        );
    }

    #[test]
    fn differs_for_each_seed_and_part() {
        let value = |seed, parts| Field::new(seed, parts).at(&Spot::new(10.0, 1.0, 1.0));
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
