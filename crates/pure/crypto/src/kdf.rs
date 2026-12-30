//! The key hierarchy of TS 33.501 Annex A, in the order of its clauses.

use core::fmt;

use hmac::{Hmac, KeyInit, Mac as _};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::key::{
    Ck, CkPrime, HresStar, Ik, IkPrime, KAmf, KAusf, KGnb, KNasEnc, KNasInt, KRrcEnc, KRrcInt,
    KSeaf, KUpEnc, KUpInt, NextHop, Res, ResStar,
};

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

/// Algorithm for which a key of NAS or of the radio is derived. Its value is the
/// identity of TS 33.501 §5.11.1, which is the same for encryption and integrity.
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

/// The cell that a phone moves to, as far as its new key depends on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetCell {
    pci: u16,
    arfcn: u32,
}

impl TargetCell {
    /// The largest physical cell identity, TS 38.331 §6.3.2.
    pub const MAX_PCI: u16 = 1007;
    /// The largest channel number, TS 38.331 §6.4.
    pub const MAX_ARFCN: u32 = 3_279_165;

    /// `pci` is the physical cell identity, and `arfcn` the channel number of the
    /// cell's synchronization signal.
    ///
    /// # Errors
    ///
    /// If either is larger than a cell can have.
    pub fn new(pci: u16, arfcn: u32) -> Result<Self, InvalidCell> {
        if pci > Self::MAX_PCI || arfcn > Self::MAX_ARFCN {
            return Err(InvalidCell);
        }
        Ok(Self { pci, arfcn })
    }
}

/// No cell has this physical cell identity or this channel number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidCell;

impl fmt::Display for InvalidCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("physical cell identity or channel number is out of range")
    }
}

impl core::error::Error for InvalidCell {}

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
        let key = concat(ck.as_bytes(), ik.as_bytes());
        let inputs = [Input::new(serving_network)?, Input::fixed(&sqn_xor_ak)];
        let out = kdf(&key, 0x6a, &inputs);
        Ok(Self::from_bytes(*out))
    }
}

impl CkPrime {
    /// Annex A.3, for EAP-AKA'. Gives both CK' and IK'. `sqn_xor_ak` is the first six
    /// octets of AUTN.
    ///
    /// # Errors
    ///
    /// If the name does not fit the derivation.
    pub fn derive(
        ck: &Ck,
        ik: &Ik,
        serving_network: &str,
        sqn_xor_ak: [u8; 6],
    ) -> Result<(Self, IkPrime), InputTooLong> {
        let key = concat(ck.as_bytes(), ik.as_bytes());
        let inputs = [Input::new(serving_network)?, Input::fixed(&sqn_xor_ak)];
        // TS 33.402 §A.2 says how, and only the name is another one.
        let out = kdf(&key, 0x20, &inputs);
        let ck = Self::from_bytes(core::array::from_fn(|i| out[i]));
        Ok((ck, IkPrime::from_bytes(low_half(&out))))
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
        let key = concat(ck.as_bytes(), ik.as_bytes());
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

    /// Annex A.13 for a handover: the key that replaces this one.
    #[must_use]
    pub fn for_handover(&self, downlink_nas_count: u32) -> Self {
        self.for_mobility(0x01, downlink_nas_count)
    }

    /// Annex A.13 for a mobility registration update: the key that replaces this
    /// one. The count is that of the Registration Request.
    #[must_use]
    pub fn for_registration_update(&self, uplink_nas_count: u32) -> Self {
        self.for_mobility(0x00, uplink_nas_count)
    }

    fn for_mobility(&self, direction: u8, count: u32) -> Self {
        let (direction, count) = ([direction], count.to_be_bytes());
        let inputs = [Input::fixed(&direction), Input::fixed(&count)];
        Self::from_bytes(*kdf(self.as_bytes(), 0x72, &inputs))
    }
}

impl KAmf {
    /// Both keys of NAS, as [`KNasEnc::derive`] and [`KNasInt::derive`] give them. Preparing
    /// `K_AMF` is half of the work of each, and this does it once.
    #[must_use]
    pub fn nas_keys(&self, ciphering: NasAlgorithm, integrity: NasAlgorithm) -> (KNasEnc, KNasInt) {
        let key = hmac_sha256(self.as_bytes());
        let encryption = algorithm_key_from(key.clone(), KNasEnc::DISTINGUISHER, ciphering);
        let integrity = algorithm_key_from(key, KNasInt::DISTINGUISHER, integrity);
        (
            KNasEnc::from_bytes(encryption),
            KNasInt::from_bytes(integrity),
        )
    }
}

impl KNasEnc {
    /// `N-NAS-enc-alg` of Table A.8-1.
    const DISTINGUISHER: u8 = 0x01;

    /// Annex A.8, with the type distinguisher for NAS encryption.
    #[must_use]
    pub fn derive(k_amf: &KAmf, algorithm: NasAlgorithm) -> Self {
        Self::from_bytes(algorithm_key(
            k_amf.as_bytes(),
            Self::DISTINGUISHER,
            algorithm,
        ))
    }
}

impl KNasInt {
    /// `N-NAS-int-alg` of Table A.8-1.
    const DISTINGUISHER: u8 = 0x02;

    /// Annex A.8, with the type distinguisher for NAS integrity.
    #[must_use]
    pub fn derive(k_amf: &KAmf, algorithm: NasAlgorithm) -> Self {
        Self::from_bytes(algorithm_key(
            k_amf.as_bytes(),
            Self::DISTINGUISHER,
            algorithm,
        ))
    }
}

impl KRrcEnc {
    /// Annex A.8, with the type distinguisher for the encryption of radio signaling.
    #[must_use]
    pub fn derive(k_gnb: &KGnb, algorithm: NasAlgorithm) -> Self {
        Self::from_bytes(algorithm_key(k_gnb.as_bytes(), 0x03, algorithm))
    }
}

impl KRrcInt {
    /// Annex A.8, with the type distinguisher for the integrity of radio signaling.
    #[must_use]
    pub fn derive(k_gnb: &KGnb, algorithm: NasAlgorithm) -> Self {
        Self::from_bytes(algorithm_key(k_gnb.as_bytes(), 0x04, algorithm))
    }
}

impl KUpEnc {
    /// Annex A.8, with the type distinguisher for the encryption of user traffic.
    #[must_use]
    pub fn derive(k_gnb: &KGnb, algorithm: NasAlgorithm) -> Self {
        Self::from_bytes(algorithm_key(k_gnb.as_bytes(), 0x05, algorithm))
    }
}

impl KUpInt {
    /// Annex A.8, with the type distinguisher for the integrity of user traffic.
    #[must_use]
    pub fn derive(k_gnb: &KGnb, algorithm: NasAlgorithm) -> Self {
        Self::from_bytes(algorithm_key(k_gnb.as_bytes(), 0x06, algorithm))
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

    /// Annex A.11 with the current key as input, for a gNB that has no unused
    /// [`NextHop`]. The result is the key of the target gNB (§6.9.2.3.2).
    #[must_use]
    pub fn for_target(&self, cell: TargetCell) -> Self {
        target_key(self.as_bytes(), cell)
    }

    /// Annex A.16: `K_SN`, the key for the second gNB of a phone. The counter may never have the
    /// same value twice for one key (§6.10.3.1).
    #[must_use]
    pub fn for_second_gnb(&self, counter: u16) -> Self {
        let counter = counter.to_be_bytes();
        Self::from_bytes(*kdf(self.as_bytes(), 0x79, &[Input::fixed(&counter)]))
    }
}

impl NextHop {
    /// Annex A.10 for the first NH after a new `K_gNB`. Its counter NCC is 1
    /// (§6.9.2.1.1).
    #[must_use]
    pub fn first(k_amf: &KAmf, k_gnb: &KGnb) -> Self {
        Self::derive(k_amf, k_gnb.as_bytes())
    }

    /// Annex A.10 for the NH after this one. Its counter NCC is one higher.
    #[must_use]
    pub fn next(&self, k_amf: &KAmf) -> Self {
        Self::derive(k_amf, self.as_bytes())
    }

    /// Annex A.11 with NH as input. The result is the key of the target gNB
    /// (§6.9.2.3.2 and §6.9.2.3.3).
    #[must_use]
    pub fn for_target(&self, cell: TargetCell) -> KGnb {
        target_key(self.as_bytes(), cell)
    }

    fn derive(k_amf: &KAmf, sync_input: &[u8; 32]) -> Self {
        Self::from_bytes(*kdf(k_amf.as_bytes(), 0x6f, &[Input::fixed(sync_input)]))
    }
}

/// Annex A.11. The channel number takes three octets.
fn target_key(key: &[u8; 32], cell: TargetCell) -> KGnb {
    let pci = cell.pci.to_be_bytes();
    let [_, arfcn @ ..] = cell.arfcn.to_be_bytes();
    KGnb::from_bytes(*kdf(key, 0x70, &[Input::fixed(&pci), Input::fixed(&arfcn)]))
}

/// Annex A.8. A key of 128 bits is the second half of the output.
fn algorithm_key(key: &[u8; 32], distinguisher: u8, algorithm: NasAlgorithm) -> [u8; 16] {
    algorithm_key_from(hmac_sha256(key), distinguisher, algorithm)
}

/// `key` is that of [`algorithm_key`], as [`hmac_sha256`] prepares it.
fn algorithm_key_from(key: Hmac<Sha256>, distinguisher: u8, algorithm: NasAlgorithm) -> [u8; 16] {
    let identity = [algorithm as u8];
    let distinguisher = [distinguisher];
    let inputs = [Input::fixed(&distinguisher), Input::fixed(&identity)];
    low_half(&kdf_from(key, 0x69, &inputs))
}

/// CK || IK, or IK' || CK'.
pub(crate) fn concat(first: &[u8; 16], second: &[u8; 16]) -> Zeroizing<[u8; 32]> {
    let mut key = Zeroizing::new([0; 32]);
    key[..16].copy_from_slice(first);
    key[16..].copy_from_slice(second);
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
    kdf_from(hmac_sha256(key), function_code, inputs)
}

/// `mac` is what [`hmac_sha256`] makes of the key.
fn kdf_from(mut mac: Hmac<Sha256>, function_code: u8, inputs: &[Input<'_>]) -> Zeroizing<[u8; 32]> {
    use hmac::digest::FixedOutput as _;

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
    use std::string::String;

    #[test]
    fn rejects_an_input_that_does_not_fit_its_length_field() {
        let k_seaf = KSeaf::from_bytes([0; 32]);
        let longest = "1".repeat(65_535);
        let too_long = String::from_iter([&longest, "1"]);
        assert!(KAmf::derive(&k_seaf, &longest, &[0, 0]).is_ok());
        assert_eq!(KAmf::derive(&k_seaf, &too_long, &[0, 0]), Err(InputTooLong));
    }
}
