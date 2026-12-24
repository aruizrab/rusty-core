//! One type for all state machines, so that they can run together.
//!
//! The state machines do not know each other. Each has its own message type, and
//! this module says which variants mean the same. To add a kind of node, give it
//! a variant in [`AnyNode`], and one in [`Timer`] and [`Event`] if it has any. A
//! message that two kinds exchange is one variant of [`Message`].

use rusty_core_amf::{self as amf, Amf};
use rusty_core_codec::ngap;
use rusty_core_gnb::{self as gnb, Downlink, Gnb, Uplink};
use rusty_core_node::{Ctx, HideKeys, Input, Node, NodeId};
use serde::{Deserialize, Serialize};

/// Any node of a run.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum AnyNode {
    /// The access and mobility management function.
    Amf(Amf),
    /// A simulated base station.
    Gnb(Gnb),
}

/// What nodes send each other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// The octets of one NGAP message, between a gNB and the AMF.
    N2(Vec<u8>),
    /// From a phone to a gNB.
    Uplink(Uplink),
    /// From a gNB to a phone.
    Downlink(Downlink),
}

/// NAS messages carry no keys, so what a phone hears and says stays as it is.
impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::N2(octets) => Self::N2(ngap::without_keys(octets)),
            Self::Uplink(uplink) => Self::Uplink(uplink.clone()),
            Self::Downlink(downlink) => Self::Downlink(downlink.clone()),
        }
    }
}

/// Leaves out the octets of N2, because some messages there carry a key.
impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::N2(octets) => write!(f, "N2({} octets)", octets.len()),
            Self::Uplink(uplink) => uplink.fmt(f),
            Self::Downlink(downlink) => downlink.fmt(f),
        }
    }
}

/// What a timer is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// A timer of a gNB.
    Gnb(gnb::Timer),
}

/// What a node reports about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// From the AMF.
    Amf(amf::Event),
    /// From a gNB.
    Gnb(gnb::Event),
    /// A message was dropped, because this kind of node never gets such messages.
    Misdirected {
        /// The node that sent it.
        from: NodeId,
    },
}

impl Node for AnyNode {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match self {
            Self::Amf(amf) => {
                let input = match input {
                    Input::Start => Input::Start,
                    Input::Message { from, message } => match message {
                        Message::N2(octets) => Input::Message {
                            from,
                            message: amf::Message::N2(octets),
                        },
                        Message::Uplink(_) | Message::Downlink(_) => {
                            ctx.emit(|| Event::Misdirected { from });
                            return;
                        }
                    },
                    // A node only gets timers that it set itself.
                    Input::Timer(Timer::Gnb(_)) => return,
                };
                ctx.delegate(|ctx| amf.handle(input, ctx));
            }
            Self::Gnb(gnb) => {
                let input = match input {
                    Input::Start => Input::Start,
                    Input::Message { from, message } => Input::Message {
                        from,
                        message: match message {
                            Message::N2(octets) => gnb::Message::N2(octets),
                            Message::Uplink(uplink) => gnb::Message::Uplink(uplink),
                            Message::Downlink(downlink) => gnb::Message::Downlink(downlink),
                        },
                    },
                    Input::Timer(Timer::Gnb(timer)) => Input::Timer(timer),
                };
                ctx.delegate(|ctx| gnb.handle(input, ctx));
            }
        }
    }
}

impl From<amf::Message> for Message {
    fn from(message: amf::Message) -> Self {
        match message {
            amf::Message::N2(octets) => Self::N2(octets),
        }
    }
}

impl From<gnb::Message> for Message {
    fn from(message: gnb::Message) -> Self {
        match message {
            gnb::Message::N2(octets) => Self::N2(octets),
            gnb::Message::Uplink(uplink) => Self::Uplink(uplink),
            gnb::Message::Downlink(downlink) => Self::Downlink(downlink),
        }
    }
}

impl From<amf::Timer> for Timer {
    fn from(timer: amf::Timer) -> Self {
        match timer {}
    }
}

impl From<gnb::Timer> for Timer {
    fn from(timer: gnb::Timer) -> Self {
        Self::Gnb(timer)
    }
}

impl From<amf::Event> for Event {
    fn from(event: amf::Event) -> Self {
        Self::Amf(event)
    }
}

impl From<gnb::Event> for Event {
    fn from(event: gnb::Event) -> Self {
        Self::Gnb(event)
    }
}
