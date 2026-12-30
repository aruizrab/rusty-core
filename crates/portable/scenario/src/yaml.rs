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

/// Any YAML. A type for each section would make the program for browsers larger.
#[derive(Clone, Debug)]
pub(crate) enum Yaml {
    /// In the order of the file. The library refuses a key that comes twice.
    Map(Vec<(Key, Node)>),
    List(Vec<Node>),
    /// A text, a number, `true`, `false` or nothing.
    Plain(Value),
}

/// The name of something in a map, and where it is.
#[derive(Clone, Debug)]
pub(crate) struct Key {
    pub(crate) name: String,
    pub(crate) referenced: Location,
}

/// A value and where it is.
#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub(crate) value: Yaml,
    /// Where the value is written, or the alias that stands for it.
    pub(crate) referenced: Location,
    /// Where the value itself is written.
    defined: Location,
    /// What is written there if it is no text, such as `000001` for the number 1. Only after
    /// [`Node::keep_numbers`].
    written: Option<String>,
}

impl Key {
    pub(crate) fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            referenced: Location::UNKNOWN,
        }
    }
}

impl Yaml {
    pub(crate) fn get(&self, key: &str) -> Option<&Node> {
        let mut entries = self.entries();
        entries.find_map(|(name, value)| (name.name == key).then_some(value))
    }

    /// What it has under each key. Nothing if it is no map.
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&Key, &Node)> {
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

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let key = crate::spanned::Spanned::<String>::deserialize(deserializer)?;
        Ok(Self {
            name: key.value,
            referenced: key.referenced,
        })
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
    const fn new(value: Yaml) -> Self {
        Self {
            value,
            referenced: Location::UNKNOWN,
            defined: Location::UNKNOWN,
            written: None,
        }
    }

    pub(crate) const fn map(map: Vec<(Key, Self)>) -> Self {
        Self::new(Yaml::Map(map))
    }

    pub(crate) fn text_of(text: &str) -> Self {
        Self::new(Yaml::Plain(text.into()))
    }

    /// Keeps numbers as they are in `yaml`, from which this was read. Some of them are meant as a
    /// text, such as the tracking area `000001`.
    pub(crate) fn keep_numbers(&mut self, yaml: &str) {
        match &mut self.value {
            Yaml::Map(map) => {
                for (_, value) in map {
                    value.keep_numbers(yaml);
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
                    key.referenced = place;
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

/// Writes it on one line, so that it is read as the same.
impl fmt::Display for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.value {
            Yaml::Plain(Value::String(text)) => f.write_str(&quoted(text)),
            Yaml::Plain(Value::Null) => f.write_str("null"),
            Yaml::Plain(value) => match &self.written {
                Some(written) => f.write_str(written),
                None => write!(f, "{value}"),
            },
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
                    write!(f, "{comma}{}: {value}", quoted(&key.name))?;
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
pub(crate) fn write_map(map: &[(Key, Node)], indent: usize, out: &mut String) {
    for (key, value) in map {
        let key = quoted(&key.name);
        let line = format!("{:indent$}{key}: {value}", "");
        let is_short = indent > 0 && line.chars().count() <= WIDTH;
        match &value.value {
            Yaml::Map(inner) if !inner.is_empty() && !is_short => {
                out.push_str(&format!("{:indent$}{key}:\n", ""));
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
#[derive(Debug)]
pub(crate) struct Wrong {
    pub(crate) message: String,
    /// Unknown until it passes the value that it is about.
    pub(crate) at: Option<Location>,
}

impl Wrong {
    fn at(mut self, place: Location) -> Self {
        self.at.get_or_insert(place);
        self
    }
}

impl fmt::Display for Wrong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Wrong {}

impl Error for Wrong {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self {
            message: message.to_string(),
            at: None,
        }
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
            Yaml::Plain(value) => value.deserialize_any(visitor).map_err(Wrong::custom),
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

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char bytes byte_buf option unit
        unit_struct tuple tuple_struct enum identifier ignored_any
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
    left: std::slice::Iter<'de, (Key, Node)>,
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
        let read = seed.deserialize(KeyReader(key));
        read.map(Some).map_err(|wrong| wrong.at(key.referenced))
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Wrong> {
        Reader(known(self.value.take())?).read(seed)
    }
}

struct KeyReader<'de>(&'de Key);

impl<'de> Deserializer<'de> for KeyReader<'de> {
    type Error = Wrong;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        visitor.visit_str(&self.0.name)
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

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf option
        unit unit_struct seq tuple tuple_struct map struct enum identifier ignored_any
    }
}

/// Something with a place, which [`Spanned`](crate::spanned::Spanned) can read.
trait HasPlace {
    fn place(&self) -> Location;
}

impl HasPlace for Reader<'_> {
    fn place(&self) -> Location {
        self.0.referenced
    }
}

impl HasPlace for KeyReader<'_> {
    fn place(&self) -> Location {
        self.0.referenced
    }
}

/// Gives the same map as the YAML library: a mark, the value and its place.
struct Placed<T>(T);

impl<'de, T: Deserializer<'de, Error = Wrong> + HasPlace> Deserializer<'de> for Placed<T> {
    type Error = Wrong;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Wrong> {
        visitor.visit_map(PlacedEntries {
            place: self.0.place(),
            value: Some(self.0),
            is_first: true,
        })
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf option
        unit unit_struct newtype_struct seq tuple tuple_struct map struct enum identifier ignored_any
    }
}

struct PlacedEntries<T> {
    place: Location,
    value: Option<T>,
    is_first: bool,
}

impl<'de, T: Deserializer<'de, Error = Wrong>> MapAccess<'de> for PlacedEntries<T> {
    type Error = Wrong;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Wrong> {
        seed.deserialize(().into_deserializer()).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Wrong> {
        if std::mem::take(&mut self.is_first) {
            return seed.deserialize(().into_deserializer());
        }
        if let Some(value) = self.value.take() {
            return seed
                .deserialize(value)
                .map_err(|wrong| wrong.at(self.place));
        }
        let place = [("line", self.place.line()), ("column", self.place.column())];
        seed.deserialize(MapDeserializer::new(place.into_iter()))
    }
}
