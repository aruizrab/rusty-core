//! Authentication, key derivation and signaling protection.
//!
//! [`Milenage`] turns a subscriber's secret into an authentication challenge,
//! and the keys of TS 33.501 Annex A follow from its result. The phone and the
//! core run the same derivations:
//!
//! ```text
//! K, OPc ── CK, IK ── KAusf ── KSeaf ── KAmf ─┬─ KNasEnc, KNasInt
//!              └───── ResStar ── HresStar     ├─ KGnb ─── KRrcEnc, KRrcInt, KUpEnc, KUpInt
//!                                             └─ NextHop
//! ```
//!
//! With EAP-AKA' instead of 5G-AKA, `KAusf` follows from CK' and IK', and [`EapKeys`] has
//! it. Everything below it is the same.
//!
//! The first `NextHop` also depends on the `KGnb`, and each later one on the one before.
//! When a phone moves, the key of the next gNB follows from
//! [`NextHop`](key::NextHop) or from the current [`KGnb`](key::KGnb), and
//! a new [`KAmf`](key::KAmf) can follow from the old one. The keys for the radio
//! itself, such as [`KRrcEnc`](key::KRrcEnc), follow from the `KGnb`. Of those, only
//! [`KRrcInt`](key::KRrcInt) is used, for the first message to a new gNB and to ask one to come
//! back: the simulated radio carries no other protected octets.
//!
//! Every secret has its own type, so one cannot be passed where another
//! belongs. See [`key`] for what those types guarantee.
//!
//! [`KNasEnc`](key::KNasEnc) and [`KNasInt`](key::KNasInt) then protect signaling
//! with 128-NEA2 and 128-NIA2, which use AES. The algorithms that use SNOW 3G
//! (128-NEA1 and 128-NIA1) and ZUC (128-NEA3 and 128-NIA3) are not implemented.
//!
//! [`HomeNetworkPublicKey`] conceals the permanent identity of a phone, and
//! [`HomeNetworkPrivateKey`](key::HomeNetworkPrivateKey) reveals it.
//!
//! [`SctpCookieKey`](key::SctpCookieKey) signs what an SCTP endpoint gives a stranger to
//! keep.
//!
//! AES with its modes, SHA-256, HMAC and the curve secp256r1 come from the `RustCrypto`
//! crates, and Curve25519 from `x25519-dalek` and `curve25519-dalek`.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod concealment;
mod cookie;
mod eap;
mod kdf;
pub mod key;
mod milenage;
mod nas;

pub use concealment::{HomeNetworkPublicKey, InvalidPublicKey, NotRevealed, Profile};
pub use eap::EapKeys;
pub use kdf::{InputTooLong, InvalidCell, NasAlgorithm, TargetCell};
pub use milenage::Milenage;
pub use nas::{Direction, NasCount};
