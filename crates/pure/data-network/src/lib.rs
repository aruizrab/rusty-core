//! Simulated data network, such as the internet: what a phone reaches through the UPF.
//!
//! A [`DataNetwork`] is a [`Node`] with one host, which answers pings (IETF RFC 1122
//! §3.2.2.6) and nothing else. It sends everything back through its UPF, and does not
//! check whether a phone has the address that a packet comes from.

#![no_std]

extern crate alloc;

use core::net::Ipv4Addr;

use rusty_core_codec::{
    icmp::{Echo, EchoKind},
    traffic::IpPacket,
};
use rusty_core_node::{Ctx, Input, Node, NodeId};
use serde::{Deserialize, Serialize};

/// What a data network is connected to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The UPF that leads to the phones.
    pub upf: NodeId,
    /// The address of the host. No phone may have it.
    pub host: Ipv4Addr,
}

/// A simulated data network. It has no state, so it can answer any number of phones.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataNetwork {
    config: Config,
}

/// A data network sets no timers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {}

/// What a data network reports about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// The host answered a ping.
    PingAnswered {
        /// Who sent it.
        from: Ipv4Addr,
    },
    /// A packet was dropped, because it is not a ping to the host.
    Dropped,
    /// A message was dropped, because it does not come from the UPF.
    Unexpected {
        /// The sender.
        from: NodeId,
    },
}

impl DataNetwork {
    /// Creates a data network, which waits for packets.
    #[must_use]
    pub const fn new(config: Config) -> Self {
        Self { config }
    }

    fn receive(&self, packet: &IpPacket, ctx: &mut Ctx<'_, Self>) {
        let ping = Echo::decode(&packet.octets)
            .filter(|echo| echo.kind == EchoKind::Request && echo.destination == self.config.host);
        // An answer is as long as its ping, so it always fits.
        let Some((from, octets)) =
            ping.and_then(|ping| Some((ping.source, ping.reply().encode()?)))
        else {
            ctx.emit(|| Event::Dropped);
            return;
        };
        ctx.emit(|| Event::PingAnswered { from });
        let answer = IpPacket {
            octets,
            // The answer to an example is an example for as many.
            stands_for: packet.stands_for,
        };
        ctx.send(self.config.upf, answer);
    }
}

impl Node for DataNetwork {
    type Message = IpPacket;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<IpPacket, Timer>, ctx: &mut Ctx<'_, Self>) {
        match input {
            Input::Start => {}
            Input::Message { from, message } if from == self.config.upf => {
                self.receive(&message, ctx);
            }
            Input::Message { from, .. } => ctx.emit(|| Event::Unexpected { from }),
            Input::Timer(timer) => match timer {},
        }
    }
}
