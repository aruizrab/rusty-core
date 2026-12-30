//! Which packets of its traffic a phone already has, so that it notices copies.

use alloc::vec::Vec;
use core::ops::Range;

use serde::{Deserialize, Serialize};

/// The [numbers](rusty_core_codec::load::LoadPacket::number) of the packets that arrived, counted from
/// the first one of the phone.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Arrivals {
    /// In order, with something missing between any two.
    ranges: Vec<Range<u64>>,
}

/// The most ranges, so that a phone that loses many packets does not need more and more memory.
/// This is our choice.
const MOST: usize = 32;

impl Arrivals {
    /// Whether any of these arrived before.
    pub(crate) fn has_any(&self, packets: Range<u64>) -> bool {
        let next = self.after(packets.start);
        (self.ranges.get(next)).is_some_and(|range| range.start < packets.end)
    }

    /// Notes that these arrived. None of them did before.
    ///
    /// If there are too many gaps, the smallest one is forgotten. A packet that belongs there and
    /// still comes counts as a copy then.
    pub(crate) fn add(&mut self, packets: Range<u64>) {
        let next = self.after(packets.start);
        self.ranges.insert(next, packets);
        self.close(next);
        if let Some(before) = next.checked_sub(1) {
            self.close(before);
        }
        if self.ranges.len() > MOST {
            let gap = |at: &usize| self.gap(*at).unwrap_or(u64::MAX);
            if let Some(smallest) = (0..self.ranges.len()).min_by_key(gap) {
                self.join(smallest);
            }
        }
    }

    /// The place of the first range that ends after this packet.
    fn after(&self, packet: u64) -> usize {
        self.ranges.partition_point(|range| range.end <= packet)
    }

    /// How much is missing between this range and the next.
    fn gap(&self, at: usize) -> Option<u64> {
        let next = self.ranges.get(at.checked_add(1)?)?;
        Some(next.start.saturating_sub(self.ranges.get(at)?.end))
    }

    /// Joins a range with the next if nothing is missing between them.
    fn close(&mut self, at: usize) {
        if self.gap(at) == Some(0) {
            self.join(at);
        }
    }

    fn join(&mut self, at: usize) {
        if at.saturating_add(1) < self.ranges.len() {
            let next = self.ranges.remove(at.saturating_add(1));
            if let Some(range) = self.ranges.get_mut(at) {
                range.end = next.end;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(packets: &[Range<u64>]) -> Arrivals {
        let mut arrivals = Arrivals::default();
        for packets in packets {
            assert!(!arrivals.has_any(packets.clone()), "{packets:?}");
            arrivals.add(packets.clone());
        }
        arrivals
    }

    #[test]
    fn packets_in_any_order_become_one_range() {
        for order in [
            [0..2, 2..3, 3..7],
            [0..2, 3..7, 2..3],
            [2..3, 0..2, 3..7],
            [2..3, 3..7, 0..2],
            [3..7, 0..2, 2..3],
            [3..7, 2..3, 0..2],
        ] {
            let arrivals = with(&order);
            assert_eq!(arrivals.ranges.len(), 1, "{order:?}");
            assert_eq!(arrivals.ranges[0], 0..7, "{order:?}");
        }
    }

    #[test]
    fn a_copy_is_noticed_and_a_gap_is_not_a_copy() {
        let arrivals = with(&[0..2, 5..8]);
        for (packets, expected) in [
            (0..1, true),
            (1..2, true),
            (2..5, false),
            (4..5, false),
            (4..6, true),
            (1..3, true),
            (7..8, true),
            (8..9, false),
        ] {
            assert_eq!(arrivals.has_any(packets.clone()), expected, "{packets:?}");
        }
    }

    #[test]
    fn only_the_smallest_gap_is_forgotten() {
        // Three are missing in each gap, but only one before 40.
        let mut packets: Vec<_> = (0..32).map(|number| number * 4..number * 4 + 1).collect();
        packets[10] = 39..41;
        let mut arrivals = with(&packets);
        assert_eq!(arrivals.ranges.len(), MOST);
        // The gap after 37 has two, and there is none smaller.
        arrivals.add(1000..1001);
        assert_eq!(arrivals.ranges.len(), MOST);
        assert!(arrivals.has_any(37..38));
        for missing in [1..4, 33..36, 41..44, 125..1000] {
            assert!(!arrivals.has_any(missing.clone()), "{missing:?}");
        }
    }
}
