//! Reveals concealed identities (TS 33.501 §6.12.5).

use alloc::collections::BTreeMap;
use core::num::NonZeroU8;

use rusty_core_codec::sbi::nudm::Error;
use rusty_core_crypto::{
    Profile,
    key::{HomeNetworkPrivateKey, exposed},
};
use rusty_core_types::{Imsi, Msin, ProtectionScheme, SchemeOutput, Suci, Supi};
use serde::{Deserialize, Serialize};

/// A key of the home network that reveals the identities of phones.
///
/// `Debug` hides the key. Serde writes it, for snapshots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeNetworkKey {
    /// The profile that the key is for.
    pub profile: Profile,
    /// The key itself.
    #[serde(with = "exposed")]
    pub private_key: HomeNetworkPrivateKey,
}

/// Finds out whose SUCI this is.
///
/// # Errors
///
/// If the UDM has no key for it, or cannot read it. The error does not say what is wrong
/// with a scheme output.
pub(crate) fn reveal(
    suci: &Suci,
    keys: &BTreeMap<NonZeroU8, HomeNetworkKey>,
) -> Result<Supi, Error> {
    let msin = match suci.output() {
        SchemeOutput::Null(msin) => *msin,
        SchemeOutput::Concealed(concealed) => {
            let profile = match concealed.scheme() {
                ProtectionScheme::PROFILE_A => Profile::A,
                ProtectionScheme::PROFILE_B => Profile::B,
                _ => return Err(Error::UnsupportedProtectionScheme),
            };
            let key = keys.get(&concealed.key_id());
            let key = key.filter(|key| key.profile == profile);
            let key = key.ok_or(Error::InvalidPublicKeyId)?;
            let input = key.private_key.reveal(profile, concealed.output());
            let input = input.map_err(|_| Error::InvalidSchemeOutput)?;
            Msin::from_packed(&input).map_err(|_| Error::InvalidSchemeOutput)?
        }
    };
    let imsi = Imsi::new(suci.home(), msin).map_err(|_| Error::InvalidSchemeOutput)?;
    Ok(Supi::Imsi(imsi))
}
