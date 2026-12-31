//! Secret values.
//!
//! Each type:
//!
//! - is overwritten with zeros when dropped, by [`Zeroizing`]. The compiler may
//!   still have left copies on the stack when the value was moved, which safe
//!   Rust cannot reach;
//! - prints only its name with `{:?}`, and has no `Display`;
//! - is compared in constant time;
//! - is copied only by an explicit `clone`, which saving and forking a
//!   simulation needs;
//! - does not implement Serde's `Serialize`, so an event type with a secret as a
//!   field does not compile. State that must be saved opts in with [`exposed`].

pub mod exposed;

use core::fmt;

use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

macro_rules! secrets {
    ($($(#[$doc:meta])* $name:ident: $len:literal;)*) => {$(
        $(#[$doc])*
        #[derive(Clone)]
        pub struct $name(Zeroizing<[u8; $len]>);

        impl $name {
            /// Length in octets.
            pub const LEN: usize = $len;

            /// Takes the octets as they are; every value is valid.
            #[must_use]
            pub fn from_bytes(bytes: [u8; $len]) -> Self {
                Self(Zeroizing::new(bytes))
            }

            /// Stands for a secret that was left out. All octets are zero.
            #[must_use]
            pub fn left_out() -> Self {
                Self::from_bytes([0; $len])
            }

            /// The secret itself. Do not log it.
            #[must_use]
            pub fn as_bytes(&self) -> &[u8; $len] {
                &self.0
            }
        }

        impl exposed::Secret for $name {
            type Octets = [u8; $len];

            fn octets(&self) -> &[u8] {
                self.as_bytes()
            }

            fn from_octets(octets: [u8; $len]) -> Self {
                Self::from_bytes(octets)
            }
        }

        impl ConstantTimeEq for $name {
            fn ct_eq(&self, other: &Self) -> subtle::Choice {
                self.as_bytes().ct_eq(other.as_bytes())
            }
        }

        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                self.ct_eq(other).into()
            }
        }

        impl Eq for $name {}

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "(..)"))
            }
        }
    )*};
}

secrets! {
    /// K, the subscriber's permanent key, shared by the SIM and the home network.
    K: 16;
    /// OP, the operator's part of the Milenage configuration.
    Op: 16;
    /// `OPc`, which is OP bound to one subscriber's [`K`].
    Opc: 16;
    /// CK, the ciphering key of an authentication.
    Ck: 16;
    /// IK, the integrity key of an authentication.
    Ik: 16;
    /// CK', which is CK bound to the serving network for EAP-AKA'.
    CkPrime: 16;
    /// IK', which is IK bound to the serving network for EAP-AKA'.
    IkPrime: 16;
    /// `K_aut`, which protects the integrity of the messages of EAP-AKA'.
    KAut: 32;
    /// AK, which hides the sequence number of an authentication.
    Ak: 6;
    /// MAC-A or MAC-S, which authenticates a challenge or a resynchronization.
    Mac: 8;
    /// RES or XRES, the answer to a challenge before it is bound to a network.
    Res: 8;
    /// RES* or XRES*, the answer bound to the serving network.
    ResStar: 16;
    /// HRES* or HXRES*, the hash with which the serving network checks RES*.
    HresStar: 16;
    /// `K_AUSF`, which stays in the home network.
    KAusf: 32;
    /// `K_SEAF`, the anchor key given to the serving network.
    KSeaf: 32;
    /// `K_AMF`, from which the AMF and the phone derive the keys of a connection.
    KAmf: 32;
    /// `K_NASenc`, which encrypts signaling between phone and AMF.
    KNasEnc: 16;
    /// `K_NASint`, which protects the integrity of that signaling.
    KNasInt: 16;
    /// NAS-MAC, which authenticates a signaling message. It is sent in clear, but
    /// the expected value must not leak while a received one is checked.
    NasMac: 4;
    /// `K_gNB`, which the AMF hands to the gNB.
    KGnb: 32;
    /// NH, from which the key of the next gNB follows when a phone moves.
    NextHop: 32;
    /// `K_RRCenc`, which encrypts signaling between phone and gNB.
    KRrcEnc: 16;
    /// `K_RRCint`, which protects the integrity of that signaling.
    KRrcInt: 16;
    /// MAC-I, which authenticates a message of that signaling. It is sent in clear too, and must
    /// not leak before.
    MacI: 4;
    /// `resumeMAC-I`, the last half of a [`MacI`], with which a phone that rested asks to come back.
    ResumeMacI: 2;
    /// `K_UPenc`, which encrypts user traffic between phone and gNB.
    KUpEnc: 16;
    /// `K_UPint`, which protects the integrity of that traffic.
    KUpInt: 16;
    /// The private key with which the home network reveals concealed identities. What
    /// it means depends on the [`Profile`](crate::Profile).
    HomeNetworkPrivateKey: 32;
    /// The key with which an SCTP endpoint signs the cookies that it hands out.
    SctpCookieKey: 32;
}

impl Ak {
    /// SQN ⊕ AK. The same operation hides and recovers a sequence number.
    #[must_use]
    pub fn mask(&self, sqn: [u8; 6]) -> [u8; 6] {
        core::array::from_fn(|i| sqn[i] ^ self.0[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::format;

    #[test]
    fn debug_output_hides_the_value() {
        assert_eq!(format!("{:?}", KAmf::from_bytes([0xab; 32])), "KAmf(..)");
        assert_eq!(format!("{:?}", Res::from_bytes([0xab; 8])), "Res(..)");
    }

    #[test]
    fn a_difference_in_any_octet_is_noticed() {
        let key = ResStar::from_bytes([7; 16]);
        assert_eq!(key, key.clone());
        for i in 0..ResStar::LEN {
            let mut other = [7; 16];
            other[i] ^= 0x80;
            assert_ne!(key, ResStar::from_bytes(other));
        }
    }

    #[test]
    fn values_are_held_in_a_type_that_erases_them() {
        // Checked when compiled. All types come from one macro, so one stands
        // for the rest.
        fn erases_on_drop<T: zeroize::ZeroizeOnDrop>(_: &T) {}
        erases_on_drop(&KAmf::from_bytes([1; 32]).0);
    }

    #[test]
    fn masking_twice_restores_the_sequence_number() {
        let ak = Ak::from_bytes([1, 2, 3, 4, 5, 6]);
        let sqn = [0xff, 0, 0xff, 0, 0xff, 0];
        assert_eq!(ak.mask(sqn), [0xfe, 2, 0xfc, 4, 0xfa, 6]);
        assert_eq!(ak.mask(ak.mask(sqn)), sqn);
    }
}
