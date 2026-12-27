//! The keys of EAP-AKA' (RFC 5448 §3.3 and §3.4) in a 5G network (TS 33.501 §6.1.3.1 and
//! Annex F).

use hmac::{Mac as _, digest::FixedOutput as _};
use zeroize::Zeroizing;

use crate::{
    kdf::{concat, hmac_sha256},
    key::{CkPrime, IkPrime, KAusf, KAut},
};

/// How many octets to make. `K_AUSF` ends after 176 of the 208, so the last block of 32 is left
/// out.
const NEEDED: usize = 192;

/// What the phone and the home network derive from CK' and IK'.
///
/// The keys that nothing here uses are left out: `K_encr` for encrypted attributes, `K_re` for
/// fast re-authentication, and the MSK.
#[derive(Clone, Debug)]
pub struct EapKeys {
    /// Protects the messages of the authentication.
    pub k_aut: KAut,
    /// The first half of the EMSK. The other keys follow from it as with 5G-AKA.
    pub k_ausf: KAusf,
}

impl EapKeys {
    /// `identity` is the bare permanent identity: the digits of the IMSI, or the NAI, also if
    /// the phone sent a SUCI (TS 33.501 §F.3).
    #[must_use]
    pub fn derive(ck: &CkPrime, ik: &IkPrime, identity: &str) -> Self {
        let key = concat(ik.as_bytes(), ck.as_bytes());
        let mut mk = Zeroizing::new([0; NEEDED]);
        let mut last = Zeroizing::new([0; 32]);
        for (part, number) in mk.as_chunks_mut().0.iter_mut().zip(1_u8..) {
            let mut mac = hmac_sha256(&key);
            if number > 1 {
                mac.update(&*last);
            }
            mac.update(b"EAP-AKA'");
            mac.update(identity.as_bytes());
            mac.update(&[number]);
            mac.finalize_into((&mut *last).into());
            *part = *last;
        }
        Self {
            k_aut: KAut::from_bytes(core::array::from_fn(|i| mk[16 + i])),
            k_ausf: KAusf::from_bytes(core::array::from_fn(|i| mk[144 + i])),
        }
    }
}

impl KAut {
    /// Octets of a [`code`](Self::code).
    pub const CODE_LEN: usize = 16;

    /// HMAC-SHA-256-128 of a message, for its `AT_MAC` (RFC 5448 §3.4.2).
    #[must_use]
    pub fn code(&self, message: &[u8]) -> [u8; Self::CODE_LEN] {
        let code = hmac_sha256(self.as_bytes()).chain_update(message);
        let code = code.finalize().into_bytes();
        core::array::from_fn(|i| code[i])
    }

    /// Whether this is the [`code`](Self::code) of a message. Takes the same time wherever the
    /// two differ.
    #[must_use]
    pub fn verifies(&self, message: &[u8], code: &[u8; Self::CODE_LEN]) -> bool {
        let mac = hmac_sha256(self.as_bytes()).chain_update(message);
        mac.verify_truncated_left(code).is_ok()
    }
}
