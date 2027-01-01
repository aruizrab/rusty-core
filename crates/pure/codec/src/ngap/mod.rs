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
//!
//! # Parts that the AMF passes on
//!
//! What a session message says about each session is for the SMF or the gNB, and the
//! AMF does not read it (§8.2.1.2). It is a [`Transfer`] here, whose octets have
//! types of their own, such as [`SetupRequestTransfer`]. A fault in one of them
//! concerns that session only, so it does not make [`Message::decode`] fail.
//!
//! The same goes for what one gNB tells another during a handover (§9.3.1.20 and §9.3.1.21).

pub(crate) mod aper;
mod bearers;
mod cause;
pub(crate) mod elements;
pub(crate) mod error;
pub(crate) mod handover;
mod hide;
pub(crate) mod ies;
mod inactive;
mod messages;
mod modification;
mod path_switch;
mod reset;
mod security;
pub(crate) mod session;
pub(crate) mod table;

pub use bearers::{BearerForwarding, BearerId, BearerToMove};
pub use cause::{Cause, CauseMisc, CauseNas, CauseProtocol, CauseRadioNetwork, CauseTransport};
pub use elements::{
    AmfUeNgapId, CellIdentity, Criticality, CriticalityDiagnostics, GlobalGnbId, IeDiagnostics,
    IeError, InvalidElement, KGnb, LoadReduction, NasPdu, NodeName, OverloadAction,
    OverloadResponse, PagingAreas, PagingDrx, PagingIdentity, PlmnSupport, RanUeNgapId,
    RrcEstablishmentCause, ServedGuami, SupportedTa, TimeToWait, TriggeringMessage, UeNgapIds,
    UeSecurityCapabilities, UserLocation,
};
pub use error::{DecodeError, EncodeError, Fault};
pub use handover::{
    BearerStatus, CellSize, ChainingCount, FlowToMove, GlobalCell, HandoverAcceptedTransfer,
    HandoverCommandTransfer, HandoverRefusedTransfer, HandoverRequiredTransfer, HandoverTarget,
    HandoverType, SecurityContext, SessionToMove, SessionToTakeOver, SourceContainer,
    TargetContainer, VisitedCell,
};
pub use hide::{Kind, readable_without_keys, with_other_identities, without_keys};
pub use inactive::{IdentityIndex, InactiveAssistance, InactiveReports, PeriodicUpdate, RrcState};
pub use messages::{
    DownlinkNasTransport, DownlinkRanStatusTransfer, ErrorIndication, HandoverCancel,
    HandoverCancelAcknowledge, HandoverCommand, HandoverFailure, HandoverNotify,
    HandoverPreparationFailure, HandoverRequest, HandoverRequestAcknowledge, HandoverRequired,
    InitialContextSetupFailure, InitialContextSetupRequest, InitialContextSetupResponse,
    InitialUeMessage, Message, NasNonDeliveryIndication, NgReset, NgResetAcknowledge,
    NgSetupFailure, NgSetupRequest, NgSetupResponse, OverloadStart, OverloadStop, Paging,
    PathSwitchRequest, PathSwitchRequestAcknowledge, PathSwitchRequestFailure,
    PduSessionResourceModifyConfirm, PduSessionResourceModifyIndication,
    PduSessionResourceModifyRequest, PduSessionResourceModifyResponse, PduSessionResourceNotify,
    PduSessionResourceReleaseCommand, PduSessionResourceReleaseResponse,
    PduSessionResourceSetupRequest, PduSessionResourceSetupResponse, Received,
    RrcInactiveTransitionReport, UeContextModificationFailure, UeContextModificationRequest,
    UeContextModificationResponse, UeContextReleaseCommand, UeContextReleaseComplete,
    UeContextReleaseRequest, UplinkNasTransport, UplinkRanStatusTransfer,
};
pub use modification::{
    ModifyConfirmTransfer, ModifyIndicationTransfer, ModifyRequestTransfer, ModifyResponseTransfer,
    NotifyTransfer, SessionToModify,
};
pub use path_switch::{PathNotSwitchedTransfer, PathSwitchTransfer, PathSwitchedTransfer};
pub use reset::{ConnectionIds, ResetType};
pub use session::{
    ListedSession, QosFlow, ReleaseCommandTransfer, ReleaseResponseTransfer, SessionItem,
    SessionToSetUp, SetupFailureTransfer, SetupRequestTransfer, SetupResponseTransfer, Transfer,
    TransferError, Tunnel, TunnelAddress,
};
