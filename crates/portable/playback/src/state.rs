//! The checksum of the state of a run.
//!
//! It goes over a plain form of the state that nobody ever reads back, instead of JSON. The code that
//! writes each type exists once for each form, and for JSON it was a sixteenth of the core for
//! browsers.

use std::fmt;

use serde::ser::{self, Serialize};
use sha2::{Digest, Sha256};

/// Octets that are hashed together, which is faster than each piece alone.
const WAITING: usize = 1 << 13;

/// What comes before each value, so that no two states look the same. The fields of a struct and the
/// variants of an enum have only their places, not their names. Two different builds that have the
/// same version (ADR 17) could differ in a name and not notice, which changes nothing in a run.
#[derive(Clone, Copy)]
enum Tag {
    None,
    Some,
    Unit,
    Bool,
    Unsigned,
    Signed,
    Large,
    Float,
    Char,
    Text,
    Octets,
    Variant,
    /// Begins a list, a map or a struct.
    Begin,
    End,
    /// A field that is left out.
    Skipped,
}

/// Hashes what is serialized to it.
pub(crate) struct StateHash {
    hash: Sha256,
    waiting: Vec<u8>,
}

/// A type says that its value cannot be serialized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Refused;

impl StateHash {
    /// Goes on from what is hashed already.
    pub(crate) const fn new(hash: Sha256) -> Self {
        Self {
            hash,
            waiting: Vec::new(),
        }
    }

    pub(crate) fn finish(mut self) -> Sha256 {
        self.hash.update(&self.waiting);
        self.hash
    }

    // Each type calls this for each of its fields. A copy in all these places would be large.
    #[inline(never)]
    fn put(&mut self, tag: Tag, octets: &[u8]) {
        if self.waiting.len() >= WAITING {
            self.hash.update(&self.waiting);
            self.waiting.clear();
        }
        self.waiting.push(tag as u8);
        self.waiting.extend_from_slice(octets);
    }

    #[inline(never)]
    fn number(&mut self, tag: Tag, value: u64) {
        self.put(tag, &value.to_le_bytes());
    }

    #[inline(never)]
    fn sized(&mut self, tag: Tag, octets: &[u8]) {
        // `usize` has another size in a browser, and a checksum should not depend on that.
        let length = octets.len() as u64;
        self.put(tag, &length.to_le_bytes());
        self.waiting.extend_from_slice(octets);
    }

    fn begin(&mut self) -> &mut Self {
        self.put(Tag::Begin, &[]);
        self
    }

    fn end_compound(&mut self) {
        self.put(Tag::End, &[]);
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a value in it does not serialize")
    }
}

impl std::error::Error for Refused {}

impl ser::Error for Refused {
    fn custom<T: fmt::Display>(_: T) -> Self {
        Self
    }
}

impl<'a> ser::Serializer for &'a mut StateHash {
    type Ok = ();
    type Error = Refused;
    type SerializeSeq = &'a mut StateHash;
    type SerializeTuple = &'a mut StateHash;
    type SerializeTupleStruct = &'a mut StateHash;
    type SerializeTupleVariant = &'a mut StateHash;
    type SerializeMap = &'a mut StateHash;
    type SerializeStruct = &'a mut StateHash;
    type SerializeStructVariant = &'a mut StateHash;

    fn serialize_bool(self, value: bool) -> Result<(), Refused> {
        self.number(Tag::Bool, value.into());
        Ok(())
    }

    fn serialize_i8(self, value: i8) -> Result<(), Refused> {
        self.serialize_i64(value.into())
    }

    fn serialize_i16(self, value: i16) -> Result<(), Refused> {
        self.serialize_i64(value.into())
    }

    fn serialize_i32(self, value: i32) -> Result<(), Refused> {
        self.serialize_i64(value.into())
    }

    fn serialize_i64(self, value: i64) -> Result<(), Refused> {
        self.number(Tag::Signed, value.cast_unsigned());
        Ok(())
    }

    fn serialize_i128(self, value: i128) -> Result<(), Refused> {
        self.serialize_u128(value.cast_unsigned())
    }

    fn serialize_u8(self, value: u8) -> Result<(), Refused> {
        self.serialize_u64(value.into())
    }

    fn serialize_u16(self, value: u16) -> Result<(), Refused> {
        self.serialize_u64(value.into())
    }

    fn serialize_u32(self, value: u32) -> Result<(), Refused> {
        self.serialize_u64(value.into())
    }

    fn serialize_u64(self, value: u64) -> Result<(), Refused> {
        self.number(Tag::Unsigned, value);
        Ok(())
    }

    fn serialize_u128(self, value: u128) -> Result<(), Refused> {
        self.put(Tag::Large, &value.to_le_bytes());
        Ok(())
    }

    fn serialize_f32(self, value: f32) -> Result<(), Refused> {
        self.serialize_f64(value.into())
    }

    fn serialize_f64(self, value: f64) -> Result<(), Refused> {
        self.number(Tag::Float, value.to_bits());
        Ok(())
    }

    fn serialize_char(self, value: char) -> Result<(), Refused> {
        self.number(Tag::Char, u32::from(value).into());
        Ok(())
    }

    fn serialize_str(self, value: &str) -> Result<(), Refused> {
        self.sized(Tag::Text, value.as_bytes());
        Ok(())
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<(), Refused> {
        self.sized(Tag::Octets, value);
        Ok(())
    }

    fn serialize_none(self) -> Result<(), Refused> {
        self.put(Tag::None, &[]);
        Ok(())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), Refused> {
        self.put(Tag::Some, &[]);
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), Refused> {
        self.put(Tag::Unit, &[]);
        Ok(())
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<(), Refused> {
        self.serialize_unit()
    }

    fn serialize_unit_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
    ) -> Result<(), Refused> {
        self.number(Tag::Variant, index.into());
        Ok(())
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<(), Refused> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        value: &T,
    ) -> Result<(), Refused> {
        self.number(Tag::Variant, index.into());
        value.serialize(self)
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Self, Refused> {
        Ok(self.begin())
    }

    fn serialize_tuple(self, _: usize) -> Result<Self, Refused> {
        Ok(self.begin())
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self, Refused> {
        Ok(self.begin())
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, Refused> {
        self.number(Tag::Variant, index.into());
        Ok(self.begin())
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Self, Refused> {
        Ok(self.begin())
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self, Refused> {
        Ok(self.begin())
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, Refused> {
        self.number(Tag::Variant, index.into());
        Ok(self.begin())
    }
}

impl ser::SerializeSeq for &mut StateHash {
    type Ok = ();
    type Error = Refused;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Refused> {
        value.serialize(&mut **self)
    }

    fn end(self) -> Result<(), Refused> {
        self.end_compound();
        Ok(())
    }
}

impl ser::SerializeTuple for &mut StateHash {
    type Ok = ();
    type Error = Refused;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Refused> {
        value.serialize(&mut **self)
    }

    fn end(self) -> Result<(), Refused> {
        self.end_compound();
        Ok(())
    }
}

impl ser::SerializeTupleStruct for &mut StateHash {
    type Ok = ();
    type Error = Refused;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Refused> {
        value.serialize(&mut **self)
    }

    fn end(self) -> Result<(), Refused> {
        self.end_compound();
        Ok(())
    }
}

impl ser::SerializeTupleVariant for &mut StateHash {
    type Ok = ();
    type Error = Refused;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Refused> {
        value.serialize(&mut **self)
    }

    fn end(self) -> Result<(), Refused> {
        self.end_compound();
        Ok(())
    }
}

impl ser::SerializeMap for &mut StateHash {
    type Ok = ();
    type Error = Refused;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Refused> {
        key.serialize(&mut **self)
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Refused> {
        value.serialize(&mut **self)
    }

    fn end(self) -> Result<(), Refused> {
        self.end_compound();
        Ok(())
    }
}

impl ser::SerializeStruct for &mut StateHash {
    type Ok = ();
    type Error = Refused;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _: &'static str,
        value: &T,
    ) -> Result<(), Refused> {
        value.serialize(&mut **self)
    }

    fn skip_field(&mut self, _: &'static str) -> Result<(), Refused> {
        self.put(Tag::Skipped, &[]);
        Ok(())
    }

    fn end(self) -> Result<(), Refused> {
        self.end_compound();
        Ok(())
    }
}

impl ser::SerializeStructVariant for &mut StateHash {
    type Ok = ();
    type Error = Refused;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _: &'static str,
        value: &T,
    ) -> Result<(), Refused> {
        value.serialize(&mut **self)
    }

    fn skip_field(&mut self, _: &'static str) -> Result<(), Refused> {
        self.put(Tag::Skipped, &[]);
        Ok(())
    }

    fn end(self) -> Result<(), Refused> {
        self.end_compound();
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    use rusty_core_types::collections::{BTreeMap, BTreeSet};
    use serde::Serialize;

    use super::*;

    #[derive(Serialize)]
    enum Shape {
        Nothing,
        Other,
        One(u8),
        Two(u8, u8),
        Named { a: u8 },
        Optional(Optional),
    }

    #[derive(Serialize)]
    struct Optional {
        #[serde(skip_serializing_if = "Option::is_none")]
        a: Option<u8>,
        #[serde(skip_serializing_if = "Option::is_none")]
        b: Option<u8>,
    }

    #[derive(Serialize)]
    enum OptionalVariant {
        Named {
            #[serde(skip_serializing_if = "Option::is_none")]
            a: Option<u8>,
            #[serde(skip_serializing_if = "Option::is_none")]
            b: Option<u8>,
        },
    }

    #[derive(Serialize)]
    struct Pair(u8, u8);

    struct Octets<'a>(&'a [u8]);

    impl Serialize for Octets<'_> {
        fn serialize<S: ser::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
            to.serialize_bytes(self.0)
        }
    }

    struct Broken;

    impl Serialize for Broken {
        fn serialize<S: ser::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(ser::Error::custom("never"))
        }
    }

    fn hash(value: impl Serialize) -> [u8; 32] {
        let mut state = StateHash::new(Sha256::new());
        value.serialize(&mut state).unwrap();
        state.finish().finalize().into()
    }

    #[test]
    fn different_values_have_different_hashes() {
        let hashes = [
            // Where one value ends and the next one begins.
            hash(("ab", "c")),
            hash(("a", "bc")),
            hash([vec![1_u8], vec![]]),
            hash([vec![], vec![1_u8]]),
            hash([vec![1_u8, 2]]),
            hash([vec![1_u8], vec![2]]),
            hash((Octets(b"ab"), Octets(b"c"))),
            hash((Octets(b"a"), Octets(b"bc"))),
            // Values of different kinds that have the same number.
            hash(1_u8),
            hash(1_i8),
            hash(1_u128),
            hash(1.0),
            hash(true),
            hash('\u{1}'),
            hash("\u{1}"),
            hash(Octets(&[1])),
            hash(Some(1_u8)),
            hash(Some(Some(1_u8))),
            // Values of the same kind.
            hash(2_u8),
            hash(-1_i8),
            hash(2_u128),
            hash(1.5),
            hash(false),
            hash('b'),
            // Nothing, in its many forms.
            hash(()),
            hash(None::<u8>),
            hash(Some(None::<u8>)),
            hash(""),
            hash(Octets(&[])),
            hash([0_u8; 0]),
            // Structs, enums and maps.
            hash(Pair(1, 2)),
            hash(Pair(2, 1)),
            hash(BTreeMap::from([(1_u8, 2_u8), (3, 4)])),
            hash(BTreeMap::from([(1_u8, 2_u8), (3, 5)])),
            hash(BTreeMap::from([(1_u8, 2_u8), (5, 4)])),
            hash(Shape::Nothing),
            hash(Shape::Other),
            hash(Shape::One(1)),
            hash(Shape::Two(1, 2)),
            hash(Shape::Two(1, 3)),
            hash(Shape::Named { a: 1 }),
            hash(Shape::Named { a: 2 }),
            // Which field is left out.
            hash(Shape::Optional(Optional {
                a: Some(1),
                b: None,
            })),
            hash(Shape::Optional(Optional {
                a: None,
                b: Some(1),
            })),
            hash(OptionalVariant::Named {
                a: Some(1),
                b: None,
            }),
            hash(OptionalVariant::Named {
                a: None,
                b: Some(1),
            }),
        ];
        assert_eq!(BTreeSet::from(hashes).len(), hashes.len());
    }

    /// Each pair would be the same octets if one of the things that separate values were missing.
    #[test]
    fn values_do_not_run_into_each_other() {
        type Lists = Vec<Vec<u8>>;

        // Without the length, a tag inside a text could begin the next one.
        let tag = char::from(Tag::Text as u8);
        let (long, short) = (format!("a{tag}b"), format!("b{tag}c"));
        assert_ne!(hash((long, "c")), hash(("a", short)));
        let tag = Tag::Octets as u8;
        let (long, short) = ([b'a', tag, b'b'], [b'b', tag, b'c']);
        let one = hash((Octets(&long), Octets(b"c")));
        assert_ne!(one, hash((Octets(b"a"), Octets(&short))));

        // Without the end of a list.
        let one: (Lists, Lists) = (vec![vec![1], vec![], vec![2]], vec![]);
        let other: (Lists, Lists) = (vec![vec![1]], vec![vec![2], vec![]]);
        assert_ne!(hash(one), hash(other));

        // Without its beginning.
        let one: (Lists, Lists) = (vec![vec![]], vec![]);
        let other: (Lists, Lists) = (vec![], vec![vec![]]);
        assert_ne!(hash(one), hash(other));
    }

    #[test]
    fn a_long_value_is_hashed_whole_and_in_order() {
        let long: Vec<u32> = (0..10_000).collect();
        let original = hash(&long);
        assert_eq!(original, hash(&long));
        for at in [0, 5_000, 9_999] {
            let mut other = long.clone();
            other[at] += 1;
            assert_ne!(original, hash(&other), "{at}");
        }
        let mut swapped = long;
        swapped.swap(1, 9_000);
        assert_ne!(original, hash(&swapped));
    }

    #[test]
    fn a_hash_goes_on_from_what_is_there() {
        let mut state = StateHash::new(Sha256::new_with_prefix("before"));
        1_u8.serialize(&mut state).unwrap();
        assert_ne!(<[u8; 32]>::from(state.finish().finalize()), hash(1_u8));
    }

    #[test]
    fn a_value_that_does_not_serialize_is_an_error() {
        let mut state = StateHash::new(Sha256::new());
        assert_eq!([Broken].serialize(&mut state), Err(Refused));
    }
}
