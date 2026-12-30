//! The name of the variant that an enum has, as Serde calls it.

use std::fmt::{self, Display};

use serde::ser::{Error, Impossible, Serialize, Serializer};

/// The name, or `None` if the value is no enum. It is found without writing what is in the variant,
/// and takes no memory.
pub(super) fn name(value: &impl Serialize) -> Option<&'static str> {
    value.serialize(Finder).unwrap_or_else(|Stop(name)| name)
}

/// Stops at the first thing that a value says about itself.
struct Finder;

/// Serde goes on until an error, so this one carries the result.
#[derive(Debug)]
struct Stop(Option<&'static str>);

impl Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the name of the variant is known")
    }
}

impl std::error::Error for Stop {}

impl Error for Stop {
    fn custom<T: Display>(_: T) -> Self {
        Self(None)
    }
}

type Name = Option<&'static str>;
type Never = Impossible<Name, Stop>;

/// Methods for what is no variant of an enum.
macro_rules! no_variant {
    ($($method:ident($($type:ty),*) -> $result:ty;)+) => {$(
        fn $method(self, $(_: $type),*) -> Result<$result, Stop> {
            Err(Stop(None))
        }
    )+};
}

impl Serializer for Finder {
    type Ok = Name;
    type Error = Stop;
    type SerializeSeq = Never;
    type SerializeTuple = Never;
    type SerializeTupleStruct = Never;
    type SerializeTupleVariant = Never;
    type SerializeMap = Never;
    type SerializeStruct = Never;
    type SerializeStructVariant = Never;

    fn serialize_unit_variant(self, _: &str, _: u32, name: &'static str) -> Result<Name, Stop> {
        Ok(Some(name))
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &str,
        _: u32,
        name: &'static str,
        _: &T,
    ) -> Result<Name, Stop> {
        Ok(Some(name))
    }

    fn serialize_tuple_variant(
        self,
        _: &str,
        _: u32,
        name: &'static str,
        _: usize,
    ) -> Result<Never, Stop> {
        Err(Stop(Some(name)))
    }

    fn serialize_struct_variant(
        self,
        _: &str,
        _: u32,
        name: &'static str,
        _: usize,
    ) -> Result<Never, Stop> {
        Err(Stop(Some(name)))
    }

    fn serialize_some<T: Serialize + ?Sized>(self, _: &T) -> Result<Name, Stop> {
        Err(Stop(None))
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &str, _: &T) -> Result<Name, Stop> {
        Err(Stop(None))
    }

    no_variant! {
        serialize_bool(bool) -> Name;
        serialize_i8(i8) -> Name;
        serialize_i16(i16) -> Name;
        serialize_i32(i32) -> Name;
        serialize_i64(i64) -> Name;
        serialize_u8(u8) -> Name;
        serialize_u16(u16) -> Name;
        serialize_u32(u32) -> Name;
        serialize_u64(u64) -> Name;
        serialize_f32(f32) -> Name;
        serialize_f64(f64) -> Name;
        serialize_char(char) -> Name;
        serialize_str(&str) -> Name;
        serialize_bytes(&[u8]) -> Name;
        serialize_none() -> Name;
        serialize_unit() -> Name;
        serialize_unit_struct(&'static str) -> Name;
        serialize_seq(Option<usize>) -> Never;
        serialize_tuple(usize) -> Never;
        serialize_tuple_struct(&'static str, usize) -> Never;
        serialize_map(Option<usize>) -> Never;
        serialize_struct(&'static str, usize) -> Never;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_variant_has_a_name() {
        #[derive(serde::Serialize)]
        enum Kind {
            Unit,
            Newtype(u8),
            Tuple(u8, u8),
            #[serde(rename = "Other")]
            Struct {
                field: u8,
            },
        }

        assert_eq!(name(&Kind::Unit), Some("Unit"));
        assert_eq!(name(&Kind::Newtype(1)), Some("Newtype"));
        assert_eq!(name(&Kind::Tuple(1, 2)), Some("Tuple"));
        assert_eq!(name(&Kind::Struct { field: 1 }), Some("Other"));
        assert_eq!(name(&"Unit"), None);
        assert_eq!(name(&[Kind::Unit]), None);
        assert_eq!(name(&Some(Kind::Unit)), None);
        assert_eq!(name(&()), None);
    }
}
