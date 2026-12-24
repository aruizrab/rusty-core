//! What goes into and comes out of the state machine.

use rusty_core_codec::pfcp::{
    Cause, DecodeError, EncodeError, FailedRuleId, Seid,
    delivery::{Datagram, Failure, Unanswered},
};
use rusty_core_node::{HideKeys, NodeId};
use serde::{Deserialize, Serialize};

/// What the UPF and its peers send each other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// One PFCP message, to or from an SMF.
    N4(Datagram),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::N4(datagram) => Self::N4(datagram.without_keys()),
        }
    }
}

impl From<Datagram> for Message {
    fn from(datagram: Datagram) -> Self {
        Self::N4(datagram)
    }
}

/// What a timer of the UPF is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// An SMF did not answer a request.
    Unanswered(Unanswered),
    /// It is time to ask this SMF whether it still works.
    Heartbeat(NodeId),
}

impl From<Unanswered> for Timer {
    fn from(timer: Unanswered) -> Self {
        Self::Unanswered(timer)
    }
}

/// Why an association ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The SMF released it.
    Released,
    /// The SMF set up a new one in its place.
    Replaced,
    /// The SMF restarted.
    Restarted,
    /// The SMF does not answer as it should.
    Failed(Failure),
}

/// What the UPF reports about itself. It names a session by the identifier that it gave
/// it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// An SMF set up an association.
    Associated(NodeId),
    /// An association ended, and all its sessions with it.
    AssociationEnded {
        /// The SMF.
        smf: NodeId,
        /// Why.
        reason: End,
        /// How many sessions were deleted.
        sessions: usize,
    },
    /// It created a session.
    SessionEstablished(Seid),
    /// It changed a session.
    SessionModified(Seid),
    /// It deleted a session.
    SessionDeleted(Seid),
    /// It refused a request, and changed nothing.
    Refused {
        /// Why.
        cause: Cause,
        /// The rule that is the reason.
        rule: Option<FailedRuleId>,
    },
    /// A request cannot be read. It was answered if the specification asks for that.
    Unreadable(DecodeError),
    /// A message was dropped, because the UPF does not handle its kind or did not wait
    /// for it.
    Ignored,
    /// The UPF made a message that cannot be encoded, and did not send it.
    NotSent(EncodeError),
}
