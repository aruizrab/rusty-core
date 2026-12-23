use core::{fmt, str::FromStr};

use crate::{InvalidIdentifier, text::byte};

/// Number that a phone gives to one of its data sessions, from 1 to 15
/// (TS 24.007 §11.2.3.1b).
///
/// In NAS, 0 means that no session is identified, which is an `Option` here. The
/// core network assigns 64 to 95 for phones that do not use N1 (TS 29.571 §5.4),
/// which is not supported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PduSessionId(u8);

impl PduSessionId {
    /// Creates a session number.
    ///
    /// # Errors
    ///
    /// If it is not from 1 to 15.
    pub const fn new(id: u8) -> Result<Self, InvalidIdentifier> {
        if id == 0 || id > 15 {
            return Err(InvalidIdentifier::new("PDU session identity", "1 to 15"));
        }
        Ok(Self(id))
    }

    /// The number.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl FromStr for PduSessionId {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        // 0 is invalid too, so it can stand for text that is not a number.
        Self::new(byte(text).unwrap_or(0))
    }
}

impl fmt::Display for PduSessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl serde::Serialize for PduSessionId {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_u8(self.0)
    }
}

impl<'de> serde::Deserialize<'de> for PduSessionId {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let id = u8::deserialize(from)?;
        Self::new(id).map_err(serde::de::Error::custom)
    }
}
