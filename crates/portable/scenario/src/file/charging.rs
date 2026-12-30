//! What phones pay for, as written: the function that charges them, and the prices of a contract.

use rusty_core_types::Money;
use schemars::JsonSchema;
use serde::Deserialize;

use super::values::{Price, Size};
use super::{Problems, Word, present, without_default};
use crate::{Chf, Then, WhenEmpty, spanned::Spanned};

/// The function that charges phones for what they use.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Chf")]
pub(super) struct ChfFile {
    /// How much data it grants a data session at a time. The session asks for the next portion before this one is used
    /// up. At least 1kB. If absent, 10MB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Size", transform = without_default)]
    portion: Option<Spanned<Size>>,
}

/// In octets. This is our choice: some 20 questions for each hour of an ordinary video.
const USUAL_PORTION: u64 = 10_000_000;

/// In octets. This is our choice, less than a packet or two. With less, nothing but questions would go on.
const SMALLEST_PORTION: u64 = 1_000;

/// With this, 18 TB still have a cost that fits into [`Money`]. Our choice.
const MOST_FOR_AN_OCTET: Money = Money::ONE;

impl ChfFile {
    pub(super) fn into_chf(self) -> Chf {
        Chf {
            portion: self
                .portion
                .map_or(USUAL_PORTION, |portion| portion.value.0),
        }
    }

    pub(super) fn check(&self, problems: &mut Problems) {
        if let Some(portion) = &self.portion
            && portion.value.0 < SMALLEST_PORTION
        {
            problems.add(
                portion.referenced,
                "`portion` has to be at least `1kB`".to_owned(),
            );
        }
    }
}

/// What the data costs that comes after the included data.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Pay")]
pub(super) struct PayFile {
    /// What `per` costs.
    #[schemars(with = "Price")]
    price: Spanned<Price>,
    /// The amount of data that one `price` buys. One that has begun costs the whole price. It is counted for all data
    /// sessions of the phone together.
    per: Size,
    /// How much money there is when the run starts. If absent, the phone pays later, without a limit.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Price", transform = without_default)]
    balance: Option<Price>,
    /// What happens when there is not enough of it for more. `stop` if absent. Needs `balance`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "WhenEmpty", transform = without_default)]
    when_empty: Option<Spanned<Word<WhenEmpty>>>,
}

impl PayFile {
    pub(super) fn into_then(self) -> Then {
        Then::Pay {
            price: self.price.value.0,
            per: self.per.0,
            balance: self.balance.map(|balance| balance.0),
            when_empty: self
                .when_empty
                .map_or_default(|when_empty| when_empty.value.0),
        }
    }

    pub(super) fn check(&self, problems: &mut Problems) {
        if let Some(when_empty) = &self.when_empty
            && self.balance.is_none()
        {
            let message = "`when_empty` needs `balance`, because without it, the phone pays later and has no limit";
            problems.add(when_empty.referenced, message.to_owned());
        }
        if self.price.value.0 > MOST_FOR_AN_OCTET.times(self.per.0) {
            let message = "`price` can be at most 1 for each octet of `per`, so that the cost never gets too large";
            problems.add(self.price.referenced, message.to_owned());
        }
    }
}
