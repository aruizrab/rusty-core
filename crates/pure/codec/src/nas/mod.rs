//! NAS, the protocol between a phone and the core (TS 24.501, Release 17).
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
//! [`Message`] is mobility management, which the AMF reads. Session management,
//! which it passes on to the SMF, is in [`sm`].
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
mod hide;
mod messages;
mod security;
pub mod sm;

pub use cause::GmmCause;
pub use elements::{
    AccessType, Algorithm, IdentityType, KeySet, MobileIdentity, NasContainer, RefusedSlice,
    RegistrationKind, RequestType, ServiceType, SliceRefusal, Timer, UeSecurityCapability,
};
pub use envelope::{Pdu, ProtectedMessage, SecurityHeader, protect};
pub use error::{DecodeError, EncodeError};
pub use hide::with_other_identities;
pub use messages::{
    AuthenticationChallenge, AuthenticationFailure, AuthenticationReject, AuthenticationRequest,
    AuthenticationResponse, ConfigurationUpdateCommand, ConfigurationUpdateComplete,
    DeregistrationAccept, DeregistrationRequest, DlNasTransport, EapSuccess, GmmStatus,
    IdentityRequest, IdentityResponse, Message, NetworkDeregistrationAccept,
    NetworkDeregistrationRequest, RegistrationAccept, RegistrationComplete, RegistrationReject,
    RegistrationRequest, SecurityModeCommand, SecurityModeComplete, SecurityModeReject,
    ServiceAccept, ServiceReject, ServiceRequest, UlNasTransport,
};
pub use security::{
    InitialMessage, NotImplemented, OpenError, ProtectError, SecurityContext, Side,
};
