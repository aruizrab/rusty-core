//! The PCF as written, and the times when a slice has another policy.

use std::time::Duration;

use rusty_core_codec::session::{BitRate, FiveQi};
use rusty_core_types::Snssai;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Spanned;

use super::{File, Problems, SliceText, Time, present, without_default};
use crate::{Pcf, PhoneLimit, PolicyChange};

/// The function that tells the core what data sessions may do.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Pcf")]
pub(super) struct PcfFile {
    /// When it decides something else for a slice.
    #[serde(default)]
    changes: Vec<PolicyChangeFile>,
    /// When all data sessions of a phone may use another rate together, for all phones.
    #[serde(default)]
    phone_limits: Vec<PhoneLimitFile>,
}

/// A time during which all data sessions of a phone together may use more or less. It has at least
/// one of `uplink` and `downlink`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "PhoneLimit")]
struct PhoneLimitFile {
    /// When it starts, as time since the start of the run.
    #[schemars(with = "Time")]
    from: Spanned<Time>,
    /// When it ends. Never if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    until: Option<Spanned<Time>>,
    /// The most that a phone may send. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Rate", transform = without_default)]
    uplink: Option<Rate>,
    /// The most that a phone may receive. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Rate", transform = without_default)]
    downlink: Option<Rate>,
}

/// A time during which the data sessions of a slice may do more or less, or are treated in
/// another way. It has at least one of `uplink`, `downlink` and `five_qi`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "PolicyChange")]
struct PolicyChangeFile {
    /// The slice, one of the network.
    #[schemars(with = "SliceText")]
    slice: Spanned<Snssai>,
    /// When it starts, as time since the start of the run.
    #[schemars(with = "Time")]
    from: Spanned<Time>,
    /// When it ends. Never if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    until: Option<Spanned<Time>>,
    /// The most that a data session may send. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Rate", transform = without_default)]
    uplink: Option<Rate>,
    /// The most that a data session may receive. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Rate", transform = without_default)]
    downlink: Option<Rate>,
    /// The number that says how the traffic is treated (5QI). As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "FiveQiNumber", transform = without_default)]
    five_qi: Option<FiveQiNumber>,
}

/// How much may be sent: a whole number from 1 to 65535 and one of the units kbps, Mbps, Gbps
/// and Tbps. At most 4Tbps.
///
/// Any such rate fits the message to the phone, but 65537kbps does not (TS 24.501 §9.11.4.14).
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(!try_from)]
struct Rate(
    #[schemars(
        with = "String",
        regex(pattern = r"^[1-9][0-9]{0,4}(kbps|Mbps|Gbps|Tbps)$")
    )]
    BitRate,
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

/// One of the numbers without a guaranteed rate in TS 23.501 table 5.7.4-1.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "u8")]
#[schemars(!try_from)]
struct FiveQiNumber(#[schemars(with = "u8", extend("enum" = NOT_GUARANTEED))] FiveQi);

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

type Times<'a> = (&'a Spanned<Time>, &'a Option<Spanned<Time>>);

/// Whether two times have a moment in common. One can start when the other ends.
fn overlap(one: Times<'_>, other: Times<'_>) -> bool {
    let end = |(_, until): Times<'_>| {
        let until = until.as_ref();
        until.map_or(Duration::MAX, |until| until.value.0)
    };
    one.0.value.0 < end(other) && other.0.value.0 < end(one)
}

impl PhoneLimitFile {
    const fn times(&self) -> Times<'_> {
        (&self.from, &self.until)
    }

    fn into_limit(self) -> PhoneLimit {
        PhoneLimit {
            from: self.from.value.0,
            until: self.until.map(|until| until.value.0),
            uplink: self.uplink.map(|Rate(rate)| rate),
            downlink: self.downlink.map(|Rate(rate)| rate),
        }
    }
}

impl PolicyChangeFile {
    /// Whether both change the same slice at the same time.
    fn collides_with(&self, other: &Self) -> bool {
        self.slice.value == other.slice.value
            && overlap((&self.from, &self.until), (&other.from, &other.until))
    }

    fn into_change(self) -> PolicyChange {
        PolicyChange {
            from: self.from.value.0,
            until: self.until.map(|until| until.value.0),
            slice: self.slice.value,
            uplink: self.uplink.map(|Rate(rate)| rate),
            downlink: self.downlink.map(|Rate(rate)| rate),
            five_qi: self.five_qi.map(|FiveQiNumber(number)| number),
        }
    }
}

impl PcfFile {
    pub(super) fn into_pcf(self) -> Pcf {
        let changes = self.changes.into_iter();
        let mut changes: Vec<_> = changes.map(PolicyChangeFile::into_change).collect();
        // The order in the file means nothing.
        changes.sort();
        let limits = self.phone_limits.into_iter();
        let mut phone_limits: Vec<_> = limits.map(PhoneLimitFile::into_limit).collect();
        phone_limits.sort();
        Pcf {
            changes,
            phone_limits,
        }
    }
}

impl File {
    pub(super) fn check_pcf(&self, problems: &mut Problems) {
        let Some(pcf) = &self.network.pcf else {
            return;
        };
        for (number, change) in pcf.changes.iter().enumerate() {
            let slice = &change.slice;
            self.check_slice(slice, problems);
            self.check_times(&change.from, change.until.as_ref(), "change", problems);
            if change.uplink.is_none() && change.downlink.is_none() && change.five_qi.is_none() {
                let message = "this changes nothing, so add `uplink`, `downlink` or `five_qi`";
                problems.add(slice.referenced, message.to_owned());
            }
            let mut earlier = pcf.changes.iter().take(number);
            if let Some(other) = earlier.find(|other| other.collides_with(change)) {
                let line = other.slice.referenced.line();
                let message = format!(
                    "slice {} has another change at that time already, on line {line}",
                    slice.value
                );
                problems.add(slice.referenced, message);
            }
        }
        for (number, limit) in pcf.phone_limits.iter().enumerate() {
            self.check_times(&limit.from, limit.until.as_ref(), "limit", problems);
            if limit.uplink.is_none() && limit.downlink.is_none() {
                let message = "this limits nothing, so add `uplink` or `downlink`";
                problems.add(limit.from.referenced, message.to_owned());
            }
            let mut earlier = pcf.phone_limits.iter().take(number);
            if let Some(other) = earlier.find(|other| overlap(other.times(), limit.times())) {
                let line = other.from.referenced.line();
                let message =
                    format!("there is another limit at that time already, on line {line}");
                problems.add(limit.from.referenced, message);
            }
        }
    }
}
