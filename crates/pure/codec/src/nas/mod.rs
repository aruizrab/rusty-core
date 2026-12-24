//! NAS, the protocol between a phone and the AMF (TS 24.501, Release 17).
//!
//! ```
//! use rusty_core_codec::nas::{IdentityRequest, IdentityType, Message};
//!
//! let request = Message::from(IdentityRequest { identity: IdentityType::Suci });
//! let octets = request.encode()?;
//! assert_eq!(octets, [0x7E, 0x00, 0x5B, 0x01]);
//! assert_eq!(Message::decode(&octets)?, request);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Security
//!
//! After the security mode procedure, messages travel inside a
//! [`ProtectedMessage`]. A [`SecurityContext`] does all that this takes:
//! [`protect`](SecurityContext::protect) turns a message into the octets to send,
//! and [`open`](SecurityContext::open) turns octets back into a message, or refuses
//! them. [`Pdu`] and [`protect`] only handle the envelope, for code that has no
//! keys or wants to send something faulty.
//!
//! # Elements that these types do not have
//!
//! An optional information element that is not implemented is dropped, as the
//! specification asks for one that is unknown (TS 24.501 §7.6.1). One that is
//! marked "comprehension required" makes the message fail (§7.5.1).

mod cause;
mod convert;
mod elements;
mod envelope;
mod error;
mod messages;
mod security;

pub use cause::GmmCause;
pub use elements::{
    AccessType, Algorithm, IdentityType, KeySet, MobileIdentity, NasContainer, RegistrationKind,
    Timer, UeSecurityCapability,
};
pub use envelope::{Pdu, ProtectedMessage, SecurityHeader, protect};
pub use error::{DecodeError, EncodeError};
pub use messages::{
    AuthenticationFailure, AuthenticationReject, AuthenticationRequest, AuthenticationResponse,
    GmmStatus, IdentityRequest, IdentityResponse, Message, RegistrationAccept,
    RegistrationComplete, RegistrationReject, RegistrationRequest, SecurityModeCommand,
    SecurityModeComplete, SecurityModeReject,
};
pub use security::{NotImplemented, OpenError, ProtectError, SecurityContext, Side};
