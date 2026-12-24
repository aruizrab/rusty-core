use alloc::boxed::Box;
use core::{
    cmp::Ordering,
    fmt,
    hash::{Hash, Hasher},
    str::FromStr,
};

use crate::{
    InvalidIdentifier,
    text::{byte, hex, serde_as_text},
};

/// Identity of one end of a user traffic tunnel (GTP-U), chosen by the node that
/// receives there (TS 38.413 §9.3.2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Teid(pub u32);

impl FromStr for Teid {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        hex(text, 8)
            .map(Self)
            .ok_or(InvalidIdentifier::new("TEID", "8 hexadecimal digits"))
    }
}

impl fmt::Display for Teid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:08X}", self.0)
    }
}

/// Number of a flow with its own quality of service inside a data session, from 0
/// to 63 (TS 38.413 §9.3.1.51).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Qfi(u8);

impl Qfi {
    /// Creates a flow number.
    ///
    /// # Errors
    ///
    /// If it is above 63.
    pub const fn new(id: u8) -> Result<Self, InvalidIdentifier> {
        if id > 63 {
            return Err(InvalidIdentifier::new("QoS flow identifier", "0 to 63"));
        }
        Ok(Self(id))
    }

    /// The number.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl FromStr for Qfi {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        // 64 is invalid too, so it can stand for text that is not a number.
        Self::new(byte(text).unwrap_or(64))
    }
}

impl fmt::Display for Qfi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl serde::Serialize for Qfi {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_u8(self.0)
    }
}

impl<'de> serde::Deserialize<'de> for Qfi {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let id = u8::deserialize(from)?;
        Self::new(id).map_err(serde::de::Error::custom)
    }
}

/// Name of a data network, such as `internet` (TS 23.003 §9A).
///
/// It consists of labels with dots in between. A label has letters, digits and
/// hyphens, and starts and ends with a letter or a digit. Upper and lower case are
/// kept, but compare as equal. The wildcard `*` of subscriptions is not supported.
#[derive(Clone, Debug)]
pub struct Dnn(Box<str>);

impl Dnn {
    /// Longest name in characters. Its encoded form has one octet more and at most
    /// 100 octets.
    const MAX_LEN: usize = 99;

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The labels, in order.
    pub fn labels(&self) -> impl Iterator<Item = &str> {
        self.0.split('.')
    }

    fn folded(&self) -> impl Iterator<Item = u8> {
        self.0.bytes().map(|byte| byte.to_ascii_lowercase())
    }
}

impl PartialEq for Dnn {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }
}

impl Eq for Dnn {}

impl PartialOrd for Dnn {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Dnn {
    fn cmp(&self, other: &Self) -> Ordering {
        self.folded().cmp(other.folded())
    }
}

impl Hash for Dnn {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.folded().for_each(|byte| state.write_u8(byte));
        // Ends the name, so that two names in a row cannot run into each other.
        state.write_u8(0xFF);
    }
}

impl FromStr for Dnn {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let label = |label: &str| {
            let bytes = label.as_bytes();
            let inside = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'-';
            let edge = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_alphanumeric);
            bytes.len() <= 63
                && bytes.iter().all(inside)
                && edge(bytes.first())
                && edge(bytes.last())
        };
        if text.len() > Self::MAX_LEN || !text.split('.').all(label) {
            return Err(InvalidIdentifier::new(
                "DNN",
                "labels of letters, digits and hyphens, such as internet",
            ));
        }
        Ok(Self(text.into()))
    }
}

impl fmt::Display for Dnn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

serde_as_text!(Teid, Dnn);
