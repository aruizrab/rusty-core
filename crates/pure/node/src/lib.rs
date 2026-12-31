//! The interface every state machine implements, and the `Ctx` through which it
//! reaches time, timers, randomness, other nodes and the event stream.
//!
//! A state machine is a [`Node`]. A runtime calls [`Node::handle`] with one
//! [`Input`] at a time. The node changes its own state and asks for everything
//! else through [`Ctx`], which records each request as an [`Effect`]. The
//! runtime applies the effects after `handle` returns.
//!
//! A runtime publishes everything that happens as one stream of [`RunEvent`]s,
//! which an [`Observer`] can read. Messages can carry keys, and [`HideKeys`]
//! keeps those out of whatever a reader stores or shows.
//!
//! ```
//! use core::time::Duration;
//! use rusty_core_node::{Ctx, HideKeys, Input, Node, NodeId, TimerId};
//! use serde::{Deserialize, Serialize};
//!
//! /// Asks a peer a question and gives up after a second.
//! #[derive(Clone, Serialize, Deserialize)]
//! struct Client {
//!     server: NodeId,
//!     waiting: Option<TimerId>,
//! }
//!
//! #[derive(Clone, Serialize, Deserialize)]
//! enum Message {
//!     Question,
//!     Answer,
//! }
//!
//! impl HideKeys for Message {
//!     fn without_keys(&self) -> Self {
//!         match self {
//!             // Neither carries a key.
//!             Self::Question | Self::Answer => self.clone(),
//!         }
//!     }
//! }
//!
//! #[derive(Clone, Copy, Serialize, Deserialize)]
//! struct GiveUp;
//!
//! impl Node for Client {
//!     type Message = Message;
//!     type Timer = GiveUp;
//!     type Event = &'static str;
//!
//!     fn handle(&mut self, input: Input<Message, GiveUp>, ctx: &mut Ctx<'_, Self>) {
//!         match input {
//!             Input::Start => {
//!                 ctx.send(self.server, Message::Question);
//!                 self.waiting = Some(ctx.set_timer(Duration::from_secs(1), GiveUp));
//!             }
//!             Input::Message { message: Message::Answer, .. } => {
//!                 if let Some(timer) = self.waiting.take() {
//!                     ctx.cancel_timer(timer);
//!                     ctx.emit(|| "answered");
//!                 }
//!             }
//!             Input::Message { .. } => {}
//!             Input::Timer(GiveUp) => {
//!                 self.waiting = None;
//!                 ctx.emit(|| "gave up");
//!             }
//!         }
//!     }
//! }
//! ```

#![no_std]

extern crate alloc;

mod ctx;
mod event;
mod id;
mod observed;
mod owned;
mod time;

pub use ctx::{Ctx, Effect, Underway, random_below};
pub use event::{EventKind, FaultEffect, Observer, RunEvent};
pub use id::{EventId, NodeId, TimerId};
pub use observed::{HideKeys, Observed};
pub use owned::OwnedEvent;
pub use time::Time;

use serde::{Serialize, de::DeserializeOwned};

/// A deterministic state machine: a core function, a gNB or a phone.
///
/// The same state, input, time and random numbers must always give the same new
/// state and the same effects. The bounds make the compiler check that
/// everything a runtime holds for a node can be copied and saved.
///
/// A runtime holds nodes of one type. To combine several, write an enum of them
/// that is itself a `Node`, and hand its inputs on with [`Ctx::delegate`].
pub trait Node: Clone + Serialize + DeserializeOwned {
    /// What nodes send each other.
    type Message: Clone + Serialize + DeserializeOwned + HideKeys;
    /// Says what a timer is for, such as the procedure that it guards. Observers
    /// see it, so it must not contain a key. It has to be `Copy` because the types
    /// that hold keys are not.
    type Timer: Copy + Serialize + DeserializeOwned;
    /// What the node reports about itself, such as a change of state. It never
    /// influences a node, and reaches observers as [`EventKind::Reported`]. It
    /// must not contain a key.
    type Event;

    /// Handles one input. It must not panic, whatever a peer sends.
    fn handle(&mut self, input: Input<Self::Message, Self::Timer>, ctx: &mut Ctx<'_, Self>);

    /// Runtimes call this on the state from which a node starts again after a crash. A node
    /// takes over from its state `before` only what is not its own memory, but stands for the
    /// world around it.
    fn restart_after(&mut self, before: &Self) {
        let _ = before;
    }

    /// The same for a node that was off, so that the world around it went on without it.
    fn start_after(&mut self, before: &Self) {
        self.restart_after(before);
    }
}

/// Something that happens to a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub enum Input<M, T> {
    /// The node was started. A message sent earlier can arrive before this.
    Start,
    /// A message arrived.
    Message {
        /// The node that sent it.
        from: NodeId,
        /// The message.
        message: M,
    },
    /// A timer that the node set has expired.
    Timer(T),
}

impl<M: HideKeys, T> Input<M, T> {
    /// The input as observers get it. Only runtimes need this.
    #[must_use]
    pub fn observed(&self) -> Input<Observed<'_, M>, &T> {
        match self {
            Self::Start => Input::Start,
            Self::Message { from, message } => Input::Message {
                from: *from,
                message: Observed::new(message),
            },
            Self::Timer(timer) => Input::Timer(timer),
        }
    }
}
