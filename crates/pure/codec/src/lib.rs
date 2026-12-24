//! Encoding and decoding of protocol messages.
//!
//! - [`ngap`]: what a gNB and the AMF say to each other (TS 38.413).
//! - [`nas`]: what a phone and the AMF say to each other (TS 24.501), and how it is
//!   protected with the algorithms of `rusty-core-crypto`. [`nas::sm`] is what a
//!   phone and the SMF say to each other through the AMF.
//! - [`sbi`]: what core functions ask each other (TS 29.5xx).
//!
//! - [`session`]: values that all of them use to describe a data session.
//!
//! They cover an initial registration, and setting up and releasing a data
//! session, as Release 17 defines them.
//! Those of [`sbi`] have no encoding yet, so what follows is about the other two.
//! The types here have no field or value of a later release, so a function
//! cannot send one.
//!
//! # Decoding hostile input
//!
//! Every decoder returns a typed error that knows the cause to answer with, and
//! never panics. Input longer than [`MAX_MESSAGE_LEN`] is refused unread, and
//! memory grows with the octets that arrived, not with a length they claim. The one
//! exception has a ceiling: a short list in a NAS message can claim up to 12 KiB.
//!
//! The crates that do the low-level work are private to this one. No signature
//! here names their types, so they can be replaced.

#![no_std]

extern crate alloc;

pub mod nas;
pub mod ngap;
pub mod sbi;
pub mod session;

/// The longest message that is decoded, in octets.
///
/// Neither protocol has a limit. This one is far above any message of a
/// registration, whose largest part is a NAS container of at most 65,535 octets.
pub const MAX_MESSAGE_LEN: usize = 128 * 1024;
