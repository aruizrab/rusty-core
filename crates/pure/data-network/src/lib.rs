//! Simulated data network, such as the internet: what a phone reaches through a UPF.
//!
//! A [`DataNetwork`] is a [`Node`] with one host, which answers pings (IETF RFC 1122
//! §3.2.2.6, IETF RFC 4443 §4.2) and [test traffic](rusty_core_codec::load), and nothing else. It sends
//! everything back through the UPF from which it came, and does not
//! check whether a phone has the address that a packet comes from.

#![no_std]

extern crate alloc;

use alloc::collections::BTreeSet;
use core::net::IpAddr;

use rusty_core_codec::{
    icmp::{Echo, EchoKind},
    load::LoadPacket,
    traffic::{Amount, IpPacket},
};
use rusty_core_node::{Ctx, Input, Node, NodeId};
use serde::{Deserialize, Serialize};

/// What a data network is connected to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The UPFs that lead to the phones. A packet is answered through the one that it came from.
    pub upfs: BTreeSet<NodeId>,
    /// The addresses of the host. No phone may have one of them.
    pub hosts: BTreeSet<IpAddr>,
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
        from: IpAddr,
    },
    /// Test traffic arrived.
    TrafficReceived {
        /// Who sent it.
        from: IpAddr,
        /// How much it was.
        amount: Amount,
    },
    /// The host sent test traffic, because it was asked to.
    TrafficSent {
        /// Who asked for it.
        to: IpAddr,
        /// How much it was, whether as real packets or as an example.
        amount: Amount,
    },
    /// A packet was dropped, because it is neither a ping nor test traffic for the host.
    Dropped,
    /// A message was dropped, because it does not come from a UPF.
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

    fn receive(&self, upf: NodeId, packet: &IpPacket, ctx: &mut Ctx<'_, Self>) {
        let ping = Echo::decode(&packet.octets)
            .filter(|echo| echo.kind == EchoKind::Request)
            .filter(|echo| self.config.hosts.contains(&echo.destination));
        // An answer is as long as its ping, so it always fits.
        let Some((from, octets)) =
            ping.and_then(|ping| Some((ping.source, ping.reply().encode()?)))
        else {
            let load = LoadPacket::decode(&packet.octets)
                .filter(|load| self.config.hosts.contains(&load.destination));
            match load {
                Some(load) => Self::receive_load(load, (upf, packet), ctx),
                None => ctx.emit(|| Event::Dropped),
            }
            return;
        };
        ctx.emit(|| Event::PingAnswered { from });
        let answer = IpPacket {
            octets,
            // The answer to an example is an example for as many.
            stands_for: packet.stands_for,
        };
        ctx.send(upf, answer);
    }
}

impl DataNetwork {
    fn receive_load(load: LoadPacket, (upf, packet): (NodeId, &IpPacket), ctx: &mut Ctx<'_, Self>) {
        let from = load.source;
        ctx.emit(|| Event::TrafficReceived {
            from,
            amount: packet.amount(),
        });
        let Some(wanted) = load.wanted else { return };
        if packet.stands_for.is_some_and(|example| example.before > 0) {
            // Only the first packet of a burst asks.
            return;
        }
        let wanted = wanted.fitting(from);
        ctx.emit(|| Event::TrafficSent {
            to: from,
            amount: wanted.amount(),
        });
        let answer = LoadPacket {
            source: load.destination,
            destination: from,
            wanted: None,
        };
        // The answer to an example is an example.
        let is_real = packet.stands_for.is_none();
        for packet in wanted.send(answer, is_real) {
            ctx.send(upf, packet);
        }
    }
}

impl Node for DataNetwork {
    type Message = IpPacket;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<IpPacket, Timer>, ctx: &mut Ctx<'_, Self>) {
        match input {
            Input::Start => {}
            Input::Message { from, message } if self.config.upfs.contains(&from) => {
                self.receive(from, &message, ctx);
            }
            Input::Message { from, .. } => ctx.emit(|| Event::Unexpected { from }),
            Input::Timer(timer) => match timer {},
        }
    }
}
