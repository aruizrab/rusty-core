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
//! [`KNasEnc`](key::KNasEnc) and [`KNasInt`](key::KNasInt) then protect signaling
//! with 128-NEA2 and 128-NIA2, which use AES. The algorithms that use SNOW 3G
//! (128-NEA1 and 128-NIA1) and ZUC (128-NEA3 and 128-NIA3) are not implemented.
//!
//! AES with its modes, SHA-256 and HMAC come from the `RustCrypto` crates.

#![no_std]

#[cfg(test)]
extern crate std;

mod kdf;
pub mod key;
mod milenage;
mod nas;

pub use kdf::{InputTooLong, NasAlgorithm};
pub use milenage::Milenage;
pub use nas::{Direction, NasCount};
