use core::fmt;

use serde::{Deserialize, Serialize};

/// SQN, the 48-bit number that proves to a phone that a challenge is new
/// (TS 33.102 §6.3.2).
///
/// It consists of a counter, SEQ, and an index of 5 bits, IND, in the lowest
/// bits. The phone remembers the highest SEQ of each IND, which lets challenges
/// arrive out of order. Numbers are generated without a clock, as in profile 2
/// of TS 33.102 Annex C.3, and the first one follows the default, zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "u64", try_from = "u64")]
pub struct SequenceNumber(u64);

const INDEX_BITS: u32 = 5;
const INDEX_MASK: u64 = (1 << INDEX_BITS) - 1;
const LIMIT: u64 = 1 << 48;
/// The largest step of the counter that a phone accepts, Δ (TS 33.102 §C.3.2).
const MAX_STEP: u64 = 1 << 28;

impl SequenceNumber {
    /// The number for the next challenge (TS 33.102 §C.1.1.2 and §C.3.4).
    ///
    /// `None` if there are no more numbers. They must not start again, because
    /// that could repeat the keys of an earlier challenge.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        let seq = (self.0 >> INDEX_BITS) + 1;
        let index = (self.0 + 1) & INDEX_MASK;
        Self::try_from(seq << INDEX_BITS | index).ok()
    }

    /// Whether a phone takes this number, if `highest` is the highest that it accepted
    /// so far (TS 33.102 §C.2.1 and §C.2.2). It must be higher, and not too far ahead.
    pub(crate) const fn follows(self, highest: Self) -> bool {
        let (counter, highest) = (self.0 >> INDEX_BITS, highest.0 >> INDEX_BITS);
        counter > highest && counter - highest <= MAX_STEP
    }

    /// The number that [`Self::to_bytes`] gives as these octets.
    pub(crate) fn from_bytes(bytes: [u8; 6]) -> Self {
        let number = |number, octet| number << 8 | u64::from(octet);
        Self(bytes.into_iter().fold(0, number))
    }

    /// The number as sent, most significant octet first.
    #[must_use]
    pub fn to_bytes(self) -> [u8; 6] {
        let [_, _, bytes @ ..] = self.0.to_be_bytes();
        bytes
    }
}

impl From<SequenceNumber> for u64 {
    fn from(sqn: SequenceNumber) -> Self {
        sqn.0
    }
}

impl TryFrom<u64> for SequenceNumber {
    type Error = InvalidSequenceNumber;

    fn try_from(value: u64) -> Result<Self, InvalidSequenceNumber> {
        if value < LIMIT {
            Ok(Self(value))
        } else {
            Err(InvalidSequenceNumber)
        }
    }
}

/// A sequence number of more than 48 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidSequenceNumber;

impl fmt::Display for InvalidSequenceNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a sequence number has at most 48 bits")
    }
}

impl core::error::Error for InvalidSequenceNumber {}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    #[test]
    fn the_counter_always_rises_and_the_index_goes_around() {
        let numbers = core::iter::successors(SequenceNumber::default().next(), |sqn| sqn.next());
        let numbers: Vec<_> = numbers.take(33).map(u64::from).collect();
        let parts: Vec<_> = numbers.iter().map(|sqn| (sqn >> 5, sqn & 31)).collect();
        assert_eq!(parts[..2], [(1, 1), (2, 2)]);
        assert_eq!(parts[30..], [(31, 31), (32, 0), (33, 1)]);
    }

    #[test]
    fn is_sent_with_the_most_significant_octet_first() {
        let sqn = SequenceNumber::try_from(0x0102_0304_0506).unwrap();
        assert_eq!(sqn.to_bytes(), [1, 2, 3, 4, 5, 6]);
        assert_eq!(SequenceNumber::from_bytes(sqn.to_bytes()), sqn);
    }

    #[test]
    fn follows_a_lower_number_that_is_not_too_far_away() {
        let sqn = |counter: u64, index: u64| SequenceNumber(counter << 5 | index);
        assert!(sqn(6, 0).follows(sqn(5, 31)));
        assert!(!sqn(5, 31).follows(sqn(5, 0)), "the index does not count");
        assert!(!sqn(4, 0).follows(sqn(5, 0)));
        assert!(sqn(5 + MAX_STEP, 0).follows(sqn(5, 0)));
        assert!(!sqn(6 + MAX_STEP, 0).follows(sqn(5, 0)));
    }

    #[test]
    fn ends_instead_of_starting_again() {
        let last_counter = LIMIT - 32;
        let sqn = SequenceNumber::try_from(last_counter - 1).unwrap();
        let last = sqn.next().unwrap();
        assert_eq!(u64::from(last), last_counter);
        assert_eq!(last.next(), None);
        assert_eq!(SequenceNumber(LIMIT - 1).next(), None);
    }

    #[test]
    fn a_saved_number_is_restored_and_checked() {
        let load = |text| serde_json::from_str::<SequenceNumber>(text);
        assert_eq!(load("33").unwrap(), SequenceNumber(33));
        assert_eq!(serde_json::to_string(&SequenceNumber(33)).unwrap(), "33");
        assert!(load("281474976710655").is_ok());
        assert!(load("281474976710656").is_err());
    }
}
