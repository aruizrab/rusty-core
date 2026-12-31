//! Values that only some steps have.

use std::fmt;

use rusty_core_codec::session::{BitRate, FiveQi};
use rusty_core_types::Money;
use schemars::JsonSchema;
use serde::de::{Error, Visitor};
use serde::{Deserialize, Deserializer};

/// Tracking area code: six hexadecimal digits.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the text of a code in the schema")]
pub(super) struct TacText(#[schemars(regex(pattern = r"^[0-9A-Fa-f]{6}$"))] String);

/// How much may be sent: a whole number from 1 to 65535 and one of the units kbps, Mbps, Gbps
/// and Tbps. At most 4Tbps.
///
/// Any such rate fits the message to the phone, but 65537kbps does not (TS 24.501 §9.11.4.14).
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(!try_from)]
pub(super) struct Rate(
    #[schemars(
        with = "String",
        regex(pattern = r"^[1-9][0-9]{0,4}(kbps|Mbps|Gbps|Tbps)$")
    )]
    pub(super) BitRate,
);

impl TryFrom<String> for Rate {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        let (number, unit) = text.split_at(digits);
        let unit = match unit {
            "kbps" => Some(1_000),
            "Mbps" => Some(1_000_000),
            "Gbps" => Some(1_000_000_000),
            "Tbps" => Some(1_000_000_000_000),
            _ => None,
        };
        let is_plain = !number.is_empty() && !number.starts_with('0');
        let Some(unit) = unit.filter(|_| is_plain) else {
            return Err(format!(
                "invalid rate {text:?}, expected a whole number above zero and a unit (kbps, Mbps, Gbps, Tbps), such as 10Mbps"
            ));
        };
        let number = number
            .parse::<u16>()
            .map_err(|_| format!("the number in {text:?} is above 65535, so use a larger unit"))?;
        BitRate::new(u64::from(number) * unit)
            .map(Self)
            .ok_or_else(|| format!("rate {text:?} is above 4Tbps"))
    }
}

/// An amount of data: a whole number above zero and one of the units B, kB, MB and GB, each a thousand times the one
/// before.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(!try_from)]
pub(super) struct Size(
    #[schemars(with = "String", regex(pattern = r"^[1-9][0-9]*(B|kB|MB|GB)$"))] pub(super) u64,
);

impl TryFrom<String> for Size {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        let (number, unit) = text.split_at(digits);
        let unit = match unit {
            "B" => Some(1),
            "kB" => Some(1_000),
            "MB" => Some(1_000_000),
            "GB" => Some(1_000_000_000),
            _ => None,
        };
        let is_plain = !number.is_empty() && !number.starts_with('0');
        let Some(unit) = unit.filter(|_| is_plain) else {
            return Err(format!(
                "invalid size {text:?}, expected a whole number above zero and a unit (B, kB, MB, GB), such as 2MB"
            ));
        };
        let size = number
            .parse()
            .ok()
            .and_then(|number: u64| number.checked_mul(unit));
        size.map(Self)
            .ok_or_else(|| format!("size {text:?} is too large"))
    }
}

/// An amount of money: a number from 0 to 1000000000, with at most six decimals and without a currency.
#[derive(Clone, Copy, JsonSchema)]
#[schemars(transparent)]
pub(super) struct Price(
    #[schemars(with = "f64", range(min = 0, max = 1_000_000_000))] pub(super) Money,
);

/// The most that a [`Price`] can be. This is our choice, so that every one with six decimals is exact in a file.
const HIGHEST_PRICE: f64 = 1e9;

/// Millionths in one, as in [`Money`].
const MILLIONTHS: f64 = 1e6;

impl Price {
    pub(super) const EXPECTED: &'static str =
        "a number from 0 to 1000000000 with at most six decimals, such as 0.01";

    /// Numbers up to the highest have at most 15 digits here, and with so many, no two of them are the same `f64`.
    pub(super) fn new(number: f64) -> Option<Self> {
        if !(0.0..=HIGHEST_PRICE).contains(&number) {
            return None;
        }
        let millionths = (number * MILLIONTHS).round();
        #[expect(clippy::float_cmp, reason = "with more decimals, it is another number")]
        let is_exact = millionths / MILLIONTHS == number;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "it is whole, and from 0 to 10^15"
        )]
        is_exact.then_some(Self(Money(millionths as u64)))
    }
}

impl<'de> Deserialize<'de> for Price {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        price(f64::deserialize(deserializer)?)
    }
}

/// How much a step adds or takes: data, or money.
#[derive(Clone, Copy, JsonSchema)]
#[schemars(untagged)]
pub(super) enum Amount {
    /// Of data.
    Data(Size),
    /// Of money.
    Money(Price),
}

/// An untagged enum of Serde would not say what is wrong.
impl<'de> Deserialize<'de> for Amount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SizeOrNumber;

        impl Visitor<'_> for SizeOrNumber {
            type Value = Amount;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "a size such as 2MB, or {}", Price::EXPECTED)
            }

            fn visit_str<E: Error>(self, text: &str) -> Result<Amount, E> {
                let size = Size::try_from(text.to_owned());
                let is_number = text.parse::<f64>().is_ok();
                let hint = if is_number {
                    ", or money without quotes, such as 5"
                } else {
                    ""
                };
                size.map(Amount::Data)
                    .map_err(|it| E::custom(format_args!("{it}{hint}")))
            }

            fn visit_f64<E: Error>(self, number: f64) -> Result<Amount, E> {
                price(number).map(Amount::Money)
            }

            fn visit_u64<E: Error>(self, number: u64) -> Result<Amount, E> {
                // Every number that is not exact as an `f64` is too high.
                #[expect(clippy::cast_precision_loss, reason = "see above")]
                self.visit_f64(number as f64)
            }

            fn visit_i64<E: Error>(self, number: i64) -> Result<Amount, E> {
                // One below zero is wrong anyway.
                #[expect(clippy::cast_precision_loss, reason = "see above")]
                self.visit_f64(number as f64)
            }
        }

        deserializer.deserialize_any(SizeOrNumber)
    }
}

fn price<E: Error>(number: f64) -> Result<Price, E> {
    Price::new(number).ok_or_else(|| E::custom(format!("expected {}", Price::EXPECTED)))
}

/// One of the numbers without a guaranteed rate in TS 23.501 table 5.7.4-1.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "u8")]
#[schemars(!try_from)]
pub(super) struct FiveQiNumber(
    #[schemars(with = "u8", extend("enum" = NOT_GUARANTEED))] pub(super) FiveQi,
);

/// The 5QIs of resource type Non-GBR in TS 23.501 table 5.7.4-1.
const NOT_GUARANTEED: [u8; 10] = [5, 6, 7, 8, 9, 10, 69, 70, 79, 80];

impl TryFrom<u8> for FiveQiNumber {
    type Error = String;

    fn try_from(number: u8) -> Result<Self, String> {
        let known = NOT_GUARANTEED.contains(&number).then_some(number);
        let known = known.and_then(FiveQi::new).map(Self);
        known.ok_or_else(|| {
            let known = NOT_GUARANTEED.map(|number| number.to_string()).join(", ");
            format!("no 5QI {number} without a guaranteed rate, expected one of {known}")
        })
    }
}
