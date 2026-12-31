//! Protection of NAS signaling with AES, TS 33.501 §6.4, and of the first message of a phone to
//! its new gNB, §6.5.1.
//!
//! Annex D makes 128-NEA2 and 128-NIA2 the same as 128-EEA2 and 128-EIA2 of
//! TS 33.401 Annex B: AES in counter mode, and AES-CMAC cut to 32 bits.

use aes::Aes128;
use cmac::{Cmac, Mac as _};
use ctr::Ctr64BE;
use ctr::cipher::{KeyInit as _, KeyIvInit as _, StreamCipher as _};
use zeroize::Zeroizing;

use crate::key::{KNasEnc, KNasInt, KRrcInt, MacI, NasMac, ResumeMacI};

/// BEARER for 3GPP access: the NAS connection identifier of TS 33.501 §6.4.2.2.
/// Other access is not supported.
const BEARER_3GPP_ACCESS: Bearer = Bearer::new(1);
/// BEARER for the signaling radio bearer 1: one less than its number (TS 38.323 §5.9).
const BEARER_SRB1: Bearer = Bearer::new(0);
/// BEARER for a phone that asks to come back, which has no bearer yet.
const ALL_ONES: Bearer = Bearer::new(31);

/// NAS COUNT, TS 24.501 §4.4.3.1. Each direction of a connection has its own.
///
/// Encrypting two messages with the same key, direction and count reveals both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NasCount {
    // In this order, comparing counts compares their values.
    overflow: u16,
    sequence_number: u8,
}

impl NasCount {
    /// `sequence_number` is the octet sent in a message. `overflow` counts how
    /// often it has wrapped around.
    #[must_use]
    pub const fn new(overflow: u16, sequence_number: u8) -> Self {
        Self {
            overflow,
            sequence_number,
        }
    }

    /// The octet that is sent in the message.
    #[must_use]
    pub const fn sequence_number(self) -> u8 {
        self.sequence_number
    }
}

/// The 24 bits of the count after eight zero bits, the form that key derivation
/// and the algorithms use.
impl From<NasCount> for u32 {
    fn from(count: NasCount) -> Self {
        Self::from(count.overflow) << 8 | Self::from(count.sequence_number)
    }
}

/// DIRECTION, TS 33.501 §6.4.3.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Direction {
    /// From the phone to the core.
    Uplink = 0,
    /// From the core to the phone.
    Downlink = 1,
}

impl KNasEnc {
    /// Encrypts or decrypts in place with 128-NEA2, which is one operation.
    pub fn apply_nea2(&self, count: NasCount, direction: Direction, data: &mut [u8]) {
        let header = header(count.into(), BEARER_3GPP_ACCESS, direction);
        aes_ctr(self.as_bytes(), header, data);
    }
}

impl KNasInt {
    /// Computes NAS-MAC with 128-NIA2.
    ///
    /// `message` is what the code covers: the octets of the message as sent, from
    /// the sequence number to the end (TS 24.501 §4.4.3.3). To check a received
    /// code, compare it with the result by `==`, which takes constant time.
    #[must_use]
    pub fn nia2(&self, count: NasCount, direction: Direction, message: &[u8]) -> NasMac {
        let header = header(count.into(), BEARER_3GPP_ACCESS, direction);
        NasMac::from_bytes(aes_cmac(self.as_bytes(), header, message))
    }
}

impl KRrcInt {
    /// Computes MAC-I with 128-NIA2 for a message on the signaling radio bearer 1.
    ///
    /// `count` is the COUNT of PDCP. The code covers the header of PDCP and the message
    /// (TS 38.323 §5.9). To check a received code, compare it with the result by `==`, which
    /// takes constant time.
    #[must_use]
    pub fn nia2(&self, count: u32, direction: Direction, packet: &[u8]) -> MacI {
        let header = header(count, BEARER_SRB1, direction);
        MacI::from_bytes(aes_cmac(self.as_bytes(), header, packet))
    }

    /// Computes `resumeMAC-I` with 128-NIA2, for which COUNT, BEARER and DIRECTION have only ones
    /// (TS 38.331 §5.3.13.3). It covers `input`, an encoded `VarResumeMAC-Input`.
    #[must_use]
    pub fn resume_mac(&self, input: &[u8]) -> ResumeMacI {
        let header = header(u32::MAX, ALL_ONES, Direction::Downlink);
        let [_, _, last @ ..] = aes_cmac(self.as_bytes(), header, input);
        ResumeMacI::from_bytes(last)
    }
}

/// BEARER, which has five bits.
#[derive(Clone, Copy)]
struct Bearer(u8);

impl Bearer {
    const fn new(value: u8) -> Self {
        assert!(value < 32, "BEARER has five bits");
        Self(value)
    }
}

/// COUNT, BEARER and DIRECTION, then 26 zero bits. Both algorithms begin with
/// these octets, TS 33.401 §B.1.3 and §B.2.3.
fn header(count: u32, bearer: Bearer, direction: Direction) -> [u8; 8] {
    let [a, b, c, d] = count.to_be_bytes();
    [a, b, c, d, bearer.0 << 3 | (direction as u8) << 2, 0, 0, 0]
}

/// 128-EEA2, TS 33.401 §B.1.3. The header is the upper half of the first counter
/// block, and only the lower half counts up.
fn aes_ctr(key: &[u8; 16], header: [u8; 8], data: &mut [u8]) {
    let mut first_block = [0; 16];
    first_block[..8].copy_from_slice(&header);
    Ctr64BE::<Aes128>::new(key.into(), &first_block.into()).apply_keystream(data);
}

/// 128-EIA2, TS 33.401 §B.2.3: the first 32 bits of the CMAC.
fn aes_cmac(key: &[u8; 16], header: [u8; 8], message: &[u8]) -> [u8; 4] {
    let mut cmac = Cmac::<Aes128>::new(key.into());
    cmac.update(&header);
    cmac.update(message);
    let tag = Zeroizing::new(<[u8; 16]>::from(cmac.finalize().into_bytes()));
    core::array::from_fn(|i| tag[i])
}

#[cfg(test)]
mod test_data;

#[cfg(test)]
mod tests {
    use super::test_data::{EEA2, EIA2};
    use super::*;
    use hex_literal::hex;

    #[test]
    fn encryption_matches_the_3gpp_test_data() {
        for set in EEA2 {
            let header = header(set.count, Bearer::new(set.bearer), set.direction);
            let mut data = set.plaintext.to_vec();
            aes_ctr(set.key, header, &mut data);
            // Lengths are in bits. The bits after the end are zero in the
            // published data.
            let unused = data.len() * 8 - set.bits;
            *data.last_mut().unwrap() &= 0xff << unused;
            assert_eq!(data, set.ciphertext, "set {}", set.number);
        }
    }

    #[test]
    fn integrity_matches_the_3gpp_test_data() {
        for set in EIA2 {
            let header = header(set.count, Bearer::new(set.bearer), set.direction);
            let mac = aes_cmac(set.key, header, set.message);
            assert_eq!(mac, set.mac, "set {}", set.number);
        }
    }

    /// The published data uses other bearers and counts than NAS does. These
    /// values come from OpenSSL, given the header octets spelled out below.
    #[test]
    fn nas_inputs_are_placed_as_specified() {
        let key = hex!("000102030405060708090a0b0c0d0e0f");
        let message = hex!("037e005e7700098526610f0ff1e1");
        let count = NasCount::new(0x1234, 0x56);

        for (direction, ciphertext, mac) in [
            // 00123456 08000000
            (
                Direction::Uplink,
                hex!("4c4144181533a64c58909222ed6d"),
                hex!("91393689"),
            ),
            // 00123456 0c000000
            (
                Direction::Downlink,
                hex!("725b1ec53e0e21b9ebc8ddfe08e7"),
                hex!("2a09aa28"),
            ),
        ] {
            let enc = KNasEnc::from_bytes(key);
            let mut data = message;
            enc.apply_nea2(count, direction, &mut data);
            assert_eq!(data, ciphertext);
            enc.apply_nea2(count, direction, &mut data);
            assert_eq!(data, message);

            let int = KNasInt::from_bytes(key);
            assert_eq!(int.nia2(count, direction, &message).as_bytes(), &mac);
        }
    }

    /// These values come from OpenSSL too.
    #[test]
    fn radio_inputs_are_placed_as_specified() {
        let key = KRrcInt::from_bytes(hex!("000102030405060708090a0b0c0d0e0f"));
        let packet = hex!("00000800");
        // 12345678 00000000
        let code = key.nia2(0x1234_5678, Direction::Uplink, &packet);
        assert_eq!(code.as_bytes(), &hex!("65b89cb6"));
        // 12345678 04000000
        let code = key.nia2(0x1234_5678, Direction::Downlink, &packet);
        assert_eq!(code.as_bytes(), &hex!("b06dcb47"));
        // ffffffff fc000000
        let code = key.resume_mac(&packet);
        assert_eq!(code.as_bytes(), &hex!("29e6"));
    }

    #[test]
    fn an_empty_message_is_accepted() {
        let count = NasCount::new(0, 0);
        KNasEnc::from_bytes([1; 16]).apply_nea2(count, Direction::Uplink, &mut []);
        // CMAC of the header alone, from OpenSSL.
        let mac = KNasInt::from_bytes([1; 16]).nia2(count, Direction::Uplink, &[]);
        assert_eq!(mac.as_bytes(), &hex!("78d0f0f8"));
    }

    #[test]
    fn counts_are_ordered_by_value() {
        let last_before_wrap = NasCount::new(0, 0xff);
        let first_after_wrap = NasCount::new(1, 0);
        assert!(last_before_wrap < first_after_wrap);
        assert_eq!(u32::from(last_before_wrap), 0xff);
        assert_eq!(u32::from(first_after_wrap), 0x100);
        assert_eq!(u32::from(NasCount::new(u16::MAX, 0xff)), 0x00ff_ffff);
    }
}
