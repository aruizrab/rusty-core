use crate::{EventId, HideKeys, Input, Node, NodeId, Observed, Time};

/// One entry in the stream of everything that happens in a run.
///
/// It borrows its content, so a reader pays only for what it copies or encodes.
/// `M`, `T` and `E` are the message, timer and event types of the [`Node`].
///
/// Messages are [`Observed`], so that a reader cannot store or show a key by
/// mistake.
#[derive(Debug, PartialEq, Eq)]
pub struct RunEvent<'a, M: HideKeys, T, E> {
    /// Identifies the event. It is higher than in all events before.
    pub id: EventId,
    /// The event that led to this one: the send for a message, the setting for a
    /// timer that expires, and the input being handled for all that a node does.
    /// `None` if the reason lies outside the run.
    pub cause: Option<EventId>,
    /// When it happened.
    pub time: Time,
    /// The node that it happened to, or that did it.
    pub node: NodeId,
    /// What happened.
    pub kind: EventKind<'a, M, T, E>,
}

/// What happened in a [`RunEvent`].
#[derive(Debug, PartialEq, Eq)]
pub enum EventKind<'a, M: HideKeys, T, E> {
    /// The node was started, got a message, or one of its timers expired.
    Input(Input<Observed<'a, M>, &'a T>),
    /// An input was discarded because its receiver does not exist.
    Lost(Input<Observed<'a, M>, &'a T>),
    /// The node sent a message.
    Sent {
        /// The receiver.
        to: NodeId,
        /// The message.
        message: Observed<'a, M>,
    },
    /// The node set a timer.
    TimerSet {
        /// When it expires.
        at: Time,
        /// What it is for.
        timer: &'a T,
    },
    /// The node cancelled a timer before it expired.
    TimerCancelled {
        /// The event that set the timer.
        set: EventId,
    },
    /// The node reported something about itself through
    /// [`Ctx::emit`](crate::Ctx::emit).
    Reported(&'a E),
}

/// Watches a run. It cannot influence it.
///
/// `()` watches nothing.
pub trait Observer<N: Node> {
    /// Whether to call [`Observer::event`]. If not, nodes do not even build what
    /// they would report. The answer may change during a run.
    fn wants_events(&self) -> bool {
        true
    }

    /// Something happened.
    fn event(&mut self, event: &RunEvent<'_, N::Message, N::Timer, N::Event>);
}

impl<N: Node> Observer<N> for () {
    fn wants_events(&self) -> bool {
        false
    }

    fn event(&mut self, _: &RunEvent<'_, N::Message, N::Timer, N::Event>) {}
}

/// Watches in the name of the observer that it refers to.
impl<N: Node, O: Observer<N> + ?Sized> Observer<N> for &mut O {
    fn wants_events(&self) -> bool {
        (**self).wants_events()
    }

    fn event(&mut self, event: &RunEvent<'_, N::Message, N::Timer, N::Event>) {
        (**self).event(event);
    }
}

/// Both watch, each only as long as it wants to.
impl<N: Node, A: Observer<N>, B: Observer<N>> Observer<N> for (A, B) {
    fn wants_events(&self) -> bool {
        self.0.wants_events() || self.1.wants_events()
    }

    fn event(&mut self, event: &RunEvent<'_, N::Message, N::Timer, N::Event>) {
        if self.0.wants_events() {
            self.0.event(event);
        }
        if self.1.wants_events() {
            self.1.event(event);
        }
    }
}
