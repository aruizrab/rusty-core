//! Session management, what a phone and the SMF say to each other about one data
//! session (TS 24.501 §6 and §8.3).
//!
//! The AMF passes these messages on without reading them. On the way to or from the
//! phone they travel inside a [`UlNasTransport`](super::UlNasTransport) or a
//! [`DlNasTransport`](super::DlNasTransport), and only that is protected.
//!
//! ```
//! use rusty_core_codec::nas::sm::{EstablishmentRequest, Message, Transaction};
//!
//! let request = Message {
//!     session: Some("5".parse()?),
//!     transaction: Transaction::new(1),
//!     body: EstablishmentRequest::default().into(),
//! };
//! let octets = request.encode()?;
//! assert_eq!(octets, [0x2E, 0x05, 0x01, 0xC1, 0xFF, 0xFF]);
//! assert_eq!(Message::decode(&octets)?, request);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! A phone can ask for a new session and for its release, but not for a change, which only
//! the network starts here. Optional elements that are not implemented are dropped, as in the
//! [parent module](super).

mod elements;
mod error;
mod messages;
mod qos;

pub use elements::{IntegrityRate, IntegrityRates, PduAddress, SscModes, Transaction};
pub use error::{DecodeError, Fault, Procedure};
pub use messages::{
    Body, EstablishmentAccept, EstablishmentReject, EstablishmentRequest, Message,
    ModificationCommand, ModificationCommandReject, ModificationComplete, ReleaseCommand,
    ReleaseComplete, ReleaseReject, ReleaseRequest, Status,
};
pub use qos::{
    Direction, FlowChange, FlowDescription, FlowParameters, Matches, NotChanged, PacketFilter,
    QosRule, RuleChange,
};

pub(super) use elements::{back_off_from_wire, back_off_to_wire};

pub use super::{EncodeError, cause::SmCause};
