use std::num::NonZeroU8;

use rusty_core_crypto::{Profile, key::HomeNetworkPrivateKey};
use rusty_core_scenario::{Concealment, Scenario};
use rusty_core_udm::HomeNetworkKey;
use sha2::{Digest, Sha256};

/// The key with which the core reveals the identities of phones, and its identifier.
/// `None` if the phones of this scenario do not conceal them.
///
/// It is a test key from the seed, like [`SimKeys`](crate::SimKeys).
#[must_use]
pub fn home_network_key(scenario: &Scenario) -> Option<(NonZeroU8, HomeNetworkKey)> {
    let profile = match scenario.network.security.concealment {
        Concealment::ProfileA => Profile::A,
        Concealment::ProfileB => Profile::B,
        Concealment::None => return None,
    };
    let key = HomeNetworkKey {
        profile,
        private_key: private_key(scenario.seed, profile),
    };
    Some((NonZeroU8::MIN, key))
}

fn private_key(seed: u64, profile: Profile) -> HomeNetworkPrivateKey {
    let profile_name = match profile {
        Profile::A => "A",
        Profile::B => "B",
    };
    // Very few hashes are not a key of profile B. The next one is, then.
    (0..=u8::MAX)
        .map(|attempt| {
            let input = format!("rusty-core test key/home network {profile_name}/{seed}/{attempt}");
            HomeNetworkPrivateKey::from_bytes(Sha256::digest(input).into())
        })
        .find(|key| key.public_key(profile).is_some())
        .expect("almost every hash is a key")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Changing these values changes every run, so do it only on purpose and say so in the
    /// changelog. Computed with `sha256sum`.
    #[test]
    fn keys_stay_the_same_between_versions() {
        for (profile, expected) in [
            (
                Profile::A,
                "bd1ba7bc4ab275c2117cb1e5ca83993f3cf194f7f84f4eba528b7205e43918dc",
            ),
            (
                Profile::B,
                "9ed0f2fb022635dd61c4ce4d6a28f6c05f720e2fa290b64c669380916dc904e4",
            ),
        ] {
            let key = private_key(1, profile);
            let hex = key.as_bytes().map(|octet| format!("{octet:02x}")).concat();
            assert_eq!(hex, expected);
            assert_ne!(private_key(2, profile), key);
        }
    }
}
