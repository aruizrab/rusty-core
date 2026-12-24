use alloc::vec::Vec;
use core::fmt;

use rusty_core_types::Snssai;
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
        if sorted.windows(2).any(|pair| pair[0] == pair[1]) {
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
