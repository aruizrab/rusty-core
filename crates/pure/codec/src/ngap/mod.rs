//! NGAP, the protocol between a gNB and the AMF (TS 38.413, Release 17).
//!
//! ```
//! use rusty_core_codec::ngap::{Cause, CauseNas, Message, UeContextReleaseCommand, UeNgapIds};
//!
//! let command = Message::from(UeContextReleaseCommand {
//!     ue_ids: UeNgapIds::Pair { amf: 2.try_into()?, ran: 1.into() },
//!     cause: Some(Cause::Nas(CauseNas::NormalRelease)),
//! });
//! let octets = command.encode()?;
//! assert_eq!(Message::decode(&octets)?.message, command);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Mandatory elements that are an `Option`
//!
//! The specification gives each information element a criticality, which says
//! what a receiver does when it is missing or not understood. Where that is
//! "ignore", the receiver carries on without the element (TS 38.413 §10.3.5). So
//! a mandatory element with that criticality is an `Option` here, which is `None`
//! only in a received message. [`Message::encode`] refuses to leave one out.
//!
//! # Elements that these types do not have
//!
//! An element that is not implemented counts as not understood (§10.3.2). It is
//! dropped, reported in [`Received::ignored`], or makes [`Message::decode`] fail,
//! as its criticality says.

mod aper;
mod cause;
mod elements;
mod error;
mod hide;
mod ies;
mod messages;

pub use cause::{Cause, CauseMisc, CauseNas, CauseProtocol, CauseRadioNetwork, CauseTransport};
pub use elements::{
    AmfUeNgapId, CellIdentity, Criticality, CriticalityDiagnostics, GlobalGnbId, IeDiagnostics,
    IeError, InvalidElement, KGnb, NasPdu, NodeName, PagingDrx, PlmnSupport, RanUeNgapId,
    RrcEstablishmentCause, ServedGuami, SupportedTa, TimeToWait, TriggeringMessage, UeNgapIds,
    UeSecurityCapabilities, UserLocation,
};
pub use error::{DecodeError, EncodeError, Fault};
pub use hide::without_keys;
pub use messages::{
    DownlinkNasTransport, ErrorIndication, InitialContextSetupFailure, InitialContextSetupRequest,
    InitialContextSetupResponse, InitialUeMessage, Message, NgSetupFailure, NgSetupRequest,
    NgSetupResponse, Received, UeContextReleaseCommand, UeContextReleaseComplete,
    UeContextReleaseRequest, UplinkNasTransport,
};
