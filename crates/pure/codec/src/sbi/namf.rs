//! `Namf_Communication`, with which an SMF sends messages to a phone and its gNB on
//! its own (TS 29.518 §5.2.2.3.1), such as the one that accepts a session.
//!
//! The AMF puts the message of the SMF in one of its own, protects that, and chooses
//! the NGAP message. What phone and gNB answer comes to the SMF in an
//! [`UpdateSmContext`](super::nsmf::UpdateSmContext).

use rusty_core_node::HideKeys;
use rusty_core_types::{PduSessionId, Snssai, Supi};
use serde::{Deserialize, Serialize};

use super::{Operation, Request, Response, ResponseTo, nsmf::ToGnb};
use crate::nas::NasContainer;

/// A message of this service, in either direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// Has something for a phone or its gNB.
    N1N2MessageTransfer(Request<N1N2MessageTransfer>),
    /// Answers [`Message::N1N2MessageTransfer`].
    N1N2MessageTransferResponse(ResponseTo<N1N2MessageTransfer>),
}

impl HideKeys for Message {
    /// These messages carry no keys.
    fn without_keys(&self) -> Self {
        // Without `..`, so that a new field has to be considered here.
        match self {
            Self::N1N2MessageTransfer(Request {
                id: _,
                operation:
                    N1N2MessageTransfer {
                        supi: _,
                        session: _,
                        slice: _,
                        nas: _,
                        gnb: _,
                        skip_if_idle: _,
                    },
            })
            | Self::N1N2MessageTransferResponse(Response {
                id: _,
                result: Ok(_) | Err(_),
            }) => self.clone(),
        }
    }
}

/// Has something about a session for a phone, for its gNB or for both:
/// `POST /ue-contexts/{ueContextId}/n1-n2-messages` with
/// `N1N2MessageTransferReqData` (TS 29.518 §6.1.6.2.18).
///
/// The AMF never pages a phone, so what is about paging is not here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct N1N2MessageTransfer {
    /// The phone.
    pub supi: Supi,
    /// The session.
    pub session: PduSessionId,
    /// Its slice, which the gNB has to know to set the session up.
    pub slice: Snssai,
    /// A message for the phone.
    pub nas: Option<NasContainer>,
    /// What the gNB has to do. If both are there, the gNB passes the message on.
    pub gnb: Option<ToGnb>,
    /// `skipInd`: a phone that is not connected does not need the message. An SMF says
    /// so when it releases a session (TS 23.502 §4.3.4.2, step 3b).
    pub skip_if_idle: bool,
}

impl Operation for N1N2MessageTransfer {
    type Output = Transferred;
    type Error = Error;
}

/// What the AMF did, after `N1N2MessageTransferCause` (TS 29.518 §6.1.6.3.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Transferred {
    /// `N1_N2_TRANSFER_INITIATED`: it sent everything. This does not say that the phone
    /// or the gNB got it.
    Initiated,
    /// `N1_MSG_NOT_TRANSFERRED`: the phone is not connected, and the message was one to
    /// skip then.
    Skipped,
}

/// Why the AMF sent nothing, from TS 29.518 §6.1.7.3 and TS 29.500 §5.2.7.2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Error {
    /// `CONTEXT_NOT_FOUND`: the AMF does not know the phone or, which the specification
    /// leaves open, no session of the phone with this number.
    ContextNotFound,
    /// `INVALID_SM_CONTEXT`: another SMF serves the session with this number. The one that
    /// asks has to forget its own, without telling the AMF (§5.2.2.3.1.2).
    InvalidSmContext,
    /// `TEMPORARY_REJECT_REGISTRATION_ONGOING`: the phone is registering. The SMF may
    /// try again later.
    RegistrationOngoing,
    /// `UE_IN_CM_IDLE_STATE`: the phone is not connected, so no gNB has anything to
    /// release.
    UeInCmIdle,
    /// `UE_NOT_REACHABLE`: the phone is not connected.
    UeNotReachable,
    /// `MANDATORY_IE_MISSING`: there is nothing to send.
    MandatoryIeMissing,
    /// `INSUFFICIENT_RESOURCES`: too much waits for the phone already, or it needs new keys
    /// and did not get them. The SMF may try again later.
    InsufficientResources,
    /// `SYSTEM_FAILURE`: for example, the message is too long.
    SystemFailure,
}
