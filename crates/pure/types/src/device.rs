//! Identities of devices, as opposed to subscriptions.

use alloc::string::String;
use core::{fmt, str::FromStr};

use crate::{
    InvalidIdentifier,
    digits::{debug_redacted, digit_string},
    text::serde_as_text,
};

digit_string!(
    /// International mobile equipment identity (TS 23.003 §6.2.1): the type allocation code and
    /// the serial number of a device, 14 digits, without the check digit.
    Imei,
    14..=14,
    "14 digits"
);

/// An [`Imei`] with the version of the software of the device, IMEISV (TS 23.003 §6.2.2).
///
/// The version changes with an update of the device, and the [`Imei`] does not. Its text form
/// is `imeisv-` and 16 digits, one of the forms of a permanent equipment identifier (§6.4).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Imeisv {
    imei: Imei,
    version: u8,
}

impl Imeisv {
    const INVALID: InvalidIdentifier = InvalidIdentifier::new("IMEISV", "imeisv- and 16 digits");

    /// Joins a device and the version of its software.
    ///
    /// # Errors
    ///
    /// If the version has more than two digits.
    pub const fn new(imei: Imei, version: u8) -> Result<Self, InvalidIdentifier> {
        if version > 99 {
            return Err(Self::INVALID);
        }
        Ok(Self { imei, version })
    }

    /// The device, without the version of its software.
    #[must_use]
    pub const fn imei(self) -> Imei {
        self.imei
    }

    /// The version of its software, from 0 to 99.
    #[must_use]
    pub const fn software_version(self) -> u8 {
        self.version
    }

    /// The 16 digits, without the prefix.
    #[must_use]
    pub fn digits(self) -> String {
        alloc::format!("{}{:02}", self.imei, self.version)
    }

    /// Reads what [`Imeisv::digits`] wrote.
    ///
    /// # Errors
    ///
    /// If these are not 16 digits.
    pub fn from_digits(digits: &str) -> Result<Self, InvalidIdentifier> {
        let all_digits = digits.len() == 16 && digits.bytes().all(|byte| byte.is_ascii_digit());
        let parts = digits.split_at_checked(14).filter(|_| all_digits);
        let (imei, version) = parts.ok_or(Self::INVALID)?;
        let imei = imei.parse().map_err(|_| Self::INVALID)?;
        let version = version.parse().map_err(|_| Self::INVALID)?;
        Self::new(imei, version)
    }
}

impl FromStr for Imeisv {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digits = text.strip_prefix("imeisv-").ok_or(Self::INVALID)?;
        Self::from_digits(digits)
    }
}

impl fmt::Display for Imeisv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "imeisv-{}{:02}", self.imei, self.version)
    }
}

debug_redacted!(Imei, Imeisv);
serde_as_text!(secret: Imei, Imeisv);
