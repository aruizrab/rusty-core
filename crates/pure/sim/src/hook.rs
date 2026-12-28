//! What can interfere between nodes: faults on purpose, and later whatever else a message
//! meets on its way.

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_node::{EventId, Node, NodeId, RunEvent, Time};
use serde::{Serialize, de::DeserializeOwned};

/// Sees every message between sending and delivery, and can change what becomes of it. It can
/// also act on its own at certain times, and measure what happens.
///
/// It is part of the run and saved with it. The same state and the same calls must always give
/// the same results, so take random numbers from a [`RandomStream`](crate::RandomStream) that
/// it keeps.
///
/// `()` does nothing.
pub trait Hook<N: Node>: Clone + Serialize + DeserializeOwned {
    /// A node sends a message. The answer says what happens to it, in this order. The usual
    /// answer is nothing.
    fn sending(&mut self, sending: &Sending<'_, N::Message>) -> Vec<Interference<N::Message>>;

    /// When it wants to act next. That comes before every input at the same time, unless
    /// [`Hook::gives_way`].
    fn next_time(&self) -> Option<Time>;

    /// Whether what it wants to do next comes after every input at the same time, also those
    /// that only come up then.
    fn gives_way(&self) -> bool {
        false
    }

    /// It is time to act. [`Hook::next_time`] must move on with each call, or the run stands
    /// still. What it does can depend on the state of the nodes.
    fn act(&mut self, now: Time, nodes: &dyn Nodes<N>) -> Option<Action<N>>;

    /// Whether it wants to see every event. This answer must never change, because nodes only
    /// report to somebody who listens.
    fn observes(&self) -> bool {
        false
    }

    /// Something happened. This includes what the hook did, but not what it says in
    /// [`Hook::report`].
    fn observe(&mut self, _event: &RunEvent<'_, N::Message, N::Timer, N::Event>) {}

    /// The next moment for [`Hook::report`].
    fn next_report(&self) -> Option<Time> {
        None
    }

    /// Everything up to and including the moment of [`Hook::next_report`] has happened. The
    /// answer is what to report about it, which becomes an event for everybody who watches.
    /// `next_report` must move on with each call, or the run stands still.
    ///
    /// Nobody is told before the run goes on past that moment, so a run in which nothing is left
    /// to do makes no more reports.
    fn report(&mut self) -> Vec<Report<N::Event>> {
        Vec::new()
    }
}

/// The nodes of a simulation, for those who only look at them.
pub trait Nodes<N> {
    /// The state of a node, if there is one with this number.
    fn node(&self, id: NodeId) -> Option<&N>;
}

/// What a hook says about a node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report<E> {
    /// The node.
    pub node: NodeId,
    /// The event that led to it, if there is one.
    pub cause: Option<EventId>,
    /// What there is to say.
    pub event: E,
}

/// A message that a node sends.
#[derive(Debug)]
pub struct Sending<'a, M> {
    /// The time.
    pub now: Time,
    /// The sender.
    pub from: NodeId,
    /// The receiver.
    pub to: NodeId,
    /// The message, with its keys.
    pub message: &'a M,
}

/// Something that happens to a message on its way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interference<M> {
    /// The number of the fault, for whoever watches.
    pub fault: u32,
    /// What it does.
    pub tampering: Tampering<M>,
}

/// What a fault does to a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tampering<M> {
    /// Loses it. What follows in the list does not happen. Copies made before still arrive.
    Drop,
    /// Delivers it later. Several delays add up.
    Delay(Duration),
    /// Puts another one in its place.
    Replace(M),
    /// Also delivers a copy, this long after the original would arrive without what follows
    /// in the list, which does not happen to the copy. If both arrive at the same time, the
    /// original comes first.
    Duplicate(Duration),
}

/// Something that a hook does at a moment of its own.
#[derive(Clone)]
pub enum Action<N: Node> {
    /// It does something to a node.
    Strike {
        /// The number of the fault, for whoever watches.
        fault: u32,
        /// The event that led to it, if there is one.
        cause: Option<EventId>,
        /// The node.
        node: NodeId,
        /// What happens to it.
        event: Incident<N>,
    },
    /// It says something. Unlike those of [`Hook::report`], it sees this event itself, and so
    /// learns its number.
    Report(Report<N::Event>),
    /// It sends a message in the name of a node, which need not exist.
    Send {
        /// The event that led to it, if there is one.
        cause: Option<EventId>,
        /// The sender.
        from: NodeId,
        /// The receiver.
        to: NodeId,
        /// The message.
        message: N::Message,
    },
}

/// What a fault does to a node.
#[derive(Clone)]
pub enum Incident<N: Node> {
    /// It loses its state and its timers, and starts again from the state given here. Messages
    /// that are on their way to it still arrive. Its random numbers go on. See
    /// [`Node::restart_after`] for what it keeps.
    Restart(N),
    /// Its connection to another node is lost, and with it all messages between the two that
    /// are under way. The node gets a message that says so, in the name of the other.
    Disconnect {
        /// The other node.
        from: NodeId,
        /// Whether the other node gets one as well. It should not if it restarts at the same
        /// time, because its new life knows nothing of the connection.
        tells_other: bool,
        /// The message.
        notice: N::Message,
    },
}

impl<N: Node> Hook<N> for () {
    fn sending(&mut self, _: &Sending<'_, N::Message>) -> Vec<Interference<N::Message>> {
        Vec::new()
    }

    fn next_time(&self) -> Option<Time> {
        None
    }

    fn act(&mut self, _: Time, _: &dyn Nodes<N>) -> Option<Action<N>> {
        None
    }
}
