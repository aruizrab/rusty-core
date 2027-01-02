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
    pfcp::delivery::Datagram,
    sbi::{OwnOverload, namf, nausf, neir, nnsacf, nnssf, npcf, nsmf, nudm},
    traffic::{IpPacket, TunnelDatagram},
    xnap,
};
use rusty_core_data_network::{self as data_network, DataNetwork};
use rusty_core_eir::{self as eir, Eir};
use rusty_core_gnb::{self as gnb, Downlink, Gnb, Uplink};
use rusty_core_node::{Ctx, Effect, HideKeys, Input, Node, NodeId};
use rusty_core_nsacf::{self as nsacf, Nsacf};
use rusty_core_nssf::{self as nssf, Nssf};
use rusty_core_pcf::{self as pcf, Pcf};
use rusty_core_smf::{self as smf, Smf};
use rusty_core_types::Snssai;
use rusty_core_udm::{self as udm, Udm};
use rusty_core_ue::{self as ue, Command, Phone};
use rusty_core_upf::{self as upf, Upf};
use serde::{Deserialize, Serialize};

use crate::{
    limits::LimitEvent,
    measurements::Measured,
    timeline::{Change, StepEvent},
};

/// Any node of a run.
///
/// Large ones have memory of their own, because every phone takes as much as the largest variant.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum AnyNode {
    /// The access and mobility management function.
    Amf(Box<Amf>),
    /// The authentication server function.
    Ausf(Box<Ausf>),
    /// The unified data management function.
    Udm(Box<Udm>),
    /// The network slice selection function.
    Nssf(Box<Nssf>),
    /// The policy control function.
    Pcf(Box<Pcf>),
    /// The equipment identity register.
    Eir(Box<Eir>),
    /// The network slice admission control function.
    Nsacf(Box<Nsacf>),
    /// The session management function.
    Smf(Box<Smf>),
    /// The user plane function.
    Upf(Box<Upf>),
    /// What the phones reach through the UPF.
    DataNetwork(Box<DataNetwork>),
    /// A simulated base station.
    Gnb(Box<Gnb>),
    /// A simulated phone.
    Phone(Box<Phone>),
}

const _: () = assert!(
    size_of::<AnyNode>() <= 32,
    "it wastes memory for each phone"
);

/// What nodes send each other.
///
/// Large ones have memory of their own, because a run moves each message many times, and most of
/// them are user packets.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// The octets of one NGAP message, between a gNB and the AMF.
    N2(Vec<u8>),
    /// To one end of N2, in the name of the other: the association between them is lost.
    /// No node sends this. It is for whoever carries N2, who has to tell both ends.
    N2Lost,
    /// To a core function, in its own name: whether it gets more messages than it can handle. No node sends this. It
    /// is for whoever makes messages wait.
    Overloaded(bool),
    /// Between the AMF and an SMF that asks it.
    Namf(Box<namf::Message>),
    /// Between the AMF and the AUSF.
    Nausf(Box<nausf::Message>),
    /// Between the AMF and the NSSF.
    Nnssf(Box<nnssf::Message>),
    /// Between the PCF and an SMF or the AMF.
    Npcf(Box<npcf::Message>),
    /// Between the AMF and the equipment identity register.
    Neir(neir::Message),
    /// Between the AMF or the SMF and the NSACF.
    Nnsacf(nnsacf::Message),
    /// Between the AMF and an SMF, about its sessions.
    Nsmf(Box<nsmf::Message>),
    /// Between the UDM and a function that asks it.
    Nudm(Box<nudm::Message>),
    /// The octets of one PFCP message, between an SMF and a UPF.
    N4(Datagram),
    /// The octets of one GTP-U packet, between a gNB and a UPF.
    N3(TunnelDatagram),
    /// The octets of one `XnAP` message, between two gNBs.
    Xn(Vec<u8>),
    /// The octets of one GTP-U packet, between two gNBs of which a phone went from one to the other.
    XnU(TunnelDatagram),
    /// One IP packet, between a UPF and a data network.
    N6(IpPacket),
    /// From a phone to a gNB.
    Uplink(Uplink),
    /// From a gNB to a phone.
    Downlink(Downlink),
    /// Back to a phone, in the name of the gNB: this was not sent yet when the phone left the cell.
    UplinkNotSent(Uplink),
    /// Back to a gNB, in the name of the phone: the same.
    DownlinkNotSent(Downlink),
    /// What the user of a phone makes it do.
    Command(Command),
    /// What the operator of the AMF makes it do.
    AmfCommand(amf::Command),
    /// What the operator of the SMF makes it do.
    SmfCommand(smf::Command),
    /// What the operator of the NSSF makes it do.
    NssfCommand(nssf::Command),
    /// What the operator of the PCF makes it do.
    PcfCommand(Box<pcf::Command>),
    /// What the operator of a gNB makes it do.
    GnbCommand(gnb::Command),
}

const _: () = assert!(
    size_of::<Message>() <= 80,
    "it takes time each time that a message moves"
);

impl Message {
    /// The slice that it tells the NSSF to take away.
    #[must_use]
    pub const fn withdrawn_slice(&self) -> Option<Snssai> {
        match self {
            Self::NssfCommand(nssf::Command::Withdraw { slice, .. }) => Some(*slice),
            _ => None,
        }
    }
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::N2(octets) => Self::N2(ngap::without_keys(octets)),
            Self::Namf(message) => Self::Namf(Box::new(message.without_keys())),
            Self::Nausf(message) => Self::Nausf(Box::new(message.without_keys())),
            Self::Nnssf(message) => Self::Nnssf(Box::new(message.without_keys())),
            Self::Npcf(message) => Self::Npcf(Box::new(message.without_keys())),
            Self::PcfCommand(command) => Self::PcfCommand(Box::new(command.without_keys())),
            Self::Neir(message) => Self::Neir(message.without_keys()),
            Self::Nsmf(message) => Self::Nsmf(Box::new(message.without_keys())),
            Self::Nudm(message) => Self::Nudm(Box::new(message.without_keys())),
            Self::Nnsacf(message) => Self::Nnsacf(message.without_keys()),
            Self::N4(datagram) => Self::N4(datagram.without_keys()),
            Self::N3(datagram) => Self::N3(datagram.without_keys()),
            Self::XnU(datagram) => Self::XnU(datagram.without_keys()),
            Self::Xn(octets) => Self::Xn(xnap::without_keys(octets)),
            Self::N6(packet) => Self::N6(packet.without_keys()),
            Self::Uplink(uplink) => Self::Uplink(uplink.without_keys()),
            Self::Downlink(downlink) => Self::Downlink(downlink.without_keys()),
            Self::UplinkNotSent(uplink) => Self::UplinkNotSent(uplink.without_keys()),
            Self::DownlinkNotSent(downlink) => Self::DownlinkNotSent(downlink.without_keys()),
            // Carry no key.
            Self::N2Lost
            | Self::Overloaded(_)
            | Self::Command(
                Command::Register
                | Command::Deregister
                | Command::SwitchOff
                | Command::Vanish { .. }
                | Command::OpenSession { .. }
                | Command::CloseSession(_)
                | Command::StopWanting(_)
                | Command::Ping { .. }
                | Command::ChangeTraffic { .. }
                | Command::EndTraffic { .. }
                | Command::Move { .. }
                | Command::Misbehave { .. },
            )
            | Self::AmfCommand(amf::Command::Deregister { supi: _, cause: _ })
            | Self::SmfCommand(smf::Command::ReleaseSession {
                supi: _,
                session: _,
                cause: _,
            })
            | Self::NssfCommand(
                nssf::Command::Withdraw { slice: _, areas: _ }
                | nssf::Command::Restore {
                    slice: _,
                    areas: _,
                    except: _,
                },
            )
            | Self::GnbCommand(
                gnb::Command::AddNeighbor {
                    gnb: _,
                    neighbor: _,
                }
                | gnb::Command::TakePhones(_)
                | gnb::Command::HandOver { .. }
                | gnb::Command::Carry(_)
                | gnb::Command::AddSecond { .. }
                | gnb::Command::MoveSessions { .. }
                | gnb::Command::ReleaseSecond { .. }
                | gnb::Command::ReplaceSecond { .. },
            ) => self.clone(),
        }
    }
}

/// Leaves out the octets of N2 and Xn, because some messages there carry a key. The messages
/// between core functions hide their keys themselves.
impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::N2(octets) => write!(f, "N2({} octets)", octets.len()),
            Self::N2Lost => f.write_str("N2Lost"),
            Self::Overloaded(is_overloaded) => write!(f, "Overloaded({is_overloaded})"),
            Self::Namf(message) => message.fmt(f),
            Self::Nausf(message) => message.fmt(f),
            Self::Nnssf(message) => message.fmt(f),
            Self::Npcf(message) => message.fmt(f),
            Self::Neir(message) => message.fmt(f),
            Self::Nnsacf(message) => message.fmt(f),
            Self::Nsmf(message) => message.fmt(f),
            Self::Nudm(message) => message.fmt(f),
            Self::N4(datagram) => datagram.fmt(f),
            Self::N3(datagram) | Self::XnU(datagram) => datagram.fmt(f),
            Self::Xn(octets) => write!(f, "Xn({} octets)", octets.len()),
            Self::N6(packet) => packet.fmt(f),
            Self::Uplink(uplink) => uplink.fmt(f),
            Self::Downlink(downlink) => downlink.fmt(f),
            Self::UplinkNotSent(uplink) => write!(f, "NotSent({uplink:?})"),
            Self::DownlinkNotSent(downlink) => write!(f, "NotSent({downlink:?})"),
            Self::Command(command) => command.fmt(f),
            Self::AmfCommand(command) => command.fmt(f),
            Self::SmfCommand(command) => command.fmt(f),
            Self::NssfCommand(command) => command.fmt(f),
            Self::PcfCommand(command) => command.fmt(f),
            Self::GnbCommand(command) => command.fmt(f),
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
    /// A timer of the PCF.
    Pcf(pcf::Timer),
    /// A timer of the SMF.
    Smf(smf::Timer),
    /// A timer of the UPF.
    Upf(upf::Timer),
    /// A timer of a host in the data network.
    DataNetwork(data_network::Timer),
    /// A timer of a gNB.
    Gnb(gnb::Timer),
    /// A timer of a phone.
    Phone(ue::Timer),
}

/// What goes on by the clock, again and again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeated {
    /// The traffic of a phone, which steps can change.
    Traffic,
    /// What a node does whatever happens, such as heartbeats.
    Upkeep,
}

/// What a node reports about itself, or what is measured of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// From the AMF.
    Amf(amf::Event),
    /// From the AUSF.
    Ausf(ausf::Event),
    /// From the UDM.
    Udm(udm::Event),
    /// From the NSSF.
    Nssf(nssf::Event),
    /// From the PCF.
    Pcf(pcf::Event),
    /// From the equipment identity register.
    Eir(eir::Event),
    /// Of the NSACF.
    Nsacf(nsacf::Event),
    /// From the SMF.
    Smf(smf::Event),
    /// From the UPF.
    Upf(upf::Event),
    /// From a data network.
    DataNetwork(data_network::Event),
    /// From a gNB.
    Gnb(gnb::Event),
    /// From a phone.
    Phone(ue::Event),
    /// A message was dropped, because this kind of node never gets such messages.
    Misdirected {
        /// The node that sent it.
        from: NodeId,
    },
    /// What the timeline says about a step.
    Step(StepEvent),
    /// Somebody added this to the run while it goes on. The timeline says so.
    Changed(Change),
    /// What was measured of the node in an interval that ends now.
    Measured(Measured),
    /// What a limit did to the messages of others. The node is where it is, such as the gNB of a
    /// cell.
    Limit(LimitEvent),
}

const _: () = assert!(
    size_of::<Effect<Message, Timer, Event>>() <= 128,
    "the compiler calls a function to copy it, each time that a node does something"
);

impl AnyNode {
    /// What a core function tells others about how much it has to do. The others say nothing about that.
    pub(crate) fn overload(&mut self) -> Option<&mut OwnOverload> {
        match self {
            Self::Ausf(ausf) => Some(ausf.overload()),
            Self::Udm(udm) => Some(udm.overload()),
            Self::Nssf(nssf) => Some(nssf.overload()),
            Self::Nsacf(nsacf) => Some(nsacf.overload()),
            Self::Pcf(pcf) => Some(pcf.overload()),
            Self::Eir(eir) => Some(eir.overload()),
            Self::Smf(smf) => Some(smf.overload()),
            Self::Upf(upf) => Some(upf.overload()),
            Self::Amf(_) | Self::DataNetwork(_) | Self::Gnb(_) | Self::Phone(_) => None,
        }
    }
}

impl Node for AnyNode {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn restart_after(&mut self, before: &Self) {
        match (self, before) {
            (Self::Gnb(gnb), Self::Gnb(before)) => gnb.restart_after(before),
            (Self::Nssf(nssf), Self::Nssf(before)) => nssf.restart_after(before),
            (Self::Pcf(pcf), Self::Pcf(before)) => pcf.restart_after(before),
            (Self::Upf(upf), Self::Upf(before)) => upf.restart_after(before),
            _ => {}
        }
    }

    fn start_after(&mut self, before: &Self) {
        match (self, before) {
            (Self::Gnb(gnb), Self::Gnb(before)) => gnb.start_after(before),
            // Only gNBs can be off.
            (node, before) => node.restart_after(before),
        }
    }

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        // The AMF and the SMF do more about it, so they get the message too.
        if let Input::Message {
            message: Message::Overloaded(is_overloaded),
            ..
        } = &input
            && !matches!(self, Self::Amf(_) | Self::Smf(_))
            && let Some(overload) = self.overload()
        {
            return overload.set(*is_overloaded, ctx.now());
        }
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
            Self::Nssf(nssf) => {
                if let Some(input) = accept(input, to_nssf, |_| None, ctx) {
                    ctx.delegate(|ctx| nssf.handle(input, ctx));
                }
            }
            Self::Pcf(pcf) => {
                if let Some(input) = accept(input, to_pcf, pcf_timer, ctx) {
                    ctx.delegate(|ctx| pcf.handle(input, ctx));
                }
            }
            Self::Eir(eir) => {
                if let Some(input) = accept(input, to_eir, |_| None, ctx) {
                    ctx.delegate(|ctx| eir.handle(input, ctx));
                }
            }
            Self::Nsacf(nsacf) => {
                if let Some(input) = accept(input, to_nsacf, |_| None, ctx) {
                    ctx.delegate(|ctx| nsacf.handle(input, ctx));
                }
            }
            Self::Smf(smf) => {
                if let Some(input) = accept(input, to_smf, smf_timer, ctx) {
                    ctx.delegate(|ctx| smf.handle(input, ctx));
                }
            }
            Self::Upf(upf) => {
                if let Some(input) = accept(input, to_upf, upf_timer, ctx) {
                    ctx.delegate(|ctx| upf.handle(input, ctx));
                }
            }
            Self::DataNetwork(network) => {
                if let Some(input) = accept(input, to_data_network, data_network_timer, ctx) {
                    ctx.delegate(|ctx| network.handle(input, ctx));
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
        Message::N2Lost => Some(amf::Message::N2Lost),
        Message::Overloaded(is_overloaded) => Some(amf::Message::Overloaded(is_overloaded)),
        Message::Namf(message) => Some(amf::Message::Namf(*message)),
        Message::Nausf(message) => Some(amf::Message::Nausf(*message)),
        Message::Nnssf(message) => Some(amf::Message::Nnssf(*message)),
        Message::Npcf(message) => Some(amf::Message::Npcf(*message)),
        Message::Nsmf(message) => Some(amf::Message::Nsmf(*message)),
        Message::Nudm(message) => Some(amf::Message::Nudm(*message)),
        Message::Neir(message) => Some(amf::Message::Neir(message)),
        Message::Nnsacf(message) => Some(amf::Message::Nnsacf(message)),
        Message::AmfCommand(command) => Some(amf::Message::Command(command)),
        Message::Xn(_)
        | Message::XnU(_)
        | Message::N4(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_)
        | Message::N3(_)
        | Message::N6(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::Command(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_) => None,
    }
}

fn to_ausf(message: Message) -> Option<ausf::Message> {
    match message {
        Message::Nausf(message) => Some(ausf::Message::Nausf(*message)),
        Message::Nudm(message) => Some(ausf::Message::Nudm(*message)),
        Message::N2(_)
        | Message::N2Lost
        | Message::Overloaded(_)
        | Message::Nnssf(_)
        | Message::Xn(_)
        | Message::XnU(_)
        | Message::Namf(_)
        | Message::Nsmf(_)
        | Message::N4(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_)
        | Message::N3(_)
        | Message::N6(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::Npcf(_)
        | Message::Neir(_)
        | Message::Nnsacf(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_) => None,
    }
}

fn to_udm(message: Message) -> Option<udm::Message> {
    match message {
        Message::Nudm(message) => Some(*message),
        Message::N2(_)
        | Message::N2Lost
        | Message::Overloaded(_)
        | Message::Xn(_)
        | Message::XnU(_)
        | Message::Namf(_)
        | Message::Nausf(_)
        | Message::Nnssf(_)
        | Message::Nsmf(_)
        | Message::N4(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_)
        | Message::N3(_)
        | Message::N6(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::Npcf(_)
        | Message::Neir(_)
        | Message::Nnsacf(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_) => None,
    }
}

fn to_nssf(message: Message) -> Option<nssf::Message> {
    match message {
        Message::Nnssf(message) => Some(nssf::Message::Nnssf(*message)),
        Message::NssfCommand(command) => Some(nssf::Message::Command(command)),
        Message::N2(_)
        | Message::N2Lost
        | Message::Overloaded(_)
        | Message::Xn(_)
        | Message::Namf(_)
        | Message::Nausf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_)
        | Message::N4(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_)
        | Message::N3(_)
        | Message::XnU(_)
        | Message::N6(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::Npcf(_)
        | Message::Neir(_)
        | Message::Nnsacf(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_) => None,
    }
}

fn to_pcf(message: Message) -> Option<pcf::Message> {
    match message {
        Message::Npcf(message) => Some(pcf::Message::Npcf(*message)),
        Message::PcfCommand(command) => Some(pcf::Message::Command(*command)),
        Message::N2(_)
        | Message::N2Lost
        | Message::Overloaded(_)
        | Message::Xn(_)
        | Message::Namf(_)
        | Message::Nausf(_)
        | Message::Nnssf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_)
        | Message::N4(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_)
        | Message::N3(_)
        | Message::XnU(_)
        | Message::N6(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::Neir(_)
        | Message::Nnsacf(_)
        | Message::NssfCommand(_)
        | Message::GnbCommand(_) => None,
    }
}

fn to_eir(message: Message) -> Option<eir::Message> {
    match message {
        Message::Neir(message) => Some(eir::Message::Neir(message)),
        Message::N2(_)
        | Message::N2Lost
        | Message::Overloaded(_)
        | Message::Xn(_)
        | Message::XnU(_)
        | Message::Namf(_)
        | Message::Nausf(_)
        | Message::Nnsacf(_)
        | Message::Nnssf(_)
        | Message::Npcf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_)
        | Message::N4(_)
        | Message::N3(_)
        | Message::N6(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_) => None,
    }
}

fn to_nsacf(message: Message) -> Option<nsacf::Message> {
    match message {
        Message::Nnsacf(message) => Some(nsacf::Message::Nnsacf(message)),
        Message::N2(_)
        | Message::N2Lost
        | Message::Xn(_)
        | Message::XnU(_)
        | Message::Namf(_)
        | Message::Nausf(_)
        | Message::Neir(_)
        | Message::Nnssf(_)
        | Message::Npcf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_)
        | Message::N4(_)
        | Message::N3(_)
        | Message::N6(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::Overloaded(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_) => None,
    }
}

fn to_smf(message: Message) -> Option<smf::Message> {
    match message {
        Message::Namf(message) => Some(smf::Message::Namf(*message)),
        Message::Nsmf(message) => Some(smf::Message::Nsmf(*message)),
        Message::Nudm(message) => Some(smf::Message::Nudm(*message)),
        Message::Npcf(message) => Some(smf::Message::Npcf(*message)),
        Message::Nnsacf(message) => Some(smf::Message::Nnsacf(message)),
        Message::N4(datagram) => Some(smf::Message::N4(datagram)),
        Message::SmfCommand(command) => Some(smf::Message::Command(command)),
        Message::Overloaded(is_overloaded) => Some(smf::Message::Overloaded(is_overloaded)),
        Message::N2(_)
        | Message::N2Lost
        | Message::Xn(_)
        | Message::XnU(_)
        | Message::Nausf(_)
        | Message::Nnssf(_)
        | Message::Neir(_)
        | Message::N3(_)
        | Message::N6(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::NssfCommand(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_) => None,
    }
}

fn to_upf(message: Message) -> Option<upf::Message> {
    match message {
        Message::N4(datagram) => Some(upf::Message::N4(datagram)),
        Message::N3(datagram) => Some(upf::Message::N3(datagram)),
        Message::N6(packet) => Some(upf::Message::N6(packet)),
        Message::N2(_)
        | Message::N2Lost
        | Message::Overloaded(_)
        | Message::Xn(_)
        | Message::XnU(_)
        | Message::Namf(_)
        | Message::Nausf(_)
        | Message::Nnssf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::Command(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::Npcf(_)
        | Message::Neir(_)
        | Message::Nnsacf(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_) => None,
    }
}

fn to_data_network(message: Message) -> Option<IpPacket> {
    match message {
        Message::N6(packet) => Some(packet),
        Message::N2(_)
        | Message::N2Lost
        | Message::Overloaded(_)
        | Message::Xn(_)
        | Message::XnU(_)
        | Message::Namf(_)
        | Message::Nausf(_)
        | Message::Nnssf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_)
        | Message::N4(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_)
        | Message::N3(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::Npcf(_)
        | Message::Neir(_)
        | Message::Nnsacf(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_) => None,
    }
}

fn to_gnb(message: Message) -> Option<gnb::Message> {
    match message {
        Message::N2(octets) => Some(gnb::Message::N2(octets)),
        Message::N2Lost => Some(gnb::Message::N2Lost),
        Message::N3(datagram) => Some(gnb::Message::N3(datagram)),
        Message::Xn(octets) => Some(gnb::Message::Xn(octets)),
        Message::XnU(datagram) => Some(gnb::Message::XnU(datagram)),
        Message::Uplink(uplink) => Some(gnb::Message::Uplink(uplink)),
        Message::GnbCommand(command) => Some(gnb::Message::Command(command)),
        Message::Downlink(downlink) => Some(gnb::Message::Downlink(downlink)),
        Message::DownlinkNotSent(downlink) => Some(gnb::Message::NotSent(downlink)),
        Message::Namf(_)
        | Message::Overloaded(_)
        | Message::Nausf(_)
        | Message::Nnssf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_)
        | Message::N4(_)
        | Message::UplinkNotSent(_)
        | Message::N6(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::Npcf(_)
        | Message::Neir(_)
        | Message::Nnsacf(_)
        | Message::PcfCommand(_) => None,
    }
}

fn to_phone(message: Message) -> Option<ue::Message> {
    match message {
        Message::Downlink(downlink) => Some(ue::Message::Downlink(downlink_to_phone(downlink))),
        Message::UplinkNotSent(uplink) => Some(ue::Message::NotSent(uplink_to_phone(uplink))),
        Message::Command(command) => Some(ue::Message::Command(command)),
        Message::N2(_)
        | Message::N2Lost
        | Message::Overloaded(_)
        | Message::Xn(_)
        | Message::XnU(_)
        | Message::Namf(_)
        | Message::Nausf(_)
        | Message::Nnssf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_)
        | Message::N4(_)
        | Message::DownlinkNotSent(_)
        | Message::N3(_)
        | Message::N6(_)
        | Message::Uplink(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::Npcf(_)
        | Message::Neir(_)
        | Message::Nnsacf(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_) => None,
    }
}

fn amf_timer(timer: Timer) -> Option<amf::Timer> {
    match timer {
        Timer::Amf(timer) => Some(timer),
        Timer::Ausf(_)
        | Timer::Smf(_)
        | Timer::Upf(_)
        | Timer::Gnb(_)
        | Timer::DataNetwork(_)
        | Timer::Phone(_)
        | Timer::Pcf(_) => None,
    }
}

fn ausf_timer(timer: Timer) -> Option<ausf::Timer> {
    match timer {
        Timer::Ausf(timer) => Some(timer),
        Timer::Amf(_)
        | Timer::Smf(_)
        | Timer::Upf(_)
        | Timer::Gnb(_)
        | Timer::DataNetwork(_)
        | Timer::Phone(_)
        | Timer::Pcf(_) => None,
    }
}

fn smf_timer(timer: Timer) -> Option<smf::Timer> {
    match timer {
        Timer::Smf(timer) => Some(timer),
        Timer::Amf(_)
        | Timer::Ausf(_)
        | Timer::Upf(_)
        | Timer::Gnb(_)
        | Timer::DataNetwork(_)
        | Timer::Phone(_)
        | Timer::Pcf(_) => None,
    }
}

fn upf_timer(timer: Timer) -> Option<upf::Timer> {
    match timer {
        Timer::Upf(timer) => Some(timer),
        Timer::Amf(_)
        | Timer::Ausf(_)
        | Timer::Smf(_)
        | Timer::Gnb(_)
        | Timer::DataNetwork(_)
        | Timer::Phone(_)
        | Timer::Pcf(_) => None,
    }
}

fn gnb_timer(timer: Timer) -> Option<gnb::Timer> {
    match timer {
        Timer::Gnb(timer) => Some(timer),
        Timer::Amf(_)
        | Timer::Ausf(_)
        | Timer::Smf(_)
        | Timer::Upf(_)
        | Timer::DataNetwork(_)
        | Timer::Phone(_)
        | Timer::Pcf(_) => None,
    }
}

fn phone_timer(timer: Timer) -> Option<ue::Timer> {
    match timer {
        Timer::Phone(timer) => Some(timer),
        Timer::Amf(_)
        | Timer::Ausf(_)
        | Timer::Smf(_)
        | Timer::Upf(_)
        | Timer::DataNetwork(_)
        | Timer::Gnb(_)
        | Timer::Pcf(_) => None,
    }
}

fn data_network_timer(timer: Timer) -> Option<data_network::Timer> {
    match timer {
        Timer::DataNetwork(timer) => Some(timer),
        Timer::Amf(_)
        | Timer::Ausf(_)
        | Timer::Smf(_)
        | Timer::Upf(_)
        | Timer::Gnb(_)
        | Timer::Phone(_)
        | Timer::Pcf(_) => None,
    }
}

fn pcf_timer(timer: Timer) -> Option<pcf::Timer> {
    match timer {
        Timer::Pcf(timer) => Some(timer),
        Timer::Amf(_)
        | Timer::DataNetwork(_)
        | Timer::Ausf(_)
        | Timer::Smf(_)
        | Timer::Upf(_)
        | Timer::Gnb(_)
        | Timer::Phone(_) => None,
    }
}

/// The gNB and the phone each have their own type for the radio, because neither
/// may depend on the other.
fn downlink_to_phone(downlink: Downlink) -> ue::Downlink {
    match downlink {
        Downlink::Reject { wait } => ue::Downlink::Reject { wait },
        Downlink::Nas(nas) => ue::Downlink::Nas(nas),
        Downlink::Data {
            session,
            flow,
            packet,
        } => ue::Downlink::Data {
            session,
            flow,
            packet,
        },
        Downlink::SessionReady { session } => ue::Downlink::SessionReady { session },
        Downlink::SessionReleased { session } => ue::Downlink::SessionReleased { session },
        Downlink::HandOver {
            to,
            command,
            without,
        } => ue::Downlink::HandOver {
            to,
            command,
            without,
        },
        Downlink::NewKey(count) => ue::Downlink::NewKey(count),
        Downlink::Arrived => ue::Downlink::Arrived,
        Downlink::Heard(attempt) => ue::Downlink::Heard(attempt),
        Downlink::UseSecond {
            gnb,
            command,
            counter,
            sessions,
        } => ue::Downlink::UseSecond {
            gnb,
            command,
            counter,
            sessions,
        },
        Downlink::SecondServes(sessions) => ue::Downlink::SecondServes(sessions),
        Downlink::LeaveSecond => ue::Downlink::LeaveSecond,
        Downlink::Silence => ue::Downlink::Silence,
        Downlink::Signal => ue::Downlink::Signal,
        Downlink::Page(identity) => ue::Downlink::Page(identity),
        Downlink::Rest {
            identity,
            update_every,
            neighbors,
            chaining_count,
        } => ue::Downlink::Rest {
            identity,
            update_every,
            neighbors,
            chaining_count,
        },
        Downlink::CallResting(identity) => ue::Downlink::CallResting(identity),
        Downlink::Resumed => ue::Downlink::Resumed,
        Downlink::CannotResume => ue::Downlink::CannotResume,
        Downlink::Release => ue::Downlink::Release,
        Downlink::NoConnection => ue::Downlink::NoConnection,
    }
}

fn downlink_from_phone(downlink: ue::Downlink) -> Downlink {
    match downlink {
        ue::Downlink::Reject { wait } => Downlink::Reject { wait },
        ue::Downlink::Nas(nas) => Downlink::Nas(nas),
        ue::Downlink::Data {
            session,
            flow,
            packet,
        } => Downlink::Data {
            session,
            flow,
            packet,
        },
        ue::Downlink::SessionReady { session } => Downlink::SessionReady { session },
        ue::Downlink::SessionReleased { session } => Downlink::SessionReleased { session },
        ue::Downlink::HandOver {
            to,
            command,
            without,
        } => Downlink::HandOver {
            to,
            command,
            without,
        },
        ue::Downlink::NewKey(count) => Downlink::NewKey(count),
        ue::Downlink::Arrived => Downlink::Arrived,
        ue::Downlink::Heard(attempt) => Downlink::Heard(attempt),
        ue::Downlink::UseSecond {
            gnb,
            command,
            counter,
            sessions,
        } => Downlink::UseSecond {
            gnb,
            command,
            counter,
            sessions,
        },
        ue::Downlink::SecondServes(sessions) => Downlink::SecondServes(sessions),
        ue::Downlink::LeaveSecond => Downlink::LeaveSecond,
        ue::Downlink::Silence => Downlink::Silence,
        ue::Downlink::Signal => Downlink::Signal,
        ue::Downlink::Page(identity) => Downlink::Page(identity),
        ue::Downlink::Rest {
            identity,
            update_every,
            neighbors,
            chaining_count,
        } => Downlink::Rest {
            identity,
            update_every,
            neighbors,
            chaining_count,
        },
        ue::Downlink::CallResting(identity) => Downlink::CallResting(identity),
        ue::Downlink::Resumed => Downlink::Resumed,
        ue::Downlink::CannotResume => Downlink::CannotResume,
        ue::Downlink::Release => Downlink::Release,
        ue::Downlink::NoConnection => Downlink::NoConnection,
    }
}

fn uplink_from_phone(uplink: ue::Uplink) -> Uplink {
    match uplink {
        ue::Uplink::Connect {
            cause,
            s_tmsi,
            nas,
            attempt,
            can_use_two,
        } => Uplink::Connect {
            cause,
            s_tmsi,
            nas,
            attempt,
            can_use_two,
        },
        ue::Uplink::Nas(nas) => Uplink::Nas(nas),
        ue::Uplink::Data {
            session,
            flow,
            packet,
        } => Uplink::Data {
            session,
            flow,
            packet,
        },
        ue::Uplink::HearsBetter(gnb) => Uplink::HearsBetter(gnb),
        ue::Uplink::HearsSecond { others, is_weak } => Uplink::HearsSecond { others, is_weak },
        ue::Uplink::Arrive {
            identity,
            code,
            stays,
        } => Uplink::Arrive {
            identity,
            code,
            stays,
        },
        ue::Uplink::UsesSecond { identity } => Uplink::UsesSecond { identity },
        ue::Uplink::LostSecond { identity } => Uplink::LostSecond { identity },
        ue::Uplink::Listen(identity) => Uplink::Listen(identity),
        ue::Uplink::Resume {
            identity,
            cause,
            code,
        } => Uplink::Resume {
            identity,
            code,
            cause: match cause {
                ue::ResumeCause::Called => gnb::ResumeCause::Called,
                ue::ResumeCause::Signaling => gnb::ResumeCause::Signaling,
                ue::ResumeCause::Data => gnb::ResumeCause::Data,
                ue::ResumeCause::Update => gnb::ResumeCause::Update,
            },
        },
        ue::Uplink::ListenForCall(identity) => Uplink::ListenForCall(identity),
        ue::Uplink::StopListeningForCall(identity) => Uplink::StopListeningForCall(identity),
        ue::Uplink::StopListening(identity) => Uplink::StopListening(identity),
        ue::Uplink::Silence => Uplink::Silence,
        ue::Uplink::Release => Uplink::Release,
    }
}

fn uplink_to_phone(uplink: Uplink) -> ue::Uplink {
    match uplink {
        Uplink::Connect {
            cause,
            s_tmsi,
            nas,
            attempt,
            can_use_two,
        } => ue::Uplink::Connect {
            cause,
            s_tmsi,
            nas,
            attempt,
            can_use_two,
        },
        Uplink::Nas(nas) => ue::Uplink::Nas(nas),
        Uplink::Data {
            session,
            flow,
            packet,
        } => ue::Uplink::Data {
            session,
            flow,
            packet,
        },
        Uplink::HearsBetter(gnb) => ue::Uplink::HearsBetter(gnb),
        Uplink::HearsSecond { others, is_weak } => ue::Uplink::HearsSecond { others, is_weak },
        Uplink::Arrive {
            identity,
            code,
            stays,
        } => ue::Uplink::Arrive {
            identity,
            code,
            stays,
        },
        Uplink::UsesSecond { identity } => ue::Uplink::UsesSecond { identity },
        Uplink::LostSecond { identity } => ue::Uplink::LostSecond { identity },
        Uplink::Listen(identity) => ue::Uplink::Listen(identity),
        Uplink::Resume {
            identity,
            cause,
            code,
        } => ue::Uplink::Resume {
            identity,
            code,
            cause: match cause {
                gnb::ResumeCause::Called => ue::ResumeCause::Called,
                gnb::ResumeCause::Signaling => ue::ResumeCause::Signaling,
                gnb::ResumeCause::Data => ue::ResumeCause::Data,
                gnb::ResumeCause::Update => ue::ResumeCause::Update,
            },
        },
        Uplink::ListenForCall(identity) => ue::Uplink::ListenForCall(identity),
        Uplink::StopListeningForCall(identity) => ue::Uplink::StopListeningForCall(identity),
        Uplink::StopListening(identity) => ue::Uplink::StopListening(identity),
        Uplink::Silence => ue::Uplink::Silence,
        Uplink::Release => ue::Uplink::Release,
    }
}

impl From<amf::Message> for Message {
    fn from(message: amf::Message) -> Self {
        match message {
            amf::Message::Command(command) => Self::AmfCommand(command),
            amf::Message::N2(octets) => Self::N2(octets),
            amf::Message::N2Lost => Self::N2Lost,
            amf::Message::Overloaded(is_overloaded) => Self::Overloaded(is_overloaded),
            amf::Message::Namf(message) => Self::Namf(Box::new(message)),
            amf::Message::Nausf(message) => Self::Nausf(Box::new(message)),
            amf::Message::Neir(message) => Self::Neir(message),
            amf::Message::Nnssf(message) => Self::Nnssf(Box::new(message)),
            amf::Message::Npcf(message) => Self::Npcf(Box::new(message)),
            amf::Message::Nsmf(message) => Self::Nsmf(Box::new(message)),
            amf::Message::Nudm(message) => Self::Nudm(Box::new(message)),
            amf::Message::Nnsacf(message) => Self::Nnsacf(message),
        }
    }
}

impl From<amf::Command> for Message {
    fn from(command: amf::Command) -> Self {
        Self::AmfCommand(command)
    }
}

impl From<gnb::Command> for Message {
    fn from(command: gnb::Command) -> Self {
        Self::GnbCommand(command)
    }
}

impl From<smf::Command> for Message {
    fn from(command: smf::Command) -> Self {
        Self::SmfCommand(command)
    }
}

impl From<nssf::Command> for Message {
    fn from(command: nssf::Command) -> Self {
        Self::NssfCommand(command)
    }
}

impl From<nssf::Message> for Message {
    fn from(message: nssf::Message) -> Self {
        match message {
            nssf::Message::Command(command) => Self::NssfCommand(command),
            nssf::Message::Nnssf(message) => Self::Nnssf(Box::new(message)),
        }
    }
}

impl From<eir::Message> for Message {
    fn from(message: eir::Message) -> Self {
        match message {
            eir::Message::Neir(message) => Self::Neir(message),
        }
    }
}

impl From<nsacf::Message> for Message {
    fn from(message: nsacf::Message) -> Self {
        match message {
            nsacf::Message::Nnsacf(message) => Self::Nnsacf(message),
        }
    }
}

impl From<pcf::Command> for Message {
    fn from(command: pcf::Command) -> Self {
        Self::PcfCommand(Box::new(command))
    }
}

impl From<pcf::Message> for Message {
    fn from(message: pcf::Message) -> Self {
        match message {
            pcf::Message::Command(command) => Self::PcfCommand(Box::new(command)),
            pcf::Message::Npcf(message) => Self::Npcf(Box::new(message)),
        }
    }
}

impl From<Command> for Message {
    fn from(command: Command) -> Self {
        Self::Command(command)
    }
}

impl From<ausf::Message> for Message {
    fn from(message: ausf::Message) -> Self {
        match message {
            ausf::Message::Nausf(message) => Self::Nausf(Box::new(message)),
            ausf::Message::Nudm(message) => Self::Nudm(Box::new(message)),
        }
    }
}

impl From<udm::Message> for Message {
    fn from(message: udm::Message) -> Self {
        Self::Nudm(Box::new(message))
    }
}

impl From<smf::Message> for Message {
    fn from(message: smf::Message) -> Self {
        match message {
            smf::Message::Command(command) => Self::SmfCommand(command),
            smf::Message::Overloaded(is_overloaded) => Self::Overloaded(is_overloaded),
            smf::Message::N4(datagram) => Self::N4(datagram),
            smf::Message::Nsmf(message) => Self::Nsmf(Box::new(message)),
            smf::Message::Namf(message) => Self::Namf(Box::new(message)),
            smf::Message::Npcf(message) => Self::Npcf(Box::new(message)),
            smf::Message::Nudm(message) => Self::Nudm(Box::new(message)),
            smf::Message::Nnsacf(message) => Self::Nnsacf(message),
        }
    }
}

impl From<upf::Message> for Message {
    fn from(message: upf::Message) -> Self {
        match message {
            upf::Message::N4(datagram) => Self::N4(datagram),
            upf::Message::N3(datagram) => Self::N3(datagram),
            upf::Message::N6(packet) => Self::N6(packet),
        }
    }
}

impl From<IpPacket> for Message {
    fn from(packet: IpPacket) -> Self {
        Self::N6(packet)
    }
}

impl From<gnb::Message> for Message {
    fn from(message: gnb::Message) -> Self {
        match message {
            gnb::Message::Command(command) => Self::GnbCommand(command),
            gnb::Message::N2(octets) => Self::N2(octets),
            gnb::Message::N2Lost => Self::N2Lost,
            gnb::Message::N3(datagram) => Self::N3(datagram),
            gnb::Message::Xn(octets) => Self::Xn(octets),
            gnb::Message::XnU(datagram) => Self::XnU(datagram),
            gnb::Message::Uplink(uplink) => Self::Uplink(uplink),
            gnb::Message::Downlink(downlink) => Self::Downlink(downlink),
            gnb::Message::NotSent(downlink) => Self::DownlinkNotSent(downlink),
        }
    }
}

impl From<ue::Message> for Message {
    fn from(message: ue::Message) -> Self {
        match message {
            ue::Message::Command(command) => Self::Command(command),
            ue::Message::Uplink(uplink) => Self::Uplink(uplink_from_phone(uplink)),
            ue::Message::Downlink(downlink) => Self::Downlink(downlink_from_phone(downlink)),
            ue::Message::NotSent(uplink) => Self::UplinkNotSent(uplink_from_phone(uplink)),
        }
    }
}

impl Timer {
    /// What it is for, if the node sets it again and again by the clock, whatever happens in between. Not if it
    /// only tries again because nobody answered.
    #[must_use]
    pub const fn repeats(&self) -> Option<Repeated> {
        match self {
            Self::Phone(ue::Timer::Burst(_) | ue::Timer::Count(_)) | Self::DataNetwork(_) => {
                Some(Repeated::Traffic)
            }
            Self::Phone(
                ue::Timer::Measurement | ue::Timer::PeriodicUpdate | ue::Timer::RestUpdate,
            )
            | Self::Gnb(gnb::Timer::Inactivity(_) | gnb::Timer::Rest(_))
            | Self::Smf(smf::Timer::Heartbeat(_))
            | Self::Upf(
                upf::Timer::Heartbeat(_)
                | upf::Timer::Period(..)
                | upf::Timer::UsageTime(..)
                | upf::Timer::Silence(_),
            )
            | Self::Pcf(pcf::Timer::Renew(_)) => Some(Repeated::Upkeep),
            _ => None,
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

impl From<nssf::Timer> for Timer {
    fn from(timer: nssf::Timer) -> Self {
        match timer {}
    }
}

impl From<eir::Timer> for Timer {
    fn from(timer: eir::Timer) -> Self {
        match timer {}
    }
}

impl From<nsacf::Timer> for Timer {
    fn from(timer: nsacf::Timer) -> Self {
        match timer {}
    }
}

impl From<pcf::Timer> for Timer {
    fn from(timer: pcf::Timer) -> Self {
        Self::Pcf(timer)
    }
}

impl From<smf::Timer> for Timer {
    fn from(timer: smf::Timer) -> Self {
        Self::Smf(timer)
    }
}

impl From<upf::Timer> for Timer {
    fn from(timer: upf::Timer) -> Self {
        Self::Upf(timer)
    }
}

impl From<data_network::Timer> for Timer {
    fn from(timer: data_network::Timer) -> Self {
        Self::DataNetwork(timer)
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

impl From<nssf::Event> for Event {
    fn from(event: nssf::Event) -> Self {
        Self::Nssf(event)
    }
}

impl From<eir::Event> for Event {
    fn from(event: eir::Event) -> Self {
        Self::Eir(event)
    }
}

impl From<nsacf::Event> for Event {
    fn from(event: nsacf::Event) -> Self {
        Self::Nsacf(event)
    }
}

impl From<pcf::Event> for Event {
    fn from(event: pcf::Event) -> Self {
        Self::Pcf(event)
    }
}

impl From<smf::Event> for Event {
    fn from(event: smf::Event) -> Self {
        Self::Smf(event)
    }
}

impl From<upf::Event> for Event {
    fn from(event: upf::Event) -> Self {
        Self::Upf(event)
    }
}

impl From<data_network::Event> for Event {
    fn from(event: data_network::Event) -> Self {
        Self::DataNetwork(event)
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
