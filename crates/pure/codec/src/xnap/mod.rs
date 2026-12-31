//! `XnAP`, the protocol between two gNBs (TS 38.423, Release 17), as far as a phone needs it that moves
//! or comes back from one to the other, or that uses both.
//!
//! ```
//! use rusty_core_codec::xnap::{Message, UeContextRelease, UeXnapId};
//!
//! let release = Message::from(UeContextRelease {
//!     source_id: UeXnapId(1),
//!     target_id: UeXnapId(2),
//! });
//! let octets = release.encode()?;
//! assert_eq!(Message::decode(&octets)?.message, release);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! `XnAP` is built like NGAP, and TS 38.423 §10 applies the same rules to errors. So what
//! [`ngap`](crate::ngap) says about mandatory elements that are an `Option` and about elements that
//! these types do not have is true here too, and many elements are types of that module. Some of
//! those are encoded in another way here, such as the algorithms that a phone supports.
//!
//! Not implemented are the numbers of the packets that the old gNB still has (SN Status Transfer,
//! #607), lists of the cells that a gNB serves, restrictions on where a phone
//! may go, orders to report its place, and rules for the protection of its traffic (#451).

mod cause;
mod elements;
mod error;
mod forwarding;
mod hide;
mod messages;
mod resume;
mod second;

pub use cause::{Cause, CauseMisc, CauseRadioNetwork};
pub use elements::{
    AdmittedSession, Algorithms, AmfRegion, Forwarding, History, RefusedSession, Sender,
    SessionToSetUp, TrackingAreas, UeContext, UeXnapId,
};
pub use error::DecodeError;
pub use forwarding::{
    AfterChange, AfterModification, AfterRelease, ChangedSession, SessionForwarding,
};
pub use hide::without_keys;
pub use messages::{
    ActivityNotification, ErrorIndication, HandoverCancel, HandoverPreparationFailure,
    HandoverRequest, HandoverRequestAcknowledge, Message, RanPaging, Received,
    RetrieveUeContextFailure, RetrieveUeContextRequest, RetrieveUeContextResponse,
    SNodeAdditionRequest, SNodeAdditionRequestAcknowledge, SNodeAdditionRequestReject,
    SNodeChangeConfirm, SNodeChangeRefuse, SNodeChangeRequired, SNodeModificationConfirm,
    SNodeModificationRefuse, SNodeModificationRequest, SNodeModificationRequestAcknowledge,
    SNodeModificationRequestReject, SNodeModificationRequired, SNodeReconfigurationComplete,
    SNodeReleaseConfirm, SNodeReleaseRequest, SNodeReleaseRequestAcknowledge, SNodeReleaseRequired,
    UeContextRelease, XnSetupFailure, XnSetupRequest, XnSetupResponse, XnUAddressIndication,
};
pub use resume::{
    AddressForSession, AnyCell, CalledArea, CalledPhone, RestedContext, RestedPhone, ResumeCode,
};
pub use second::{
    Activity, AddedSession, Bearers, Changed, NotAdded, NotChanged, Outcome, PhoneChange,
    ReleasedSessions, SessionToAdd, SessionToChange,
};

pub use crate::ngap::{
    CauseProtocol, CauseTransport, Criticality, CriticalityDiagnostics, EncodeError, Fault,
};
