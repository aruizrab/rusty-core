//! Parts of a file that are read without a type of their own for each section, because the code for
//! many such types would make the program for browsers larger.

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use serde_saphyr::Location;

use crate::spanned::Spanned;

/// Any YAML, with the place of everything in it.
#[derive(Clone)]
pub(super) enum Yaml {
    Map(BTreeMap<String, Spanned<Self>>),
    List(Vec<Spanned<Self>>),
    /// A text, a number, `true`, `false` or nothing.
    Plain(Value),
}

impl Yaml {
    pub(super) fn get(&self, key: &str) -> Option<&Spanned<Self>> {
        match self {
            Self::Map(map) => map.get(key),
            Self::List(_) | Self::Plain(_) => None,
        }
    }

    /// What it has under each key. Nothing if it is no map.
    pub(super) fn entries(&self) -> impl Iterator<Item = (&String, &Spanned<Self>)> {
        let map = match self {
            Self::Map(map) => Some(map),
            Self::List(_) | Self::Plain(_) => None,
        };
        map.into_iter().flatten()
    }

    pub(super) fn is_empty(&self) -> bool {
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
                let mut found = BTreeMap::new();
                while let Some((key, value)) = map.next_entry()? {
                    found.insert(key, value);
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

/// What is wrong, and where.
pub(super) type Wrong = (Location, String);

impl Spanned<Yaml> {
    pub(super) fn wrong<T>(&self, message: impl Into<String>) -> Result<T, Wrong> {
        Err((self.referenced, message.into()))
    }

    /// What is under each of these keys. There can be no other ones.
    pub(super) fn keys<const N: usize>(
        &self,
        names: [&str; N],
    ) -> Result<[Option<&Self>; N], Wrong> {
        let mut found = [None; N];
        self.find(&names, &mut found)?;
        Ok(found)
    }

    fn find<'a>(&'a self, names: &[&str], found: &mut [Option<&'a Self>]) -> Result<(), Wrong> {
        let expected = || names.join("`, `");
        let Yaml::Map(map) = &self.value else {
            return self.wrong(format!("expected a map with keys such as `{}`", expected()));
        };
        for (key, value) in map {
            let place = names.iter().position(|name| name == key);
            let Some(place) = place.and_then(|place| found.get_mut(place)) else {
                let expected = expected();
                return value.wrong(format!(
                    "unknown field `{key}`, expected one of `{expected}`"
                ));
            };
            if matches!(value.value, Yaml::Plain(Value::Null)) {
                return value.wrong(format!("`{key}` has no value"));
            }
            *place = Some(value);
        }
        Ok(())
    }
}
