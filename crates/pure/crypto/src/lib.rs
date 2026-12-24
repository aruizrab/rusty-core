//! Authentication, key derivation and signaling protection.
//!
//! [`Milenage`] turns a subscriber's secret into an authentication challenge,
//! and the keys of TS 33.501 Annex A follow from its result. The phone and the
//! core run the same derivations:
//!
//! ```text
//! K, OPc ── CK, IK ── KAusf ── KSeaf ── KAmf ─┬─ KNasEnc
//!              └───── ResStar ── HresStar     ├─ KNasInt
//!                                             └─ KGnb
//! ```
//!
//! Every secret has its own type, so one cannot be passed where another
//! belongs. See [`key`] for what those types guarantee.
//!
//! AES, SHA-256 and HMAC come from the `RustCrypto` crates.

#![no_std]

#[cfg(test)]
extern crate std;

mod kdf;
pub mod key;
mod milenage;

pub use kdf::{InputTooLong, NasAlgorithm};
pub use milenage::Milenage;
