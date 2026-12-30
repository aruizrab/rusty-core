use alloc::vec::Vec;
use core::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::{
    InvalidIdentifier, Plmn,
    text::{byte, hex, serde_as_text},
};

/// Tracking area code of 24 bits (TS 23.003 §28.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tac(u32);

impl Tac {
    /// Creates a code from a number of 24 bits.
    ///
    /// # Errors
    ///
    /// If the number is larger.
    pub const fn new(code: u32) -> Result<Self, InvalidIdentifier> {
        if code >= 1 << 24 {
            return Err(InvalidIdentifier::new("TAC", "a number of 24 bits"));
        }
        Ok(Self(code))
    }

    /// The code as a number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Whether this is `000000` or `FFFFFE`, which a phone uses when it has no
    /// valid tracking area. A network cannot use them for an area.
    #[must_use]
    pub const fn is_reserved(self) -> bool {
        matches!(self.0, 0 | 0xFF_FFFE)
    }
}

impl FromStr for Tac {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        hex(text, 6)
            .map(Self)
            .ok_or(InvalidIdentifier::new("TAC", "6 hexadecimal digits"))
    }
}

impl fmt::Display for Tac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:06X}", self.0)
    }
}

/// Tracking area identity (TS 23.003 §28.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tai {
    /// Network of the area.
    pub plmn: Plmn,
    /// The area within the network.
    pub tac: Tac,
}

impl FromStr for Tai {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let (plmn, tac) = text.rsplit_once('-')?;
            Some(Self {
                plmn: plmn.parse().ok()?,
                tac: tac.parse().ok()?,
            })
        };
        parse().ok_or(InvalidIdentifier::new(
            "TAI",
            "MCC-MNC-TAC, such as 999-70-000001",
        ))
    }
}

impl fmt::Display for Tai {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.plmn, self.tac)
    }
}

/// Where a phone may be served, its service area restriction (TS 23.501 §5.3.4.1.2).
///
/// It names areas of the network that serves the phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceArea {
    /// Only in these areas, the allowed area.
    OnlyIn(Vec<Tai>),
    /// Everywhere but in these areas, the non-allowed area.
    NotIn(Vec<Tai>),
}

impl ServiceArea {
    /// The most areas that a phone can be told (TS 24.501 §9.11.3.49).
    pub const MAX_AREAS: usize = 16;

    /// Whether the phone may be served in an area.
    #[must_use]
    pub fn allows(&self, area: Tai) -> bool {
        match self {
            Self::OnlyIn(areas) => areas.contains(&area),
            Self::NotIn(areas) => !areas.contains(&area),
        }
    }
}

/// Identity of a gNB within its network, a number of 22 to 32 bits
/// (TS 29.571 §5.4, `GNbId`).
///
/// The size counts: the same number with another size is another gNB. The text is
/// the number in hexadecimal, a slash and the size in bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GnbId {
    bits: u8,
    value: u32,
}

impl GnbId {
    /// Creates an identity from a number and its size in bits.
    ///
    /// # Errors
    ///
    /// If the size is not 22 to 32 bits, or the number does not fit in it.
    pub const fn new(value: u32, bits: u8) -> Result<Self, InvalidIdentifier> {
        if bits < 22 || bits > 32 || value as u64 >= 1 << bits {
            return Err(InvalidIdentifier::new(
                "gNB identifier",
                "a size of 22 to 32 bits and a number that fits in it",
            ));
        }
        Ok(Self { bits, value })
    }

    /// The number.
    #[must_use]
    pub const fn value(self) -> u32 {
        self.value
    }

    /// The size in bits.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.bits
    }

    fn hex_digits(bits: u8) -> usize {
        usize::from(bits).div_ceil(4)
    }
}

impl FromStr for GnbId {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let (value, bits) = text.split_once('/')?;
            let bits = byte(bits)?;
            Self::new(hex(value, Self::hex_digits(bits))?, bits).ok()
        };
        parse().ok_or(InvalidIdentifier::new(
            "gNB identifier",
            "hexadecimal digits and a size from 22 to 32, such as 000001/24",
        ))
    }
}

impl fmt::Display for GnbId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let width = Self::hex_digits(self.bits);
        write!(f, "{:0width$X}/{}", self.value, self.bits)
    }
}

serde_as_text!(Tac, Tai, GnbId);
