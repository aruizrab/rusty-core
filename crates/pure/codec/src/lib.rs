//! Encoding and decoding of protocol messages.
//!
//! - [`ngap`]: what a gNB and the AMF say to each other (TS 38.413).
//! - [`xnap`]: what two gNBs say to each other (TS 38.423).
//! - [`nas`]: what a phone and the AMF say to each other (TS 24.501), and how it is
//!   protected with the algorithms of `rusty-core-crypto`. [`nas::sm`] is what a
//!   phone and the SMF say to each other through the AMF.
//! - [`eap`]: what a phone and the AUSF say to each other with EAP-AKA' (RFC 5448), inside of
//!   the messages of [`nas`] and [`sbi`].
//! - [`sbi`]: what core functions ask each other (TS 29.5xx).
//! - [`pfcp`]: what the SMF and the UPF say to each other (TS 29.244).
//! - [`rrc`]: the little that gNBs tell each other about the radio of a phone that moves
//!   (TS 38.331).
//! - [`gtpu`]: what carries the packets of users between a gNB and the UPF
//!   (TS 29.281 and TS 38.415).
//! - [`traffic`]: the packets of users themselves, with the pings ([`icmp`]) and
//!   the test traffic ([`load`] and [`stream`]) among them.
//! - [`rate`]: whether that traffic keeps to a highest bit rate.
//! - [`session`]: values that several of them use to describe a data session.
//! - [`damage`]: random damage to any of them, for tests.
//!
//! They cover an initial registration, setting up and releasing a data session, and
//! carrying its traffic, as Release 17 defines them. Those of [`sbi`] have no encoding
//! yet, so what follows is about the other protocols. The types here have no
//! field or value of a later release, so a function cannot send one.
//!
//! # Decoding hostile input
//!
//! Every decoder returns a typed error that knows the cause to answer with, and
//! never panics. NGAP, `XnAP` and NAS longer than [`MAX_MESSAGE_LEN`] and PFCP longer than
//! [`pfcp::MAX_MESSAGE_LEN`] are refused unread. Decoding GTP-U takes no memory. For
//! the others, memory grows with the octets that arrived, not with a length they
//! claim. The exceptions have a ceiling: a short list in a NAS message can claim up
//! to 12 KiB.
//!
//! The crates that do the low-level work are private to this one. No signature
//! here names their types, so they can be replaced.

#![no_std]

extern crate alloc;

pub mod damage;
pub mod eap;
pub mod gtpu;
pub mod icmp;
pub mod load;
pub mod nas;
pub mod ngap;
pub mod pfcp;
pub mod rate;
pub mod rrc;
pub mod sbi;
pub mod session;
pub mod stream;
pub mod traffic;
pub mod udp;
pub mod xnap;

/// The longest NGAP, `XnAP` or NAS message that is decoded, in octets.
///
/// None of the protocols has a limit. This one is far above any message of a
/// registration, whose largest part is a NAS container of at most 65,535 octets.
pub const MAX_MESSAGE_LEN: usize = 128 * 1024;
