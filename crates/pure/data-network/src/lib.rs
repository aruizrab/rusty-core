//! Simulated data network, such as the internet: what a phone reaches through the UPF.
//!
//! A [`DataNetwork`] is a [`Node`] with one host, which answers pings (IETF RFC 1122
//! §3.2.2.6) and [test traffic](rusty_core_codec::load), and nothing else. A phone can also
//! [order](rusty_core_codec::push) traffic, which the host then sends on its own from time to
//! time. Everything goes through its UPF, and the host does not check whether a phone has the
//! address that a packet comes from.

#![no_std]

extern crate alloc;

use alloc::collections::BTreeMap;
use core::net::Ipv4Addr;

use rusty_core_codec::{
    icmp::{Echo, EchoKind},
    load::{Burst, LoadPacket},
    push::{PushOrder, Schedule},
    traffic::{Amount, IpPacket},
};
use rusty_core_node::{Ctx, Input, Node, NodeId, Time, TimerId};
use serde::{Deserialize, Serialize};

/// What a data network is connected to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The UPF that leads to the phones.
    pub upf: NodeId,
    /// The address of the host. No phone may have it.
    pub host: Ipv4Addr,
}

/// A simulated data network. It knows only the phones that ordered traffic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataNetwork {
    config: Config,
    /// By the address of the phone.
    orders: BTreeMap<Ipv4Addr, Order>,
}

/// What a phone ordered, as long as there is more to send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Order {
    schedule: Schedule,
    /// The number of the next burst.
    burst: u64,
    due: TimerId,
}

/// What a data network waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// It is time for the next burst to this phone.
    Push(Ipv4Addr),
}

/// What a data network reports about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// The host answered a ping.
    PingAnswered {
        /// Who sent it.
        from: Ipv4Addr,
    },
    /// Test traffic arrived.
    TrafficReceived {
        /// Who sent it.
        from: Ipv4Addr,
        /// How much it was.
        amount: Amount,
    },
    /// A phone ordered traffic, in place of what it ordered before.
    Ordered {
        /// The phone.
        by: Ipv4Addr,
    },
    /// The host sent test traffic, because it was asked to or because a phone had ordered it.
    TrafficSent {
        /// Who gets it.
        to: Ipv4Addr,
        /// How much it was, whether as real packets or as an example.
        amount: Amount,
    },
    /// A packet was dropped, because it is neither a ping, test traffic nor an order for the host.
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
        Self {
            config,
            orders: BTreeMap::new(),
        }
    }

    fn receive(&mut self, packet: &IpPacket, ctx: &mut Ctx<'_, Self>) {
        let ping = Echo::decode(&packet.octets)
            .filter(|echo| echo.kind == EchoKind::Request && echo.destination == self.config.host);
        // An answer is as long as its ping, so it always fits.
        let Some((from, octets)) =
            ping.and_then(|ping| Some((ping.source, ping.reply().encode()?)))
        else {
            let load = LoadPacket::decode(&packet.octets)
                .filter(|load| load.destination == self.config.host);
            match load {
                Some(load) => self.receive_load(load, packet, ctx),
                None => self.receive_order(packet, ctx),
            }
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

impl DataNetwork {
    fn receive_load(&self, load: LoadPacket, packet: &IpPacket, ctx: &mut Ctx<'_, Self>) {
        let from = load.source;
        ctx.emit(|| Event::TrafficReceived {
            from,
            amount: packet.amount(),
        });
        if let Some(wanted) = load.wanted {
            // The answer to an example is an example.
            let is_real = packet.stands_for.is_none();
            self.send(from, wanted, load.number, is_real, ctx);
        }
    }

    fn send(
        &self,
        to: Ipv4Addr,
        burst: Burst,
        number: u64,
        is_real: bool,
        ctx: &mut Ctx<'_, Self>,
    ) {
        ctx.emit(|| Event::TrafficSent {
            to,
            amount: burst.amount(),
        });
        let first = LoadPacket {
            source: self.config.host,
            destination: to,
            wanted: None,
            number,
        };
        for packet in burst.send(first, is_real) {
            ctx.send(self.config.upf, packet);
        }
    }

    fn receive_order(&mut self, packet: &IpPacket, ctx: &mut Ctx<'_, Self>) {
        let order =
            PushOrder::decode(&packet.octets).filter(|order| order.destination == self.config.host);
        let Some(PushOrder {
            source, schedule, ..
        }) = order
        else {
            return ctx.emit(|| Event::Dropped);
        };
        ctx.emit(|| Event::Ordered { by: source });
        if let Some(old) = self.orders.remove(&source) {
            ctx.cancel_timer(old.due);
        }
        self.plan(source, schedule, 0, ctx);
    }

    /// Waits until a burst is due, if there are so many. One that should be on its way already goes
    /// out at once.
    fn plan(&mut self, to: Ipv4Addr, schedule: Schedule, burst: u64, ctx: &mut Ctx<'_, Self>) {
        let Some(at) = schedule.at(burst) else { return };
        let now = ctx.now().since(Time::ZERO);
        let due = ctx.set_timer(at.saturating_sub(now), Timer::Push(to));
        let order = Order {
            schedule,
            burst,
            due,
        };
        self.orders.insert(to, order);
    }

    fn push(&mut self, to: Ipv4Addr, ctx: &mut Ctx<'_, Self>) {
        let Some(Order {
            schedule, burst, ..
        }) = self.orders.remove(&to)
        else {
            return;
        };
        let number = schedule.number(burst);
        self.send(to, schedule.push.burst(), number, schedule.real, ctx);
        self.plan(to, schedule, burst.saturating_add(1), ctx);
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
            Input::Timer(Timer::Push(to)) => self.push(to, ctx),
        }
    }
}
