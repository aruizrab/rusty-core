use core::{fmt, str::FromStr};

use crate::{
    InvalidIdentifier,
    digits::{debug_as_text, digit_string},
    text::serde_as_text,
};

digit_string!(
    /// Mobile country code, three digits (TS 23.003 §2.2).
    Mcc,
    3..=3,
    "3 digits"
);
digit_string!(
    /// Mobile network code, two or three digits (TS 23.003 §2.2).
    ///
    /// The length counts: `01` and `001` are different networks.
    Mnc,
    2..=3,
    "2 or 3 digits"
);
debug_as_text!(Mcc, Mnc);

/// Identity of a mobile network, its country code and network code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Plmn {
    /// Country code.
    pub mcc: Mcc,
    /// Network code.
    pub mnc: Mnc,
}

impl Plmn {
    /// The digits of the country code and then of the network code.
    pub(crate) fn digits(self) -> impl Iterator<Item = u8> + Clone {
        self.mcc.digits().chain(self.mnc.digits())
    }
}

impl FromStr for Plmn {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let (mcc, mnc) = text.split_once('-')?;
            Some(Self {
                mcc: mcc.parse().ok()?,
                mnc: mnc.parse().ok()?,
            })
        };
        parse().ok_or(InvalidIdentifier::new("PLMN", "MCC-MNC, such as 999-70"))
    }
}

impl fmt::Display for Plmn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.mcc, self.mnc)
    }
}

serde_as_text!(Mcc, Mnc, Plmn);
