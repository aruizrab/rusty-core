use core::time::Duration;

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
    /// A fault that struck the message or restarted the node takes the place of these.
    /// `None` if the reason lies outside the run.
    pub cause: Option<EventId>,
    /// When it happened.
    pub time: Time,
    /// The node that it happened to, or that did it.
    pub node: NodeId,
    /// What happened.
    pub kind: EventKind<'a, M, T, E>,
    /// Whether whoever runs the nodes knows why this happened although it looks like a mistake.
    pub is_excused: bool,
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
    /// A fault was injected. For a fault in a message, the node is its sender, and the cause
    /// is the event of sending it, or the fault that struck the same message before.
    Fault {
        /// The number of the fault, by which whoever injects it tells it from others.
        fault: u32,
        /// What it did.
        effect: FaultEffect<'a, M>,
    },
}

/// What an injected fault did.
#[derive(Debug, PartialEq, Eq)]
pub enum FaultEffect<'a, M: HideKeys> {
    /// The message never arrives.
    Dropped,
    /// The message arrives later. That it arrives names this event as its cause, as it does
    /// after the next two.
    Delayed {
        /// By how much.
        by: Duration,
    },
    /// The message arrives like this.
    Changed(Observed<'a, M>),
    /// A copy of the message arrives too. This event is the cause of the copy, and the
    /// original keeps its own.
    Duplicated {
        /// How long after the original it was to arrive.
        after: Duration,
    },
    /// The node lost its state and starts again.
    Restarted,
    /// The node is off from now on, and its state is lost. It gets and sends nothing.
    Failed,
    /// The same, but somebody switched it off, and it knew before.
    SwitchedOff,
    /// The node was off, and starts without an earlier state.
    Started,
    /// The signal of the node gets weaker or stronger.
    Weakened {
        /// How much weaker than usual it is in the end, in hundredths of a dB.
        by: u16,
        /// How long that takes, in a straight line.
        over: Duration,
    },
    /// The node lost its connection to another one. What tells both ends of it has this
    /// event as its cause, and so has the loss of each message under way between them.
    Disconnected {
        /// The other end.
        from: NodeId,
    },
    /// A message that the node sent was under way when the connection was lost, or waited to be sent
    /// when the node restarted. Or its receiver is off.
    LostUnderWay {
        /// Where it was going.
        to: NodeId,
        /// The message as it would have arrived.
        message: Observed<'a, M>,
        /// The event that would have caused its arrival, because the cause of this one is the
        /// lost connection or the restart.
        request: EventId,
    },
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
