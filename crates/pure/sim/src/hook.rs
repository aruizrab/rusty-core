//! What can interfere between nodes: faults on purpose, and later whatever else a message
//! meets on its way.

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;

use rusty_core_node::{EventId, Node, NodeId, RunEvent, Time};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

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

    /// Whether what it wants to do next comes after every input and [`Hook::release`] at the same time, also
    /// those that only come up then.
    fn gives_way(&self) -> bool {
        false
    }

    /// It is time to act. [`Hook::next_time`] must move on with each call, or the run stands
    /// still. What it does can depend on the state of the nodes.
    fn act(&mut self, now: Time, nodes: &dyn Nodes<N>) -> Option<Action<N>>;

    /// A message leaves its sender at `at`, which is later than now if a fault delays it. The answer
    /// is when it arrives. `None` keeps it: it either comes back through [`Hook::release`], or is lost.
    ///
    /// The usual answer is that it arrives at `at`. It can depend on the state of the nodes.
    fn leave(
        &mut self,
        _now: Time,
        at: Time,
        carried: Carried<N::Message>,
        _nodes: &dyn Nodes<N>,
        _reports: &mut Reports<'_, N::Event>,
    ) -> Option<(Time, Carried<N::Message>)> {
        Some((at, carried))
    }

    /// A message has reached its receiver, which handles it now if it is in the answer. `None`
    /// keeps it, as in [`Hook::leave`].
    fn arrive(
        &mut self,
        _now: Time,
        carried: Carried<N::Message>,
        _reports: &mut Reports<'_, N::Event>,
    ) -> Option<Carried<N::Message>> {
        Some(carried)
    }

    /// When it wants [`Hook::release`] to be called next. That comes before every input at the
    /// same time, and after [`Hook::act`].
    fn next_release(&self) -> Option<Time> {
        None
    }

    /// A message that it kept can go on, or something about it changes. [`Hook::next_release`]
    /// must move on after a few calls, or the run stands still.
    fn release(
        &mut self,
        _now: Time,
        _nodes: &dyn Nodes<N>,
        _reports: &mut Reports<'_, N::Event>,
    ) -> Option<Released<N::Message>> {
        None
    }

    /// Gives up the messages between two nodes that it keeps, in either direction, because their
    /// connection is lost. Those that waited in the same place come in the order in which they were sent.
    fn give_up(
        &mut self,
        _now: Time,
        _between: [NodeId; 2],
        _reports: &mut Reports<'_, N::Event>,
    ) -> Vec<Carried<N::Message>> {
        Vec::new()
    }

    /// A node loses its state and starts again. The answer is what is lost with it of the messages that the hook
    /// keeps. Those that waited in the same place come in the order in which they were sent.
    fn restarted(
        &mut self,
        _now: Time,
        _node: NodeId,
        _reports: &mut Reports<'_, N::Event>,
    ) -> Vec<Carried<N::Message>> {
        Vec::new()
    }

    /// When the last message between two nodes that it kept went on. It is `now` if it still keeps one.
    /// `None` if it does not know of any. A node can ask this with
    /// [`Ctx::last_underway`](rusty_core_node::Ctx::last_underway).
    fn last_kept(&self, _now: Time, _node: NodeId, _peer: NodeId) -> Option<Time> {
        None
    }

    /// Whether this node is on, but nobody hears it yet, for a node that asks
    /// [`Ctx::is_silent`](rusty_core_node::Ctx::is_silent). Messages still reach it.
    fn is_silent(&self, _node: NodeId) -> bool {
        false
    }

    /// How much weaker than usual this node sends now, in hundredths of a dB. Another node can ask this with
    /// [`Ctx::weaker_by`](rusty_core_node::Ctx::weaker_by).
    fn weaker_by(&self, _now: Time, _node: NodeId) -> u16 {
        0
    }

    /// How many messages it keeps.
    fn keeps(&self) -> usize {
        0
    }

    /// Whether it wants to see every event. This answer must never change, because nodes only
    /// report to somebody who listens.
    fn observes(&self) -> bool {
        false
    }

    /// Something happened. This includes what the hook did, but not what it says in
    /// [`Hook::report`]. The answer is whether it knows why this happened although it looks like a mistake, which
    /// everybody who watches learns from [`RunEvent::is_excused`].
    fn observe(&mut self, _event: &RunEvent<'_, N::Message, N::Timer, N::Event>) -> bool {
        false
    }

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

    /// All of them, in the order of their numbers.
    fn all(&self) -> Box<dyn Iterator<Item = (NodeId, &N)> + '_>;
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

/// Takes the reports of a hook while it decides about a message, and gives each a number. So the
/// message can name a report as the cause of what happens to it next.
#[derive(Debug)]
pub struct Reports<'a, E> {
    pub(crate) next_id: &'a mut EventId,
    pub(crate) reports: &'a mut Vec<(EventId, Report<E>)>,
}

impl<E> Reports<'_, E> {
    /// Publishes this right after the hook has answered.
    pub fn add(&mut self, report: Report<E>) -> EventId {
        let id = self.next_id.take_next();
        self.reports.push((id, report));
        id
    }
}

/// A message on its way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Carried<M> {
    /// The event that causes its arrival.
    pub cause: EventId,
    /// The sender.
    pub from: NodeId,
    /// The receiver.
    pub to: NodeId,
    /// The message, with its keys.
    pub message: M,
}

/// A message that a hook kept until now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Released<M> {
    /// It has left its sender, and arrives at this time.
    Left(Time, Carried<M>),
    /// It had arrived before, and its receiver handles it now.
    Arrived(Carried<M>),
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
    /// that are on their way to it still arrive, and what the hook keeps can be lost with
    /// [`Hook::restarted`]. Its random numbers go on. See [`Node::restart_after`] for what it keeps.
    Restart(N),
    /// It is off from now on: it loses its state and its timers, and whatever reaches it is lost. Others
    /// can find out with [`Ctx::is_off`](rusty_core_node::Ctx::is_off). Nothing happens if it is off already.
    Fail,
    /// The same, but it knew before. Only the event says so.
    SwitchOff,
    /// It was off, and starts from the state given here, as after [`Incident::Restart`]. Nothing happens
    /// if it is on.
    Start(N),
    /// Its signal gets weaker, or as strong as before. This only says so: [`Hook::weaker_by`] has to know it.
    Weaken {
        /// How much weaker than usual it is in the end, in hundredths of a dB.
        by: u16,
        /// How long that takes, in a straight line.
        over: Duration,
    },
    /// Its connection to another node is lost, and with it all messages between the two that
    /// are under way. The node gets a message that says so, in the name of the other, unless it is off.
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
