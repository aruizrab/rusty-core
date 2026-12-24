//! Access and mobility management function (AMF).
//!
//! [`Amf`] is the state machine. It speaks NGAP with the gNBs over N2
//! (TS 38.413) and knows each by the [`NodeId`] that its messages come from. For
//! now it only accepts and refuses gNBs. It drops every other message and reports
//! [`Event::Ignored`].

#![no_std]

extern crate alloc;

mod interface;
mod ng_setup;

use alloc::{collections::BTreeMap, vec::Vec};

use rusty_core_codec::ngap::{self, EncodeError, NodeName};
use rusty_core_node::{Ctx, Input, Node, NodeId};
use rusty_core_types::{GnbId, Guami, Plmn, Snssai};
use serde::{Deserialize, Serialize};

pub use interface::{Event, Message, Timer};

/// What an operator decides about an AMF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Its name, for people.
    pub name: NodeName,
    /// Its identity. The network in it is the one that the AMF serves.
    pub guami: Guami,
    /// The slices of that network, 1 to 1024.
    pub slices: Vec<Snssai>,
}

/// A gNB that completed NG Setup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gnb {
    /// The network in the identity of the gNB.
    pub plmn: Plmn,
    /// The gNB within that network.
    pub id: GnbId,
}

/// The state of an AMF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amf {
    config: Config,
    gnbs: BTreeMap<NodeId, Gnb>,
}

impl Amf {
    /// Creates an AMF that knows no gNB yet.
    ///
    /// # Errors
    ///
    /// If no gNB could be told about the configuration, because it has no slices
    /// or too many.
    pub fn new(config: Config) -> Result<Self, EncodeError> {
        ngap::Message::from(ng_setup::response(&config, None)).encode()?;
        Ok(Self {
            config,
            gnbs: BTreeMap::new(),
        })
    }

    /// The gNB at `node`, if it completed NG Setup.
    #[must_use]
    pub fn gnb(&self, node: NodeId) -> Option<&Gnb> {
        self.gnbs.get(&node)
    }

    fn receive_ngap(&mut self, from: NodeId, octets: &[u8], ctx: &mut Ctx<'_, Self>) {
        let received = match ngap::Message::decode(octets) {
            Ok(received) => received,
            Err(error) => {
                if let Some(answer) = error.answer() {
                    // This setup failed as well, so it also erases an earlier one.
                    if matches!(answer, ngap::Message::NgSetupFailure(_)) {
                        self.gnbs.remove(&from);
                    }
                    send_ngap(from, &answer, ctx);
                }
                ctx.emit(|| Event::Unreadable(error));
                return;
            }
        };
        match received.message {
            ngap::Message::NgSetupRequest(request) => {
                self.set_up_gnb(from, &request, received.ignored, ctx);
            }
            _ => ctx.emit(|| Event::Ignored),
        }
    }
}

impl Node for Amf {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match input {
            // The gNB speaks first (TS 38.413 §8.7.1.1).
            Input::Start => {}
            Input::Message {
                from,
                message: Message::N2(octets),
            } => self.receive_ngap(from, &octets, ctx),
            Input::Timer(timer) => match timer {},
        }
    }
}

/// Returns whether the message could be sent.
fn send_ngap(to: NodeId, message: &ngap::Message, ctx: &mut Ctx<'_, Amf>) -> bool {
    match message.encode() {
        Ok(octets) => {
            ctx.send(to, Message::N2(octets));
            true
        }
        Err(error) => {
            ctx.emit(|| Event::NotSent(error));
            false
        }
    }
}
