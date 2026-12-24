//! One type for all state machines, so that they can run together.
//!
//! The state machines do not know each other. Each has its own message type, and
//! this module says which variants mean the same. To add a kind of node, give it
//! a variant in [`AnyNode`], and one in [`Timer`] and [`Event`] if it has any. A
//! message that two kinds exchange is one variant of [`Message`].

use rusty_core_amf::{self as amf, Amf};
use rusty_core_ausf::{self as ausf, Ausf};
use rusty_core_codec::{
    ngap,
    sbi::{nausf, nudm},
};
use rusty_core_gnb::{self as gnb, Downlink, Gnb, Uplink};
use rusty_core_node::{Ctx, HideKeys, Input, Node, NodeId};
use rusty_core_udm::{self as udm, Udm};
use serde::{Deserialize, Serialize};

/// Any node of a run.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum AnyNode {
    /// The access and mobility management function.
    Amf(Amf),
    /// The authentication server function.
    Ausf(Ausf),
    /// The unified data management function.
    Udm(Udm),
    /// A simulated base station.
    Gnb(Gnb),
}

/// What nodes send each other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// The octets of one NGAP message, between a gNB and the AMF.
    N2(Vec<u8>),
    /// Between the AMF and the AUSF.
    Nausf(nausf::Message),
    /// Between the UDM and a function that asks it.
    Nudm(nudm::Message),
    /// From a phone to a gNB.
    Uplink(Uplink),
    /// From a gNB to a phone.
    Downlink(Downlink),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::N2(octets) => Self::N2(ngap::without_keys(octets)),
            Self::Nausf(message) => Self::Nausf(message.without_keys()),
            Self::Nudm(message) => Self::Nudm(message.without_keys()),
            Self::Uplink(uplink) => Self::Uplink(uplink.without_keys()),
            Self::Downlink(downlink) => Self::Downlink(downlink.without_keys()),
        }
    }
}

/// Leaves out the octets of N2, because some messages there carry a key. The messages
/// between core functions hide their keys themselves.
impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::N2(octets) => write!(f, "N2({} octets)", octets.len()),
            Self::Nausf(message) => message.fmt(f),
            Self::Nudm(message) => message.fmt(f),
            Self::Uplink(uplink) => uplink.fmt(f),
            Self::Downlink(downlink) => downlink.fmt(f),
        }
    }
}

/// What a timer is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// A timer of the AUSF.
    Ausf(ausf::Timer),
    /// A timer of a gNB.
    Gnb(gnb::Timer),
}

/// What a node reports about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// From the AMF.
    Amf(amf::Event),
    /// From the AUSF.
    Ausf(ausf::Event),
    /// From the UDM.
    Udm(udm::Event),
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
                if let Some(input) = accept(input, to_amf, |_| None, ctx) {
                    ctx.delegate(|ctx| amf.handle(input, ctx));
                }
            }
            Self::Ausf(ausf) => {
                if let Some(input) = accept(input, to_ausf, ausf_timer, ctx) {
                    ctx.delegate(|ctx| ausf.handle(input, ctx));
                }
            }
            Self::Udm(udm) => {
                if let Some(input) = accept(input, to_udm, |_| None, ctx) {
                    ctx.delegate(|ctx| udm.handle(input, ctx));
                }
            }
            Self::Gnb(gnb) => {
                if let Some(input) = accept(input, to_gnb, gnb_timer, ctx) {
                    ctx.delegate(|ctx| gnb.handle(input, ctx));
                }
            }
        }
    }
}

/// Turns an input into one for a certain kind of node. Returns `None` and reports it if
/// that kind never gets such messages.
fn accept<M, T>(
    input: Input<Message, Timer>,
    message_for: impl FnOnce(Message) -> Option<M>,
    timer_for: impl FnOnce(Timer) -> Option<T>,
    ctx: &mut Ctx<'_, AnyNode>,
) -> Option<Input<M, T>> {
    match input {
        Input::Start => Some(Input::Start),
        Input::Message { from, message } => {
            let message = message_for(message);
            if message.is_none() {
                ctx.emit(|| Event::Misdirected { from });
            }
            Some(Input::Message {
                from,
                message: message?,
            })
        }
        // A node only gets timers that it set itself.
        Input::Timer(timer) => timer_for(timer).map(Input::Timer),
    }
}

fn to_amf(message: Message) -> Option<amf::Message> {
    match message {
        Message::N2(octets) => Some(amf::Message::N2(octets)),
        Message::Nausf(message) => Some(amf::Message::Nausf(message)),
        Message::Nudm(message) => Some(amf::Message::Nudm(message)),
        Message::Uplink(_) | Message::Downlink(_) => None,
    }
}

fn to_ausf(message: Message) -> Option<ausf::Message> {
    match message {
        Message::Nausf(message) => Some(ausf::Message::Nausf(message)),
        Message::Nudm(message) => Some(ausf::Message::Nudm(message)),
        Message::N2(_) | Message::Uplink(_) | Message::Downlink(_) => None,
    }
}

fn to_udm(message: Message) -> Option<udm::Message> {
    match message {
        Message::Nudm(message) => Some(message),
        Message::N2(_) | Message::Nausf(_) | Message::Uplink(_) | Message::Downlink(_) => None,
    }
}

fn to_gnb(message: Message) -> Option<gnb::Message> {
    match message {
        Message::N2(octets) => Some(gnb::Message::N2(octets)),
        Message::Uplink(uplink) => Some(gnb::Message::Uplink(uplink)),
        Message::Downlink(downlink) => Some(gnb::Message::Downlink(downlink)),
        Message::Nausf(_) | Message::Nudm(_) => None,
    }
}

fn ausf_timer(timer: Timer) -> Option<ausf::Timer> {
    match timer {
        Timer::Ausf(timer) => Some(timer),
        Timer::Gnb(_) => None,
    }
}

fn gnb_timer(timer: Timer) -> Option<gnb::Timer> {
    match timer {
        Timer::Gnb(timer) => Some(timer),
        Timer::Ausf(_) => None,
    }
}

impl From<amf::Message> for Message {
    fn from(message: amf::Message) -> Self {
        match message {
            amf::Message::N2(octets) => Self::N2(octets),
            amf::Message::Nausf(message) => Self::Nausf(message),
            amf::Message::Nudm(message) => Self::Nudm(message),
        }
    }
}

impl From<ausf::Message> for Message {
    fn from(message: ausf::Message) -> Self {
        match message {
            ausf::Message::Nausf(message) => Self::Nausf(message),
            ausf::Message::Nudm(message) => Self::Nudm(message),
        }
    }
}

impl From<udm::Message> for Message {
    fn from(message: udm::Message) -> Self {
        Self::Nudm(message)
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

impl From<ausf::Timer> for Timer {
    fn from(timer: ausf::Timer) -> Self {
        Self::Ausf(timer)
    }
}

impl From<udm::Timer> for Timer {
    fn from(timer: udm::Timer) -> Self {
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

impl From<ausf::Event> for Event {
    fn from(event: ausf::Event) -> Self {
        Self::Ausf(event)
    }
}

impl From<udm::Event> for Event {
    fn from(event: udm::Event) -> Self {
        Self::Udm(event)
    }
}

impl From<gnb::Event> for Event {
    fn from(event: gnb::Event) -> Self {
        Self::Gnb(event)
    }
}
