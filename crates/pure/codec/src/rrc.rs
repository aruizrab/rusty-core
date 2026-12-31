//! The little of RRC that gNBs tell each other when a phone moves or gets a second gNB (TS 38.331
//! §11.2.2), and what
//! protects the answer of the phone.
//!
//! The radio itself is simulated without RRC. But the messages about a handover carry RRC from
//! one gNB to the other, so what is in there is encoded too. It holds only what the simulated
//! radio needs. What a real gNB would set up for a phone is absent. All of that is optional.

use rusty_core_crypto::{
    Direction, NasAlgorithm,
    key::{KGnb, KRrcInt, MacI, ResumeMacI},
};
use serde::{Deserialize, Serialize};

use crate::ngap::{CellIdentity, ChainingCount};

/// How a phone that rests is known (I-RNTI, TS 38.331 §6.3.2). It says at which gNB, and which of the
/// phones there (TS 38.300 §9.2.2.4.1). Of its 40 bits, each has 20.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InactiveRnti(u64);

impl TryFrom<u64> for InactiveRnti {
    type Error = TooLong;

    fn try_from(bits: u64) -> Result<Self, TooLong> {
        if bits >> Self::BITS == 0 {
            Ok(Self(bits))
        } else {
            Err(TooLong)
        }
    }
}

/// An [`InactiveRnti`] has 40 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

impl InactiveRnti {
    /// How many bits it has.
    pub const BITS: usize = 40;

    /// Of numbers that are longer than 20 bits, only the last bits count.
    #[must_use]
    pub fn new(gnb: u32, phone: u32) -> Self {
        let last_bits = |number: u32| u64::from(number & 0xF_FFFF);
        Self(last_bits(gnb) << 20 | last_bits(phone))
    }

    /// Whether the gNB with this number let the phone rest.
    #[must_use]
    pub fn is_of(self, gnb: u32) -> bool {
        self.0 >> 20 == u64::from(gnb & 0xF_FFFF)
    }

    /// The last 20 bits of the number that the gNB gave the phone.
    #[must_use]
    pub fn phone(self) -> u32 {
        u32::try_from(self.0 & 0xF_FFFF).unwrap_or_default()
    }

    /// The 40 bits.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// A `HandoverPreparationInformation`, which the old gNB sends. It has to say what the phone can do,
/// which is an empty list here, and how the old gNB has set it up (`sourceConfig`). That is an
/// `RRCReconfiguration` of one octet, which sets up nothing.
const HANDOVER_PREPARATION: [u8; 4] = [0x10, 0, 0x10, 0];

/// The same for a phone that can use two gNBs. Its list has a `UE-NR-Capability` (TS 38.331 §6.3.3)
/// of Release 17 and band 78, with nothing but `nrdc-Parameters`, which are empty. A real phone also
/// says which bands it can use together.
const HANDOVER_PREPARATION_WITH_TWO: [u8; 19] = [
    0x10, 0x20, 0x38, 0x00, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x68, 0x10, 0x2C, 0x00,
    0x00, 0x02, 0x00,
];

/// The `HandoverPreparationInformation` for a phone that can or cannot use two gNBs.
#[must_use]
pub const fn handover_preparation(can_use_two: bool) -> &'static [u8] {
    if can_use_two {
        &HANDOVER_PREPARATION_WITH_TWO
    } else {
        &HANDOVER_PREPARATION
    }
}

/// Whether a [`handover_preparation`] says that the phone can use two gNBs.
#[must_use]
pub fn can_use_two(handover_preparation: &[u8]) -> bool {
    handover_preparation == HANDOVER_PREPARATION_WITH_TWO
}

/// `RRCReconfigurationComplete` (TS 38.331 §6.2.2), which answers a [`HandoverCommand`], as the
/// phone sends it on the signaling radio bearer 1. In front is the header of the first packet
/// there, with the number 0 (TS 38.323 §6.2.2.1).
const RECONFIGURATION_COMPLETE: [u8; 4] = [0, 0, 0x08, 0];

/// The code with which a phone proves to its new gNB that it has the key for that gNB
/// (TS 38.331 §5.3.5.3, TS 33.501 §6.5.1). It is that of its first message there, in which nothing
/// else differs from phone to phone. The algorithm is 128-NIA2, the only one that we have.
#[must_use]
pub fn arrival_code(key: &KGnb) -> MacI {
    let key = KRrcInt::derive(key, NasAlgorithm::Aes);
    key.nia2(0, Direction::Uplink, &RECONFIGURATION_COMPLETE)
}

/// What stands for the identity of a phone on the radio of its gNB (C-RNTI), because the simulated radio has
/// none: the last bits of the number that the gNB gave the phone.
#[must_use]
pub fn c_rnti(phone: u32) -> u16 {
    u16::try_from(phone & 0xFFFF).unwrap_or_default()
}

/// The code with which a phone that rested proves who it is when it asks to come back (`resumeMAC-I`,
/// TS 38.331 §5.3.13.3). `key` is the one that it had where it began to rest, in the cell with the physical
/// identity `source`. It covers an encoded `VarResumeMAC-Input` (§7.4), so it is of no use in another cell
/// than `target`.
#[must_use]
pub fn resume_code(
    key: &KGnb,
    source: u16,
    target: CellIdentity,
    identity: InactiveRnti,
) -> ResumeMacI {
    // PhysCellId has 10 bits, CellIdentity 36 and RNTI-Value 16. Two more fill the last octet.
    let c_rnti = u64::from(c_rnti(identity.phone()));
    let input = (u64::from(source) << 52 | target.get() << 16 | c_rnti) << 2;
    KRrcInt::derive(key, NasAlgorithm::Aes).resume_mac(&input.to_be_bytes())
}

/// A `CG-ConfigInfo` (TS 38.331 §11.2.2), which the first gNB of a phone sends to a new second one.
/// It has to say what the phone can do (`ue-CapabilityInfo`). That is the same as in a handover.
pub const SECOND_GNB_REQUEST: [u8; 19] = [
    0x10, 0x00, 0x10, 0x10, 0x1C, 0x00, 0x48, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x34, 0x08,
    0x16, 0x00, 0x00,
];

/// An empty `CG-Config` (TS 38.331 §11.2.2), with which a second gNB asks for another one in its
/// place. That one sets up its radio without knowing how this one did.
pub const SECOND_GNB_STATE: [u8; 2] = [0; 2];

/// `RRCReconfigurationComplete` (TS 38.331 §6.2.2), with which a phone answers a
/// [`SecondGnbCommand`]. The first gNB passes it on.
pub const SECOND_GNB_COMPLETE: [u8; 1] = [0];

/// `CG-Config` (TS 38.331 §11.2.2), with which a second gNB lets a phone into its cell. The first
/// gNB passes on the message inside, an `RRCReconfiguration` (§6.2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecondGnbCommand {
    /// How the second gNB recognizes the phone, `newUE-Identity`.
    pub identity: u16,
}

impl SecondGnbCommand {
    /// The length of the encoded message.
    pub const LEN: usize = 11;

    /// Encodes it (PER, unaligned, TS 38.331 §8.1).
    #[must_use]
    pub fn encode(&self) -> [u8; Self::LEN] {
        // The value of each field and its size in bits.
        encoded(&[
            // CG-Config: `c1`, `cg-Config`. Of its ten parts, only the first is there,
            // `scg-CellGroupConfig` with 8 octets.
            (0, 1),
            (0, 2),
            (0b10_0000_0000, 10),
            (8, 8),
            // RRCReconfiguration: transaction 0, `rrcReconfiguration`. Only its second part is
            // there, `secondaryCellGroup` with 6 octets.
            (0, 2),
            (0, 1),
            (0b01000, 5),
            (6, 8),
            // CellGroupConfig: no extension, only the fifth part `spCellConfig`, and group 1.
            (0, 1),
            (0b000_0100, 7),
            (1, 2),
            // SpCellConfig: no extension, and the first two parts. The first is `servCellIndex`,
            // the number of the cell, which is 1.
            (0, 1),
            (0b11000, 5),
            (1, 5),
            // The second is `reconfigurationWithSync`: no extension, no optional part. The phone
            // has 1 second (`t304`), which is the sixth value.
            (0, 1),
            (0b00, 2),
            (self.identity.into(), 16),
            (5, 3),
            // Fill the last of the 6 octets, and that of the whole message.
            (0, 5),
            (0, 3),
        ])
    }

    /// Reads what [`Self::encode`] wrote, and nothing else, as [`HandoverCommand::decode`] does.
    #[must_use]
    pub fn decode(octets: &[u8]) -> Option<Self> {
        let command = Self {
            identity: u16::try_from(field(octets.try_into().ok()?, 16, 11)).ok()?,
        };
        (command.encode() == octets).then_some(command)
    }
}

/// Puts fields one after the other. For each there is its value and its size in bits, and together
/// they are 11 octets.
fn encoded(fields: &[(u128, u32)]) -> [u8; 11] {
    let bits = (fields.iter()).fold(0, |bits, (value, size)| (bits << size) | value);
    let [_, _, _, _, _, octets @ ..] = bits.to_be_bytes();
    octets
}

/// The field of `size` bits that has `after` bits behind it.
fn field(octets: [u8; 11], size: u32, after: u32) -> u128 {
    let bits = (octets.iter()).fold(0_u128, |bits, octet| (bits << 8) | u128::from(*octet));
    (bits >> after) & ((1 << size) - 1)
}

/// `HandoverCommand`, with which the new gNB sends a phone into its cell. The old gNB passes it
/// on. The message inside, an `RRCReconfiguration` (§6.2.2), is for the phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverCommand {
    /// How the new gNB recognizes the phone, `newUE-Identity`.
    pub identity: u16,
    /// From which key the phone has to make the one for the new gNB, `nextHopChainingCount`.
    pub chaining_count: ChainingCount,
    /// Whether it has to start with the present key of the AMF, which its radio does not use yet,
    /// `keySetChangeIndicator`.
    pub has_new_key: bool,
}

impl HandoverCommand {
    /// The length of the encoded message.
    pub const LEN: usize = 11;

    /// Encodes it (PER, unaligned, TS 38.331 §8.1).
    #[must_use]
    pub fn encode(&self) -> [u8; Self::LEN] {
        let identity = self.identity.into();
        let count = self.chaining_count.get().into();
        let has_new_key = self.has_new_key.into();
        // The value of each field and its size in bits.
        encoded(&[
            // HandoverCommand: `c1`, `handoverCommand`, no extension, and 9 octets.
            (0, 1),
            (0, 2),
            (0, 1),
            (9, 8),
            // RRCReconfiguration: transaction 0, `rrcReconfiguration`. Only its fifth part,
            // the extension, is there.
            (0, 2),
            (0, 1),
            (0b00001, 5),
            // Of that, the first part, `masterCellGroup` with 5 octets, and the fourth.
            (0b1001_0000, 8),
            (5, 8),
            // CellGroupConfig: no extension, only the fifth part `spCellConfig`, and group 0.
            (0, 1),
            (0b000_0100, 7),
            (0, 2),
            // SpCellConfig: no extension, and only the second part `reconfigurationWithSync`.
            (0, 1),
            (0b01000, 5),
            // ReconfigurationWithSync: no extension, no optional part. The phone has 1 second
            // (`t304`), which is the sixth value.
            (0, 1),
            (0b00, 2),
            (identity, 16),
            (5, 3),
            // Fills the last of the 5 octets.
            (0, 2),
            // `masterKeyUpdate`: no extension, and no message for NAS.
            (0, 1),
            (0, 1),
            (has_new_key, 1),
            (count, 3),
            // Fill the last of the 9 octets, and that of the whole message.
            (0, 2),
            (0, 4),
        ])
    }

    /// Reads what [`Self::encode`] wrote. `None` for anything else, because nobody else writes
    /// this message here.
    #[must_use]
    pub fn decode(octets: &[u8]) -> Option<Self> {
        let octets: [u8; Self::LEN] = octets.try_into().ok()?;
        let field = |size, after| field(octets, size, after);
        let command = Self {
            identity: u16::try_from(field(16, 17)).ok()?,
            chaining_count: u8::try_from(field(3, 6)).ok()?.try_into().ok()?,
            has_new_key: field(1, 9) == 1,
        };
        (command.encode() == octets).then_some(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expected code comes from a computation in Python with OpenSSL.
    #[test]
    fn an_arrival_has_the_code_of_the_specification() {
        let key = KGnb::from_bytes([0xAB; 32]);
        assert_eq!(arrival_code(&key).as_bytes(), &[0xDC, 0x73, 0x00, 0x96]);
    }

    #[test]
    fn a_resting_phone_has_the_numbers_of_its_gnb_and_its_own() {
        assert_eq!(InactiveRnti::new(1, 2).get(), 0x00001_00002);
        assert_eq!(InactiveRnti::new(0xABCDE, 0xF1234).get(), 0xABCDE_F1234);
        // Neither changes the other.
        let long = InactiveRnti::new(0xF00_0001, 0xF00_0002);
        assert_eq!(long, InactiveRnti::new(1, 2));
        assert!(long.get() < 1 << 40);
        assert!(long.is_of(1) && long.is_of(0xF00_0001) && !long.is_of(2));
        assert_eq!(long.phone(), 2);
    }

    /// The expected code comes from a computation in Python with OpenSSL.
    #[test]
    fn who_comes_back_has_the_code_of_the_specification() {
        let key = KGnb::from_bytes([0xAB; 32]);
        let target = CellIdentity::try_from(0x1_2345_6789).unwrap();
        let identity = InactiveRnti::new(1, 0x1236);
        let code = resume_code(&key, 0x155, target, identity);
        assert_eq!(code.as_bytes(), &[0x0F, 0x49]);
    }

    /// Wireshark reads the same values in it, inside the message `SNodeAdditionRequestAcknowledge`.
    #[test]
    fn a_command_for_a_second_gnb_has_the_right_octets() {
        let command = SecondGnbCommand { identity: 0x1234 };
        let octets = command.encode();
        assert_eq!(octets, [16, 0, 64, 64, 48, 34, 192, 64, 145, 165, 0]);
        assert_eq!(SecondGnbCommand::decode(&octets), Some(command));
        for end in 0..octets.len() {
            assert_eq!(SecondGnbCommand::decode(&octets[..end]), None);
        }
        for bit in 0..SecondGnbCommand::LEN * 8 {
            let mut other = octets;
            other[bit / 8] ^= 0x80 >> (bit % 8);
            assert_ne!(SecondGnbCommand::decode(&other), Some(command));
        }
    }

    /// Wireshark reads the same values in it.
    #[test]
    fn a_command_has_the_right_octets() {
        let command = HandoverCommand {
            identity: 0x1234,
            chaining_count: ChainingCount::try_from(3).unwrap(),
            has_new_key: false,
        };
        let octets = command.encode();
        assert_eq!(HandoverCommand::decode(&octets), Some(command));
        for end in 0..octets.len() {
            assert_eq!(HandoverCommand::decode(&octets[..end]), None);
        }
        for bit in 0..HandoverCommand::LEN * 8 {
            let mut other = octets;
            other[bit / 8] ^= 0x80 >> (bit % 8);
            assert_ne!(HandoverCommand::decode(&other), Some(command));
        }
        assert_eq!(octets, [0, 144, 25, 0, 80, 64, 128, 36, 105, 64, 192]);
        let command = HandoverCommand {
            has_new_key: true,
            ..command
        };
        let octets = command.encode();
        assert_eq!(HandoverCommand::decode(&octets), Some(command));
        assert_eq!(octets, [0, 144, 25, 0, 80, 64, 128, 36, 105, 66, 192]);
    }
}
