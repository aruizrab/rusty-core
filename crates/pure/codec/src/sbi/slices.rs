use alloc::{collections::BTreeSet, vec::Vec};
use core::fmt;

use rusty_core_types::{Gather as _, Snssai};
use serde::{Deserialize, Serialize};

/// The slices of a subscription (TS 23.501 §5.15.3): at least one default and at
/// most 16 in total, all different.
///
/// The clause has no limit on the subscription itself, only on the slices that the
/// UDM sends to an AMF. Applying that limit here means that all can be sent.
///
/// The structure is that of `Nssai` in TS 29.503 §6.1.6.2.2.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Unchecked")]
pub struct SubscribedSlices {
    default: Vec<Snssai>,
    other: Vec<Snssai>,
}

#[derive(Deserialize)]
struct Unchecked {
    default: Vec<Snssai>,
    other: Vec<Snssai>,
}

impl SubscribedSlices {
    /// The most slices that one subscription can have.
    pub const MAX: usize = 16;

    /// The most slices that a phone can ask for or be allowed (TS 24.501 §9.11.3.37).
    pub const MAX_ALLOWED: usize = 8;

    /// Creates a subscription from its default slices and the others.
    ///
    /// # Errors
    ///
    /// If there is no default slice, if there are more than [`Self::MAX`] slices
    /// or if one is repeated.
    pub fn new(
        default: impl Into<Vec<Snssai>>,
        other: impl Into<Vec<Snssai>>,
    ) -> Result<Self, InvalidSlices> {
        let slices = Self {
            default: default.into(),
            other: other.into(),
        };
        if slices.default.is_empty() {
            return Err(InvalidSlices::NoDefault);
        }
        // Checked first, because it bounds the search for repeated ones.
        if slices.default.len() + slices.other.len() > Self::MAX {
            return Err(InvalidSlices::TooMany);
        }
        let mut sorted: Vec<_> = slices.iter().collect();
        sorted.sort_unstable();
        if sorted.array_windows().any(|[a, b]| a == b) {
            return Err(InvalidSlices::Repeated);
        }
        Ok(slices)
    }

    /// Slices for a phone that does not ask for one it may use. Never empty.
    #[must_use]
    pub fn default(&self) -> &[Snssai] {
        &self.default
    }

    /// Slices that the phone gets only if it asks for them.
    #[must_use]
    pub fn other(&self) -> &[Snssai] {
        &self.other
    }

    /// All slices, the default ones first.
    pub fn iter(&self) -> impl Iterator<Item = Snssai> {
        self.default.iter().chain(&self.other).copied()
    }

    /// The slices that a phone gets (TS 23.501 §5.15.5.2.1): those that it asked for, or its
    /// default ones if it asked for none that it may use. `available` are those that there are
    /// where the phone is.
    ///
    /// The result is sorted, and empty if there are none.
    #[must_use]
    pub fn select(&self, requested: &[Snssai], available: &BTreeSet<Snssai>) -> Vec<Snssai> {
        let select = |slices: &mut dyn Iterator<Item = Snssai>| {
            let slices: BTreeSet<_> = slices.filter(|slice| available.contains(slice)).gather();
            let slices = slices.into_iter().take(Self::MAX_ALLOWED);
            slices.collect::<Vec<_>>()
        };
        let permitted: BTreeSet<_> = self.iter().gather();
        let requested = requested.iter().copied();
        let asked_for = select(&mut requested.filter(|slice| permitted.contains(slice)));
        if asked_for.is_empty() {
            select(&mut self.default().iter().copied())
        } else {
            asked_for
        }
    }
}

impl TryFrom<Unchecked> for SubscribedSlices {
    type Error = InvalidSlices;

    fn try_from(slices: Unchecked) -> Result<Self, InvalidSlices> {
        Self::new(slices.default, slices.other)
    }
}

/// Why slices cannot form a subscription.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidSlices {
    /// There is no default slice.
    NoDefault,
    /// There are more than [`SubscribedSlices::MAX`].
    TooMany,
    /// A slice occurs twice.
    Repeated,
}

impl fmt::Display for InvalidSlices {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDefault => f.write_str("a subscription needs a default slice"),
            Self::TooMany => write!(
                f,
                "a subscription has at most {} slices",
                SubscribedSlices::MAX
            ),
            Self::Repeated => f.write_str("a slice occurs twice in a subscription"),
        }
    }
}

impl core::error::Error for InvalidSlices {}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn slices(types: core::ops::Range<u8>) -> Vec<Snssai> {
        types.map(|sst| Snssai::new(sst, None)).collect()
    }

    #[test]
    fn enforces_the_limits() {
        let new = |default, other| SubscribedSlices::new(slices(default), slices(other)).err();
        assert_eq!(new(0..1, 1..16), None);
        assert_eq!(new(0..16, 0..0), None);
        assert_eq!(new(0..0, 0..1), Some(InvalidSlices::NoDefault));
        assert_eq!(new(0..1, 1..17), Some(InvalidSlices::TooMany));
        assert_eq!(new(0..2, 1..3), Some(InvalidSlices::Repeated));
    }

    #[test]
    fn selects_the_slices_of_a_phone() {
        let subscribed = SubscribedSlices::new(slices(1..3), slices(3..13)).unwrap();
        for (requested, available, expected) in [
            // Asks for nothing, or for nothing that it may use.
            (vec![], 1..20, slices(1..3)),
            (vec![15], 1..20, slices(1..3)),
            // Asks for one that it may use, among others and twice.
            (vec![4, 15, 4], 1..20, slices(4..5)),
            // What it asks for or gets by default is not there.
            (vec![4], 1..4, slices(1..3)),
            (vec![], 2..4, slices(2..3)),
            (vec![], 3..20, vec![]),
            // At most 8.
            ((1..13).collect(), 1..20, slices(1..9)),
        ] {
            let available = slices(available).into_iter().collect();
            let requested: Vec<_> = (requested.into_iter())
                .map(|sst| Snssai::new(sst, None))
                .collect();
            assert_eq!(subscribed.select(&requested, &available), expected);
        }
    }

    #[test]
    fn default_slices_come_first() {
        let subscribed = SubscribedSlices::new(slices(5..6), slices(1..3)).unwrap();
        let types: Vec<_> = subscribed.iter().map(Snssai::sst).collect();
        assert_eq!(types, [5, 1, 2]);
        assert_eq!(subscribed.default(), slices(5..6));
        assert_eq!(subscribed.other(), slices(1..3));
    }

    #[test]
    fn a_saved_subscription_is_restored_and_checked() {
        let load = |text| serde_json::from_str::<SubscribedSlices>(text);
        let saved = r#"{"default":["1"],"other":["1-0000FF"]}"#;
        let subscribed = load(saved).unwrap();
        assert_eq!(serde_json::to_string(&subscribed).unwrap(), saved);
        assert!(load(r#"{"default":[],"other":["1"]}"#).is_err());
        assert!(load(r#"{"default":["1"],"other":["1"]}"#).is_err());
    }
}
