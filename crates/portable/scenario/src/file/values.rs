//! Values that only some steps have.

use rusty_core_codec::session::{ArpPriority, BitRate, FiveQi, PriorityLevel};
use schemars::JsonSchema;
use serde::Deserialize;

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

/// How many octets: a whole number and one of the units B, kB, MB and GB. A kB has 1000 B.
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

/// One of the numbers without a guaranteed rate in TS 23.501 table 5.7.4-1.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "u8")]
#[schemars(!try_from)]
pub(super) struct FiveQiNumber(
    #[schemars(with = "u8", extend("enum" = NOT_GUARANTEED))] pub(super) FiveQi,
);

/// Which traffic goes first in a full cell, from 1 to 127. The lowest number goes first (TS 23.501 §5.7.3.3).
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "u8")]
#[schemars(!try_from)]
pub(super) struct ServingPriority(
    #[schemars(with = "u8", range(min = 1, max = 127))] pub(super) PriorityLevel,
);

impl TryFrom<u8> for ServingPriority {
    type Error = String;

    fn try_from(number: u8) -> Result<Self, String> {
        let level = PriorityLevel::new(number).map(Self);
        level.ok_or_else(|| format!("no priority {number}, expected 1 to 127"))
    }
}

/// Who gets in first when there is no room, from 1 to 15. The lowest number gets in first (TS 23.501 §5.7.2.2).
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "u8")]
#[schemars(!try_from)]
pub(super) struct AdmissionPriority(
    #[schemars(with = "u8", range(min = 1, max = 15))] pub(super) ArpPriority,
);

impl TryFrom<u8> for AdmissionPriority {
    type Error = String;

    fn try_from(number: u8) -> Result<Self, String> {
        let level = ArpPriority::new(number).map(Self);
        level.ok_or_else(|| format!("no priority {number}, expected 1 to 15"))
    }
}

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

/// How many of the phones of a real place there are, in percent, with up to three digits after the point, such as 5% or
/// 0.25%.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(!try_from)]
pub(super) struct Scale(
    #[schemars(
        with = "String",
        regex(
            pattern = r"^(100(\.0{1,3})?|[1-9][0-9]?(\.[0-9]{1,3})?|0\.(0{0,2}[1-9]|0?[1-9][0-9]|[1-9][0-9]{0,2}))%$"
        )
    )]
    pub(super) crate::Scale,
);

impl TryFrom<String> for Scale {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let read = || {
            let number = text.strip_suffix('%')?;
            let (whole, rest) = number.split_once('.').unwrap_or((number, "000"));
            let is_plain = |digits: &str| digits.bytes().all(|digit| digit.is_ascii_digit());
            let is_short = !whole.is_empty() && (whole == "0" || !whole.starts_with('0'));
            if !is_short || !is_plain(whole) || !is_plain(rest) || !(1..=3).contains(&rest.len()) {
                return None;
            }
            let parts = format!("{whole}{rest:0<3}").parse().ok()?;
            crate::Scale::new(parts).map(Self)
        };
        read().ok_or_else(|| {
            format!("invalid scale {text:?}, expected a percentage above zero and up to 100%, such as 5% or 0.25%")
        })
    }
}
