//! Numbers that each phone draws for itself, as written.

use std::borrow::Cow;
use std::marker::PhantomData;

use rusty_core_codec::load::Burst;
use rusty_core_types::Random;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde_json::Value as Json;

use super::{Percent, Time, values::Rate};
use crate::{
    FirstBurst, Value,
    yaml::{Node, WrongAt, Yaml},
};

/// Reads a number with its unit.
pub(super) type Unit = fn(Written) -> Result<u64, String>;

/// A single value as the library gives it.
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

pub(super) fn time(written: Written) -> Result<u64, String> {
    let time = Time::try_from(written.text())?;
    Ok(u64::try_from(time.0.as_nanos()).unwrap_or(u64::MAX))
}

pub(super) fn rate(written: Written) -> Result<u64, String> {
    Rate::try_from(written.text()).map(|rate| rate.0.get())
}

/// How many octets: a whole number and one of the units B, kB, MB and GB. A kB has 1000 B.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the text in the schema")]
#[schemars(rename = "Size")]
pub(super) struct SizeText(#[schemars(regex(pattern = r"^[1-9][0-9]*(B|kB|MB|GB)$"))] String);

pub(super) fn size(written: Written) -> Result<u64, String> {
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

/// How many packets a burst has.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the number in the schema")]
pub(super) struct PacketCount(#[schemars(range(min = 1, max = Burst::MAX_PACKETS))] u16);

/// Length of each IP packet.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the number in the schema")]
pub(super) struct PacketLength(
    #[schemars(range(min = Burst::MIN_OCTETS, max = Burst::MAX_OCTETS))] u16,
);

pub(super) fn whole_number(written: Written) -> Result<u64, String> {
    match written {
        Written::Number(number) => Ok(number),
        Written::Text(text) => Err(format!("invalid number {text:?}, expected a whole one")),
    }
}

/// A number, or how each phone draws one.
pub(super) struct Drawn<T>(PhantomData<T>);

/// Reads a [`Drawn`].
pub(super) fn drawn(from: &Node, read: Unit) -> Result<Value, WrongAt> {
    match &from.value {
        Yaml::Map(_) => {}
        Yaml::Plain(_) => return single(from, read).map(Value::Fixed),
        Yaml::List(_) => {
            return from.wrong("expected a value, or a map such as {from: ..., to: ...}");
        }
    }
    let Keys {
        range,
        one_of,
        each_time,
        others,
    } = Keys::new(from)?;
    match (range, one_of, each_time) {
        ([Some(least), Some(most)], None, None) if others.iter().all(Option::is_none) => {
            Ok(Value::Range(single(least, read)?, single(most, read)?))
        }
        ([None, None], Some(all), None) if others.iter().all(Option::is_none) => shares(all, read),
        ([None, None], None, Some(random)) if others.iter().all(Option::is_none) => {
            each(random, read).map(Value::EachTime)
        }
        ([None, None], None, None) if others.iter().any(Option::is_some) => from.wrong(
            "`average`, `median` and `at_most` only go inside of `each_time`, such as \
             {each_time: {average: 5s}}",
        ),
        _ => from.wrong(
            "expected either `from` and `to`, or `one_of`, or `each_time`, and nothing else",
        ),
    }
}

/// The maps that say how to draw. Each has some of the keys.
struct Keys<'a> {
    /// `from` and `to`.
    range: [Option<&'a Node>; 2],
    one_of: Option<&'a Node>,
    each_time: Option<&'a Node>,
    /// `median`, `average` and `at_most`.
    others: [Option<&'a Node>; 3],
}

impl<'a> Keys<'a> {
    fn new(from: &'a Node) -> Result<Self, WrongAt> {
        let names = [
            "from",
            "to",
            "one_of",
            "each_time",
            "median",
            "average",
            "at_most",
        ];
        let [least, most, one_of, each_time, median, average, at_most] = from.keys(names)?;
        Ok(Self {
            range: [least, most],
            one_of,
            each_time,
            others: [median, average, at_most],
        })
    }
}

/// Reads a value that is not a map.
fn single(from: &Node, read: Unit) -> Result<u64, WrongAt> {
    let Yaml::Plain(plain) = &from.value else {
        return from.wrong("these forms cannot be inside of each other");
    };
    let written = match (plain.as_u64(), plain.as_str()) {
        (Some(number), _) => Written::Number(number),
        (None, Some(text)) => Written::Text(text.to_owned()),
        // These are wrong everywhere, and the unit says so.
        (None, None) => Written::Text(plain.to_string()),
    };
    read(written).or_else(|message| from.wrong(message))
}

/// What `one_of` holds.
fn shares(from: &Node, read: Unit) -> Result<Value, WrongAt> {
    let mut all = Vec::new();
    if !matches!(from.value, Yaml::Map(_)) {
        return from.wrong("`one_of` holds values with their shares, such as {1s: 50%, 5s: 50%}");
    }
    for (value, share) in from.value.entries() {
        let value = value.name();
        let written = value.parse().map(Written::Number);
        let written = written.unwrap_or_else(|_| Written::Text(value.to_owned()));
        let text = match &share.value {
            Yaml::Plain(Json::String(text)) => text.clone(),
            Yaml::Plain(other) => other.to_string(),
            Yaml::Map(_) | Yaml::List(_) => return share.wrong("expected a share, such as 10%"),
        };
        let both = read(written).and_then(|value| Ok((value, Percent::try_from(text)?.0)));
        all.push(both.or_else(|message| share.wrong(message))?);
    }
    // Not in the order of their text.
    all.sort_unstable();
    Ok(Value::OneOf(all))
}

/// What `each_time` holds.
fn each(from: &Node, read: Unit) -> Result<Random, WrongAt> {
    let keys = Keys::new(from)?;
    let read = |value: &Node| single(value, read);
    let [median, average, at_most] = keys.others;
    let limit = || at_most.map(read).transpose();
    match (keys.range, median, average) {
        _ if keys.one_of.is_some() || keys.each_time.is_some() => {}
        ([Some(least), Some(most)], None, None) if at_most.is_none() => {
            return Ok(Random::Uniform {
                from: read(least)?,
                to: read(most)?,
            });
        }
        ([None, None], None, Some(average)) => {
            return Ok(Random::Exponential {
                average: read(average)?,
                at_most: limit()?,
            });
        }
        ([None, None], Some(median), Some(average)) => {
            return Ok(Random::LogNormal {
                median: read(median)?,
                average: read(average)?,
                at_most: limit()?,
            });
        }
        _ => {}
    }
    from.wrong(
        "`each_time` holds either `from` and `to`, or `average`, or `median` and `average`. Only the \
         last two can have `at_most`",
    )
}

/// A time from the start of a stream, or one of the words `every` and `random`.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the value in the schema")]
#[schemars(untagged)]
pub(super) enum FirstFile {
    /// One `every`.
    #[schemars(with = "String", extend("const" = "every"))]
    Every,
    /// A time within one `every`, drawn once by each phone.
    #[schemars(with = "String", extend("const" = "random"))]
    Random,
    /// So long after the start.
    After(Drawn<Time>),
}

/// Reads a [`FirstFile`].
pub(super) fn first(from: &Node) -> Result<FirstBurst, WrongAt> {
    match from.text().as_deref() {
        Some("every") => Ok(FirstBurst::Every),
        Some("random") => Ok(FirstBurst::Random),
        _ => drawn(from, time).map(FirstBurst::After),
    }
}

impl<T: JsonSchema> JsonSchema for Drawn<T> {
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
