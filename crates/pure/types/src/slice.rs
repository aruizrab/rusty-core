use core::{fmt, str::FromStr};

use crate::{
    InvalidIdentifier,
    text::{byte, hex, serde_as_text},
};

/// Slice differentiator of 24 bits (TS 23.003 §28.4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sd(u32);

impl Sd {
    /// The reserved value `FFFFFF`, which means that there is no differentiator.
    pub const NONE: Self = Self(0xFF_FFFF);

    /// Creates a differentiator from a number of 24 bits.
    ///
    /// # Errors
    ///
    /// If the number is larger.
    pub const fn new(value: u32) -> Result<Self, InvalidIdentifier> {
        if value >= 1 << 24 {
            return Err(InvalidIdentifier::new("SD", "a number of 24 bits"));
        }
        Ok(Self(value))
    }

    /// The differentiator as a number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl FromStr for Sd {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        hex(text, 6)
            .map(Self)
            .ok_or(InvalidIdentifier::new("SD", "6 hexadecimal digits"))
    }
}

impl fmt::Display for Sd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:06X}", self.0)
    }
}

/// Identity of a network slice: a slice/service type (SST) and an optional
/// differentiator (TS 23.003 §28.4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Snssai {
    sst: u8,
    sd: Option<Sd>,
}

impl Snssai {
    /// Creates a slice identity. [`Sd::NONE`] becomes `None`, so that two ways to
    /// say the same compare as equal.
    #[must_use]
    pub fn new(sst: u8, sd: Option<Sd>) -> Self {
        Self {
            sst,
            sd: sd.filter(|sd| *sd != Sd::NONE),
        }
    }

    /// The slice/service type. Operators define those above 127.
    #[must_use]
    pub const fn sst(self) -> u8 {
        self.sst
    }

    /// The differentiator.
    #[must_use]
    pub const fn sd(self) -> Option<Sd> {
        self.sd
    }
}

impl FromStr for Snssai {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let (sst, sd) = match text.split_once('-') {
                Some((sst, sd)) => (sst, Some(sd.parse().ok()?)),
                None => (text, None),
            };
            Some(Self::new(byte(sst)?, sd))
        };
        parse().ok_or(InvalidIdentifier::new(
            "S-NSSAI",
            "an SST from 0 to 255 and optionally an SD, such as 1-0000FF",
        ))
    }
}

impl fmt::Display for Snssai {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.sst)?;
        self.sd.map_or(Ok(()), |sd| write!(f, "-{sd}"))
    }
}

serde_as_text!(Sd, Snssai);
