//! `Nnsacf_NSAC`, with which the AMF and the SMF ask the NSACF whether a slice has room for a
//! phone or a data session, and say when one is gone (TS 29.536 §5.2).

use alloc::vec::Vec;

use rusty_core_node::HideKeys;
use rusty_core_types::{PduSessionId, Snssai, Supi};
use serde::{Deserialize, Serialize};

use super::{Operation, RecoveryTime, Request, Response, ResponseTo};

/// A message of this service, in either direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// Says into which slices a phone goes and which it leaves.
    UpdatePhones(Request<UpdatePhones>),
    /// Answers [`Message::UpdatePhones`].
    UpdatePhonesResponse(ResponseTo<UpdatePhones>),
    /// Says that a data session begins or ends.
    UpdateSessions(Request<UpdateSessions>),
    /// Answers [`Message::UpdateSessions`].
    UpdateSessionsResponse(ResponseTo<UpdateSessions>),
}

tells_overload! {
    answers: UpdatePhonesResponse UpdateSessionsResponse;
    others: UpdatePhones UpdateSessions;
}

impl HideKeys for Message {
    /// These messages carry no keys.
    fn without_keys(&self) -> Self {
        // Without `..`, so that a new field has to be considered here.
        match self {
            Self::UpdatePhones(Request {
                id: _,
                operation:
                    UpdatePhones {
                        supi: _,
                        slices: _,
                        recovery_time: _,
                    },
            })
            | Self::UpdateSessions(Request {
                id: _,
                operation:
                    UpdateSessions {
                        supi: _,
                        session: _,
                        slice: _,
                        change: _,
                        recovery_time: _,
                    },
            })
            | Self::UpdatePhonesResponse(Response {
                id: _,
                overload: _,
                result: Ok(_) | Err(_),
            })
            | Self::UpdateSessionsResponse(Response {
                id: _,
                overload: _,
                result: Ok(_) | Err(_),
            }) => self.clone(),
        }
    }
}

/// Changes in which slices a phone counts: `POST /slices/ues` (TS 29.536 §5.2.2.2.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePhones {
    /// The phone.
    pub supi: Supi,
    /// What happens in which slice, at least one.
    pub slices: Vec<(Snssai, Change)>,
    /// When the sender started. What a former life of it had counts no more (TS 23.527 §6.4.2).
    pub recovery_time: RecoveryTime,
}

impl Operation for UpdatePhones {
    /// The slices that have no room, in the order of the request. The phone does not count there.
    type Output = Vec<(Snssai, Refusal)>;
    type Error = Error;
}

/// Changes whether a data session counts in its slice: `POST /slices/pdus` (TS 29.536
/// §5.2.2.4.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSessions {
    /// The phone.
    pub supi: Supi,
    /// Its session.
    pub session: PduSessionId,
    /// The slice of the session.
    pub slice: Snssai,
    /// What happens.
    pub change: Change,
    /// When the sender started. What a former life of it had counts no more (TS 23.527 §6.4.2).
    pub recovery_time: RecoveryTime,
}

impl Operation for UpdateSessions {
    /// Why the session does not count, if there is no room for it.
    type Output = Option<Refusal>;
    type Error = Error;
}

/// What happens in a slice, `AcuFlag` (TS 29.536 §6.1.6.3.4). It has no value here for another access.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Change {
    /// `INCREASE`: one more wants in.
    Enter,
    /// `DECREASE`: one is gone.
    Leave,
}

/// Why something does not count in a slice, `AcuFailureReason` (TS 29.536 §6.1.6.3.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Refusal {
    /// `SLICE_NOT_FOUND`: the slice has no limit.
    UnknownSlice,
    /// `EXCEED_MAX_UE_NUM`: it has as many phones as it may have.
    TooManyPhones,
    /// `EXCEED_MAX_PDU_NUM`: it has as many data sessions as it may have.
    TooManySessions,
}

/// Why the NSACF does not do what it is asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Error {
    /// The request is from a former life of its sender.
    SystemFailure,
}
