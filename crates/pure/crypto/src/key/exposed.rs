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
/// If the input is not hexadecimal text of the right length. The error does not
/// repeat the input.
pub fn deserialize<'de, T: Secret, D: Deserializer<'de>>(from: D) -> Result<T, D::Error> {
    // A format reports input of the wrong type by quoting it and then asking the
    // visitor what it expected. So an error for which the visitor was asked may
    // hold a key and is replaced. All others, such as failed reads, are passed on.
    let quoted = Cell::new(false);
    let visitor = HexVisitor {
        quoted: &quoted,
        secret: PhantomData,
    };
    from.deserialize_str(visitor).map_err(|error| {
        if quoted.get() {
            D::Error::custom(EXPECTED)
        } else {
            error
        }
    })
}

const EXPECTED: &str = "expected a key as hexadecimal text of the right length";

struct Hex<'a>(&'a [u8]);

impl fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|octet| write!(f, "{octet:02x}"))
    }
}

struct HexVisitor<'a, T> {
    quoted: &'a Cell<bool>,
    secret: PhantomData<T>,
}

impl<T: Secret> Visitor<'_> for HexVisitor<'_, T> {
    type Value = T;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.quoted.set(true);
        f.write_str("a key as hexadecimal text")
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<T, E> {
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

    use serde::{Deserialize, Serialize};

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
    fn an_unrelated_error_keeps_its_cause() {
        let error = serde_json::from_str::<State>(r#"{"short":"00"#).unwrap_err();
        assert!(error.is_eof(), "{error}");
    }
}
