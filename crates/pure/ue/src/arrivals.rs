//! Which packets of a stream a phone already has, so that it notices copies.

use alloc::vec::Vec;
use core::ops::Range;

use serde::{Deserialize, Serialize};

/// The [numbers](rusty_core_codec::load::LoadPacket::number) of the packets of one stream that
/// arrived, counted from the first one.
///
/// If something is missing, it has a bit for each packet from there on. They are in words, and equal
/// words that follow each other are there once. So it needs little if few are missing, or all of a long
/// time, and at most two bits for each packet of a burst of which any part is late.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Arrivals {
    /// Of all before this one, some were given up. Nobody knows any more which.
    given_up: u64,
    /// The first that did not arrive. Of those before it, all did that were not given up.
    next: u64,
    /// The words from the one with `next` to the one with the last that arrived. Empty if nothing arrived
    /// after `next`.
    later: Vec<Words>,
}

/// Equal words, one after the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Words {
    count: u64,
    /// The packets that arrived, from the lowest bit on.
    bits: u64,
}

/// What a phone knows of packets that arrive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arrival {
    First,
    /// Some of them were there before.
    Again,
    /// They come so late that it does not know any more whether they were.
    TooLate,
}

/// The most [`Words`], so that a phone that loses many packets does not need more and more memory.
/// This is our choice. It is enough for the last 16,320 packets, and for many more if few are missing.
const MOST_WORDS: usize = 256;

impl Arrivals {
    /// Whether any of these arrived before.
    pub(crate) fn look(&self, packets: &Range<u64>) -> Arrival {
        if packets.start < self.given_up {
            return Arrival::TooLate;
        }
        let (place, mut at) = self.find(word(packets.start));
        let mut later = self.later.iter().skip(place);
        let is_there = |words: &Words| {
            let start = at;
            at = at.saturating_add(words.count);
            // After these two, it has all packets of each word up to its last. So the first word of an
            // entry that begins there is enough.
            let first = word(packets.start);
            let mut own = [first, first.saturating_add(1), start].into_iter();
            own.any(|own| (start..at).contains(&own) && words.bits & bits_of(packets, own) != 0)
        };
        if packets.start < self.next || later.any(is_there) {
            Arrival::Again
        } else {
            Arrival::First
        }
    }

    /// Notes that these arrived. None of them did before.
    ///
    /// If this needs too much, the oldest are given up. They were sent before all the rest, so hardly
    /// anything of them still comes.
    pub(crate) fn add(&mut self, packets: &Range<u64>) {
        if self.later.is_empty() && packets.start == self.next {
            self.next = packets.end;
            return;
        }
        if self.later.is_empty() {
            let bits = bits_of(&(0..self.next), word(self.next));
            self.later.push(Words { count: 1, bits });
        }
        let first = word(packets.start);
        // What is new changes words up to this one.
        let end = word(packets.end.saturating_sub(1)).saturating_add(1);
        let (place, mut at) = self.find(first);
        // The words before it stay as they are.
        let mut old = self.later.split_off(place);
        let known = old
            .iter()
            .fold(at, |sum, words| sum.saturating_add(words.count));
        old.push(Words {
            count: end.saturating_sub(known),
            bits: 0,
        });
        let cuts = [first, first.saturating_add(1), end.saturating_sub(1), end];
        for words in old {
            let until = at.saturating_add(words.count);
            for cut in cuts.into_iter().chain([until]) {
                let cut = cut.min(until);
                if cut > at {
                    let bits = words.bits | bits_of(packets, at);
                    self.push(Words {
                        count: cut.saturating_sub(at),
                        bits,
                    });
                    at = cut;
                }
            }
        }
        self.drop_what_is_there();
        while self.later.len() > MOST_WORDS {
            let oldest = self.later.remove(0);
            self.next = first_of(word(self.next).saturating_add(oldest.count));
            self.given_up = self.next;
            self.drop_what_is_there();
        }
    }

    /// Whether all of so many arrived or were given up.
    pub(crate) const fn are_all(&self, count: u64) -> bool {
        self.next >= count
    }

    /// The number after the last one that arrived.
    pub(crate) fn end(&self) -> u64 {
        let Some(last) = self.later.last() else {
            return self.next;
        };
        let words =
            (self.later.iter()).fold(word(self.next), |sum, it| sum.saturating_add(it.count));
        first_of(words).saturating_sub(last.bits.leading_zeros().into())
    }

    /// How much it remembers, in [`Words`].
    pub(crate) const fn len(&self) -> usize {
        self.later.len()
    }

    /// The place in the list of what has this word, or its end, and the word with which that begins.
    fn find(&self, word_of_packet: u64) -> (usize, u64) {
        let mut at = word(self.next);
        for (place, words) in self.later.iter().enumerate() {
            let until = at.saturating_add(words.count);
            if until > word_of_packet {
                return (place, at);
            }
            at = until;
        }
        (self.later.len(), at)
    }

    fn push(&mut self, words: Words) {
        match self.later.last_mut() {
            Some(last) if last.bits == words.bits => {
                last.count = last.count.saturating_add(words.count);
            }
            _ => self.later.push(words),
        }
    }

    /// Goes on to the first packet that is missing.
    fn drop_what_is_there(&mut self) {
        let mut at = word(self.next);
        if let Some(first) = self.later.first()
            && first.bits == u64::MAX
        {
            at = at.saturating_add(first.count);
            self.later.remove(0);
        }
        let Some(first) = self.later.first() else {
            self.next = first_of(at);
            return;
        };
        let there = first.bits.trailing_ones();
        self.next = first_of(at).saturating_add(there.into());
        // Nothing arrived after the first that is missing.
        if self.later.len() == 1 && first.count == 1 && first.bits.count_ones() == there {
            self.later.clear();
        }
    }
}

/// The number of the word with this packet.
const fn word(packet: u64) -> u64 {
    packet / 64
}

/// The number of the first packet of this word.
const fn first_of(word: u64) -> u64 {
    word.saturating_mul(64)
}

/// The bits of these packets in this word.
fn bits_of(packets: &Range<u64>, word: u64) -> u64 {
    let start = first_of(word);
    // All before this one, as far as the word goes.
    let before = |end: u64| match end.saturating_sub(start) {
        count @ 0..64 => (1_u64 << count).wrapping_sub(1),
        _ => u64::MAX,
    };
    before(packets.end) & !before(packets.start)
}

#[cfg(test)]
mod tests {
    use rusty_core_types::collections::BTreeSet;

    use super::*;

    fn with(packets: &[Range<u64>]) -> Arrivals {
        let mut arrivals = Arrivals::default();
        for packets in packets {
            assert_eq!(arrivals.look(packets), Arrival::First, "{packets:?}");
            arrivals.add(packets);
        }
        arrivals
    }

    #[test]
    fn a_copy_in_the_next_word_of_equal_ones_is_one() {
        let arrivals = with(&[64..65, 128..129]);
        assert_eq!(arrivals.look(&(65..129)), Arrival::Again);
    }

    #[test]
    fn packets_in_any_order_leave_nothing_to_remember() {
        for size in [1, 64, 100] {
            for order in [
                [0..2, 2..3, 3..7],
                [0..2, 3..7, 2..3],
                [2..3, 0..2, 3..7],
                [2..3, 3..7, 0..2],
                [3..7, 0..2, 2..3],
                [3..7, 2..3, 0..2],
            ] {
                let order = order.map(|range| range.start * size..range.end * size);
                let arrivals = with(&order);
                assert_eq!((arrivals.next, arrivals.len()), (7 * size, 0), "{order:?}");
                assert_eq!(arrivals.end(), 7 * size);
                let last = with(&order[..1]);
                assert_eq!(last.end(), order[0].end, "{order:?}");
            }
        }
    }

    #[test]
    fn a_copy_is_noticed_and_a_gap_is_not_a_copy() {
        for size in [1, 64, 100] {
            let arrivals = with(&[0..2 * size, 5 * size..8 * size]);
            for (packets, expected) in [
                (0..1, Arrival::Again),
                (1..2, Arrival::Again),
                (2..5, Arrival::First),
                (4..5, Arrival::First),
                (4..6, Arrival::Again),
                (1..3, Arrival::Again),
                (4..9, Arrival::Again),
                (7..8, Arrival::Again),
                (8..9, Arrival::First),
            ] {
                let packets = packets.start * size..packets.end * size;
                assert_eq!(arrivals.look(&packets), expected, "{packets:?}");
            }
        }
    }

    /// It knows the same as a list of all packets, for ranges of any size in any order.
    #[test]
    fn it_forgets_nothing_while_it_has_room() {
        let mut random = 1_u64;
        let mut below = |limit: u64| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (random >> 33) % limit
        };
        for run in 0..200 {
            let (mut arrivals, mut all) = (Arrivals::default(), BTreeSet::new());
            let largest = [1, 5, 90, 700][run % 4];
            for _ in 0..300 {
                let start = below(3000);
                let packets = start..start + 1 + below(largest);
                let expected = if packets.clone().any(|packet| all.contains(&packet)) {
                    Arrival::Again
                } else {
                    Arrival::First
                };
                assert_eq!(
                    arrivals.look(&packets),
                    expected,
                    "{packets:?} {arrivals:?}"
                );
                if expected == Arrival::First {
                    arrivals.add(&packets);
                    all.extend(packets);
                }
                let next = (0..4000).find(|packet| !all.contains(packet));
                assert_eq!(Some(arrivals.next), next);
                assert_eq!(arrivals.len() == 0, all.len() as u64 == arrivals.next);
            }
        }
    }

    /// A burst can have 10,000 packets.
    #[test]
    fn it_has_room_for_a_large_burst_of_which_half_is_late() {
        let halves = [0, 1].map(|odd| (0..10_000).map(move |number| number * 2 + odd));
        let [first, late] = halves.map(|half| half.map(|it| it..it + 1).take(5000));
        let packets: Vec<_> = first.chain(late).collect();
        assert_eq!(with(&packets).next, 10_000);
    }

    #[test]
    fn it_does_not_know_what_it_gave_up() {
        // In each word, another packet is there.
        let packet = |word: u64| word * 64 + word % 2 + 1;
        let packets: Vec<_> = (0..256)
            .map(|word| packet(word)..packet(word) + 1)
            .collect();
        let mut arrivals = with(&packets);
        assert_eq!(arrivals.len(), MOST_WORDS);
        assert_eq!(arrivals.look(&(0..1)), Arrival::First);

        arrivals.add(&(packet(256)..packet(256) + 1));
        assert_eq!(arrivals.len(), MOST_WORDS);
        for given_up in [0..1, 1..2, 60..70] {
            assert_eq!(arrivals.look(&given_up), Arrival::TooLate, "{given_up:?}");
        }
        for (known, expected) in [(64..65, Arrival::First), (66..67, Arrival::Again)] {
            assert_eq!(arrivals.look(&known), expected, "{known:?}");
        }
        // Nothing of a long time needs hardly any room.
        let far = 1 << 40;
        arrivals.add(&(far..far + 1));
        assert_eq!(arrivals.look(&(far - 1..far)), Arrival::First);
        assert_eq!(
            arrivals.look(&(packet(100)..packet(100) + 1)),
            Arrival::Again
        );
    }
}
