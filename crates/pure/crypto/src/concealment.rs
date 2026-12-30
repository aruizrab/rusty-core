//! Concealment of the permanent identity with ECIES (TS 33.501 Annex C).
//!
//! It follows SEC 1, version 2, with the changes of §C.3.2 and §C.3.3.

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::fmt;

use aes::Aes128;
use ctr::{
    Ctr32BE,
    cipher::{KeyIvInit as _, StreamCipher as _},
};
use curve25519_dalek::{
    MontgomeryPoint,
    edwards::EdwardsBasepointTable,
    traits::{BasepointTable as _, IsIdentity as _},
};
use hmac::Mac as _;
use p256::elliptic_curve::sec1::ToSec1Point as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use zeroize::Zeroizing;

use crate::{kdf::hmac_sha256, key::HomeNetworkPrivateKey};

/// Length of the MAC tag, maclen (§C.3.4).
const TAG_LEN: usize = 8;

/// The profiles of §C.3.4. They differ in the elliptic curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Profile {
    /// Profile A, with Curve25519 (§C.3.4.1).
    A,
    /// Profile B, with secp256r1 (§C.3.4.2).
    B,
}

impl Profile {
    /// Length of a public key. Profile B compresses the point (§C.3.4.2).
    const fn public_key_len(self) -> usize {
        match self {
            Self::A => 32,
            Self::B => 33,
        }
    }
}

/// The public key of a home network, with which its phones conceal their identity.
///
/// Clones share their memory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<u8>", into = "Vec<u8>")]
pub struct HomeNetworkPublicKey(Arc<Prepared>);

/// A public key, with what makes it faster to use often.
struct Prepared {
    point: Point,
    /// Multiples of the point, about 30 KiB. Only for profile A.
    multiples: Option<Box<EdwardsBasepointTable>>,
}

/// The multiples follow from the point.
impl PartialEq for Prepared {
    fn eq(&self, other: &Self) -> bool {
        self.point == other.point
    }
}

impl Eq for Prepared {}

impl fmt::Debug for Prepared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.point.fmt(f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Point {
    A(x25519_dalek::PublicKey),
    B(p256::PublicKey),
}

/// The octets are not a public key of either profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidPublicKey;

impl fmt::Display for InvalidPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a public key of profile A or B")
    }
}

impl core::error::Error for InvalidPublicKey {}

/// A concealed identity cannot be revealed. This does not say why, so that nobody can
/// learn something about the key by trying.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotRevealed;

impl fmt::Display for NotRevealed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the concealed identity cannot be revealed")
    }
}

impl core::error::Error for NotRevealed {}

impl HomeNetworkPrivateKey {
    /// The key that phones need, or `None` if these octets are not a private key of
    /// the profile. All are one of profile A. For profile B, one in 2³² is not.
    #[must_use]
    pub fn public_key(&self, profile: Profile) -> Option<HomeNetworkPublicKey> {
        let secret = PrivateKey::new(profile, self.as_bytes())?;
        Some(secret.public_key().into())
    }

    /// Recovers what [`HomeNetworkPublicKey::conceal`] was given (§C.3.3).
    ///
    /// # Errors
    ///
    /// If the output is malformed, was changed or is for another key.
    pub fn reveal(&self, profile: Profile, output: &[u8]) -> Result<Vec<u8>, NotRevealed> {
        let (ephemeral, rest) = output
            .split_at_checked(profile.public_key_len())
            .ok_or(NotRevealed)?;
        let (ciphertext, tag) = rest.split_last_chunk::<TAG_LEN>().ok_or(NotRevealed)?;
        let point = Point::new(ephemeral).ok_or(NotRevealed)?;
        let secret = PrivateKey::new(profile, self.as_bytes()).ok_or(NotRevealed)?;
        let shared = secret.agree(&point).ok_or(NotRevealed)?;
        let keys = Keys::derive(&shared, ephemeral);
        if !bool::from(keys.tag(ciphertext).ct_eq(tag)) {
            return Err(NotRevealed);
        }
        let mut input = ciphertext.to_vec();
        keys.apply_cipher(&mut input);
        Ok(input)
    }
}

impl HomeNetworkPublicKey {
    /// The profile that the key belongs to.
    #[must_use]
    pub fn profile(&self) -> Profile {
        match self.0.point {
            Point::A(_) => Profile::A,
            Point::B(_) => Profile::B,
        }
    }

    /// The same key, prepared for many phones: with profile A, each needs about a third of the
    /// time to agree on a secret with it. Preparing takes as long as a few phones and 30 KiB, which
    /// clones share. A key that was read from a snapshot is not prepared.
    #[must_use]
    pub fn prepared(self) -> Self {
        let Point::A(key) = &self.0.point else {
            return self;
        };
        // Both points with this coordinate give the same secret. There is none if the key is not on
        // the curve but on its twist, which also gives a secret, only not this way.
        let point = MontgomeryPoint(key.to_bytes()).to_edwards(0);
        let multiples = point.map(|point| Box::new(EdwardsBasepointTable::create(&point)));
        Self(Arc::new(Prepared {
            point: self.0.point,
            multiples,
        }))
    }

    /// Conceals the subscriber's part of an identity (§C.3.2). The output has the
    /// ephemeral public key, the ciphertext and the MAC tag.
    ///
    /// `fill_random` gives the ephemeral private key. It is called again if the octets
    /// are not a key, so it must not give the same ones each time.
    #[must_use]
    pub fn conceal(&self, input: &[u8], mut fill_random: impl FnMut(&mut [u8])) -> Vec<u8> {
        let mut octets = Zeroizing::new([0; 32]);
        loop {
            fill_random(&mut *octets);
            let secret = PrivateKey::new(self.profile(), &octets);
            let shared = secret.as_ref().and_then(|secret| self.0.agree(secret));
            if let (Some(secret), Some(shared)) = (secret, shared) {
                let mut output = secret.public_key().octets();
                let keys = Keys::derive(&shared, &output);
                let mut ciphertext = input.to_vec();
                keys.apply_cipher(&mut ciphertext);
                output.extend_from_slice(&ciphertext);
                output.extend_from_slice(&keys.tag(&ciphertext));
                return output;
            }
        }
    }
}

/// The octets of §C.3.4: 32 for profile A, and a compressed point for profile B.
impl From<HomeNetworkPublicKey> for Vec<u8> {
    fn from(key: HomeNetworkPublicKey) -> Self {
        key.0.point.octets()
    }
}

impl TryFrom<Vec<u8>> for HomeNetworkPublicKey {
    type Error = InvalidPublicKey;

    fn try_from(octets: Vec<u8>) -> Result<Self, InvalidPublicKey> {
        let point = Point::new(&octets).ok_or(InvalidPublicKey)?;
        let key = Self::from(point);
        // Any private key shows whether one can agree on a secret with this key at all.
        PrivateKey::new(key.profile(), &[1; 32])
            .and_then(|any| any.agree(&point))
            .map(|_| key)
            .ok_or(InvalidPublicKey)
    }
}

impl From<Point> for HomeNetworkPublicKey {
    fn from(point: Point) -> Self {
        Self(Arc::new(Prepared {
            point,
            multiples: None,
        }))
    }
}

impl Prepared {
    /// What [`PrivateKey::agree`] gives.
    fn agree(&self, secret: &PrivateKey) -> Option<Zeroizing<[u8; 32]>> {
        let (PrivateKey::A(secret), Some(multiples)) = (secret, &self.multiples) else {
            return secret.agree(&self.point);
        };
        let shared = multiples
            .mul_base_clamped(secret.to_bytes())
            .to_montgomery();
        (!shared.is_identity()).then(|| Zeroizing::new(shared.to_bytes()))
    }
}

impl Point {
    /// Reads a public key. The profiles have keys of different lengths.
    fn new(octets: &[u8]) -> Option<Self> {
        if let Ok(octets) = <[u8; 32]>::try_from(octets) {
            return Some(Self::A(octets.into()));
        }
        // The library also reads forms of a point that profile B does not have.
        if octets.len() != Profile::B.public_key_len() || !matches!(octets, [2 | 3, ..]) {
            return None;
        }
        p256::PublicKey::from_sec1_bytes(octets).ok().map(Self::B)
    }

    fn octets(&self) -> Vec<u8> {
        match self {
            Self::A(key) => key.as_bytes().to_vec(),
            Self::B(key) => key.to_sec1_point(true).as_bytes().to_vec(),
        }
    }
}

/// A private key of the home network or an ephemeral one. Both types erase themselves.
enum PrivateKey {
    A(x25519_dalek::StaticSecret),
    B(p256::SecretKey),
}

impl PrivateKey {
    fn new(profile: Profile, octets: &[u8; 32]) -> Option<Self> {
        match profile {
            Profile::A => Some(Self::A((*octets).into())),
            Profile::B => p256::SecretKey::from_slice(octets).ok().map(Self::B),
        }
    }

    fn public_key(&self) -> Point {
        match self {
            Self::A(secret) => Point::A(secret.into()),
            Self::B(secret) => Point::B(secret.public_key()),
        }
    }

    /// The shared secret Z, or `None` if the public key is of the other profile or one
    /// for which every private key gives the same secret (RFC 7748).
    fn agree(&self, public: &Point) -> Option<Zeroizing<[u8; 32]>> {
        match (self, public) {
            (Self::A(secret), Point::A(public)) => {
                let shared = secret.diffie_hellman(public);
                shared
                    .was_contributory()
                    .then(|| Zeroizing::new(shared.to_bytes()))
            }
            (Self::B(secret), Point::B(public)) => {
                let shared = secret.diffie_hellman(public);
                Some(Zeroizing::new((*shared.raw_secret_bytes()).into()))
            }
            (Self::A(_), Point::B(_)) | (Self::B(_), Point::A(_)) => None,
        }
    }
}

/// The keying data K: the encryption key, the first counter block and the MAC key.
struct Keys(Zeroizing<[u8; 64]>);

impl Keys {
    /// ANSI-X9.63-KDF with SHA-256. `SharedInfo1` is the ephemeral public key.
    fn derive(shared: &[u8; 32], ephemeral: &[u8]) -> Self {
        let mut keys = Zeroizing::new([0; 64]);
        let (blocks, _) = keys.as_chunks_mut::<32>();
        for (block, counter) in blocks.iter_mut().zip(1_u32..) {
            Sha256::new()
                .chain_update(shared)
                .chain_update(counter.to_be_bytes())
                .chain_update(ephemeral)
                .finalize_into(block.into());
        }
        Self(keys)
    }

    fn part<const N: usize>(&self, start: usize) -> Zeroizing<[u8; N]> {
        Zeroizing::new(core::array::from_fn(|i| self.0[start + i]))
    }

    /// Encrypts or decrypts with AES-128 in counter mode. Only the last 32 bits of the
    /// block count (§C.3.4.0).
    fn apply_cipher(&self, data: &mut [u8]) {
        let (key, first_block) = (self.part::<16>(0), self.part::<16>(16));
        Ctr32BE::<Aes128>::new((&*key).into(), (&*first_block).into()).apply_keystream(data);
    }

    /// The first octets of HMAC-SHA-256 (§C.3.4.0). `SharedInfo2` is empty.
    fn tag(&self, ciphertext: &[u8]) -> [u8; TAG_LEN] {
        let mut mac = hmac_sha256(&self.part(32));
        mac.update(ciphertext);
        let whole = mac.finalize().into_bytes();
        core::array::from_fn(|i| whole[i])
    }
}
