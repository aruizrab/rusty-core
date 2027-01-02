//! What goes into and comes out of the state machine.

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::net::Ipv4Addr;

use rusty_core_codec::{
    nas::sm::SmCause,
    ngap,
    pfcp::{
        Cause, CreateFar, CreatePdr, CreateQer, CreateUrr, CreatedPdr, DecodeError, EncodeError,
        FailedRuleId, NodeReportRequest, PdnType, Seid, SessionReportRequest,
        delivery::{Datagram, Failure, Unanswered},
    },
    sbi::{
        RequestId, namf, nnsacf, npcf,
        nsmf::{self, SmContextRef},
        nudm,
    },
    session::{Ambr, FiveQi, FlowRates, PriorityLevel, Protected, TrafficProtection},
};
use rusty_core_node::{HideKeys, NodeId};
use rusty_core_types::{PduSessionId, Qfi, Supi};
use serde::{Deserialize, Serialize};

use crate::{NoUpf, UpfReason};

/// What an operator tells the SMF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    /// End a data session (TS 23.502 §4.3.4.2, step 1e). If it is still being set up, it is
    /// refused.
    ReleaseSession {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
        /// Why. It decides whether the phone may ask for another one. TS 24.501 §6.3.3.2
        /// lists the usual causes.
        cause: SmCause,
    },
}

/// What the SMF and its peers send each other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// To the SMF, from whoever operates it.
    Command(Command),
    /// To the SMF, from whoever runs it: it gets more messages than it can handle, or not any more.
    Overloaded(bool),
    /// One PFCP message, to or from a UPF.
    N4(Datagram),
    /// An AMF opens, changes or closes a data session, or the SMF says that one is gone.
    Nsmf(nsmf::Message),
    /// The SMF has something for a phone or its gNB.
    Namf(namf::Message),
    /// The SMF asks the PCF about a session, or the PCF says what changed.
    Npcf(npcf::Message),
    /// The SMF asks the UDM about a phone.
    Nudm(nudm::Message),
    /// The SMF asks the NSACF whether a slice has room for a data session.
    Nnsacf(nnsacf::Message),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            // Carries no key.
            Self::Command(Command::ReleaseSession {
                supi: _,
                session: _,
                cause: _,
            })
            | Self::Overloaded(_) => self.clone(),
            Self::N4(datagram) => Self::N4(datagram.without_keys()),
            Self::Nsmf(message) => Self::Nsmf(message.without_keys()),
            Self::Namf(message) => Self::Namf(message.without_keys()),
            Self::Npcf(message) => Self::Npcf(message.without_keys()),
            Self::Nudm(message) => Self::Nudm(message.without_keys()),
            Self::Nnsacf(message) => Self::Nnsacf(message.without_keys()),
        }
    }
}

impl From<Command> for Message {
    fn from(command: Command) -> Self {
        Self::Command(command)
    }
}

impl From<Datagram> for Message {
    fn from(datagram: Datagram) -> Self {
        Self::N4(datagram)
    }
}

impl From<nsmf::Message> for Message {
    fn from(message: nsmf::Message) -> Self {
        Self::Nsmf(message)
    }
}

impl From<namf::Message> for Message {
    fn from(message: namf::Message) -> Self {
        Self::Namf(message)
    }
}

impl From<npcf::Message> for Message {
    fn from(message: npcf::Message) -> Self {
        Self::Npcf(message)
    }
}

impl From<nudm::Message> for Message {
    fn from(message: nudm::Message) -> Self {
        Self::Nudm(message)
    }
}

impl From<nnsacf::Message> for Message {
    fn from(message: nnsacf::Message) -> Self {
        Self::Nnsacf(message)
    }
}

/// Why a data session did not change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ChangeFailure {
    /// The gNB refused, for this reason if it can be read.
    Gnb(Option<ngap::Cause>),
    /// The phone refused.
    Phone(SmCause),
    /// The phone or the gNB did not answer. The SMF tries again when the phone was away, or
    /// when the PCF decides anew.
    Silence,
}

/// What a timer of the SMF is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// A UPF did not answer a request.
    Unanswered(Unanswered),
    /// It is time to ask this UPF whether it still works.
    Heartbeat(NodeId),
    /// It is time to try again to set up the association with this UPF.
    Associate(NodeId),
    /// It is time to ask the UPF again to delete this session.
    DeleteAgain(Seid),
    /// The UPF has deleted this session, but still sends reports about it.
    LastReports(Seid),
    /// Something about this data session takes too long, or has to be tried again.
    DataSession(SmContextRef),
    /// A tunnel from the old gNB of this data session to the new one takes too long, or is not needed any
    /// more.
    Relay(SmContextRef),
    /// Somebody has to answer this request, or gets it again.
    Repeat(RequestId),
}

impl From<Unanswered> for Timer {
    fn from(timer: Unanswered) -> Self {
        Self::Unanswered(timer)
    }
}

/// The rules of a new session in a UPF.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewSession {
    /// What the data session carries.
    pub pdn_type: PdnType,
    /// Packet detection rules, at least one. The UPF has to choose their tunnels.
    pub pdrs: Vec<CreatePdr>,
    /// Forwarding action rules, at least one.
    pub fars: Vec<CreateFar>,
    /// Rules for quality of service.
    pub qers: Vec<CreateQer>,
    /// Usage reporting rules.
    pub urrs: Vec<CreateUrr>,
    /// Whether the UPF says when nothing came for as long as
    /// [`Config::inactivity_timer`](crate::Config::inactivity_timer) says. Of several UPFs, only the one at the gNB does.
    pub is_watched: bool,
}

/// Something that a UPF is asked to do with a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Operation {
    /// Create it.
    Establish,
    /// Change it.
    Modify,
    /// Delete it.
    Delete,
}

/// Why nothing was sent to a UPF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotSent {
    /// There is no association with it, or it is ending.
    NotAssociated,
    /// The SMF does not know the session.
    UnknownSession,
    /// The session has another request under way, or is about to be deleted. Changes
    /// that pass each other on the way would leave rules that nobody intended.
    Busy,
    /// The request cannot be encoded.
    Invalid(EncodeError),
}

/// What ended an association that the SMF did not want to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Loss {
    /// The UPF restarted.
    Restarted,
    /// The UPF says that it has no association with the SMF.
    Forgotten,
    /// A request has no usable answer, so the SMF does not know any more what the UPF
    /// has.
    Failed(Failure),
}

/// Why the packets that a phone left behind in a handover do not follow it through the UPF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum NotForwarded {
    /// The UPF still works on the tunnel of the handover before, or cannot be asked.
    Busy,
    /// The UPF did not make the tunnel in time.
    TooSlow,
    /// The UPF refused to make the tunnel.
    Refused,
    /// The new gNB or the UPF named no address that can be used.
    Unusable,
}

/// A flow for some packets of a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OwnFlow {
    /// The name of the rule that asks for it, see [`FlowRule::id`](npcf::FlowRule::id).
    pub name: Arc<str>,
    /// Its number in the session.
    pub flow: Qfi,
    /// How it is treated.
    pub five_qi: FiveQi,
    /// Which flow goes first in a full cell, if it is not what its 5QI says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<PriorityLevel>,
    /// What it may send, if it has a guaranteed rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rates: Option<FlowRates>,
}

/// What the SMF reports about itself.
///
/// A data session is what a phone has. The other events about sessions are about what a
/// UPF has, and name it by the identifier that the SMF gave it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// A phone has a data session, and packets can go both ways.
    DataSessionOpened {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
        /// The address of the phone in the data network.
        address: Ipv4Addr,
        /// Its flows besides the ordinary one.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        flows: Vec<OwnFlow>,
    },
    /// The phone, the gNB and the UPF have what the PCF decided about a data session since it was
    /// set up.
    DataSessionChanged {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
        /// The most that it may use from now on.
        ambr: Ambr,
        /// How its ordinary flow is treated from now on.
        five_qi: FiveQi,
        /// Whether its ordinary flow goes first in a full cell, if it is not what the 5QI says.
        #[serde(skip_serializing_if = "Option::is_none")]
        priority: Option<PriorityLevel>,
        /// The address of the phone in the data network, if there are other flows.
        #[serde(skip_serializing_if = "Option::is_none")]
        address: Option<Ipv4Addr>,
        /// Its other flows from now on.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        flows: Vec<OwnFlow>,
    },
    /// A data session stays as it was, although the PCF wants something else.
    DataSessionNotChanged {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
        /// Why.
        reason: ChangeFailure,
    },
    /// The gNB cannot keep the guaranteed rate of a flow any more, or it can again. The flow stays as it is.
    GuaranteeChanged {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
        /// The name of the flow.
        name: Arc<str>,
        /// Its number.
        flow: Qfi,
        /// Whether the gNB keeps the rate.
        is_kept: bool,
    },
    /// A data session that a phone asked for waits until a UPF that restarted can be used again.
    DataSessionWaits {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
    },
    /// Nothing went through a data session for a while, so it does without a tunnel to a gNB until
    /// there is something to send.
    DataSessionQuiet {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
    },
    /// The SMF chose a UPF for a data session that is being set up. It only says so if it has more
    /// than one UPF.
    UpfChosen {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
        /// The UPF.
        upf: NodeId,
        /// The UPFs between the gNB and that one, beginning at the gNB.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        through: Vec<NodeId>,
        /// Why this one.
        reason: UpfReason,
    },
    /// No UPF can take a data session, so it is refused. It only says so if it has more than one
    /// UPF.
    NoUpf {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
        /// Why.
        reason: NoUpf,
    },
    /// The NSACF did not say whether the slice has room for a data session, so the phone gets it anyway.
    DataSessionNotCounted {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
    },
    /// The UPF counted what a data session used, since it did so last. Only if the PCF wants to know.
    DataUsed {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
        /// Octets from the phone.
        uplink: u64,
        /// Octets to the phone.
        downlink: u64,
    },
    /// A phone does not get a data session.
    DataSessionRefused {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
        /// What the phone is told.
        cause: SmCause,
    },
    /// A data session is gone, or could not be set up and the phone cannot be told.
    DataSessionReleased {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
    },
    /// The SMF should end a data session that it does not have.
    NothingToRelease {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
    },
    /// A phone moves to another gNB, but the packets that are still on their way to the old one do not
    /// follow it through the UPF.
    NotForwarded {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
        /// Why.
        reason: NotForwarded,
    },
    /// A gNB cannot protect the packets of a data session as required, so the session ends.
    CannotProtect {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
    },
    /// A gNB leaves out a protection of a data session that the SMF only prefers.
    LessProtected {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
        /// What the gNB does.
        protected: Protected,
    },
    /// A gNB that took over a data session was told by the old one to protect it in another way than
    /// the SMF wants. The SMF corrects that (TS 33.501 §6.6.1).
    WrongProtection {
        /// The phone.
        supi: Supi,
        /// The session, as the phone numbers it.
        session: PduSessionId,
        /// What the gNB was told, if anything.
        told: Option<TrafficProtection>,
    },
    /// A UPF is ready for sessions.
    Associated(NodeId),
    /// An AMF restarted. The sessions that it had asked for before end.
    PeerRestarted(NodeId),
    /// A UPF refused an association. The SMF tries again later.
    AssociationRefused {
        /// The UPF.
        upf: NodeId,
        /// Why.
        cause: Cause,
    },
    /// An association could not be set up. The SMF tries again later.
    NotAssociated {
        /// The UPF.
        upf: NodeId,
        /// Why.
        reason: Failure,
    },
    /// The association ended without the SMF wanting it. Every session with the UPF is
    /// lost, and the SMF tries to set up a new association.
    AssociationLost {
        /// The UPF.
        upf: NodeId,
        /// Why.
        reason: Loss,
    },
    /// The association ended because the SMF or the UPF wanted it.
    AssociationReleased(NodeId),
    /// A UPF created a session.
    SessionEstablished {
        /// The session.
        session: Seid,
        /// The tunnels that it chose.
        created: Vec<CreatedPdr>,
    },
    /// A UPF changed a session.
    SessionModified {
        /// The session.
        session: Seid,
        /// The tunnels that it chose for new rules.
        created: Vec<CreatedPdr>,
    },
    /// A session is gone, as the SMF wanted.
    SessionDeleted(Seid),
    /// A UPF refused to do something. A session that it refused to create does not
    /// exist, any other stays as it was. The SMF asks again later to delete one.
    SessionRefused {
        /// The session.
        session: Seid,
        /// What it refused.
        operation: Operation,
        /// Why.
        cause: Cause,
        /// The rule that is the reason.
        rule: Option<FailedRuleId>,
    },
    /// A session is gone without the SMF wanting it.
    SessionLost(Seid),
    /// A UPF reports something about a session.
    SessionReport {
        /// The session.
        session: Seid,
        /// The report.
        report: Box<SessionReportRequest>,
    },
    /// A UPF reports something that is not about one session.
    NodeReport(Box<NodeReportRequest>),
    /// The SMF refused a request.
    Refused(Cause),
    /// A request cannot be read. It was answered if the specification asks for that.
    Unreadable(DecodeError),
    /// A message was dropped, because the SMF does not handle its kind or did not wait
    /// for it.
    Ignored,
    /// The SMF made a message that cannot be encoded, and did not send it.
    NotSent(EncodeError),
}
