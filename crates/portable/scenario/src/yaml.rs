//! Any YAML, with the place of everything in it.

use std::fmt;

use serde::de::value::MapDeserializer;
use serde::de::{
    Deserialize, DeserializeSeed, Deserializer, Error, IgnoredAny, IntoDeserializer as _,
    MapAccess, SeqAccess, Visitor,
};
use serde::forward_to_deserialize_any;
use serde_json::Value;
use serde_saphyr::Location;

use crate::spanned::{SPANNED, known};

/// What is wrong, and where.
pub(crate) type WrongAt = (Location, String);

/// A key and its value.
pub(crate) type Entry = (Node, Node);

/// The entries of a map, in the order of the file.
pub(crate) type Map = Vec<Entry>;

/// Any YAML. A type for each section would make the program for browsers larger.
#[derive(Clone, Debug)]
pub(crate) enum Yaml {
    /// In the order of the file. The library refuses a key that comes twice.
    Map(Map),
    List(Vec<Node>),
    /// A text, a number, `true`, `false` or nothing.
    Plain(Value),
}

/// A value and where it is.
#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub(crate) value: Yaml,
    /// Where the value is written, or the alias that stands for it.
    pub(crate) referenced: Location,
    /// Where the value itself is written.
    defined: Location,
    /// What is written there if it is no text, such as `000001` for the number 1.
    written: Option<String>,
}

impl Yaml {
    pub(crate) fn get(&self, key: &str) -> Option<&Node> {
        let mut entries = self.entries();
        entries.find_map(|(name, value)| (name.name() == key).then_some(value))
    }

    /// What it has under each key. Nothing if it is no map.
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&Node, &Node)> {
        let map = match self {
            Self::Map(map) => map.as_slice(),
            Self::List(_) | Self::Plain(_) => &[],
        };
        map.iter().map(|(key, value)| (key, value))
    }

    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Self::Map(map) => map.is_empty(),
            Self::List(list) => list.is_empty(),
            Self::Plain(value) => value.is_null(),
        }
    }
}

impl<'de> Deserialize<'de> for Yaml {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = Yaml;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any YAML")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Yaml, A::Error> {
                let mut found = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    found.push(entry);
                }
                Ok(Yaml::Map(found))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Yaml, A::Error> {
                let mut found = Vec::new();
                while let Some(value) = list.next_element()? {
                    found.push(value);
                }
                Ok(Yaml::List(found))
            }

            fn visit_str<E>(self, value: &str) -> Result<Yaml, E> {
                Ok(Yaml::Plain(value.into()))
            }

            fn visit_bool<E>(self, value: bool) -> Result<Yaml, E> {
                Ok(Yaml::Plain(value.into()))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Yaml, E> {
                Ok(Yaml::Plain(value.into()))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Yaml, E> {
                Ok(Yaml::Plain(value.into()))
            }

            // No number of a file is that large, so it is enough that it is one.
            #[expect(clippy::cast_precision_loss, reason = "what is written stays known")]
            fn visit_u128<E>(self, value: u128) -> Result<Yaml, E> {
                Ok(Yaml::Plain((value as f64).into()))
            }

            #[expect(clippy::cast_precision_loss, reason = "what is written stays known")]
            fn visit_i128<E>(self, value: i128) -> Result<Yaml, E> {
                Ok(Yaml::Plain((value as f64).into()))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Yaml, E> {
                Ok(Yaml::Plain(value.into()))
            }

            fn visit_unit<E>(self) -> Result<Yaml, E> {
                Ok(Yaml::Plain(Value::Null))
            }
        }
        deserializer.deserialize_any(Any)
    }
}

/// Like [`Spanned`](crate::spanned::Spanned), which leaves out where an alias points to.
impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Place;
        impl<'de> Visitor<'de> for Place {
            type Value = Node;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a value and its place")
            }

            fn visit_newtype_struct<D: Deserializer<'de>>(self, map: D) -> Result<Node, D::Error> {
                map.deserialize_unit(self)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
                map.next_entry::<IgnoredAny, IgnoredAny>()?;
                let (_, value) = known(map.next_entry::<IgnoredAny, Yaml>()?)?;
                let (_, referenced) = known(map.next_entry::<IgnoredAny, Location>()?)?;
                let (_, defined) = known(map.next_entry::<IgnoredAny, Location>()?)?;
                Ok(Node {
                    value,
                    referenced,
                    defined,
                    written: None,
                })
            }
        }
        deserializer.deserialize_newtype_struct(SPANNED, Place)
    }
}

impl Node {
    pub(crate) const fn new(value: Yaml) -> Self {
        Self {
            value,
            referenced: Location::UNKNOWN,
            defined: Location::UNKNOWN,
            written: None,
        }
    }

    pub(crate) const fn map(map: Map) -> Self {
        Self::new(Yaml::Map(map))
    }

    /// A text or a number.
    pub(crate) fn plain(value: impl Into<Value>) -> Self {
        Self::new(Yaml::Plain(value.into()))
    }

    /// Reads any YAML with this, which is a function of the library.
    pub(crate) fn parse<E>(
        yaml: &str,
        read: impl FnOnce(&str) -> Result<Self, E>,
    ) -> Result<Self, E> {
        let mut node = read(yaml)?;
        node.keep_numbers(yaml);
        Ok(node)
    }

    /// Keeps numbers as they are in `yaml`, from which this was read. Some of them are meant as a
    /// text, such as the tracking area `000001`.
    fn keep_numbers(&mut self, yaml: &str) {
        match &mut self.value {
            Yaml::Map(map) => {
                for (key, value) in map {
                    key.keep_numbers(yaml);
                    value.keep_numbers(yaml);
                    // A key is always a name.
                    if key.name().is_empty()
                        && !key.value.is_empty()
                        && let Some(name) = key.written.clone().or_else(|| key.text())
                    {
                        key.value = Yaml::Plain(name.as_str().into());
                    }
                }
            }
            Yaml::List(list) => {
                for value in list {
                    value.keep_numbers(yaml);
                }
            }
            Yaml::Plain(Value::String(_)) => {}
            Yaml::Plain(_) => {
                let span = self.defined.span();
                let written = span.byte_offset().zip(span.byte_len());
                let written = written.and_then(|(start, length)| {
                    let start = usize::try_from(start).ok()?;
                    let end = start.checked_add(usize::try_from(length).ok()?)?;
                    yaml.get(start..end)
                });
                // A tag can make a number of a text in quotes. Without the tag, it would be a text again.
                let written = written.filter(|text| !text.starts_with(['"', '\'', '|', '>']));
                self.written = written.map(ToOwned::to_owned);
            }
        }
    }

    /// Says that this and everything in it is at another place.
    pub(crate) fn move_to(&mut self, place: Location) {
        self.referenced = place;
        match &mut self.value {
            Yaml::Map(map) => {
                for (key, value) in map {
                    key.move_to(place);
                    value.move_to(place);
                }
            }
            Yaml::List(list) => {
                for value in list {
                    value.move_to(place);
                }
            }
            Yaml::Plain(_) => {}
        }
    }

    /// The same map with something else under a key that it has.
    pub(crate) fn with(&self, name: &str, value: Self) -> Self {
        let mut changed = self.clone();
        if let Yaml::Map(map) = &mut changed.value
            && let Some((_, old)) = map.iter_mut().find(|(key, _)| key.name() == name)
        {
            *old = value;
        }
        changed
    }

    /// The text of a key. Nothing if it holds others, which no name does.
    pub(crate) fn name(&self) -> &str {
        match &self.value {
            Yaml::Plain(Value::String(text)) => text,
            Yaml::Plain(_) | Yaml::Map(_) | Yaml::List(_) => "",
        }
    }

    /// The text of a single value, also of one that could be a number. `None` if it is nothing or
    /// holds others.
    pub(crate) fn text(&self) -> Option<String> {
        match &self.value {
            Yaml::Plain(Value::String(text)) => Some(text.clone()),
            Yaml::Plain(Value::Null) | Yaml::Map(_) | Yaml::List(_) => None,
            Yaml::Plain(value) => {
                let written = self.written.clone();
                Some(written.unwrap_or_else(|| value.to_string()))
            }
        }
    }

    /// Reads a type from this.
    pub(crate) fn read<'de, T: Deserialize<'de>>(&'de self) -> Result<T, Wrong> {
        T::deserialize(Reader(self))
    }
}

impl Node {
    pub(crate) fn wrong<T>(&self, message: impl Into<String>) -> Result<T, WrongAt> {
        Err((self.referenced, message.into()))
    }

    /// What is under each of these keys. There can be no other ones.
    pub(crate) fn keys<const N: usize>(
        &self,
        names: [&str; N],
    ) -> Result<[Option<&Self>; N], WrongAt> {
        let mut found = [None; N];
        self.find(&names, &mut found)?;
        Ok(found)
    }

    fn find<'a>(&'a self, names: &[&str], found: &mut [Option<&'a Self>]) -> Result<(), WrongAt> {
        let expected = || names.join("`, `");
        let Yaml::Map(map) = &self.value else {
            return self.wrong(format!("expected a map with keys such as `{}`", expected()));
        };
        for (key, value) in map {
            let place = names.iter().position(|name| *name == key.name());
            let Some(place) = place.and_then(|place| found.get_mut(place)) else {
                let expected = expected();
                return value.wrong(format!(
                    "unknown field `{}`, expected one of `{expected}`",
                    key.name()
                ));
            };
            if matches!(value.value, Yaml::Plain(Value::Null)) {
                return value.wrong(format!("`{}` has no value", key.name()));
            }
            *place = Some(value);
        }
        Ok(())
    }
}

/// Writes it on one line, so that it is read as the same.
impl fmt::Display for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(written) = &self.written {
            return f.write_str(written);
        }
        match &self.value {
            Yaml::Plain(Value::String(text)) => f.write_str(&quoted(text)),
            Yaml::Plain(value) => write!(f, "{value}"),
            Yaml::List(values) => {
                f.write_str("[")?;
                for (number, value) in values.iter().enumerate() {
                    let comma = if number > 0 { ", " } else { "" };
                    write!(f, "{comma}{value}")?;
                }
                f.write_str("]")
            }
            Yaml::Map(map) => {
                f.write_str("{")?;
                for (number, (key, value)) in map.iter().enumerate() {
                    let comma = if number > 0 { ", " } else { "" };
                    write!(f, "{comma}{key}: {value}")?;
                }
                f.write_str("}")
            }
        }
    }
}

/// A text in YAML, in quotes if it would mean something else without.
pub(crate) fn quoted(text: &str) -> String {
    let is_word = |octet: u8| octet.is_ascii_alphanumeric() || b"-_./".contains(&octet);
    let is_plain = text.starts_with(|first: char| first.is_ascii_alphanumeric())
        && text.bytes().all(is_word)
        && text.bytes().any(|octet| octet.is_ascii_alphabetic())
        && text.parse::<f64>().is_err()
        && !["0x", "0o", "0b"].contains(&text.get(..2).unwrap_or_default())
        && !["true", "false", "null", "yes", "no", "on", "off", "y", "n"]
            .contains(&&*text.to_ascii_lowercase());
    if is_plain {
        text.to_owned()
    } else {
        Value::from(text).to_string()
    }
}

/// The widest line of a file that this program writes, if there is a choice.
const WIDTH: usize = 100;

/// Writes the entries of a map as a file, with everything that is short on one line. `indent` is the
/// number of spaces before each.
pub(crate) fn write_map(map: &[Entry], indent: usize, out: &mut String) {
    for (key, value) in map {
        let key = format!("{:indent$}{key}:", "");
        let line = format!("{key} {value}");
        let is_short = indent > 0 && line.chars().count() <= WIDTH;
        match &value.value {
            Yaml::Map(inner) if !inner.is_empty() && !is_short => {
                out.push_str(&key);
                out.push('\n');
                write_map(inner, indent + 2, out);
            }
            Yaml::Map(_) | Yaml::List(_) | Yaml::Plain(_) => {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }
}

/// Why something cannot be read as a certain type.
///
/// It is in a box because all functions that read something return it.
#[derive(Debug)]
pub(crate) struct Wrong(Box<Reason>);

#[derive(Debug)]
struct Reason {
    message: String,
    /// Unknown until it passes the value that it is about.
    at: Option<Location>,
}

impl Wrong {
    #[inline(never)]
    fn at(mut self, place: Location) -> Self {
        self.0.at.get_or_insert(place);
        self
    }

    #[inline(never)]
    fn new(message: String) -> Self {
        Self(Box::new(Reason { message, at: None }))
    }

    /// Where it is, and what is wrong.
    pub(crate) fn into_parts(self) -> (Option<Location>, String) {
        (self.0.at, self.0.message)
    }
}

impl fmt::Display for Wrong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.message)
    }
}

impl std::error::Error for Wrong {}

impl Error for Wrong {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self::new(message.to_string())
    }
}

/// Reads types from what was read before.
#[derive(Clone, Copy)]
struct Reader<'de>(&'de Node);

impl<'de> Reader<'de> {
    fn text<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        match (self.0.text(), &self.0.value) {
            (Some(text), _) => visitor.visit_string(text),
            // The library says the same.
            (None, Yaml::Plain(_)) => Err(Wrong::custom("null is not allowed here")),
            (None, _) => Err(Wrong::custom("expected string scalar")),
        }
        .map_err(|wrong| wrong.at(self.0.referenced))
    }

    fn whole_number<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        let is_whole =
            matches!(&self.0.value, Yaml::Plain(Value::Number(it)) if it.is_u64() || it.is_i64());
        if !is_whole {
            let message = format!("expected a whole number, but this is {}", self.0);
            return Err(Wrong::new(message).at(self.0.referenced));
        }
        self.deserialize_any(visitor)
    }

    fn map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        if !matches!(&self.0.value, Yaml::Map(_)) {
            return Err(Wrong::custom("expected mapping start").at(self.0.referenced));
        }
        self.deserialize_any(visitor)
    }

    /// Reads it, and says that an error is about this if it is about nothing within it.
    fn read<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Wrong> {
        let read = seed.deserialize(self);
        read.map_err(|wrong| wrong.at(self.0.referenced))
    }
}

impl<'de> Deserializer<'de> for Reader<'de> {
    type Error = Wrong;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        let read = match &self.0.value {
            Yaml::Plain(Value::String(text)) => visitor.visit_str(text),
            Yaml::Plain(Value::Bool(value)) => visitor.visit_bool(*value),
            Yaml::Plain(Value::Number(number)) => {
                if let Some(number) = number.as_u64() {
                    visitor.visit_u64(number)
                } else if let Some(number) = number.as_i64() {
                    visitor.visit_i64(number)
                } else {
                    visitor.visit_f64(number.as_f64().unwrap_or(f64::NAN))
                }
            }
            // The others are never single values.
            Yaml::Plain(_) => visitor.visit_unit(),
            Yaml::List(values) => visitor.visit_seq(Values(values.iter())),
            Yaml::Map(map) => visitor.visit_map(Entries {
                left: map.iter(),
                value: None,
            }),
        };
        read.map_err(|wrong| wrong.at(self.0.referenced))
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        self.text(visitor)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        self.text(visitor)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        self.text(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        if matches!(&self.0.value, Yaml::Plain(Value::Null)) {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        if !matches!(&self.0.value, Yaml::List(_)) {
            return Err(Wrong::custom("expected sequence start").at(self.0.referenced));
        }
        self.deserialize_any(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        self.map(visitor)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Wrong> {
        self.map(visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Wrong> {
        if name == SPANNED {
            visitor.visit_newtype_struct(Placed(self))
        } else {
            visitor.visit_newtype_struct(self)
        }
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        self.whole_number(visitor)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        self.whole_number(visitor)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        self.whole_number(visitor)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        self.whole_number(visitor)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        self.whole_number(visitor)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        self.whole_number(visitor)
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        self.whole_number(visitor)
    }

    forward_to_deserialize_any! {
        bool i8 i128 u128 f32 f64 char bytes byte_buf unit
        unit_struct tuple tuple_struct enum ignored_any
    }
}

struct Values<'de>(std::slice::Iter<'de, Node>);

impl<'de> SeqAccess<'de> for Values<'de> {
    type Error = Wrong;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Wrong> {
        let next = self.0.next();
        next.map(|value| seed.deserialize(Reader(value)))
            .transpose()
    }
}

struct Entries<'de> {
    left: std::slice::Iter<'de, Entry>,
    value: Option<&'de Node>,
}

impl<'de> MapAccess<'de> for Entries<'de> {
    type Error = Wrong;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Wrong> {
        let Some((key, value)) = self.left.next() else {
            return Ok(None);
        };
        self.value = Some(value);
        Reader(key).read(seed).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Wrong> {
        Reader(known(self.value.take())?).read(seed)
    }
}

/// Gives the same map as the YAML library: a mark, the value and its place.
struct Placed<'de>(Reader<'de>);

impl<'de> Deserializer<'de> for Placed<'de> {
    type Error = Wrong;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        visitor.visit_map(PlacedEntries {
            node: self.0.0,
            next: 0,
        })
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf option
        unit unit_struct newtype_struct seq tuple tuple_struct map struct enum identifier ignored_any
    }
}

struct PlacedEntries<'de> {
    node: &'de Node,
    /// The number of the next entry.
    next: u8,
}

impl<'de> MapAccess<'de> for PlacedEntries<'de> {
    type Error = Wrong;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Wrong> {
        self.next += 1;
        seed.deserialize(().into_deserializer()).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Wrong> {
        match self.next {
            1 => seed.deserialize(().into_deserializer()),
            2 => Reader(self.node).read(seed),
            _ => {
                let place = self.node.referenced;
                let place = [("line", place.line()), ("column", place.column())];
                seed.deserialize(MapDeserializer::new(place.into_iter()))
            }
        }
    }
}
