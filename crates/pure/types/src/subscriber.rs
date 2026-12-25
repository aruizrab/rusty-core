use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use core::{fmt, num::NonZeroU8, str::FromStr};

use crate::{
    InvalidIdentifier, Mcc, Mnc, Plmn,
    digits::{debug_as_text, debug_redacted, digit_string},
    text::{byte, hex, serde_as_text},
};

digit_string!(
    /// International mobile subscription identity (TS 23.003 §2.2), 5 to 15
    /// digits as TS 29.571 §5.3 allows.
    ///
    /// It starts with the home network, but does not say whether the network
    /// code has two or three digits. [`Imsi::msin`] therefore needs the network.
    Imsi,
    5..=15,
    "5 to 15 digits"
);
digit_string!(
    /// The part of an [`Imsi`] that identifies the subscription within its
    /// network (TS 23.003 §2.2).
    Msin,
    1..=10,
    "1 to 10 digits"
);
digit_string!(
    /// Digits that lead to the right AUSF and UDM in the home network. `12` and
    /// `012` differ, and `0` means that none is configured (TS 23.003 §2.2B).
    RoutingIndicator,
    1..=4,
    "1 to 4 digits"
);
debug_redacted!(Imsi, Msin);
debug_as_text!(RoutingIndicator);

impl Msin {
    /// The digits in packed BCD, the input of a [`ProtectionScheme`] (TS 33.501
    /// §C.3.1): two in each octet, the first in the low half (TS 24.501 §9.11.3.4). If
    /// one is missing at the end, 1111 takes its place.
    #[must_use]
    pub fn to_packed(self) -> Vec<u8> {
        let mut digits = self.digits();
        let mut octets = Vec::new();
        while let Some(low) = digits.next() {
            octets.push(digits.next().unwrap_or(0xF) << 4 | low);
        }
        octets
    }

    /// Reads what [`Msin::to_packed`] wrote.
    ///
    /// # Errors
    ///
    /// If there are too few or too many digits, or one is above 9.
    pub fn from_packed(octets: &[u8]) -> Result<Self, InvalidIdentifier> {
        let halves = octets.iter().flat_map(|octet| [octet & 0xF, octet >> 4]);
        let is_odd = octets.last().is_some_and(|last| last >> 4 == 0xF);
        Self::from_digits(halves.take(octets.len() * 2 - usize::from(is_odd)))
    }
}

impl Imsi {
    /// Joins a network and a subscription within it.
    ///
    /// # Errors
    ///
    /// If the result has more than 15 digits.
    pub fn new(home: Plmn, msin: Msin) -> Result<Self, InvalidIdentifier> {
        Self::from_digits(home.digits().chain(msin.digits()))
    }

    /// The subscription within `home`, or `None` if the identity does not belong
    /// to that network.
    #[must_use]
    pub fn msin(self, home: Plmn) -> Option<Msin> {
        let mut digits = self.digits();
        if !home.digits().all(|digit| digits.next() == Some(digit)) {
            return None;
        }
        Msin::from_digits(digits).ok()
    }

    /// The identity that is this much higher, or `None` if that needs more digits.
    /// Past the last subscription of a network, it belongs to another one.
    #[must_use]
    pub fn plus(self, number: u32) -> Option<Self> {
        self.0.plus(number).map(Self)
    }
}

/// Subscription permanent identifier (TS 23.003 §2.2A).
///
/// Only the IMSI type is supported. The others are for wireline and private
/// networks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Supi {
    /// An IMSI.
    Imsi(Imsi),
}

impl Supi {
    /// The identity without the prefix that says its type. The key of the AMF is
    /// derived from this form (TS 33.501 §A.7).
    #[must_use]
    pub fn without_prefix(self) -> String {
        match self {
            Self::Imsi(imsi) => imsi.to_string(),
        }
    }

    /// See [`Imsi::plus`].
    #[must_use]
    pub fn plus(self, number: u32) -> Option<Self> {
        match self {
            Self::Imsi(imsi) => imsi.plus(number).map(Self::Imsi),
        }
    }
}

impl FromStr for Supi {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.strip_prefix("imsi-")
            .and_then(|imsi| imsi.parse().ok())
            .map(Self::Imsi)
            .ok_or(InvalidIdentifier::new("SUPI", "imsi- and 5 to 15 digits"))
    }
}

impl fmt::Display for Supi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Imsi(imsi) => write!(f, "imsi-{imsi}"),
        }
    }
}

/// How a [`Suci`] hides the subscriber, a number from 0 to 15 (TS 33.501 §C.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProtectionScheme(u8);

impl ProtectionScheme {
    /// No protection: the subscriber is readable.
    pub const NULL: Self = Self(0);
    /// Profile A.
    pub const PROFILE_A: Self = Self(1);
    /// Profile B.
    pub const PROFILE_B: Self = Self(2);

    /// Creates a scheme from its number. Reserved and proprietary numbers are
    /// valid, because only the home network can tell whether it supports them.
    ///
    /// # Errors
    ///
    /// If the number is above 15.
    pub const fn new(number: u8) -> Result<Self, InvalidIdentifier> {
        if number > 15 {
            return Err(InvalidIdentifier::new("protection scheme", "0 to 15"));
        }
        Ok(Self(number))
    }

    /// The number of the scheme.
    #[must_use]
    pub const fn number(self) -> u8 {
        self.0
    }
}

/// A subscriber hidden by a [`ProtectionScheme`] other than the null scheme.
///
/// The output is not checked against the scheme. That happens when the home
/// network reveals the identity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConcealedMsin {
    scheme: ProtectionScheme,
    key_id: NonZeroU8,
    output: Vec<u8>,
}

impl ConcealedMsin {
    /// Creates a concealed subscriber. The key identifier 0 belongs to the null
    /// scheme alone (TS 23.003 §2.2B).
    ///
    /// # Errors
    ///
    /// If the scheme is the null scheme or the output is empty.
    pub fn new(
        scheme: ProtectionScheme,
        key_id: NonZeroU8,
        output: Vec<u8>,
    ) -> Result<Self, InvalidIdentifier> {
        if scheme == ProtectionScheme::NULL || output.is_empty() {
            return Err(InvalidIdentifier::new(
                "concealed MSIN",
                "a scheme other than the null scheme, and its output",
            ));
        }
        Ok(Self {
            scheme,
            key_id,
            output,
        })
    }

    /// The scheme that produced the output.
    #[must_use]
    pub const fn scheme(&self) -> ProtectionScheme {
        self.scheme
    }

    /// Which public key of the home network was used.
    #[must_use]
    pub const fn key_id(&self) -> NonZeroU8 {
        self.key_id
    }

    /// What the scheme produced.
    #[must_use]
    pub fn output(&self) -> &[u8] {
        &self.output
    }
}

/// The subscriber part of a [`Suci`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SchemeOutput {
    /// The null scheme, which hides nothing.
    Null(Msin),
    /// Any other scheme.
    Concealed(ConcealedMsin),
}

/// Subscription concealed identifier for a SUPI of the IMSI type
/// (TS 23.003 §2.2B).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Suci {
    home: Plmn,
    routing_indicator: RoutingIndicator,
    output: SchemeOutput,
}

impl Suci {
    /// Creates a concealed identifier.
    ///
    /// # Errors
    ///
    /// If the null scheme is used and the network and subscriber together have
    /// more digits than an IMSI may have.
    pub fn new(
        home: Plmn,
        routing_indicator: RoutingIndicator,
        output: SchemeOutput,
    ) -> Result<Self, InvalidIdentifier> {
        if let SchemeOutput::Null(msin) = output {
            Imsi::new(home, msin)?;
        }
        Ok(Self {
            home,
            routing_indicator,
            output,
        })
    }

    /// The home network.
    #[must_use]
    pub const fn home(&self) -> Plmn {
        self.home
    }

    /// The routing indicator.
    #[must_use]
    pub const fn routing_indicator(&self) -> RoutingIndicator {
        self.routing_indicator
    }

    /// The subscriber, hidden or not.
    #[must_use]
    pub const fn output(&self) -> &SchemeOutput {
        &self.output
    }

    /// The permanent identity, if the null scheme leaves it readable.
    #[must_use]
    pub fn supi(&self) -> Option<Supi> {
        match self.output {
            SchemeOutput::Null(msin) => Imsi::new(self.home, msin).ok().map(Supi::Imsi),
            SchemeOutput::Concealed(_) => None,
        }
    }
}

impl FromStr for Suci {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let mut fields = text.strip_prefix("suci-0-")?.split('-');
            let home = Plmn {
                mcc: fields.next()?.parse::<Mcc>().ok()?,
                mnc: fields.next()?.parse::<Mnc>().ok()?,
            };
            let routing_indicator = fields.next()?.parse().ok()?;
            let scheme = u8::try_from(hex(fields.next()?, 1)?).ok()?;
            let scheme = ProtectionScheme::new(scheme).ok()?;
            let key = fields.next()?;
            // "007" is not in the pattern of TS 29.571.
            if key.len() > 1 && key.starts_with('0') {
                return None;
            }
            let key = NonZeroU8::new(byte(key)?);
            let output = fields.next()?;
            if fields.next().is_some() {
                return None;
            }
            let output = match key {
                None if scheme == ProtectionScheme::NULL => {
                    SchemeOutput::Null(output.parse().ok()?)
                }
                None => return None,
                Some(key) => SchemeOutput::Concealed(
                    ConcealedMsin::new(scheme, key, hex_bytes(output)?).ok()?,
                ),
            };
            Self::new(home, routing_indicator, output).ok()
        };
        parse().ok_or(InvalidIdentifier::new(
            "SUCI",
            "suci-0-MCC-MNC-routing indicator-scheme-key-output",
        ))
    }
}

fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
        return None;
    };
    pairs
        .iter()
        .map(|pair| u8::try_from(hex(str::from_utf8(pair).ok()?, 2)?).ok())
        .collect()
}

impl fmt::Display for Suci {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "suci-0-{}-{}-", self.home, self.routing_indicator)?;
        match &self.output {
            SchemeOutput::Null(msin) => write!(f, "0-0-{msin}"),
            SchemeOutput::Concealed(msin) => {
                write!(f, "{:X}-{}-", msin.scheme.0, msin.key_id)?;
                msin.output.iter().try_for_each(|b| write!(f, "{b:02X}"))
            }
        }
    }
}

serde_as_text!(RoutingIndicator);
serde_as_text!(secret: Imsi, Msin, Supi, Suci);
