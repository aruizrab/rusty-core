//! Saves a secret in the clear, as hexadecimal text.
//!
//! Only for state that a snapshot has to contain, and never for events, logs or
//! API responses. A message under way is such state, so its type also has to say
//! how to leave the key out (`HideKeys` in `rusty-core-node`). Each field opts in:
//!
//! ```
//! use rusty_core_crypto::key::K;
//!
//! #[derive(serde::Serialize, serde::Deserialize)]
//! struct State {
//!     #[serde(with = "rusty_core_crypto::key::exposed")]
//!     k: K,
//! }
//! ```
//!
//! Without the attribute it does not compile:
//!
//! ```compile_fail,E0277
//! use rusty_core_crypto::key::K;
//!
//! #[derive(serde::Serialize)]
//! struct Event {
//!     k: K,
//! }
//! ```

use core::cell::Cell;
use core::fmt;
use core::marker::PhantomData;

use serde::de::{Error, Visitor};
use serde::{Deserializer, Serializer};
use zeroize::{Zeroize, Zeroizing};

/// A type of this [module](super) that holds a secret.
pub trait Secret: Sized {
    /// An array of the secret's length.
    type Octets: AsMut<[u8]> + Default + Zeroize;

    /// The secret itself.
    fn octets(&self) -> &[u8];

    /// Takes the octets as they are.
    fn from_octets(octets: Self::Octets) -> Self;
}

/// Writes the secret as hexadecimal text.
///
/// # Errors
///
/// If the format fails to write it.
pub fn serialize<T: Secret, S: Serializer>(secret: &T, to: S) -> Result<S::Ok, S::Error> {
    to.collect_str(&Hex(secret.octets()))
}

/// Reads what [`serialize`] wrote.
///
/// # Errors
///
/// If the input is not hexadecimal text of the right length. This error does not
/// repeat the input, but it also hides the cause of a failed read. What a format or a
/// containing type adds afterwards, such as an excerpt of a file, is beyond our control.
pub fn deserialize<'de, T: Secret, D: Deserializer<'de>>(from: D) -> Result<T, D::Error> {
    // Formats quote input of the wrong type, such as a number, in their errors. So
    // every error that is not from our own parser is replaced.
    let ours = Cell::new(false);
    let visitor = HexVisitor {
        ours: &ours,
        secret: PhantomData,
    };
    from.deserialize_str(visitor).map_err(|error| {
        if ours.get() {
            error
        } else {
            D::Error::custom(EXPECTED)
        }
    })
}

const EXPECTED: &str = "expected a key as hexadecimal text of the right length";

struct Hex<'a>(&'a [u8]);

impl fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        // Every write takes longer than to find its digits, so there are few.
        self.0.chunks(32).try_for_each(|octets| {
            let mut text = Zeroizing::new([0; 64]);
            let (pairs, _) = text.as_chunks_mut();
            for (pair, octet) in pairs.iter_mut().zip(octets) {
                *pair = [octet >> 4, octet & 0xF].map(|digit| DIGITS[usize::from(digit)]);
            }
            let text = str::from_utf8(&text[..2 * octets.len()]);
            f.write_str(text.expect("digits are ASCII"))
        })
    }
}

struct HexVisitor<'a, T> {
    ours: &'a Cell<bool>,
    secret: PhantomData<T>,
}

impl<T: Secret> Visitor<'_> for HexVisitor<'_, T> {
    type Value = T;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a key as hexadecimal text")
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<T, E> {
        self.ours.set(true);
        parse(text).ok_or_else(|| E::custom(EXPECTED))
    }
}

fn parse<T: Secret>(text: &str) -> Option<T> {
    let mut octets = Zeroizing::new(T::Octets::default());
    let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
        return None;
    };
    let target = octets.as_mut();
    if pairs.len() != target.len() {
        return None;
    }
    for (octet, [high, low]) in target.iter_mut().zip(pairs) {
        *octet = digit(*high)? << 4 | digit(*low)?;
    }
    Some(T::from_octets(core::mem::take(&mut *octets)))
}

fn digit(ascii: u8) -> Option<u8> {
    let digit = char::from(ascii).to_digit(16)?;
    u8::try_from(digit).ok()
}

#[cfg(test)]
mod tests {
    use std::string::ToString;

    use serde::de::{Error, Visitor};
    use serde::{Deserialize, Deserializer, Serialize};

    use crate::key::{Ak, KAmf};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct State {
        #[serde(with = "super")]
        short: Ak,
        #[serde(with = "super")]
        long: KAmf,
    }

    const LONG: &str = "abababababababababababababababababababababababababababababababab";

    fn json(short: &str) -> std::string::String {
        std::format!(r#"{{"short":{short},"long":"{LONG}"}}"#)
    }

    #[test]
    fn a_saved_secret_is_restored() {
        let state = State {
            short: Ak::from_bytes([0, 1, 0x23, 0x45, 0x67, 0xff]),
            long: KAmf::from_bytes([0xab; 32]),
        };
        let saved = serde_json::to_string(&state).unwrap();
        assert_eq!(saved, json(r#""0001234567ff""#));
        assert_eq!(serde_json::from_str::<State>(&saved).unwrap(), state);
    }

    #[test]
    fn a_wrong_value_is_rejected_without_repeating_it() {
        for wrong in [
            r#""""#,
            r#""77777777777""#,
            r#""7777777777""#,
            r#""77777777777777""#,
            r#""+77777777777""#,
            r#""77777777777g""#,
            r#""7777777777é""#,
            "777777777777",
            "[7777, 7777]",
        ] {
            let error = serde_json::from_str::<State>(&json(wrong)).unwrap_err();
            let error = error.to_string();
            assert!(error.contains("expected a key"), "{error}");
            assert!(!error.contains("777"), "{error}");
        }
    }

    #[test]
    fn a_format_that_quotes_without_asking_cannot_leak() {
        struct Quoting;

        impl<'de> Deserializer<'de> for Quoting {
            type Error = serde::de::value::Error;

            fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
                // As ciborium does for CBOR.
                Err(Error::custom("integer `777777777777`, expected str"))
            }

            serde::forward_to_deserialize_any! {
                bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf option
                unit unit_struct newtype_struct seq tuple tuple_struct map struct enum identifier
                ignored_any
            }
        }

        let error = super::deserialize::<Ak, _>(Quoting).unwrap_err();
        assert_eq!(error.to_string(), super::EXPECTED);
    }
}
