//! What goes into and comes out of the state machine.

use core::{
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};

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
use rusty_core_types::{Qfi, Teid};
use serde::{Deserialize, Serialize, Serializer};

fn nanoseconds<S: Serializer>(time: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
    // More than any run takes.
    serializer.serialize_u64(u64::try_from(time.as_nanos()).unwrap_or(u64::MAX))
}

/// What the UPF and its peers send each other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// One PFCP message, to or from an SMF.
    N4(Datagram),
    /// One GTP-U packet, to or from a gNB.
    N3(TunnelDatagram),
    /// One GTP-U packet, to or from another UPF.
    N9(TunnelDatagram),
    /// One IP packet, to or from a data network.
    N6(IpPacket),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::N4(datagram) => Self::N4(datagram.without_keys()),
            Self::N3(datagram) => Self::N3(datagram.without_keys()),
            Self::N9(datagram) => Self::N9(datagram.without_keys()),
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
    /// It is time to measure the path to this UPF again.
    Path(NodeId),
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

/// What a UPF is for the sessions with tunnels to another UPF (TS 28.552 §5.4.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Role {
    /// Their anchor, which is connected to the data network. The other UPF is nearer to the phones.
    Anchor,
    /// Between the phones and the other UPF.
    Intermediate,
}

/// Why user packets are dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum DropReason {
    /// They came in a tunnel that does not exist.
    UnknownTunnel,
    /// They did not come from the gNB or UPF of the session, also not from a gNB that the SMF named
    /// shortly after.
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
    /// The rules send them to a gNB, a UPF or a data network that the UPF does not know.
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
        /// Their flow, if the rate is for this one alone.
        flow: Option<Qfi>,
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
    /// A packet from a gNB or another UPF cannot be read. It was answered if the specification asks for
    /// that.
    UnreadableTunnelPacket(gtpu::DecodeError),
    /// A gNB or another UPF does not know a tunnel to which the UPF sent packets.
    TunnelLost {
        /// The tunnel.
        teid: Teid,
        /// The address of the gNB or UPF.
        address: IpAddr,
    },
    /// Another UPF answered whether it is there.
    PathMeasured {
        /// The other UPF.
        upf: NodeId,
        /// What this one is for sessions that use the path. If it is both for different ones, there
        /// is an event for each.
        role: Role,
        /// How long a message there and back took.
        #[serde(rename = "round_trip_ns", serialize_with = "nanoseconds")]
        round_trip: Duration,
    },
    /// A message was dropped, because the UPF does not handle its kind or did not wait
    /// for it.
    Ignored,
    /// The UPF made a message that cannot be encoded, and did not send it.
    NotSent(EncodeError),
}
