//! What goes into and comes out of the state machine.

use core::net::{IpAddr, Ipv4Addr};

use rusty_core_codec::{
    gtpu,
    pfcp::{
        Cause, DecodeError, EncodeError, FailedRuleId, Seid, UrrId,
        delivery::{Datagram, Failure, Unanswered},
    },
    rate::Way,
    traffic::{Amount, IpPacket, TunnelDatagram},
};
use rusty_core_node::{HideKeys, NodeId};
use rusty_core_types::Teid;
use serde::{Deserialize, Serialize};

/// What the UPF and its peers send each other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// One PFCP message, to or from an SMF.
    N4(Datagram),
    /// One GTP-U packet, to or from a gNB.
    N3(TunnelDatagram),
    /// One IP packet, to or from a data network.
    N6(IpPacket),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::N4(datagram) => Self::N4(datagram.without_keys()),
            Self::N3(datagram) => Self::N3(datagram.without_keys()),
            Self::N6(packet) => Self::N6(packet.without_keys()),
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
    /// Packets of this session came from a gNB that the SMF still has not named.
    Early(Seid),
    /// A regular report of this usage reporting rule is due.
    Period(Seid, UrrId),
    /// A usage reporting rule has measured for as long as it may.
    UsageTime(Seid, UrrId),
    /// This session may have been without packets for too long.
    Silence(Seid),
}

impl From<Unanswered> for Timer {
    fn from(timer: Unanswered) -> Self {
        Self::Unanswered(timer)
    }
}

/// Why an association ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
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

/// Why user packets are dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum DropReason {
    /// They came in a tunnel that does not exist.
    UnknownTunnel,
    /// They did not come from the gNB of the session, also not from one that the SMF named shortly
    /// after.
    WrongSender,
    /// No detection rule is about them. So their sender or receiver is not the phone of
    /// a session, or the SMF allows less than what they are.
    NoMatch,
    /// A rule says so, or the detection rule has no forwarding rule any more.
    Rule,
    /// A rule for quality of service lets nothing pass in this direction.
    GateClosed,
    /// The SMF allowed only so much traffic or time, and that is used up.
    QuotaUsedUp,
    /// They are not IPv4 packets.
    NotIpv4,
    /// The rules send them to a gNB or a data network that the UPF does not know.
    NoRoute,
    /// They do not fit in a tunnel.
    TooLong,
    /// Too many packets of the session wait already.
    BufferFull,
    /// Too much waits already for the phones of all sessions together.
    AllBuffersFull,
    /// They waited, but the SMF gave them up or ended the session.
    NotWanted,
}

/// What the UPF reports about itself. It names a session by the identifier that it gave
/// it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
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
    /// User packets were dropped.
    Dropped {
        /// The session that they belong to, if that is known.
        session: Option<Seid>,
        /// Why.
        reason: DropReason,
        /// How many.
        amount: Amount,
    },
    /// User packets of a session were dropped, because they are more than the maximum rate of a rule for quality of
    /// service.
    AboveRate {
        /// The session.
        session: Seid,
        /// The address of the phone.
        phone: Option<Ipv4Addr>,
        /// Their direction.
        way: Way,
        /// How many.
        amount: Amount,
    },
    /// User packets of a session were dropped, because a rule for quality of service lets nothing pass in this
    /// direction now.
    Stopped {
        /// The session.
        session: Seid,
        /// The address of the phone.
        phone: Option<Ipv4Addr>,
        /// Their direction.
        way: Way,
        /// How many.
        amount: Amount,
    },
    /// User packets of a session were dropped, because a quota of the SMF is used up, and it has not given another one
    /// yet.
    AboveQuota {
        /// The session.
        session: Seid,
        /// The address of the phone.
        phone: Option<Ipv4Addr>,
        /// Their direction.
        way: Way,
        /// How many.
        amount: Amount,
    },
    /// User packets wait until the SMF says where to send them, or that they come from where the
    /// phone is.
    Buffered {
        /// The session that they belong to.
        session: Seid,
        /// How many.
        amount: Amount,
    },
    /// No packet of this session came for as long as the SMF wants to hear of it.
    SessionInactive(Seid),
    /// The SMF did not accept a report about this session, or did not answer it.
    NotReported(Seid),
    /// A packet from a gNB cannot be read. It was answered if the specification asks for
    /// that.
    UnreadableTunnelPacket(gtpu::DecodeError),
    /// A gNB does not know a tunnel to which the UPF sent packets.
    TunnelLost {
        /// The tunnel.
        teid: Teid,
        /// The address of the gNB.
        address: IpAddr,
    },
    /// A message was dropped, because the UPF does not handle its kind or did not wait
    /// for it.
    Ignored,
    /// The UPF made a message that cannot be encoded, and did not send it.
    NotSent(EncodeError),
}
