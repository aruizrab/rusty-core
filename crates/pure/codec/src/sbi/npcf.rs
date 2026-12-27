//! What the SMF asks the policy control function about a data session, and what that tells the
//! SMF when the policy changes: `Npcf_SMPolicyControl` (TS 29.512).

use core::time::Duration;

use rusty_core_node::HideKeys;
use rusty_core_types::{Dnn, PduSessionId, Plmn, Snssai, Supi};
use serde::{Deserialize, Serialize};

use super::{
    Operation, RecoveryTime, Request, Response, ResponseTo, nsmf::SmContextRef, nudm::DefaultQos,
};
use crate::session::{Ambr, SessionType};

/// A message of this service, in either direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// Asks what a new session may do.
    CreateSmPolicy(Request<CreateSmPolicy>),
    /// Answers [`Message::CreateSmPolicy`].
    CreateSmPolicyResponse(ResponseTo<CreateSmPolicy>),
    /// Tells the SMF that this changed.
    UpdateNotify(Request<UpdateNotify>),
    /// Answers [`Message::UpdateNotify`].
    UpdateNotifyResponse(ResponseTo<UpdateNotify>),
    /// Says that the session is gone.
    DeleteSmPolicy(Request<DeleteSmPolicy>),
    /// Answers [`Message::DeleteSmPolicy`].
    DeleteSmPolicyResponse(ResponseTo<DeleteSmPolicy>),
}

impl HideKeys for Message {
    /// These messages carry no keys.
    fn without_keys(&self) -> Self {
        // Without `..`, so that a new field has to be considered here.
        match self {
            Self::CreateSmPolicy(Request {
                id: _,
                operation:
                    CreateSmPolicy {
                        supi: _,
                        session: _,
                        session_type: _,
                        slice: _,
                        dnn: _,
                        plmn: _,
                        subscribed: _,
                        notify: _,
                        originated: _,
                        recovery_time: _,
                    },
            })
            | Self::CreateSmPolicyResponse(Response {
                id: _,
                result:
                    Ok(SmPolicy {
                        reference: _,
                        decision: _,
                    })
                    | Err(_),
            })
            | Self::UpdateNotify(Request {
                id: _,
                operation:
                    UpdateNotify {
                        policy: _,
                        context: _,
                        decision: _,
                    },
            })
            | Self::UpdateNotifyResponse(Response {
                id: _,
                result: Ok(()) | Err(_),
            })
            | Self::DeleteSmPolicy(Request {
                id: _,
                operation: DeleteSmPolicy { policy: _ },
            })
            | Self::DeleteSmPolicyResponse(Response {
                id: _,
                result: Ok(()) | Err(_),
            }) => self.clone(),
        }
    }
}

/// Names what the PCF knows about one session, the `{smPolicyId}` in its URI (TS 29.512
/// §5.3.3.2). The PCF chooses it, and to the SMF it means nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SmPolicyRef {
    /// The phone.
    pub supi: Supi,
    /// Its session.
    pub session: PduSessionId,
    /// Tells it from earlier sessions with the same number.
    pub number: u64,
}

/// What a session may do, of the session rule in an `SmPolicyDecision` (TS 29.512 §5.6.2.4 and
/// §5.6.2.7). The same form says what the subscription allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionRule {
    /// `authSessAmbr`: the most that it may use.
    pub ambr: Ambr,
    /// `authDefQos`: how its first flow is treated.
    pub default_qos: DefaultQos,
}

/// Asks what a new session may do: `POST /sm-policies` with `SmPolicyContextData` (TS 29.512
/// §4.2.2.2 and §5.6.2.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSmPolicy {
    /// The phone.
    pub supi: Supi,
    /// Its session.
    pub session: PduSessionId,
    /// What it carries.
    pub session_type: SessionType,
    /// `sliceInfo`: its slice.
    pub slice: Snssai,
    /// Its data network.
    pub dnn: Dnn,
    /// `servingNetwork`: the network where the phone is.
    pub plmn: Plmn,
    /// `subsSessAmbr` and `subsDefQos`: what it gets without a PCF.
    pub subscribed: SessionRule,
    /// `notificationUri`: how the SMF wants the session to be named in an [`UpdateNotify`].
    pub notify: SmContextRef,
    /// `3gpp-Sbi-Origination-Timestamp`: when it asked, counted from the start of the run. An AMF
    /// sets it in the standard (TS 29.512 §4.2.7.1), but the one here does not.
    pub originated: Duration,
    /// `recoveryTime`: when the SMF started. A new one does not know the sessions of its former
    /// life any more (TS 29.512 §4.2.2.16).
    pub recovery_time: RecoveryTime,
}

impl Operation for CreateSmPolicy {
    type Output = SmPolicy;
    type Error = Error;
}

/// The answer to a [`CreateSmPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmPolicy {
    /// Its name from now on.
    pub reference: SmPolicyRef,
    /// What the session may do.
    pub decision: SessionRule,
}

/// Says what a session may do from now on: `POST {notificationUri}/update` with
/// `SmPolicyNotification` (TS 29.512 §4.2.3.2).
///
/// A PCF counts its notices up in [`Request::id`], so that an SMF can tell which one is newer if
/// they arrive in another order. The specification has nothing for that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateNotify {
    /// `resourceUri`: what this is about.
    pub policy: SmPolicyRef,
    /// The name that the SMF gave the session.
    pub context: SmContextRef,
    /// All of it, not only what changed.
    pub decision: SessionRule,
}

impl Operation for UpdateNotify {
    /// The SMF does this now, or once the session allows it.
    type Output = ();
    type Error = Error;
}

/// Says that a session is gone: `POST /sm-policies/{smPolicyId}/delete` (TS 29.512 §4.2.5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteSmPolicy {
    /// What the PCF can forget.
    pub policy: SmPolicyRef,
}

impl Operation for DeleteSmPolicy {
    type Output = ();
    type Error = Error;
}

/// Why the PCF or, for an [`UpdateNotify`], the SMF refuses, from TS 29.512 §5.7.3 and TS 29.500
/// §5.2.7.2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Error {
    /// `USER_UNKNOWN`: the PCF does not know the phone.
    UserUnknown,
    /// `ERROR_INITIAL_PARAMETERS`: the PCF cannot decide with what it was told.
    ErrorInitialParameters,
    /// `POLICY_CONTEXT_DENIED`: the operator does not want this session.
    PolicyContextDenied,
    /// `LATE_OVERLAPPING_REQUEST`: the phone has a newer session with this number.
    LateOverlappingRequest,
    /// `RULE_PERMANENT_ERROR`: the SMF cannot do what the PCF wants.
    RulePermanentError,
    /// `POLICY_ASSOCIATION_NOT_FOUND`: the PCF does not know this policy, or not any more. The
    /// specification names it for a change that the SMF asks for. Here it also answers a
    /// [`DeleteSmPolicy`], for which it names nothing.
    PolicyAssociationNotFound,
    /// `RESOURCE_CONTEXT_NOT_FOUND`: the SMF does not have the session that an [`UpdateNotify`] is
    /// about, or not any more.
    ResourceContextNotFound,
}
