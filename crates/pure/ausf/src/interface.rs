//! What goes into and comes out of the state machine.

use rusty_core_codec::sbi::{
    RequestId,
    nausf::{self, AuthCtxId},
    nudm,
};
use rusty_core_node::HideKeys;
use serde::{Deserialize, Serialize};

/// What the AUSF and its peers send each other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// To or from an AMF.
    Nausf(nausf::Message),
    /// To or from the UDM.
    Nudm(nudm::Message),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::Nausf(message) => Self::Nausf(message.without_keys()),
            Self::Nudm(message) => Self::Nudm(message.without_keys()),
        }
    }
}

impl From<nausf::Message> for Message {
    fn from(message: nausf::Message) -> Self {
        Self::Nausf(message)
    }
}

impl From<nudm::Message> for Message {
    fn from(message: nudm::Message) -> Self {
        Self::Nudm(message)
    }
}

/// What a timer of the AUSF is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// The UDM did not answer this request.
    UdmSilent(RequestId),
    /// Nobody confirmed this authentication.
    ChallengeExpired(AuthCtxId),
}

/// What the AUSF reports about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub enum Event {
    /// It passed a challenge on and waits for the answer.
    ChallengeSent(AuthCtxId),
    /// The phone gave the right answer.
    Authenticated(AuthCtxId),
    /// The phone gave a wrong answer or none.
    NotAuthenticated(AuthCtxId),
    /// It gave up on an authentication, because nobody confirmed it in time or
    /// because the same phone started a new one in the same network.
    Abandoned(AuthCtxId),
    /// It refused a request.
    Refused(nausf::Error),
    /// The UDM did not record a result.
    NotRecorded(nudm::Error),
    /// It dropped a message that it does not expect, such as an answer that came
    /// too late.
    Ignored,
}
