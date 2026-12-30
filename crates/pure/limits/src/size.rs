//! How large something is, and what goes through at once.

use core::time::Duration;

use serde::{Deserialize, Serialize};

/// What one octet needs, in billionths of a bit. At `rate` bits per second, a limit does `rate` of these in
/// each nanosecond, so nothing has to be divided by the rate until somebody asks for a time.
pub(crate) const OCTET: u128 = 8_000_000_000;

/// How long a limit needs at most for one part of a large burst.
pub const PART: Duration = Duration::from_millis(10);

/// How large something is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub(crate) octets: u64,
    /// The octets of each packet, if there are several. The last one can be smaller.
    pub(crate) each: u64,
}

impl Size {
    /// Packets of `each` octets, with `octets` together. The last one can be smaller.
    #[must_use]
    pub fn burst(octets: u64, each: u64) -> Self {
        let each = each.clamp(1, octets.max(1));
        Self { octets, each }
    }

    /// All octets together.
    #[must_use]
    pub const fn octets(self) -> u64 {
        self.octets
    }

    /// Over what time so many of its octets arrive that were sent for so long. All of a single packet arrives
    /// when its end does.
    pub(crate) fn over(self, octets: u64, sent_for: Duration) -> Duration {
        if octets > self.each {
            sent_for.min(PART)
        } else {
            Duration::ZERO
        }
    }
}

impl From<u64> for Size {
    /// So many octets, which only go through together.
    fn from(octets: u64) -> Self {
        Self::burst(octets, octets)
    }
}

/// How many octets go through in the next turn of something of which `before` are through.
pub(crate) fn part(
    Size { octets, each }: Size,
    before: u64,
    longest: u128,
    share: (u16, u16),
) -> u64 {
    let [with_this, with_best] = [share.0, share.1].map(u128::from);
    let in_time = longest / OCTET * with_this / with_best;
    let packets = u64::try_from(in_time).unwrap_or(u64::MAX) / each;
    (octets - before).min(packets.max(1).saturating_mul(each))
}

/// How much of a cell so many octets need, if it carries this share of what it does with the best signal.
pub(crate) fn needs(octets: u64, (with_this, with_best): (u16, u16)) -> u128 {
    (u128::from(octets) * OCTET * u128::from(with_best)).div_ceil(u128::from(with_this))
}
