//! Which packets of a stream a phone already has, so that it notices copies.

use alloc::vec::Vec;
use core::ops::Range;

use serde::{Deserialize, Serialize};

/// The [numbers](rusty_core_codec::load::LoadPacket::number) of the packets of one stream that
/// arrived, counted from the first one.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Arrivals {
    /// All before this one arrived, or are not expected any more.
    next: u64,
    /// Those that arrived after it, in order, with something missing before each.
    later: Vec<Range<u64>>,
}

/// The most gaps, so that a phone that loses many packets does not need more and more memory.
/// This is our choice. It is enough for a large burst of which some packets are late.
const MOST_GAPS: usize = 256;

impl Arrivals {
    /// Whether any of these arrived before.
    pub(crate) fn has_any(&self, packets: Range<u64>) -> bool {
        packets.start < self.next
            || (self.later.get(self.after(packets.start)))
                .is_some_and(|range| range.start < packets.end)
    }

    /// Notes that these arrived. None of them did before.
    ///
    /// If there are too many gaps, the oldest one is forgotten. What is missing there was sent before
    /// all the rest, so hardly anything of it still comes. It would count as a copy then.
    pub(crate) fn add(&mut self, packets: Range<u64>) {
        let at = self.after(packets.start);
        self.later.insert(at, packets);
        self.close(at);
        if let Some(before) = at.checked_sub(1) {
            self.close(before);
        }
        let is_next = |first: &Range<u64>| first.start == self.next;
        if self.later.first().is_some_and(is_next) || self.later.len() > MOST_GAPS {
            self.next = self.later.remove(0).end;
        }
    }

    /// Whether all of so many arrived, or are not expected any more.
    pub(crate) const fn are_all(&self, count: u64) -> bool {
        self.next >= count
    }

    /// How many ranges it remembers.
    pub(crate) const fn len(&self) -> usize {
        self.later.len()
    }

    /// The place of the first range that ends after this packet.
    fn after(&self, packet: u64) -> usize {
        self.later.partition_point(|range| range.end <= packet)
    }

    /// Joins a range with the next if nothing is missing between them.
    fn close(&mut self, at: usize) {
        let following = at.saturating_add(1);
        let Some(next) = self.later.get(following).cloned() else {
            return;
        };
        if let Some(range) = self.later.get_mut(at)
            && range.end == next.start
        {
            range.end = next.end;
            self.later.remove(following);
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
    fn packets_in_any_order_leave_nothing_to_remember() {
        for order in [
            [0..2, 2..3, 3..7],
            [0..2, 3..7, 2..3],
            [2..3, 0..2, 3..7],
            [2..3, 3..7, 0..2],
            [3..7, 0..2, 2..3],
            [3..7, 2..3, 0..2],
        ] {
            let arrivals = with(&order);
            assert_eq!(
                (arrivals.next, arrivals.later),
                (7, Vec::new()),
                "{order:?}"
            );
            // One range is left after a gap.
            let later = with(&order.clone().map(|range| range.start + 9..range.end + 9));
            assert_eq!(later.later[0], 9..16);
            assert_eq!((later.next, later.later.len()), (0, 1), "{order:?}");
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
    fn only_the_oldest_gap_is_forgotten() {
        // Three are missing before each.
        let packets: Vec<_> = (1..=256).map(|number| number * 4..number * 4 + 1).collect();
        let mut arrivals = with(&packets);
        assert!(!arrivals.has_any(1..4));
        arrivals.add(2000..2001);
        assert_eq!(arrivals.later.len(), MOST_GAPS);
        assert!(arrivals.has_any(3..4) && arrivals.has_any(4..5));
        for missing in [5..8, 33..36, 1025..2000, 2001..2002] {
            assert!(!arrivals.has_any(missing.clone()), "{missing:?}");
        }
    }
}
