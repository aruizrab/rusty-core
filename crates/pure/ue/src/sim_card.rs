//! The SIM of a phone: it holds the secrets and checks challenges.

use rusty_core_crypto::{
    Milenage,
    key::{Ck, Ik, K, Mac, Opc, Res},
};
use serde::{Deserialize, Serialize};

use crate::authentication::Autn;

/// Bits of a sequence number that hold the index, IND. The rest is the counter,
/// SEQ (TS 33.102 §C.3.2).
const INDEX_BITS: u32 = 5;
const INDICES: usize = 1 << INDEX_BITS;
/// The largest step that the counter may take, Δ (TS 33.102 §C.2.1 and §C.3.2).
const MAX_STEP: u64 = 1 << 28;
/// Takes the place of the authentication management field in a request to
/// resynchronize (TS 33.102 §6.3.3).
const RESYNC_AMF: [u8; 2] = [0, 0];

/// The secrets and the state of a SIM.
///
/// It serializes with its secrets, so that a snapshot is complete.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SimCard {
    #[serde(with = "rusty_core_crypto::key::exposed")]
    k: K,
    #[serde(with = "rusty_core_crypto::key::exposed")]
    opc: Opc,
    /// The highest counter that was accepted with each index, `SEQ_MS`.
    accepted: [u64; INDICES],
}

/// What the SIM gives the phone for a challenge that it accepts.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Accepted {
    pub(crate) res: Res,
    pub(crate) ck: Ck,
    pub(crate) ik: Ik,
}

/// Why the SIM does not accept a challenge.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Whoever made it does not have the key of this SIM.
    WrongCode,
    /// It is not new. AUTS tells the home network where to go on.
    WrongNumber { auts: [u8; 14] },
}

impl SimCard {
    /// A SIM that has not seen any challenge.
    pub(crate) const fn new(k: K, opc: Opc) -> Self {
        Self {
            k,
            opc,
            accepted: [0; INDICES],
        }
    }

    /// Checks a challenge and computes the answer (TS 33.102 §6.3.3).
    pub(crate) fn check(&mut self, rand: &[u8; 16], autn: &Autn) -> Result<Accepted, Refused> {
        let milenage = Milenage::new(&self.k, &self.opc);
        let sqn = milenage.f5(rand).mask(autn.hidden_sqn);
        // Compares in constant time. The number means nothing before this.
        if milenage.f1(rand, sqn, autn.amf) != Mac::from_bytes(autn.code) {
            return Err(Refused::WrongCode);
        }
        if !self.accept(number(sqn)) {
            return Err(Refused::WrongNumber {
                auts: self.resynchronization(&milenage, rand),
            });
        }
        Ok(Accepted {
            res: milenage.f2(rand),
            ck: milenage.f3(rand),
            ik: milenage.f4(rand),
        })
    }

    /// Whether a sequence number is new, and not too far ahead. If so, it is used
    /// up (TS 33.102 §C.2.1 and §C.2.2).
    fn accept(&mut self, sqn: u64) -> bool {
        let (counter, index) = split(sqn);
        let (highest, _) = split(self.highest_accepted());
        let fresh = counter > self.accepted[index] && counter.saturating_sub(highest) <= MAX_STEP;
        if fresh {
            self.accepted[index] = counter;
        }
        fresh
    }

    /// `SQN_MS`, the highest number that was accepted, or 0.
    fn highest_accepted(&self) -> u64 {
        let numbers = (0..).zip(self.accepted);
        numbers
            .filter(|&(_, counter)| counter > 0)
            .map(|(index, counter)| counter << INDEX_BITS | index)
            .max()
            .unwrap_or(0)
    }

    /// AUTS: `SQN_MS`, hidden, and a code that proves where it is from.
    fn resynchronization(&self, milenage: &Milenage, rand: &[u8; 16]) -> [u8; 14] {
        let [_, _, sqn @ ..] = self.highest_accepted().to_be_bytes();
        let mut auts = [0; 14];
        auts[..6].copy_from_slice(&milenage.f5_star(rand).mask(sqn));
        auts[6..].copy_from_slice(milenage.f1_star(rand, sqn, RESYNC_AMF).as_bytes());
        auts
    }
}

fn number(sqn: [u8; 6]) -> u64 {
    sqn.iter()
        .fold(0, |number, &octet| number << 8 | u64::from(octet))
}

/// The counter and the index of a sequence number.
fn split(sqn: u64) -> (u64, usize) {
    let index = sqn.to_be_bytes()[7] & 0x1F;
    (sqn >> INDEX_BITS, index.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAND: [u8; 16] = [7; 16];

    fn card() -> SimCard {
        SimCard::new(K::from_bytes([1; 16]), Opc::from_bytes([2; 16]))
    }

    fn milenage() -> Milenage {
        Milenage::new(&K::from_bytes([1; 16]), &Opc::from_bytes([2; 16]))
    }

    fn octets(sqn: u64) -> [u8; 6] {
        let [_, _, sqn @ ..] = sqn.to_be_bytes();
        sqn
    }

    /// What the home network makes for a counter and an index.
    fn autn(counter: u64, index: u64) -> Autn {
        let sqn = octets(counter << INDEX_BITS | index);
        let amf = [0x80, 0];
        Autn {
            hidden_sqn: milenage().f5(&RAND).mask(sqn),
            amf,
            code: *milenage().f1(&RAND, sqn, amf).as_bytes(),
        }
    }

    fn accepts(card: &mut SimCard, counter: u64, index: u64) -> bool {
        card.check(&RAND, &autn(counter, index)).is_ok()
    }

    /// The number that the home network reads from AUTS, after checking the code.
    fn reported(refused: &Refused) -> u64 {
        let Refused::WrongNumber { auts } = refused else {
            panic!("{refused:?}")
        };
        let (hidden, code) = auts.split_first_chunk::<6>().unwrap();
        let sqn = milenage().f5_star(&RAND).mask(*hidden);
        assert_eq!(code, milenage().f1_star(&RAND, sqn, [0, 0]).as_bytes());
        number(sqn)
    }

    #[test]
    fn a_number_counts_once_and_only_upwards_for_its_index() {
        let mut card = card();
        assert!(!accepts(&mut card, 0, 0), "zero is never new");
        assert!(accepts(&mut card, 5, 1));
        assert!(!accepts(&mut card, 5, 1), "used before");
        assert!(!accepts(&mut card, 4, 1), "lower");
        assert!(accepts(&mut card, 4, 2), "lower, but of another index");
        assert!(accepts(&mut card, 6, 1));
    }

    #[test]
    fn auts_reports_the_highest_number_of_all() {
        let mut card = card();
        let refused = card.check(&RAND, &autn(0, 31)).unwrap_err();
        assert_eq!(reported(&refused), 0);
        assert!(accepts(&mut card, 9, 3));
        assert!(accepts(&mut card, 2, 4));
        let refused = card.check(&RAND, &autn(2, 4)).unwrap_err();
        assert_eq!(reported(&refused), 9 << INDEX_BITS | 3);
    }

    #[test]
    fn the_counter_cannot_jump_too_far() {
        let mut card = card();
        assert!(!accepts(&mut card, MAX_STEP + 1, 0));
        assert!(accepts(&mut card, MAX_STEP, 0));
        assert!(!accepts(&mut card, 2 * MAX_STEP + 1, 1));
        assert!(accepts(&mut card, 2 * MAX_STEP, 1));
    }

    #[test]
    fn a_forged_challenge_does_not_use_up_a_number() {
        let mut card = card();
        for change in 0..8 {
            let mut forged = autn(1, 1);
            forged.code[change] ^= 1;
            assert_eq!(card.check(&RAND, &forged), Err(Refused::WrongCode));
        }
        let mut forged = autn(1, 1);
        forged.amf = [0, 0];
        assert_eq!(card.check(&RAND, &forged), Err(Refused::WrongCode));
        assert!(accepts(&mut card, 1, 1));
    }
}
