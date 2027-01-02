//! `Nsmf_PDUSession`, with which the AMF opens and closes a data session in the
//! SMF, and passes it what the phone and the gNB say about it (TS 29.502 §5.2).
//!
//! The AMF does not read those messages. Those of the phone are
//! [`nas::sm`](crate::nas::sm), and those of the gNB have a name here for each
//! kind ([`FromGnb`], [`ToGnb`]) because the AMF chooses the NGAP message by it.
//!
//! The SMF answers a request with what has to be sent. What it sends on its own,
//! such as the message that accepts a session, goes through
//! [`namf`](super::namf). When a session is gone, it tells the AMF
//! ([`NotifySmContextStatus`]).

use rusty_core_node::HideKeys;
use rusty_core_types::{Dnn, GnbId, Guami, PduSessionId, Snssai, Supi};
use serde::{Deserialize, Serialize};

use super::{Operation, RecoveryTime, Request, RequestId, Response, ResponseTo, is_false};
use crate::{nas::NasContainer, ngap::Transfer};

/// A message of this service, in either direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// Passes on the wish of a phone for a session.
    CreateSmContext(Request<CreateSmContext>),
    /// Answers [`Message::CreateSmContext`].
    CreateSmContextResponse(ResponseTo<CreateSmContext>),
    /// Passes on what the phone or the gNB said about a session.
    UpdateSmContext(Request<UpdateSmContext>),
    /// Answers [`Message::UpdateSmContext`].
    UpdateSmContextResponse(ResponseTo<UpdateSmContext>),
    /// Ends a session without a word to the phone and the gNB.
    ReleaseSmContext(Request<ReleaseSmContext>),
    /// Answers [`Message::ReleaseSmContext`].
    ReleaseSmContextResponse(ResponseTo<ReleaseSmContext>),
    /// Tells the AMF that a session is gone.
    NotifySmContextStatus(Request<NotifySmContextStatus>),
    /// Answers [`Message::NotifySmContextStatus`].
    NotifySmContextStatusResponse(ResponseTo<NotifySmContextStatus>),
}

tells_overload! {
    answers: CreateSmContextResponse UpdateSmContextResponse ReleaseSmContextResponse NotifySmContextStatusResponse;
    others: CreateSmContext UpdateSmContext ReleaseSmContext NotifySmContextStatus;
}

impl HideKeys for Message {
    /// These messages carry no keys.
    fn without_keys(&self) -> Self {
        // Without `..`, so that a new field has to be considered here.
        match self {
            Self::CreateSmContext(Request {
                id: _,
                operation:
                    CreateSmContext {
                        supi: _,
                        guami: _,
                        session: _,
                        slice: _,
                        dnn: _,
                        nas: _,
                        gnb: _,
                        has_priority: _,
                        recovery_time: _,
                    },
            })
            | Self::CreateSmContextResponse(Response {
                id: _,
                overload: _,
                result:
                    Ok(SmContextCreated {
                        context: _,
                        recovery_time: _,
                    })
                    | Err(CreateError {
                        error: _,
                        nas: _,
                        recovery_time: _,
                    }),
            })
            | Self::UpdateSmContext(Request {
                id: _,
                operation:
                    UpdateSmContext {
                        context: _,
                        nas: _,
                        gnb: _,
                        user_plane: _,
                        handover: _,
                        location: _,
                        release: _,
                        after: _,
                    },
            })
            | Self::UpdateSmContextResponse(Response {
                id: _,
                overload: _,
                result:
                    Ok(Updated { nas: _, gnb: _ })
                    | Err(UpdateError {
                        error: _,
                        nas: _,
                        gnb: _,
                        recovery_time: _,
                    }),
            })
            | Self::ReleaseSmContext(Request {
                id: _,
                operation: ReleaseSmContext { context: _ },
            })
            | Self::ReleaseSmContextResponse(Response {
                id: _,
                overload: _,
                result: Ok(()) | Err(_),
            })
            | Self::NotifySmContextStatus(Request {
                id: _,
                operation:
                    NotifySmContextStatus {
                        supi: _,
                        session: _,
                        context: _,
                    },
            })
            | Self::NotifySmContextStatusResponse(Response {
                id: _,
                overload: _,
                result: Ok(()) | Err(_),
            }) => self.clone(),
        }
    }
}

/// Names what an SMF knows about one session of one phone. The SMF chooses it, and
/// it has a meaning only there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SmContextRef(pub u64);

/// Passes on the wish of a phone for a session: `POST /sm-contexts` with
/// `SmContextCreateData` (TS 29.502 §6.1.6.2.2).
///
/// Not here, because it is always the same: the radio is NR, and the session is a
/// new one, not one that comes from another access or from 4G.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSmContext {
    /// The phone.
    pub supi: Supi,
    /// The AMF that asks, which also names the network that serves the phone.
    pub guami: Guami,
    /// The session, as the phone numbers it.
    pub session: PduSessionId,
    /// The slice.
    pub slice: Snssai,
    /// The data network, which the AMF chooses if the phone did not.
    pub dnn: Dnn,
    /// The message of the phone.
    pub nas: NasContainer,
    /// The gNB that the phone uses, `globalGnbId` in `ueLocation` (TS 29.571
    /// §5.4.4.9). Absent if the SMF does not need it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gnb: Option<GnbId>,
    /// Whether the phone connected for an emergency or with priority. The header `3gpp-Sbi-Message-Priority` says that
    /// (TS 29.500 §6.8.4).
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_priority: bool,
    /// When the AMF started. Without it, the SMF would keep the sessions that the AMF forgot
    /// (TS 23.527 §6.4.2).
    pub recovery_time: RecoveryTime,
}

impl Operation for CreateSmContext {
    type Output = SmContextCreated;
    type Error = CreateError;
}

/// The SMF has made a context, `SmContextCreatedData` (TS 29.502 §6.1.6.2.3). This does not
/// accept the session yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmContextCreated {
    /// Its name.
    pub context: SmContextRef,
    /// When the SMF started.
    pub recovery_time: RecoveryTime,
}

/// Refuses a session, `SmContextCreateError` (TS 29.502 §6.1.6.2.35).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateError {
    /// Why.
    pub error: Error,
    /// The message for the phone that says so.
    pub nas: Option<NasContainer>,
    /// When the SMF started.
    pub recovery_time: RecoveryTime,
}

/// Passes on what the phone or the gNB said:
/// `POST /sm-contexts/{smContextRef}/modify` with `SmContextUpdateData`
/// (TS 29.502 §6.1.6.2.4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSmContext {
    /// The session.
    pub context: SmContextRef,
    /// A message of the phone.
    pub nas: Option<NasContainer>,
    /// What the gNB said.
    pub gnb: Option<FromGnb>,
    /// What has to become of the tunnel to the gNB, `upCnxState`.
    pub user_plane: Option<UserPlaneState>,
    /// How far a handover over N2 is, `hoState`.
    pub handover: Option<HandoverState>,
    /// Where the phone is now, if that matters to the SMF, `ueLocation`. The gNB is enough here.
    pub location: Option<GnbId>,
    /// The SMF has to release the session, and why, `release` and `cause`.
    pub release: Option<ReleaseCause>,
    /// The `N1N2MessageTransfer` of the SMF that the phone or the gNB answers with this, or the
    /// latest that the phone got. The phone and the gNB don't say which command they answer, and
    /// one that was late can have come after the SMF gave it up. 3GPP has nothing for this, so it is
    /// ours.
    pub after: Option<RequestId>,
}

/// The state of the tunnel between the gNB and the UPF, `UpCnxState` (TS 29.502
/// §6.1.6.3.3). Only these can be asked for here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UserPlaneState {
    /// There is none, because the phone has no connection (TS 29.502 §5.2.2.3.2.3). The
    /// session stays.
    Deactivated,
    /// The phone is back and wants to use the session (TS 29.502 §5.2.2.3.2.2). The answer
    /// has what the gNB needs for it.
    Activating,
}

/// How far the handover of a session over N2 is, `HoState` (TS 29.502 §6.1.6.3.4). The answer
/// does not repeat it, because it would always be the state that was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HandoverState {
    /// The phone wants to move. The answer has what the new gNB needs for the session. Nothing says
    /// which gNB that is (`targetId`), because the SMF does not choose a UPF by it.
    Preparing,
    /// The new gNB has said whether it takes the session. If it does, the answer has what the
    /// old one needs to know.
    Prepared,
    /// The phone is at the new gNB.
    Completed,
    /// The phone stays at the old gNB.
    Cancelled,
}

/// Why the AMF wants to have a session released, some of the values of `Cause` (TS 29.502
/// §6.1.6.3.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReleaseCause {
    /// The phone may not use the slice any more (TS 29.502 §5.2.2.3.12).
    SliceNotAvailable,
}

impl Operation for UpdateSmContext {
    type Output = Updated;
    type Error = UpdateError;
}

/// What the AMF has to send now, `SmContextUpdatedData` (TS 29.502 §6.1.6.2.5).
/// Without any content it stands for the response 204.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Updated {
    /// A message for the phone.
    pub nas: Option<NasContainer>,
    /// What the gNB has to do. If both are there, the gNB passes the message on.
    pub gnb: Option<ToGnb>,
}

/// The SMF could not do what an update asks for, `SmContextUpdateError`
/// (TS 29.502 §6.1.6.2.36).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateError {
    /// Why.
    pub error: Error,
    /// A message for the phone.
    pub nas: Option<NasContainer>,
    /// What the gNB has to do.
    pub gnb: Option<ToGnb>,
    /// When the SMF started. A new one has none of the sessions of its former life.
    pub recovery_time: RecoveryTime,
}

/// Ends a session: `POST /sm-contexts/{smContextRef}/release` (TS 29.502 §5.2.2.4).
/// The SMF tells neither the phone nor the gNB, so this is for a phone that is
/// gone. A phone that ends one session says so in an [`UpdateSmContext`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseSmContext {
    /// The session.
    pub context: SmContextRef,
}

/// The SMF does not have the session that it should release.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseError {
    /// Why.
    pub error: Error,
    /// When the SMF started, in the header of TS 29.500 §5.2.3.2.6.
    pub recovery_time: RecoveryTime,
}

impl Operation for ReleaseSmContext {
    type Output = ();
    type Error = ReleaseError;
}

/// Tells the AMF that a session is gone: `POST {smContextStatusUri}` with
/// `SmContextStatusNotification` (TS 29.502 §5.2.2.5). The SMF sends it when the phone
/// and the gNB have released the session, or when it cannot be established after all. It
/// does not send it for a session that the AMF ended with [`ReleaseSmContext`].
///
/// `RELEASED` is the only status supported here, so it is not said. The specification has
/// others, for example for handovers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifySmContextStatus {
    /// The phone. In the specification, the AMF chooses an address for each session, and
    /// that says which one is meant. Here the three fields do.
    pub supi: Supi,
    /// The session.
    pub session: PduSessionId,
    /// Tells the session from a newer one to which the phone gave the same number.
    pub context: SmContextRef,
}

impl Operation for NotifySmContextStatus {
    type Output = ();
    /// [`Error::ContextNotFound`] if the AMF does not know the session any more.
    type Error = Error;
}

/// What a gNB said about a session, after `N2SmInfoType` (TS 29.502 §6.1.6.3.12).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromGnb {
    /// `PDU_RES_SETUP_RSP`, a
    /// [`SetupResponseTransfer`](crate::ngap::SetupResponseTransfer).
    SetUp(Transfer),
    /// `PDU_RES_SETUP_FAIL`, a
    /// [`SetupFailureTransfer`](crate::ngap::SetupFailureTransfer).
    NotSetUp(Transfer),
    /// `PDU_RES_MOD_RSP`, a
    /// [`ModifyResponseTransfer`](crate::ngap::ModifyResponseTransfer).
    Modified(Transfer),
    /// `PDU_RES_MOD_FAIL`, a
    /// [`SetupFailureTransfer`](crate::ngap::SetupFailureTransfer).
    NotModified(Transfer),
    /// `PDU_RES_REL_RSP`, a
    /// [`ReleaseResponseTransfer`](crate::ngap::ReleaseResponseTransfer).
    Released(Transfer),
    /// `PDU_RES_NTY`, a [`NotifyTransfer`](crate::ngap::NotifyTransfer). Something became of flows without
    /// a request.
    Notified(Transfer),
    /// `PDU_RES_NTY_REL`, a [`ReleaseCommandTransfer`](crate::ngap::ReleaseCommandTransfer). The
    /// gNB let the session go by itself. It implies `DEACTIVATED` (TS 29.502 §5.2.2.3.2.3).
    LetGo(Transfer),
    /// `HANDOVER_REQUIRED`, a
    /// [`HandoverRequiredTransfer`](crate::ngap::HandoverRequiredTransfer) of the old gNB.
    HandoverRequired(Transfer),
    /// `HANDOVER_REQ_ACK`, a
    /// [`HandoverAcceptedTransfer`](crate::ngap::HandoverAcceptedTransfer) of the new gNB.
    HandoverAccepted(Transfer),
    /// `HANDOVER_RES_ALLOC_FAIL`, a
    /// [`SetupFailureTransfer`](crate::ngap::SetupFailureTransfer) of the new gNB.
    HandoverRefused(Transfer),
    /// `PATH_SWITCH_REQ`, a [`PathSwitchTransfer`](crate::ngap::PathSwitchTransfer) of the new gNB.
    /// It implies `toBeSwitched` (TS 29.502 §6.1.6.2.4).
    PathSwitch(Transfer),
    /// `PATH_SWITCH_SETUP_FAIL`, a
    /// [`PathNotSwitchedTransfer`](crate::ngap::PathNotSwitchedTransfer) of the new gNB. It
    /// implies `failedToBeSwitched`.
    NoPathSwitch(Transfer),
    /// `PDU_RES_MOD_IND`, a [`ModifyIndicationTransfer`](crate::ngap::ModifyIndicationTransfer).
    MoveTunnel(Transfer),
}

/// What a gNB has to do for a session, after `N2SmInfoType`
/// (TS 29.502 §6.1.6.3.12).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToGnb {
    /// `PDU_RES_SETUP_REQ`, a
    /// [`SetupRequestTransfer`](crate::ngap::SetupRequestTransfer).
    SetUp(Transfer),
    /// `PDU_RES_MOD_REQ`, a
    /// [`ModifyRequestTransfer`](crate::ngap::ModifyRequestTransfer).
    Modify(Transfer),
    /// `PDU_RES_REL_CMD`, a
    /// [`ReleaseCommandTransfer`](crate::ngap::ReleaseCommandTransfer).
    Release(Transfer),
    /// `HANDOVER_CMD`, a
    /// [`HandoverCommandTransfer`](crate::ngap::HandoverCommandTransfer) for the old gNB.
    HandOver(Transfer),
    /// `HANDOVER_PREP_FAIL`, a
    /// [`HandoverRefusedTransfer`](crate::ngap::HandoverRefusedTransfer) for the old gNB.
    DoNotHandOver(Transfer),
    /// `PATH_SWITCH_REQ_ACK`, a
    /// [`PathSwitchedTransfer`](crate::ngap::PathSwitchedTransfer) for the new gNB.
    PathSwitched(Transfer),
    /// `PATH_SWITCH_REQ_FAIL`, a
    /// [`PathNotSwitchedTransfer`](crate::ngap::PathNotSwitchedTransfer) for the new gNB.
    PathNotSwitched(Transfer),
    /// `PDU_RES_MOD_CFM`, a [`ModifyConfirmTransfer`](crate::ngap::ModifyConfirmTransfer).
    TunnelMoved(Transfer),
    /// `PDU_RES_MOD_IND_FAIL`, a
    /// [`PathNotSwitchedTransfer`](crate::ngap::PathNotSwitchedTransfer).
    TunnelNotMoved(Transfer),
}

/// Why the SMF or, for [`NotifySmContextStatus`], the AMF refuses, from TS 29.502
/// §6.1.7.3 and TS 29.500 §5.2.7.2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Error {
    /// `N1_SM_ERROR`: the message of the phone cannot be read.
    N1SmError,
    /// `N2_SM_ERROR`: what the gNB said cannot be read.
    N2SmError,
    /// `SNSSAI_DENIED`: the phone may not use this slice.
    SnssaiDenied,
    /// `DNN_DENIED`: the phone may not use this data network.
    DnnDenied,
    /// `PDUTYPE_DENIED`: the phone may not use this type of session.
    PduTypeDenied,
    /// `SSC_DENIED`: the phone may not use this session and service continuity mode.
    SscDenied,
    /// `SUBSCRIPTION_DENIED`: the subscription does not allow the session.
    SubscriptionDenied,
    /// `DNN_NOT_SUPPORTED`: the SMF does not know the data network.
    DnnNotSupported,
    /// `PDUTYPE_NOT_SUPPORTED`: the data network does not have this type of session.
    PduTypeNotSupported,
    /// `SSC_NOT_SUPPORTED`: the same for the mode.
    SscNotSupported,
    /// `CONTEXT_NOT_FOUND`: the one that was asked does not know the session.
    ContextNotFound,
    /// `INSUFFICIENT_RESOURCES_SLICE`: the slice has as many sessions as it may have.
    InsufficientSliceResources,
    /// `INSUFFICIENT_RESOURCES_SLICE_DNN`: for example, no address is free.
    InsufficientResources,
    /// `DNN_CONGESTION`: the SMF has too much to do for this data network.
    DnnCongestion,
    /// `HANDOVER_RESOURCE_ALLOCATION_FAILURE`: the new gNB does not take the session.
    HandoverRefused,
    /// `LATE_OVERLAPPING_REQUEST`: the phone has a session with this number for which the AMF asked
    /// later (TS 29.502 §5.2.3.3.1.2).
    LateOverlappingRequest,
    /// `TIMED_OUT_REQUEST`: the AMF has asked for something else since, so it does not wait for
    /// this any more (TS 29.500 §6.11.2).
    TimedOutRequest,
    /// `UPF_NOT_RESPONDING`
    UpfNotResponding,
    /// `PEER_NOT_RESPONDING`: another function that the SMF needs, such as the UDM.
    PeerNotResponding,
    /// `SYSTEM_FAILURE`
    SystemFailure,
}
