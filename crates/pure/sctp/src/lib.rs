//! SCTP (RFC 9260), the transport of N2 (TS 38.412 §7), without sockets.
//!
//! An [`Endpoint`] is one port with one or more addresses, and all associations with its
//! peers. It is a state machine: whoever owns the socket passes it each packet, and calls
//! it when [`Endpoint::next_timeout`] is due. Time and random numbers come in through
//! [`Ctx`], and packets to send and [events](Event) go out through it. All state is plain
//! data that serializes. It holds the messages under way and a [key](rusty_core_crypto::key),
//! so a saved endpoint is a secret.
//!
//! ```
//! use rusty_core_node::Time;
//! use rusty_core_sctp::{Action, Config, Ctx, Endpoint};
//! # use rand_core::SeedableRng;
//! # let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(1);
//!
//! let mut actions = Vec::new();
//! let mut ctx = Ctx { now: Time::ZERO, rng: &mut rng, actions: &mut actions };
//! let own = vec!["192.0.2.1".parse().unwrap()];
//! let mut gnb = Endpoint::new(own, 9487, Config::default(), ctx.rng).unwrap();
//! let amf = gnb.connect(&["192.0.2.2".parse().unwrap()], 38412, &mut ctx).unwrap();
//!
//! // Send this in an IP packet with protocol 132.
//! let [Action::Send(datagram)] = &actions[..] else { panic!() };
//! ```
//!
//! # What is left out
//!
//! - Partial delivery: a message longer than [`Config::max_message`] ends the
//!   association.
//! - Finding out how long packets may be. [`Config::max_packet`] is a length that every
//!   path has to carry.
//! - Reading ICMP, which RFC 9260 §10 allows to ignore. A path fails by its timeouts.
//! - Extensions, such as changing addresses (RFC 5061) or authentication (RFC 4895).
//!
//! A message in several parts is delivered once everything sent before it has arrived,
//! even if what is missing belongs to another stream. Whole messages do not wait.
//!
//! # Hostile peers
//!
//! A stranger costs no memory until it has returned a signed cookie, and so has shown that
//! it receives packets at its address. How much an association and an endpoint can hold is
//! limited by [`Config`]. SCTP itself neither encrypts nor authenticates: whoever can read
//! the packets of an association can also forge them.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod association;
mod config;
mod cookie;
mod endpoint;
mod event;
mod number;
pub mod packet;

pub use config::{Config, InvalidConfig};
pub use endpoint::{ConnectError, Endpoint, SendError};
pub use event::{Action, AssociationId, CloseReason, Ctx, Datagram, Event, Message};
