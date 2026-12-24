use core::{fmt, str::FromStr};

use crate::{InvalidIdentifier, Mcc, Mnc, Plmn, text::serde_as_text};

/// Serving network name (TS 24.501 §9.12.1), to which the keys of a phone are
/// bound.
///
/// It writes a network code of two digits with a zero in front. So the networks
/// `999-70` and `999-070` have the same name, and the name does not lead back to
/// the [`Plmn`]. Standalone private networks, which add an identifier of their
/// own, are not supported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServingNetworkName {
    mcc: Mcc,
    /// Always three digits.
    mnc: Mnc,
}

impl From<Plmn> for ServingNetworkName {
    fn from(Plmn { mcc, mnc }: Plmn) -> Self {
        let missing = 3 - mnc.digits().count();
        let padded = core::iter::repeat_n(0, missing).chain(mnc.digits());
        Self {
            mcc,
            // Three digits are always valid.
            mnc: Mnc::from_digits(padded).unwrap_or(mnc),
        }
    }
}

impl FromStr for ServingNetworkName {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let text = text.strip_prefix("5G:mnc")?;
            let text = text.strip_suffix(".3gppnetwork.org")?;
            let (mnc, mcc) = text.split_once(".mcc")?;
            let name = Self {
                mcc: mcc.parse().ok()?,
                mnc: mnc.parse().ok()?,
            };
            (mnc.len() == 3).then_some(name)
        };
        parse().ok_or(InvalidIdentifier::new(
            "serving network name",
            "a name such as 5G:mnc070.mcc999.3gppnetwork.org",
        ))
    }
}

impl fmt::Display for ServingNetworkName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "5G:mnc{}.mcc{}.3gppnetwork.org", self.mnc, self.mcc)
    }
}

serde_as_text!(ServingNetworkName);
