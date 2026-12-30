//! Concealment of identities against the test data of TS 33.501 §C.4.

use hex_literal::hex;
use rusty_core_crypto::{HomeNetworkPublicKey, NotRevealed, Profile, key::HomeNetworkPrivateKey};

/// One set of the published data.
struct Set {
    profile: Profile,
    private_key: [u8; 32],
    public_key: &'static [u8],
    ephemeral_private_key: [u8; 32],
    input: &'static [u8],
    output: &'static [u8],
}

impl Set {
    fn private_key(&self) -> HomeNetworkPrivateKey {
        HomeNetworkPrivateKey::from_bytes(self.private_key)
    }
}

const PRIVATE_A: [u8; 32] =
    hex!("c53c22208b61860b06c62e5406a7b330c2b577aa5558981510d128247d38bd1d");
const PUBLIC_A: [u8; 32] = hex!("5a8d38864820197c3394b92613b20b91633cbd897119273bf8e4a6f4eec0a650");
const PRIVATE_B: [u8; 32] =
    hex!("f1ab1074477ebcc7f554ea1c5fc368b1616730155e0041ac447d6301975fecda");
const PUBLIC_B: [u8; 33] =
    hex!("0272da71976234ce833a6907425867b82e074d44ef907dfb4b3e21c1c2256ebcd1");
/// The MSIN 001002086.
const MSIN: [u8; 5] = hex!("00012080f6");
/// The name verylongusername1.
const USER_NAME: [u8; 17] = *b"verylongusername1";

/// §C.4.3.1, §C.4.3.2, §C.4.4.1 and §C.4.4.2.
const SETS: [Set; 4] = [
    Set {
        profile: Profile::A,
        private_key: PRIVATE_A,
        public_key: &PUBLIC_A,
        ephemeral_private_key: hex!(
            "c80949f13ebe61af4ebdbd293ea4f942696b9e815d7e8f0096bbf6ed7de62256"
        ),
        input: &MSIN,
        output: &hex!(
            "b2e92f836055a255837debf850b528997ce0201cb82adfe4be1f587d07d8457d"
            "cb02352410 cddd9e730ef3fa87"
        ),
    },
    Set {
        profile: Profile::A,
        private_key: PRIVATE_A,
        public_key: &PUBLIC_A,
        ephemeral_private_key: hex!(
            "be9eff3e9f22a4b42a3d236e7a6c500b3f2e7e0c7449988ba800d664bf4fcd97"
        ),
        input: &USER_NAME,
        output: &hex!(
            "977d8b2fdaa7b64aa700d04227d5b440630ea4ec50f9082273a26bb678c92222"
            "8e358a1582adb15322c10e515141d2039a 12e1d7783a97f1ac"
        ),
    },
    Set {
        profile: Profile::B,
        private_key: PRIVATE_B,
        public_key: &PUBLIC_B,
        ephemeral_private_key: hex!(
            "99798858a1dc6a2c68637149a4b1dbfd1fdff5addd62a2142f06699ed7602529"
        ),
        input: &MSIN,
        output: &hex!(
            "039aab8376597021e855679a9778ea0b67396e68c66df32c0f41e9acca2da9b9d1"
            "46a33fc271 6ac7dae96aa30a4d"
        ),
    },
    Set {
        profile: Profile::B,
        private_key: PRIVATE_B,
        public_key: &PUBLIC_B,
        ephemeral_private_key: hex!(
            "90a5898bd29ffa3f261e00e980067c70a2b1b992a21f5b4fef6d4df69fe804ad"
        ),
        input: &USER_NAME,
        output: &hex!(
            "03759bb22c563d9f4a6b3c1419e543fc2f39d6823f02a9d71162b39399218b244b"
            "be22d8b9f856a52ed381cd7eaf4cf2d525 3cddc61a0a7882eb"
        ),
    },
];

#[test]
fn both_directions_match_the_3gpp_test_data() {
    for set in SETS {
        let public_key = set.private_key().public_key(set.profile).unwrap();
        assert_eq!(public_key.profile(), set.profile);
        assert_eq!(Vec::from(public_key.clone()), set.public_key);

        let output = public_key.conceal(set.input, |octets| {
            octets.copy_from_slice(&set.ephemeral_private_key);
        });
        assert_eq!(output, set.output);
        let input = set.private_key().reveal(set.profile, set.output);
        assert_eq!(input.as_deref(), Ok(set.input));
    }
}

#[test]
fn nothing_that_was_changed_is_revealed() {
    for set in SETS {
        let key = set.private_key();
        for bit in 0..set.output.len() * 8 {
            let mut changed = set.output.to_vec();
            changed[bit / 8] ^= 1 << (bit % 8);
            let result = key.reveal(set.profile, &changed);
            // X25519 ignores this bit (RFC 7748). The key derivation does not.
            assert_eq!(result, Err(NotRevealed), "bit {bit}");
        }
        for len in 0..set.output.len() {
            let result = key.reveal(set.profile, &set.output[..len]);
            assert_eq!(result, Err(NotRevealed), "{len} octets");
        }
        let longer = [set.output, &[0]].concat();
        assert_eq!(key.reveal(set.profile, &longer), Err(NotRevealed));

        let other_key = HomeNetworkPrivateKey::from_bytes([7; 32]);
        let result = other_key.reveal(set.profile, set.output);
        assert_eq!(result, Err(NotRevealed));
        let other_profile = match set.profile {
            Profile::A => Profile::B,
            Profile::B => Profile::A,
        };
        assert_eq!(key.reveal(other_profile, set.output), Err(NotRevealed));
    }
}

/// Also if the coordinate is on the twist of the curve, or if the point has a part of low order, as most
/// of the changed keys here.
#[test]
fn a_prepared_key_conceals_like_any_other() {
    for set in SETS {
        let mut keys = vec![set.public_key.to_vec()];
        for number in 1..=64 {
            let key = HomeNetworkPrivateKey::from_bytes([number; 32]);
            let key = Vec::from(key.public_key(set.profile).unwrap());
            let mut changed = key.clone();
            changed[usize::from(number) % 32] ^= 0x81;
            keys.extend([key, changed]);
        }
        let keys = keys.into_iter();
        for (key, number) in keys.zip(0..) {
            let Ok(key) = HomeNetworkPublicKey::try_from(key) else {
                assert_eq!(set.profile, Profile::B);
                continue;
            };
            let prepared = key.clone().prepared();
            assert_eq!(prepared, key);
            for ephemeral in [set.ephemeral_private_key, [number; 32], [0xFF - number; 32]] {
                let conceal = |key: &HomeNetworkPublicKey| {
                    let mut candidates = [ephemeral, [1; 32]].into_iter();
                    key.conceal(set.input, |octets| {
                        octets.copy_from_slice(&candidates.next().unwrap());
                    })
                };
                assert_eq!(conceal(&prepared), conceal(&key));
            }
        }
    }
}

/// Everybody knows the secret that these public keys lead to: zero.
#[test]
fn a_public_key_of_low_order_is_refused() {
    for first in [0, 1] {
        let mut output = vec![0; 45];
        output[0] = first;
        let key = HomeNetworkPrivateKey::from_bytes(PRIVATE_A);
        assert_eq!(key.reveal(Profile::A, &output), Err(NotRevealed));
        assert!(HomeNetworkPublicKey::try_from(output[..32].to_vec()).is_err());
    }
}

#[test]
fn only_compressed_points_are_public_keys_of_profile_b() {
    let parse = |octets: &[u8]| HomeNetworkPublicKey::try_from(octets.to_vec());
    assert!(parse(&PUBLIC_B).is_ok());
    for first in (0..=u8::MAX).filter(|first| ![2, 3].contains(first)) {
        let mut other = PUBLIC_B;
        other[0] = first;
        assert!(parse(&other).is_err(), "{first}");
    }
    let uncompressed = hex!(
        "0472da71976234ce833a6907425867b82e074d44ef907dfb4b3e21c1c2256ebcd1"
        "5a7ded52fcbb097a4ed250e036c7b9c8c7004c4eedc4f068cd7bf8d3f900e3b4"
    );
    assert!(parse(&uncompressed).is_err());
    assert!(parse(&[]).is_err());
    // No point of the curve has this coordinate, because it is not below the prime.
    let mut outside = [0xFF; 33];
    outside[0] = 2;
    assert!(parse(&outside).is_err());
}

#[test]
fn octets_that_are_not_a_private_key_are_not_used() {
    for octets in [[0; 32], [0xFF; 32]] {
        let key = HomeNetworkPrivateKey::from_bytes(octets);
        assert!(key.public_key(Profile::A).is_some());
        assert_eq!(key.public_key(Profile::B), None);
        let output = SETS[2].output;
        assert_eq!(key.reveal(Profile::B, output), Err(NotRevealed));
    }

    let [.., set, _] = SETS;
    let public_key = set.private_key().public_key(set.profile).unwrap();
    let mut candidates = [[0; 32], [0xFF; 32], set.ephemeral_private_key].into_iter();
    let output = public_key.conceal(set.input, |octets| {
        octets.copy_from_slice(&candidates.next().unwrap());
    });
    assert_eq!(output, set.output);
}

#[test]
fn a_saved_public_key_is_restored() {
    for set in SETS {
        let key = set.private_key().public_key(set.profile).unwrap();
        let saved = serde_json::to_string(&key).unwrap();
        let restored: HomeNetworkPublicKey = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored, key);
    }
    assert!(serde_json::from_str::<HomeNetworkPublicKey>("[1,2,3]").is_err());
}
