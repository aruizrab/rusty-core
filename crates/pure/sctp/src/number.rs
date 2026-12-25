use serde::{Deserialize, Serialize};

/// The number of a DATA chunk, a TSN, that does not start again at zero. Packets carry its
/// lower half (RFC 9260 §1.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Number(u64);

impl Number {
    /// The first number of an association.
    pub(crate) fn first(on_wire: u32) -> Self {
        // There is room below, for numbers from before the first one.
        Self(1 << 32 | u64::from(on_wire))
    }

    /// The part that packets carry.
    pub(crate) fn on_wire(self) -> u32 {
        #[expect(clippy::cast_possible_truncation, reason = "the lower half is wanted")]
        let lower = self.0 as u32;
        lower
    }

    /// The number closest to this one that looks like `on_wire` in a packet.
    pub(crate) fn nearest(self, on_wire: u32) -> Self {
        let distance = on_wire.wrapping_sub(self.on_wire()).cast_signed();
        Self(self.0.saturating_add_signed(distance.into()))
    }

    pub(crate) fn plus(self, count: usize) -> Self {
        Self(self.0 + count as u64)
    }

    pub(crate) fn next(self) -> Self {
        self.plus(1)
    }

    pub(crate) fn minus(self, count: usize) -> Self {
        Self(self.0 - count as u64)
    }

    pub(crate) fn previous(self) -> Self {
        self.minus(1)
    }

    /// How far this is after `earlier`, or zero if it is not.
    pub(crate) fn since(self, earlier: Self) -> usize {
        usize::try_from(self.0.saturating_sub(earlier.0)).unwrap_or(usize::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_go_on_where_those_on_the_wire_start_again() {
        let last = Number::first(u32::MAX);
        let next = last.next();
        assert_eq!(next.on_wire(), 0);
        assert!(next > last);
        assert_eq!(last.nearest(0), next);
        assert_eq!(next.nearest(u32::MAX), last);
        assert_eq!(last.nearest(4).since(last), 5);
        assert_eq!(last.since(next), 0);
    }

    #[test]
    fn the_first_number_can_have_earlier_ones() {
        let first = Number::first(0);
        assert_eq!(first.previous().on_wire(), u32::MAX);
        assert!(first.nearest(u32::MAX - 5) < first);
    }
}
