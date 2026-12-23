//! The interface every state machine implements, and the `Ctx` through which it
//! reaches time, timers, randomness, other nodes and the event stream.
//!
//! A state machine is a [`Node`]. A runtime calls [`Node::handle`] with one
//! [`Input`] at a time. The node changes its own state and asks for everything
//! else through [`Ctx`], which records each request as an [`Effect`]. The
//! runtime applies the effects after `handle` returns.
//!
//! A runtime publishes everything that happens as one stream of [`RunEvent`]s,
//! which an [`Observer`] can read.
//!
//! ```
//! use core::time::Duration;
//! use rusty_core_node::{Ctx, Input, Node, NodeId, TimerId};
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
//! #[derive(Clone, Serialize, Deserialize)]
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
mod time;

pub use ctx::{Ctx, Effect};
pub use event::{EventKind, Observer, RunEvent};
pub use id::{EventId, NodeId, TimerId};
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
    type Message: Clone + Serialize + DeserializeOwned;
    /// Says what a timer is for, such as the procedure that it guards.
    type Timer: Clone + Serialize + DeserializeOwned;
    /// What the node reports about itself, such as a change of state. It never
    /// influences a node, and reaches observers as [`EventKind::Reported`]. It
    /// must not contain a key.
    type Event;

    /// Handles one input. It must not panic, whatever a peer sends.
    fn handle(&mut self, input: Input<Self::Message, Self::Timer>, ctx: &mut Ctx<'_, Self>);
}

/// Something that happens to a node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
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
