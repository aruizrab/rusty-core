//! What the policy control function (PCF) is asked, and what it tells when the policy changes: by the
//! SMF about a data session, with `Npcf_SMPolicyControl` (TS 29.512), and by the AMF about a phone,
//! with `Npcf_AMPolicyControl` (TS 29.507).

use alloc::{sync::Arc, vec::Vec};

use core::time::Duration;

use rusty_core_node::HideKeys;
use rusty_core_types::{Dnn, Guami, PduSessionId, Plmn, Snssai, Supi};
use serde::{Deserialize, Serialize};

use super::{
    Operation, RecoveryTime, Request, Response, ResponseTo, nsmf::SmContextRef, nudm::DefaultQos,
};
use crate::session::{Ambr, FlowRates, PacketsOf, SessionType};

/// A message of these services, in either direction.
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
    /// Says how much a session used.
    UpdateSmPolicy(Request<UpdateSmPolicy>),
    /// Answers [`Message::UpdateSmPolicy`].
    UpdateSmPolicyResponse(ResponseTo<UpdateSmPolicy>),
    /// Says that the session is gone.
    DeleteSmPolicy(Request<DeleteSmPolicy>),
    /// Answers [`Message::DeleteSmPolicy`].
    DeleteSmPolicyResponse(ResponseTo<DeleteSmPolicy>),
    /// Asks what a phone may do.
    CreateAmPolicy(Request<CreateAmPolicy>),
    /// Answers [`Message::CreateAmPolicy`].
    CreateAmPolicyResponse(ResponseTo<CreateAmPolicy>),
    /// Tells the AMF that this changed.
    UpdateAmPolicy(Request<UpdateAmPolicy>),
    /// Answers [`Message::UpdateAmPolicy`].
    UpdateAmPolicyResponse(ResponseTo<UpdateAmPolicy>),
    /// Says that the phone is gone.
    DeleteAmPolicy(Request<DeleteAmPolicy>),
    /// Answers [`Message::DeleteAmPolicy`].
    DeleteAmPolicyResponse(ResponseTo<DeleteAmPolicy>),
}

tells_overload! {
    answers: CreateSmPolicyResponse UpdateSmPolicyResponse UpdateNotifyResponse DeleteSmPolicyResponse CreateAmPolicyResponse UpdateAmPolicyResponse DeleteAmPolicyResponse;
    others: CreateSmPolicy UpdateSmPolicy UpdateNotify DeleteSmPolicy CreateAmPolicy UpdateAmPolicy DeleteAmPolicy;
}

impl HideKeys for Message {
    /// These messages carry no keys.
    #[expect(clippy::too_many_lines, reason = "it only names each field")]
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
                overload: _,
                result:
                    Ok(SmPolicy {
                        reference: _,
                        decision: _,
                        is_stopped: _,
                        monitoring:
                            None
                            | Some(Monitoring {
                                key: _,
                                threshold: _,
                                number: _,
                            }),
                        flows: _,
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
                        is_stopped: _,
                        counting: _,
                        flows: _,
                    },
            })
            | Self::UpdateNotifyResponse(Response {
                id: _,
                overload: _,
                result: _,
            })
            | Self::UpdateSmPolicy(Request {
                id: _,
                operation: UpdateSmPolicy { policy: _, used: _ },
            })
            | Self::UpdateSmPolicyResponse(Response {
                id: _,
                result: Ok(Counting { monitoring: _ }) | Err(_),
                overload: _,
            })
            | Self::DeleteSmPolicy(Request {
                id: _,
                operation: DeleteSmPolicy { policy: _, used: _ },
            })
            | Self::DeleteSmPolicyResponse(Response {
                id: _,
                overload: _,
                result: _,
            })
            | Self::CreateAmPolicy(Request {
                id: _,
                operation:
                    CreateAmPolicy {
                        supi: _,
                        plmn: _,
                        guami: _,
                        allowed_slices: _,
                        ue_ambr: _,
                        originated: _,
                        recovery_time: _,
                    },
            })
            | Self::CreateAmPolicyResponse(Response {
                id: _,
                overload: _,
                result:
                    Ok(AmPolicy {
                        reference: _,
                        ue_ambr: _,
                    })
                    | Err(_),
            })
            | Self::UpdateAmPolicy(Request {
                id: _,
                operation:
                    UpdateAmPolicy {
                        policy: _,
                        ue_ambr: _,
                    },
            })
            | Self::UpdateAmPolicyResponse(Response {
                id: _,
                overload: _,
                result: Ok(()) | Err(_),
            })
            | Self::DeleteAmPolicy(Request {
                id: _,
                operation: DeleteAmPolicy { policy: _ },
            })
            | Self::DeleteAmPolicyResponse(Response {
                id: _,
                overload: _,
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

/// Gives some packets of a session a flow of their own, with a `PccRule` and the `QosData` that it
/// refers to (TS 29.512 §5.6.2.6 and §5.6.2.8).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FlowRule {
    /// `pccRuleId`: names the rule, also when something else in it changes. No two rules of a session
    /// have the same.
    pub id: Arc<str>,
    /// `flowInfos`: the packets, which are those that one of these describes.
    pub packets: Vec<PacketsOf>,
    /// `5qi`, `arp` and `priorityLevel`: how the flow is treated.
    pub qos: DefaultQos,
    /// `gbrUl`, `gbrDl`, `maxbrUl` and `maxbrDl`: what it may send, if it has a guaranteed rate.
    pub rates: Option<FlowRates>,
    /// `qnc`: whether the gNB says when it cannot keep the guaranteed rate, and when it can again
    /// (TS 23.501 §5.7.2.4).
    pub notifies: bool,
}

/// The answer to a [`CreateSmPolicy`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmPolicy {
    /// Its name from now on.
    pub reference: SmPolicyRef,
    /// What the session may do.
    pub decision: SessionRule,
    /// `flowStatus`: whether nothing may pass, in no direction (TS 29.512 §5.6.2.10).
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_stopped: bool,
    /// How the usage of the whole session is counted. If absent, nobody counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitoring: Option<Monitoring>,
    /// `pccRules`: what gets a flow of its own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flows: Vec<FlowRule>,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference"
)]
const fn is_false(it: &bool) -> bool {
    !*it
}

/// A `UsageMonitoringData` for a whole session (TS 29.512 §5.6.2.12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Monitoring {
    /// `umId`: names what is counted together. With another one, the SMF reports what was used until
    /// then under the old one, and starts anew.
    pub key: u32,
    /// `volumeThreshold`: the SMF reports each time that so many octets were used, in both directions
    /// together, and at the end. With 0, only at the end.
    pub threshold: u64,
    /// A later decision of the PCF about a session has a higher number. A notice and the answer to a report
    /// can overtake each other, and only this says which of them counts. The specification has nothing for that.
    pub number: u64,
}

/// How the usage of a session is counted from now on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counting {
    /// Like [`SmPolicy::monitoring`]. What was used under the same key since the last report counts for
    /// the threshold.
    pub monitoring: Option<Monitoring>,
}

/// How many octets a session used since the last report, an `AccuUsageReport` (TS 29.512 §5.6.2.18).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Used {
    /// `refUmIds`: the [`Monitoring::key`].
    pub key: u32,
    /// `volUsageUplink`: from the phone.
    pub uplink: u64,
    /// `volUsageDownlink`: to the phone.
    pub downlink: u64,
}

impl Used {
    /// Both directions together. It stops at the highest number.
    #[must_use]
    pub const fn total(self) -> u64 {
        self.uplink.saturating_add(self.downlink)
    }
}

/// Says what a session may do from now on: `POST {notificationUri}/update` with
/// `SmPolicyNotification` (TS 29.512 §4.2.3.2).
///
/// A PCF counts all its notices up in [`Request::id`], so that an SMF or AMF can tell which one is newer if
/// they arrive in another order. The specification has nothing for that.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateNotify {
    /// `resourceUri`: what this is about.
    pub policy: SmPolicyRef,
    /// The name that the SMF gave the session.
    pub context: SmContextRef,
    /// All of it, not only what changed.
    pub decision: SessionRule,
    /// Like [`SmPolicy::is_stopped`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_stopped: bool,
    /// If absent, the usage is counted as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counting: Option<Counting>,
    /// `pccRules`: what gets a flow of its own from now on. All of them, too: a rule that is not here
    /// ends. The specification has only those that changed, but one lost message would then count
    /// for good.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flows: Vec<FlowRule>,
}

impl Operation for UpdateNotify {
    /// The SMF does this now, or once the session allows it.
    type Output = ();
    type Error = Error;
}

/// Says how much a session used: `POST /sm-policies/{smPolicyId}/update` with `accuUsageReports` and
/// the trigger `US_RE` (TS 29.512 §4.2.4.10). It follows when a threshold is reached, and when the PCF
/// does not want the usage counted any more, for the rest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSmPolicy {
    /// What this is about.
    pub policy: SmPolicyRef,
    /// `accuUsageReports`: since the last report, one for each key.
    pub used: Vec<Used>,
}

impl Operation for UpdateSmPolicy {
    /// The next threshold. The specification lets the PCF also change its decision here. This one
    /// sends an [`UpdateNotify`] for that, so that there is one order of all decisions.
    type Output = Counting;
    type Error = Error;
}

/// Says that a session is gone: `POST /sm-policies/{smPolicyId}/delete` (TS 29.512 §4.2.5.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteSmPolicy {
    /// What the PCF can forget.
    pub policy: SmPolicyRef,
    /// `accuUsageReports`: what was used since the last report (TS 29.512 §4.2.5.3), if that was
    /// counted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used: Vec<Used>,
}

impl Operation for DeleteSmPolicy {
    type Output = ();
    type Error = Error;
}

/// Names what the PCF knows about one phone, the `{polAssoId}` in its URI (TS 29.507 §5.3.3.2). The
/// PCF chooses it, and to the AMF it means nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AmPolicyRef {
    /// The phone.
    pub supi: Supi,
    /// Tells it from earlier registrations of the phone.
    pub number: u64,
}

/// Asks what a phone may do that registers: `POST /policies` with `PolicyAssociationRequest`
/// (TS 29.507 §4.2.2.1 and §5.6.2.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAmPolicy {
    /// The phone.
    pub supi: Supi,
    /// `servingPlmn`: the network where the phone is.
    pub plmn: Plmn,
    /// The AMF.
    pub guami: Guami,
    /// `allowedSnssais`: the slices that the phone gets.
    pub allowed_slices: Vec<Snssai>,
    /// `ueAmbr`: the most that all its sessions may use together, after its subscription.
    pub ue_ambr: Option<Ambr>,
    /// When it asked, counted from the start of the run, as in a [`CreateSmPolicy`]. The
    /// specification has this only there.
    pub originated: Duration,
    /// When the AMF started. The specification has it in the header `3gpp-Sbi-Binding`.
    pub recovery_time: RecoveryTime,
}

impl Operation for CreateAmPolicy {
    type Output = AmPolicy;
    type Error = AmError;
}

/// The answer to a [`CreateAmPolicy`] (TS 29.507 §5.6.2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmPolicy {
    /// Its name from now on.
    pub reference: AmPolicyRef,
    /// `ueAmbr`: what counts instead of the subscription. It is only there if the AMF named what the
    /// subscription says.
    pub ue_ambr: Option<Ambr>,
}

/// Says what a phone may do from now on: `POST {notificationUri}/update` with `PolicyUpdate`
/// (TS 29.507 §4.2.4.2 and §5.6.2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAmPolicy {
    /// `resourceUri`: what this is about.
    pub policy: AmPolicyRef,
    /// `ueAmbr`: the most that all its sessions may use together.
    pub ue_ambr: Option<Ambr>,
}

impl Operation for UpdateAmPolicy {
    /// The AMF does this now, or once the phone is connected.
    type Output = ();
    type Error = AmError;
}

/// Says that a phone is not registered any more: `DELETE /policies/{polAssoId}` (TS 29.507
/// §4.2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteAmPolicy {
    /// What the PCF can forget.
    pub policy: AmPolicyRef,
}

impl Operation for DeleteAmPolicy {
    type Output = ();
    type Error = AmError;
}

/// Why the PCF or, for an [`UpdateAmPolicy`], the AMF refuses, from TS 29.507 §5.7.3 and TS 29.500
/// §5.2.7.2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AmError {
    /// `USER_UNKNOWN`: the PCF does not know the phone.
    UserUnknown,
    /// `ERROR_REQUEST_PARAMETERS`: the PCF cannot decide with what it was told.
    ErrorRequestParameters,
    /// `POLICY_ASSOCIATION_NOT_FOUND`: the PCF knows no such phone, or not any more.
    PolicyAssociationNotFound,
    /// The PCF knows a newer request about the phone. The specification has this error only for
    /// sessions, as [`Error::LateOverlappingRequest`].
    LateOverlappingRequest,
    /// `RESOURCE_CONTEXT_NOT_FOUND`: the AMF does not.
    ResourceContextNotFound,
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
