use alloc::vec::Vec;
use core::net::IpAddr;

use rand_core::Rng;
use rusty_core_node::Time;
use serde::{Deserialize, Serialize};

/// What an endpoint needs from outside for one call.
pub struct Ctx<'a> {
    /// The current time. It must never go back.
    pub now: Time,
    /// Random numbers. Nobody else may be able to predict them, except in a simulation.
    pub rng: &'a mut dyn Rng,
    /// Where the endpoint adds what has to be done, in order.
    pub actions: &'a mut Vec<Action>,
}

impl Ctx<'_> {
    pub(crate) fn report(&mut self, event: Event) {
        self.actions.push(Action::Report(event));
    }

    /// A random number that is not zero.
    pub(crate) fn tag(&mut self) -> u32 {
        loop {
            let tag = self.rng.next_u32();
            if tag != 0 {
                return tag;
            }
        }
    }
}

/// Something that an endpoint wants done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Send a packet. Nobody has to say whether that worked.
    Send(Datagram),
    /// Tell the user of the endpoint.
    Report(Event),
}

/// A packet to send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Datagram {
    /// Which of our addresses to send it from. If there is none, the routes of the system
    /// decide between the addresses of the endpoint.
    pub source: Option<IpAddr>,
    /// Where to send it.
    pub destination: IpAddr,
    /// What comes after the header of IP. Can be longer than a link carries if the peer
    /// uses long cookies or heartbeats, so IP may have to split it.
    pub octets: Vec<u8>,
}

/// Names an association of one endpoint. It is never used again.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct AssociationId(pub(crate) u64);

impl AssociationId {
    /// Names an association of something else that has the same events, such as the SCTP of
    /// an operating system. An [`Endpoint`](crate::Endpoint) counts its own from zero.
    #[must_use]
    pub const fn from_number(number: u64) -> Self {
        Self(number)
    }
}

/// A message of the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// The stream.
    pub stream: u16,
    /// Which protocol it belongs to. 60 for NGAP (TS 38.412 §7).
    pub protocol: u32,
    /// Whether it can overtake others of its stream.
    pub unordered: bool,
    /// Its octets, at least one.
    pub payload: Vec<u8>,
}

/// Something that happened to an association.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// It is open, and messages can be sent.
    Opened {
        /// The new association, or the one that `connect` returned.
        association: AssociationId,
        /// The address of the peer that is used first.
        peer: IpAddr,
        /// The port of the peer.
        peer_port: u16,
        /// How many streams we can use.
        streams: u16,
    },
    /// The peer lost its state and opened it again. Messages on their way in either
    /// direction may be lost.
    Restarted {
        /// The association, which keeps its name.
        association: AssociationId,
        /// How many streams we can use from now on.
        streams: u16,
    },
    /// A message arrived.
    Received {
        /// From where.
        association: AssociationId,
        /// The message.
        message: Message,
    },
    /// An address of the peer became reachable or unreachable.
    PathChanged {
        /// The association.
        association: AssociationId,
        /// The address of the peer.
        address: IpAddr,
        /// Whether it answers.
        reachable: bool,
    },
    /// It is over. Messages that the peer did not acknowledge may be lost.
    Closed {
        /// The association.
        association: AssociationId,
        /// Why.
        reason: CloseReason,
    },
}

/// Why an association ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloseReason {
    /// One side asked for it, and everything had arrived.
    Finished,
    /// The peer ended it at once.
    AbortedByPeer {
        /// The first cause that the peer gave (RFC 9260 §3.3.10).
        cause: Option<u16>,
    },
    /// The peer broke the rules of the protocol or sent a message that is too long, so we
    /// ended it.
    BrokenByPeer,
    /// The peer does not answer.
    Unreachable,
    /// The peer keeps sending although we asked to close, for longer than RFC 9260 §9.2
    /// suggests to wait.
    ShutdownTimeout,
}
