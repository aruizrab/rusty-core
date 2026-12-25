//! The key hierarchy of TS 33.501 Annex A, in the order of its clauses.

use core::fmt;

use hmac::{Hmac, KeyInit, Mac as _};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::key::{Ck, HresStar, Ik, KAmf, KAusf, KGnb, KNasEnc, KNasInt, KSeaf, Res, ResStar};

/// An input of a key derivation is longer than the 65,535 octets that its
/// length field can express, TS 33.220 §B.2.0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputTooLong;

impl fmt::Display for InputTooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("key derivation input is longer than 65535 octets")
    }
}

impl core::error::Error for InputTooLong {}

/// Algorithm for which a NAS key is derived. Its value is the identity of
/// TS 33.501 §5.11.1, which is the same for encryption and integrity.
///
/// The SNOW 3G and ZUC algorithms are missing because Rusty Core does not
/// implement them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum NasAlgorithm {
    /// NEA0 or NIA0: no protection.
    Null = 0,
    /// 128-NEA2 or 128-NIA2.
    Aes = 2,
}

impl KAusf {
    /// Annex A.2, for 5G-AKA.
    ///
    /// `serving_network` is the name of TS 24.501 §9.12.1, such as
    /// `5G:mnc015.mcc234.3gppnetwork.org`. Get it from `ServingNetworkName` of the
    /// types crate. `sqn_xor_ak` is the first six octets
    /// of AUTN.
    ///
    /// # Errors
    ///
    /// If the name does not fit the derivation.
    pub fn derive(
        ck: &Ck,
        ik: &Ik,
        serving_network: &str,
        sqn_xor_ak: [u8; 6],
    ) -> Result<Self, InputTooLong> {
        let key = concat(ck, ik);
        let inputs = [Input::new(serving_network)?, Input::fixed(&sqn_xor_ak)];
        let out = kdf(&key, 0x6a, &inputs);
        Ok(Self::from_bytes(*out))
    }
}

impl ResStar {
    /// Annex A.4: RES* in the phone, XRES* in the home network.
    ///
    /// # Errors
    ///
    /// If the name of the serving network does not fit the derivation.
    pub fn derive(
        ck: &Ck,
        ik: &Ik,
        serving_network: &str,
        rand: &[u8; 16],
        res: &Res,
    ) -> Result<Self, InputTooLong> {
        let key = concat(ck, ik);
        let inputs = [
            Input::new(serving_network)?,
            Input::fixed(rand),
            Input::fixed(res.as_bytes()),
        ];
        Ok(Self::from_bytes(low_half(&kdf(&key, 0x6b, &inputs))))
    }
}

impl HresStar {
    /// Annex A.5: HRES* from RES*, HXRES* from XRES*.
    #[must_use]
    pub fn derive(rand: &[u8; 16], res_star: &ResStar) -> Self {
        let mut out = Zeroizing::new([0; 32]);
        Sha256::new()
            .chain_update(rand)
            .chain_update(res_star.as_bytes())
            .finalize_into((&mut *out).into());
        Self::from_bytes(low_half(&out))
    }
}

impl KSeaf {
    /// Annex A.6.
    ///
    /// # Errors
    ///
    /// If the name of the serving network does not fit the derivation.
    pub fn derive(k_ausf: &KAusf, serving_network: &str) -> Result<Self, InputTooLong> {
        let out = kdf(k_ausf.as_bytes(), 0x6c, &[Input::new(serving_network)?]);
        Ok(Self::from_bytes(*out))
    }
}

impl KAmf {
    /// Annex A.7.
    ///
    /// `supi` is the bare identity: the digits of the IMSI, or the NAI, without
    /// the `imsi-` or `nai-` prefix used between core functions. Get it from
    /// `Supi::without_prefix` of the types crate. `abba` is what
    /// the network sent to the phone, so far always two zero octets
    /// (Annex A.7.1).
    ///
    /// # Errors
    ///
    /// If an input does not fit the derivation.
    pub fn derive(k_seaf: &KSeaf, supi: &str, abba: &[u8]) -> Result<Self, InputTooLong> {
        let inputs = [Input::new(supi)?, Input::new(abba)?];
        let out = kdf(k_seaf.as_bytes(), 0x6d, &inputs);
        Ok(Self::from_bytes(*out))
    }
}

impl KNasEnc {
    /// Annex A.8, with the type distinguisher for NAS encryption.
    #[must_use]
    pub fn derive(k_amf: &KAmf, algorithm: NasAlgorithm) -> Self {
        Self::from_bytes(nas_key(k_amf, 0x01, algorithm))
    }
}

impl KNasInt {
    /// Annex A.8, with the type distinguisher for NAS integrity.
    #[must_use]
    pub fn derive(k_amf: &KAmf, algorithm: NasAlgorithm) -> Self {
        Self::from_bytes(nas_key(k_amf, 0x02, algorithm))
    }
}

impl KGnb {
    /// Annex A.9, for 3GPP access.
    #[must_use]
    pub fn derive(k_amf: &KAmf, uplink_nas_count: u32) -> Self {
        let count = uplink_nas_count.to_be_bytes();
        let inputs = [Input::fixed(&count), Input::fixed(&[0x01])];
        Self::from_bytes(*kdf(k_amf.as_bytes(), 0x6e, &inputs))
    }
}

/// Annex A.8. A key of 128 bits is the second half of the output.
fn nas_key(k_amf: &KAmf, distinguisher: u8, algorithm: NasAlgorithm) -> [u8; 16] {
    let identity = [algorithm as u8];
    let distinguisher = [distinguisher];
    let inputs = [Input::fixed(&distinguisher), Input::fixed(&identity)];
    low_half(&kdf(k_amf.as_bytes(), 0x69, &inputs))
}

/// CK || IK.
fn concat(ck: &Ck, ik: &Ik) -> Zeroizing<[u8; 32]> {
    let mut key = Zeroizing::new([0; 32]);
    key[..16].copy_from_slice(ck.as_bytes());
    key[16..].copy_from_slice(ik.as_bytes());
    key
}

/// The 128 least significant bits, which come last.
fn low_half(bytes: &[u8; 32]) -> [u8; 16] {
    core::array::from_fn(|i| bytes[16 + i])
}

/// An input whose length is known to fit the length field.
struct Input<'a> {
    bytes: &'a [u8],
    len: u16,
}

impl<'a> Input<'a> {
    fn new(bytes: &'a (impl AsRef<[u8]> + ?Sized)) -> Result<Self, InputTooLong> {
        let bytes = bytes.as_ref();
        let len = u16::try_from(bytes.len()).map_err(|_| InputTooLong)?;
        Ok(Self { bytes, len })
    }

    /// For the short inputs whose size is part of the specification.
    #[expect(clippy::cast_possible_truncation, reason = "checked when compiled")]
    fn fixed<const N: usize>(bytes: &'a [u8; N]) -> Self {
        const { assert!(N <= u16::MAX as usize) };
        Self {
            bytes,
            len: N as u16,
        }
    }
}

/// HMAC-SHA-256 with a key of 32 octets.
pub(crate) fn hmac_sha256(key: &[u8; 32]) -> Hmac<Sha256> {
    // HMAC pads a short key with zeros to one block. Doing so here means that
    // there is no key length to be wrong about.
    let mut block = Zeroizing::new([0; 64]);
    block[..32].copy_from_slice(key);
    Hmac::new((&*block).into())
}

/// The key derivation function of TS 33.220 §B.2: HMAC-SHA-256 over the
/// function code, then each input followed by its length.
fn kdf(key: &[u8; 32], function_code: u8, inputs: &[Input<'_>]) -> Zeroizing<[u8; 32]> {
    use hmac::digest::FixedOutput as _;

    let mut mac = hmac_sha256(key);
    mac.update(&[function_code]);
    for input in inputs {
        mac.update(input.bytes);
        mac.update(&input.len.to_be_bytes());
    }
    let mut out = Zeroizing::new([0; 32]);
    mac.finalize_into((&mut *out).into());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use hex_literal::hex;
    use std::string::String;

    /// TS 33.501 has no test data for Annex A. RFC 9048 does for the same
    /// function: CK' and IK' are derived with function code 0x20 of TS 33.402
    /// §A.2. Appendix D, cases 1 and 2.
    #[test]
    fn matches_the_published_data_of_eap_aka_prime() {
        let ck = Ck::from_bytes(hex!("5349fbe098649f948f5d2e973a81c00f"));
        let ik = Ik::from_bytes(hex!("9744871ad32bf9bbd1dd5ce54e3e2e5a"));
        let sqn_xor_ak = hex!("bb52e91c747a");
        let derive = |name| {
            let inputs = [Input::new(name).unwrap(), Input::fixed(&sqn_xor_ak)];
            *kdf(&concat(&ck, &ik), 0x20, &inputs)
        };
        assert_eq!(
            derive("WLAN"),
            hex!("0093962d0dd84aa5684b045c9edffa04 ccfc230ca74fcc96c0a5d61164f5a76c")
        );
        assert_eq!(
            derive("HRPD"),
            hex!("3820f0277fa5f77732b1fb1d90c1a0da db94a0ab557ef6c9ab48619ca05b9a9f")
        );
    }

    #[test]
    fn rejects_an_input_that_does_not_fit_its_length_field() {
        let k_seaf = KSeaf::from_bytes([0; 32]);
        let longest = "1".repeat(65_535);
        let too_long = String::from_iter([&longest, "1"]);
        assert!(KAmf::derive(&k_seaf, &longest, &[0, 0]).is_ok());
        assert_eq!(KAmf::derive(&k_seaf, &too_long, &[0, 0]), Err(InputTooLong));
    }
}
