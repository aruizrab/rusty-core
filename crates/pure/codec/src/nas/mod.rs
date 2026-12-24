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
//! [`ProtectedMessage`]. This crate takes that apart and puts it together, but
//! does no cryptography. A receiver
//!
//! 1. reads the octets as a [`Pdu`],
//! 2. checks the integrity code over [`ProtectedMessage::covered`],
//! 3. deciphers [`ProtectedMessage::payload`] if [`SecurityHeader::is_ciphered`],
//! 4. and decodes the result as a [`Message`].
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
