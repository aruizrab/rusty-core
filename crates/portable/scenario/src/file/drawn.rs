//! Numbers that each phone draws for itself, as written.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

use rusty_core_codec::load::Burst;
use rusty_core_types::Random;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer};

use super::{Percent, Time, present, values::Rate};
use crate::Value;

/// What a number counts, and how it is written.
pub(super) trait Unit: JsonSchema {
    /// Reads what the file has at this place, which is text or a number.
    fn read(written: Written) -> Result<u64, String>;
}

/// A single value as the library gives it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Written {
    Text(String),
    Number(u64),
}

impl Written {
    /// The text of a value that needs a unit. A number has none.
    fn text(self) -> String {
        match self {
            Self::Text(text) => text,
            Self::Number(number) => number.to_string(),
        }
    }
}

impl Unit for Time {
    fn read(written: Written) -> Result<u64, String> {
        let time = Self::try_from(written.text())?;
        Ok(u64::try_from(time.0.as_nanos()).unwrap_or(u64::MAX))
    }
}

impl Unit for Rate {
    fn read(written: Written) -> Result<u64, String> {
        Self::try_from(written.text()).map(|rate| rate.0.get())
    }
}

/// How many octets: a whole number and one of the units B, kB, MB and GB. A kB has 1000 B.
#[derive(Clone, JsonSchema)]
#[expect(dead_code, reason = "only describes the text in the schema")]
#[schemars(rename = "Size")]
pub(super) struct SizeText(#[schemars(regex(pattern = r"^[1-9][0-9]*(B|kB|MB|GB)$"))] String);

impl Unit for SizeText {
    fn read(written: Written) -> Result<u64, String> {
        let text = written.text();
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        let (number, unit) = text.split_at(digits);
        let unit: u64 = match unit {
            "B" => 1,
            "kB" => 1_000,
            "MB" => 1_000_000,
            "GB" => 1_000_000_000,
            _ => 0,
        };
        if number.is_empty() || number.starts_with('0') || unit == 0 {
            return Err(format!(
                "invalid size {text:?}, expected a whole number above zero and a unit (B, kB, MB, GB), such as 500kB"
            ));
        }
        let number = number.parse::<u64>().ok();
        let octets = number.and_then(|number| number.checked_mul(unit));
        octets.ok_or_else(|| format!("size {text:?} is too large"))
    }
}

/// How many packets a burst has.
#[derive(Clone, JsonSchema)]
#[expect(dead_code, reason = "only describes the number in the schema")]
pub(super) struct PacketCount(#[schemars(range(min = 1, max = Burst::MAX_PACKETS))] u16);

/// Length of each IP packet.
#[derive(Clone, JsonSchema)]
#[expect(dead_code, reason = "only describes the number in the schema")]
pub(super) struct PacketLength(
    #[schemars(range(min = Burst::MIN_OCTETS, max = Burst::MAX_OCTETS))] u16,
);

fn whole_number(written: Written) -> Result<u64, String> {
    match written {
        Written::Number(number) => Ok(number),
        Written::Text(text) => Err(format!("invalid number {text:?}, expected a whole one")),
    }
}

impl Unit for PacketCount {
    fn read(written: Written) -> Result<u64, String> {
        whole_number(written)
    }
}

impl Unit for PacketLength {
    fn read(written: Written) -> Result<u64, String> {
        whole_number(written)
    }
}

/// A number, or how each phone draws one.
#[derive(Clone)]
pub(super) struct Drawn<T> {
    pub(super) value: Value,
    unit: PhantomData<T>,
}

/// The maps that say how to draw. Each has some of the keys.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Keys {
    #[serde(default, deserialize_with = "present")]
    from: Option<Written>,
    #[serde(default, deserialize_with = "present")]
    to: Option<Written>,
    #[serde(default, deserialize_with = "present")]
    one_of: Option<BTreeMap<Written, Percent>>,
    #[serde(default, deserialize_with = "present")]
    each_time: Option<Box<Self>>,
    #[serde(default, deserialize_with = "present")]
    median: Option<Written>,
    #[serde(default, deserialize_with = "present")]
    average: Option<Written>,
    #[serde(default, deserialize_with = "present")]
    at_most: Option<Written>,
}

type Read = fn(Written) -> Result<u64, String>;

impl Keys {
    fn value(self, read: Read) -> Result<Value, String> {
        match self {
            Self {
                from: Some(from),
                to: Some(to),
                one_of: None,
                each_time: None,
                median: None,
                average: None,
                at_most: None,
            } => Ok(Value::Range(read(from)?, read(to)?)),
            Self {
                one_of: Some(all),
                from: None,
                to: None,
                each_time: None,
                median: None,
                average: None,
                at_most: None,
            } => {
                let all = all.into_iter();
                let all = all.map(|(value, percent)| Ok((read(value)?, percent.0)));
                let mut all = all.collect::<Result<Vec<_>, String>>()?;
                // Not in the order of their text.
                all.sort_unstable();
                Ok(Value::OneOf(all))
            }
            Self {
                each_time: Some(random),
                from: None,
                to: None,
                one_of: None,
                median: None,
                average: None,
                at_most: None,
            } => random.random(read).map(Value::EachTime),
            Self {
                each_time: None,
                one_of: None,
                from: None,
                to: None,
                ..
            } if self.average.is_some() || self.median.is_some() || self.at_most.is_some() => Err(
                "`average`, `median` and `at_most` only go inside of `each_time`, such as \
                     {each_time: {average: 5s}}"
                    .to_owned(),
            ),
            _ => Err(
                "expected either `from` and `to`, or `one_of`, or `each_time`, and nothing else"
                    .to_owned(),
            ),
        }
    }

    /// What `each_time` holds.
    fn random(self, read: Read) -> Result<Random, String> {
        let at_most = self.at_most.map(read).transpose()?;
        match (self.from, self.to, self.median, self.average) {
            _ if self.one_of.is_some() || self.each_time.is_some() => None,
            (Some(from), Some(to), None, None) if at_most.is_none() => {
                let (from, to) = (read(from)?, read(to)?);
                Some(Random::Uniform { from, to })
            }
            (None, None, None, Some(average)) => {
                let average = read(average)?;
                Some(Random::Exponential { average, at_most })
            }
            (None, None, Some(median), Some(average)) => {
                let (median, average) = (read(median)?, read(average)?);
                Some(Random::LogNormal {
                    median,
                    average,
                    at_most,
                })
            }
            _ => None,
        }
        .ok_or_else(|| {
            "`each_time` holds either `from` and `to`, or `average`, or `median` and `average`. \
             Only the last two can have `at_most`"
                .to_owned()
        })
    }
}

/// An untagged enum of Serde would not say what is wrong.
struct SingleOrKeys;

/// What a [`Drawn`] is made of, without its unit, so that all units share the code.
enum Parts {
    Single(Written),
    Keys(Box<Keys>),
}

impl<'de> Visitor<'de> for SingleOrKeys {
    type Value = Parts;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a value, or a map such as {from: ..., to: ...}")
    }

    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Parts, E> {
        Ok(Parts::Single(Written::Text(text.to_owned())))
    }

    fn visit_u64<E: serde::de::Error>(self, number: u64) -> Result<Parts, E> {
        Ok(Parts::Single(Written::Number(number)))
    }

    // These are wrong everywhere, and the unit says so.
    fn visit_i64<E: serde::de::Error>(self, number: i64) -> Result<Parts, E> {
        match u64::try_from(number) {
            Ok(number) => self.visit_u64(number),
            Err(_) => self.visit_str(&number.to_string()),
        }
    }

    fn visit_f64<E: serde::de::Error>(self, number: f64) -> Result<Parts, E> {
        self.visit_str(&number.to_string())
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Parts, A::Error> {
        let keys = Keys::deserialize(MapAccessDeserializer::new(map))?;
        Ok(Parts::Keys(Box::new(keys)))
    }
}

impl<'de> Deserialize<'de> for Written {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match deserializer.deserialize_any(SingleOrKeys)? {
            Parts::Single(written) => Ok(written),
            Parts::Keys(_) => Err(serde::de::Error::custom(
                "these forms cannot be inside of each other",
            )),
        }
    }
}

impl Parts {
    fn value(self, read: Read) -> Result<Value, String> {
        match self {
            Self::Single(written) => read(written).map(Value::Fixed),
            Self::Keys(keys) => keys.value(read),
        }
    }
}

impl<'de, T: Unit> Deserialize<'de> for Drawn<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let parts = deserializer.deserialize_any(SingleOrKeys)?;
        let value = parts.value(T::read).map_err(serde::de::Error::custom)?;
        Ok(Self {
            value,
            unit: PhantomData,
        })
    }
}

/// A time from the start of a stream, or the word `random`.
#[derive(Clone, JsonSchema)]
#[schemars(untagged)]
pub(super) enum FirstFile {
    /// A time within one `every`, drawn once by each phone.
    #[schemars(with = "String", extend("const" = "random"))]
    Random,
    /// So long after the start.
    After(#[schemars(with = "Drawn<Time>")] Value),
}

impl<'de> Deserialize<'de> for FirstFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let parts = deserializer.deserialize_any(SingleOrKeys)?;
        if matches!(&parts, Parts::Single(Written::Text(word)) if word == "random") {
            return Ok(Self::Random);
        }
        let value = parts.value(Time::read);
        value.map(Self::After).map_err(serde::de::Error::custom)
    }
}

impl<T: Unit> JsonSchema for Drawn<T> {
    fn schema_name() -> Cow<'static, str> {
        format!("{}Drawn", T::schema_name()).into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let unit = generator.subschema_for::<T>();
        let percent = generator.subschema_for::<Percent>();
        let map = |description: &str, keys: &[&str], required: &[&str]| {
            let properties: serde_json::Map<_, _> = keys
                .iter()
                .map(|key| ((*key).to_owned(), unit.clone().to_value()))
                .collect();
            schemars::json_schema!({
                "description": description,
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false,
            })
        };
        let range = |description| map(description, &["from", "to"], &["from", "to"]);
        schemars::json_schema!({
            "description": "A value, or how each phone draws one.",
            "anyOf": [
                unit,
                range("Each phone draws one between these two and keeps it."),
                {
                    "description": "Each phone draws one of these and keeps it. The shares add up to 100%.",
                    "type": "object",
                    "properties": {
                        "one_of": {
                            "type": "object",
                            "additionalProperties": percent,
                            "minProperties": 1,
                        },
                    },
                    "required": ["one_of"],
                    "additionalProperties": false,
                },
                {
                    "description": "Drawn anew for each burst.",
                    "type": "object",
                    "properties": {
                        "each_time": {
                            "anyOf": [
                                range("Each value between these two has the same chance."),
                                map(
                                    "Exponential, like the time between events that do not depend on each other. \
                                     What is more than `at_most` becomes that.",
                                    &["average", "at_most"],
                                    &["average"],
                                ),
                                map(
                                    "Log-normal: mostly small, with a few very large ones. What is more than \
                                     `at_most` becomes that.",
                                    &["median", "average", "at_most"],
                                    &["median", "average"],
                                ),
                            ],
                        },
                    },
                    "required": ["each_time"],
                    "additionalProperties": false,
                },
            ],
        })
    }
}

/// What cannot be about a value, whatever it stands for.
pub(super) fn problem_of(value: &Value) -> Option<String> {
    Some(match value {
        Value::Range(from, to) | Value::EachTime(Random::Uniform { from, to }) if from >= to => {
            "`from` has to be less than `to`".to_owned()
        }
        Value::OneOf(all) => {
            let sum: u32 = all.iter().map(|(_, percent)| u32::from(*percent)).sum();
            if sum == 100 {
                return None;
            }
            format!("the shares in `one_of` add up to {sum}%, not to 100%")
        }
        Value::EachTime(Random::LogNormal {
            median, average, ..
        }) if *median == 0 || median >= average => {
            "`median` has to be more than zero and less than `average`, because a few large ones raise \
             the average"
                .to_owned()
        }
        Value::EachTime(
            Random::Exponential {
                average,
                at_most: Some(at_most),
            }
            | Random::LogNormal {
                average,
                at_most: Some(at_most),
                ..
            },
        ) if at_most <= average => "`at_most` has to be more than `average`".to_owned(),
        _ => return None,
    })
}
