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
    sbi::{namf, nausf, nsmf, nudm},
};
use rusty_core_gnb::{self as gnb, Downlink, Gnb, Uplink};
use rusty_core_node::{Ctx, HideKeys, Input, Node, NodeId};
use rusty_core_udm::{self as udm, Udm};
use rusty_core_ue::{self as ue, Command, Phone};
use serde::{Deserialize, Serialize};

use crate::timeline::{NoEvent, StepDue, Timeline};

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
    /// A simulated phone.
    Phone(Box<Phone>),
    /// What tells the phones what to do.
    Timeline(Timeline),
}

/// What nodes send each other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// The octets of one NGAP message, between a gNB and the AMF.
    N2(Vec<u8>),
    /// Between the AMF and an SMF that asks it.
    Namf(namf::Message),
    /// Between the AMF and the AUSF.
    Nausf(nausf::Message),
    /// Between the AMF and an SMF, about its sessions.
    Nsmf(nsmf::Message),
    /// Between the UDM and a function that asks it.
    Nudm(nudm::Message),
    /// From a phone to a gNB.
    Uplink(Uplink),
    /// From a gNB to a phone.
    Downlink(Downlink),
    /// What the user of a phone makes it do.
    Command(Command),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::N2(octets) => Self::N2(ngap::without_keys(octets)),
            Self::Namf(message) => Self::Namf(message.without_keys()),
            Self::Nausf(message) => Self::Nausf(message.without_keys()),
            Self::Nsmf(message) => Self::Nsmf(message.without_keys()),
            Self::Nudm(message) => Self::Nudm(message.without_keys()),
            Self::Uplink(uplink) => Self::Uplink(uplink.without_keys()),
            Self::Downlink(downlink) => Self::Downlink(downlink.without_keys()),
            // Carry no key.
            Self::Command(
                Command::Register | Command::OpenSession { .. } | Command::CloseSession(_),
            ) => self.clone(),
        }
    }
}

/// Leaves out the octets of N2, because some messages there carry a key. The messages
/// between core functions hide their keys themselves.
impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::N2(octets) => write!(f, "N2({} octets)", octets.len()),
            Self::Namf(message) => message.fmt(f),
            Self::Nausf(message) => message.fmt(f),
            Self::Nsmf(message) => message.fmt(f),
            Self::Nudm(message) => message.fmt(f),
            Self::Uplink(uplink) => uplink.fmt(f),
            Self::Downlink(downlink) => downlink.fmt(f),
            Self::Command(command) => command.fmt(f),
        }
    }
}

/// What a timer is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// A timer of the AMF.
    Amf(amf::Timer),
    /// A timer of the AUSF.
    Ausf(ausf::Timer),
    /// A timer of a gNB.
    Gnb(gnb::Timer),
    /// A timer of a phone.
    Phone(ue::Timer),
    /// The timeline has something to do.
    Timeline(StepDue),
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
    /// From a phone.
    Phone(ue::Event),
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
                if let Some(input) = accept(input, to_amf, amf_timer, ctx) {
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
            Self::Phone(phone) => {
                if let Some(input) = accept(input, to_phone, phone_timer, ctx) {
                    ctx.delegate(|ctx| phone.handle(input, ctx));
                }
            }
            Self::Timeline(timeline) => {
                if let Some(input) = accept(input, |_| None, timeline_timer, ctx) {
                    ctx.delegate(|ctx| timeline.handle(input, ctx));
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
        Message::Namf(message) => Some(amf::Message::Namf(message)),
        Message::Nausf(message) => Some(amf::Message::Nausf(message)),
        Message::Nsmf(message) => Some(amf::Message::Nsmf(message)),
        Message::Nudm(message) => Some(amf::Message::Nudm(message)),
        Message::Uplink(_) | Message::Downlink(_) | Message::Command(_) => None,
    }
}

fn to_ausf(message: Message) -> Option<ausf::Message> {
    match message {
        Message::Nausf(message) => Some(ausf::Message::Nausf(message)),
        Message::Nudm(message) => Some(ausf::Message::Nudm(message)),
        Message::N2(_)
        | Message::Namf(_)
        | Message::Nsmf(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::Command(_) => None,
    }
}

fn to_udm(message: Message) -> Option<udm::Message> {
    match message {
        Message::Nudm(message) => Some(message),
        Message::N2(_)
        | Message::Namf(_)
        | Message::Nausf(_)
        | Message::Nsmf(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::Command(_) => None,
    }
}

fn to_gnb(message: Message) -> Option<gnb::Message> {
    match message {
        Message::N2(octets) => Some(gnb::Message::N2(octets)),
        Message::Uplink(uplink) => Some(gnb::Message::Uplink(uplink)),
        Message::Downlink(downlink) => Some(gnb::Message::Downlink(downlink)),
        Message::Namf(_)
        | Message::Nausf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_)
        | Message::Command(_) => None,
    }
}

fn to_phone(message: Message) -> Option<ue::Message> {
    match message {
        Message::Downlink(downlink) => Some(ue::Message::Downlink(downlink_to_phone(downlink))),
        Message::Command(command) => Some(ue::Message::Command(command)),
        Message::N2(_)
        | Message::Namf(_)
        | Message::Nausf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_)
        | Message::Uplink(_) => None,
    }
}

fn amf_timer(timer: Timer) -> Option<amf::Timer> {
    match timer {
        Timer::Amf(timer) => Some(timer),
        Timer::Ausf(_) | Timer::Gnb(_) | Timer::Phone(_) | Timer::Timeline(_) => None,
    }
}

fn ausf_timer(timer: Timer) -> Option<ausf::Timer> {
    match timer {
        Timer::Ausf(timer) => Some(timer),
        Timer::Amf(_) | Timer::Gnb(_) | Timer::Phone(_) | Timer::Timeline(_) => None,
    }
}

fn gnb_timer(timer: Timer) -> Option<gnb::Timer> {
    match timer {
        Timer::Gnb(timer) => Some(timer),
        Timer::Amf(_) | Timer::Ausf(_) | Timer::Phone(_) | Timer::Timeline(_) => None,
    }
}

fn phone_timer(timer: Timer) -> Option<ue::Timer> {
    match timer {
        Timer::Phone(timer) => Some(timer),
        Timer::Amf(_) | Timer::Ausf(_) | Timer::Gnb(_) | Timer::Timeline(_) => None,
    }
}

fn timeline_timer(timer: Timer) -> Option<StepDue> {
    match timer {
        Timer::Timeline(timer) => Some(timer),
        Timer::Amf(_) | Timer::Ausf(_) | Timer::Gnb(_) | Timer::Phone(_) => None,
    }
}

/// The gNB and the phone each have their own type for the radio, because neither
/// may depend on the other.
fn downlink_to_phone(downlink: Downlink) -> ue::Downlink {
    match downlink {
        Downlink::Reject => ue::Downlink::Reject,
        Downlink::Nas(nas) => ue::Downlink::Nas(nas),
        Downlink::Release => ue::Downlink::Release,
    }
}

fn downlink_from_phone(downlink: ue::Downlink) -> Downlink {
    match downlink {
        ue::Downlink::Reject => Downlink::Reject,
        ue::Downlink::Nas(nas) => Downlink::Nas(nas),
        ue::Downlink::Release => Downlink::Release,
    }
}

impl From<amf::Message> for Message {
    fn from(message: amf::Message) -> Self {
        match message {
            amf::Message::N2(octets) => Self::N2(octets),
            amf::Message::Namf(message) => Self::Namf(message),
            amf::Message::Nausf(message) => Self::Nausf(message),
            amf::Message::Nsmf(message) => Self::Nsmf(message),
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

impl From<ue::Message> for Message {
    fn from(message: ue::Message) -> Self {
        match message {
            ue::Message::Command(command) => Self::Command(command),
            ue::Message::Uplink(uplink) => Self::Uplink(match uplink {
                ue::Uplink::Connect { cause, s_tmsi, nas } => {
                    Uplink::Connect { cause, s_tmsi, nas }
                }
                ue::Uplink::Nas(nas) => Uplink::Nas(nas),
                ue::Uplink::Release => Uplink::Release,
            }),
            ue::Message::Downlink(downlink) => Self::Downlink(downlink_from_phone(downlink)),
        }
    }
}

impl From<amf::Timer> for Timer {
    fn from(timer: amf::Timer) -> Self {
        Self::Amf(timer)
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

impl From<ue::Timer> for Timer {
    fn from(timer: ue::Timer) -> Self {
        Self::Phone(timer)
    }
}

impl From<StepDue> for Timer {
    fn from(timer: StepDue) -> Self {
        Self::Timeline(timer)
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

impl From<ue::Event> for Event {
    fn from(event: ue::Event) -> Self {
        Self::Phone(event)
    }
}

impl From<NoEvent> for Event {
    fn from(event: NoEvent) -> Self {
        match event {}
    }
}
