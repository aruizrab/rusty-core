//! Values with the place in the file where they are.

use std::fmt;
use std::marker::PhantomData;

use serde::de::{Deserialize, Deserializer, Error, IgnoredAny, MapAccess, Visitor};
use serde_saphyr::Location;

/// The library knows this name and answers with a map.
pub(crate) const SPANNED: &str = "__yaml_spanned";

/// A value and where it is.
///
/// It is read as the type of the same name in the YAML library. That one can also read values that
/// did not come from a file, which nobody here needs, and has a lot of code for each type that is
/// in it. In a browser, everybody would have to download that.
#[derive(Clone, Debug)]
pub(crate) struct Spanned<T> {
    pub(crate) value: T,
    /// Where the value is written, or the alias that stands for it.
    pub(crate) referenced: Location,
}

impl<T> Spanned<T> {
    pub(crate) const fn new(value: T, referenced: Location) -> Self {
        Self { value, referenced }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Spanned<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_newtype_struct(SPANNED, Place(PhantomData))
    }
}

/// Reads what the library makes of a value: a map with a mark, the value and its places.
struct Place<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for Place<T> {
    type Value = Spanned<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a value and its place")
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, map: D) -> Result<Self::Value, D::Error> {
        // It gives a map whatever it is asked for. The library has the least code for this.
        map.deserialize_unit(self)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        map.next_entry::<IgnoredAny, IgnoredAny>()?;
        let (_, value) = known(map.next_entry::<IgnoredAny, T>()?)?;
        let (_, referenced) = known(map.next_entry::<IgnoredAny, Location>()?)?;
        Ok(Spanned { value, referenced })
    }
}

/// Only another version of the library could leave out something.
pub(crate) fn known<T, E: Error>(found: Option<T>) -> Result<T, E> {
    found.ok_or_else(|| E::custom("a value has no place"))
}
