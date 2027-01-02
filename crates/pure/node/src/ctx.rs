use alloc::vec::Vec;
use core::time::Duration;

use rand_core::Rng;

use crate::{EventId, Node, NodeId, Time, TimerId};

/// Something a node asked its runtime to do.
///
/// A runtime applies effects in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect<M, T, E> {
    /// Deliver a message.
    Send {
        /// Identifies the event of sending it.
        id: EventId,
        /// The receiver.
        to: NodeId,
        /// The message.
        message: M,
    },
    /// Deliver `timer` back to the node at the time in `id`.
    SetTimer {
        /// Identifies the timer.
        id: TimerId,
        /// The value to deliver.
        timer: T,
        /// Whether it follows from the time alone, and not from what the node is handling.
        is_own: bool,
    },
    /// Forget a timer of this node. Nothing happens if it already expired.
    CancelTimer {
        /// Identifies the event of cancelling it.
        id: EventId,
        /// The timer to forget.
        timer: TimerId,
    },
    /// Publish what the node reports.
    Emit {
        /// Identifies the event.
        id: EventId,
        /// What the node reports.
        event: E,
    },
}

/// A random number from 0 up to but not including `bound`, all equally likely. Returns 0 if
/// `bound` is 0. Nodes use [`Ctx::random_below`].
pub fn random_below(rng: &mut dyn Rng, bound: u64) -> u64 {
    if bound == 0 {
        return 0;
    }
    // Drop the lowest values, so that the rest is a multiple of `bound`.
    let excess = bound.wrapping_neg() % bound;
    loop {
        let value = rng.next_u64();
        if value >= excess {
            return value % bound;
        }
    }
}

/// What a runtime knows about messages of the node that handles an input, if they can wait on their way.
pub trait Underway {
    /// See [`Ctx::last_underway`].
    fn last_with(&self, peer: NodeId) -> Option<Time>;

    /// See [`Ctx::is_off`].
    fn is_off(&self, _peer: NodeId) -> bool {
        false
    }

    /// See [`Ctx::is_silent`].
    fn is_silent(&self, peer: NodeId) -> bool {
        self.is_off(peer)
    }

    /// See [`Ctx::weaker_by`].
    fn weaker_by(&self, _peer: NodeId) -> u16 {
        0
    }
}

/// Nothing waits on its way.
struct Nothing;

impl Underway for Nothing {
    fn last_with(&self, _peer: NodeId) -> Option<Time> {
        None
    }
}

/// The only way for a node to reach anything outside its own state.
pub struct Ctx<'a, N: Node> {
    now: Time,
    node: NodeId,
    wants_events: bool,
    rng: &'a mut dyn Rng,
    next_id: &'a mut EventId,
    effects: &'a mut Vec<Effect<N::Message, N::Timer, N::Event>>,
    underway: &'a dyn Underway,
}

impl<'a, N: Node> Ctx<'a, N> {
    /// Creates the context for one input. Only runtimes and tests need this.
    ///
    /// Requests are added to `effects`. `rng` must belong to this node alone,
    /// and `next_id` to the whole run. Events are discarded unless
    /// `wants_events`.
    pub fn new(
        now: Time,
        node: NodeId,
        rng: &'a mut dyn Rng,
        next_id: &'a mut EventId,
        effects: &'a mut Vec<Effect<N::Message, N::Timer, N::Event>>,
        wants_events: bool,
    ) -> Self {
        Self {
            now,
            node,
            wants_events,
            rng,
            next_id,
            effects,
            underway: &Nothing,
        }
    }

    /// Says what waits on its way. Only runtimes in which something can wait need this.
    #[must_use]
    pub fn with_underway(self, underway: &'a dyn Underway) -> Self {
        Self { underway, ..self }
    }

    /// When the last message between this node and another one was sent out completely, if messages wait
    /// in between, such as in a radio cell that is full. It is now as long as one is there. `None` if
    /// nothing waits there, or never did.
    ///
    /// Like the time, this is no event.
    #[must_use]
    pub fn last_underway(&self, peer: NodeId) -> Option<Time> {
        self.underway.last_with(peer)
    }

    /// Whether another node is off, so that no connection to it can be set up. Only a node that would
    /// really notice that may ask.
    ///
    /// Like the time, this is no event.
    #[must_use]
    pub fn is_off(&self, peer: NodeId) -> bool {
        self.underway.is_off(peer)
    }

    /// Like [`Self::is_off`], but also if the other node is on and sends nothing by radio yet. It is for
    /// those who listen for it, such as a phone that looks for a cell.
    #[must_use]
    pub fn is_silent(&self, peer: NodeId) -> bool {
        self.underway.is_silent(peer)
    }

    /// How much weaker than usual another node sends now, in hundredths of a dB. Only a node that receives
    /// its signal may ask.
    ///
    /// Like the time, this is no event.
    #[must_use]
    pub fn weaker_by(&self, peer: NodeId) -> u16 {
        self.underway.weaker_by(peer)
    }

    /// The current time. It does not advance while an input is handled.
    #[must_use]
    pub fn now(&self) -> Time {
        self.now
    }

    /// The identifier of this node.
    #[must_use]
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// Sends a message to another node, or to this one.
    ///
    /// Delivery is not guaranteed, as on a real network.
    pub fn send(&mut self, to: NodeId, message: N::Message) {
        let id = self.next_id.take_next();
        self.effects.push(Effect::Send { id, to, message });
    }

    /// Delivers `timer` back to this node after `delay`.
    ///
    /// A delay that is too long to express ends at [`Time::MAX`]. To wait
    /// forever, set no timer.
    pub fn set_timer(&mut self, delay: Duration, timer: N::Timer) -> TimerId {
        self.set(delay, timer, false)
    }

    /// The same for something that the node would do then anyway, such as by a schedule. So what it is
    /// handling right now is not the cause, and what follows is no part of a fault that led to this.
    pub fn set_own_timer(&mut self, delay: Duration, timer: N::Timer) -> TimerId {
        self.set(delay, timer, true)
    }

    fn set(&mut self, delay: Duration, timer: N::Timer, is_own: bool) -> TimerId {
        let id = TimerId {
            at: self.now.after(delay),
            event: self.next_id.take_next(),
        };
        self.effects.push(Effect::SetTimer { id, timer, is_own });
        id
    }

    /// Cancels a timer of this node.
    ///
    /// If the timer has not been delivered yet, it never will be, even if it is
    /// due right now. Otherwise nothing happens.
    pub fn cancel_timer(&mut self, timer: TimerId) {
        let id = self.next_id.take_next();
        self.effects.push(Effect::CancelTimer { id, timer });
    }

    /// Reports an event.
    ///
    /// `event` is not called when nobody listens, so it must only build the
    /// event and not change any state.
    pub fn emit(&mut self, event: impl FnOnce() -> N::Event) {
        // Take the number even if nobody listens. Otherwise watching a run
        // would change the numbers of everything after this.
        let id = self.next_id.take_next();
        if self.wants_events {
            let event = event();
            self.effects.push(Effect::Emit { id, event });
        }
    }

    /// Fills `bytes` from this node's random stream.
    pub fn fill_random(&mut self, bytes: &mut [u8]) {
        self.rng.fill_bytes(bytes);
    }

    /// A random number from this node's stream.
    pub fn random_u64(&mut self) -> u64 {
        self.rng.next_u64()
    }

    /// A random number from 0 up to but not including `bound`, all equally
    /// likely. Returns 0 if `bound` is 0.
    pub fn random_below(&mut self, bound: u64) -> u64 {
        random_below(self.rng, bound)
    }

    /// Lets a node that is part of this one handle an input.
    ///
    /// The inner node shares this node's identifier, time and random stream, and
    /// its requests become requests of this node.
    ///
    /// ```
    /// # use rusty_core_node::{Ctx, Input, Node};
    /// # fn example<Outer: Node, Amf: Node>(
    /// #     amf: &mut Amf, input: Input<Amf::Message, Amf::Timer>, ctx: &mut Ctx<'_, Outer>,
    /// # ) where
    /// #     Outer::Message: From<Amf::Message>,
    /// #     Outer::Timer: From<Amf::Timer>,
    /// #     Outer::Event: From<Amf::Event>,
    /// # {
    /// ctx.delegate(|ctx| amf.handle(input, ctx));
    /// # }
    /// ```
    pub fn delegate<I: Node, R>(&mut self, run: impl FnOnce(&mut Ctx<'_, I>) -> R) -> R
    where
        N::Message: From<I::Message>,
        N::Timer: From<I::Timer>,
        N::Event: From<I::Event>,
    {
        let mut effects = Vec::new();
        let result = run(&mut Ctx {
            now: self.now,
            node: self.node,
            wants_events: self.wants_events,
            rng: &mut *self.rng,
            next_id: &mut *self.next_id,
            effects: &mut effects,
            underway: self.underway,
        });
        self.effects
            .extend(effects.into_iter().map(|effect| match effect {
                Effect::Send { id, to, message } => Effect::Send {
                    id,
                    to,
                    message: message.into(),
                },
                Effect::SetTimer { id, timer, is_own } => Effect::SetTimer {
                    id,
                    timer: timer.into(),
                    is_own,
                },
                Effect::CancelTimer { id, timer } => Effect::CancelTimer { id, timer },
                Effect::Emit { id, event } => Effect::Emit {
                    id,
                    event: event.into(),
                },
            }));
        result
    }
}
