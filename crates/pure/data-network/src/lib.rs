//! Simulated data network, such as the internet: what a phone reaches through a UPF.
//!
//! A [`DataNetwork`] is a [`Node`] with one host, which answers pings (IETF RFC 1122
//! §3.2.2.6) and [test traffic](rusty_core_codec::load), and nothing else. A phone can also
//! [order](rusty_core_codec::stream) a stream, which the host then begins by itself. It sends
//! everything through the UPF from which it heard of the phone, and does not check whether a phone has
//! the address that a packet comes from. Nobody tells it that a phone has left, so it sends until the
//! end of the stream, or until the phone orders the same one again, such as with an earlier end.

#![no_std]

extern crate alloc;

use core::net::{Ipv4Addr, SocketAddrV4};

use rusty_core_codec::{
    icmp::{Echo, EchoKind},
    load::{self, Burst, LoadPacket},
    stream::{ORDER_PORT, Order, Place, Schedule},
    traffic::{Amount, IpPacket},
};
use rusty_core_node::{Ctx, Input, Node, NodeId, Time, TimerId};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde::{Deserialize, Serialize};

/// What a data network is connected to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The UPFs that lead to the phones. A packet is answered through the one that it came from.
    pub upfs: BTreeSet<NodeId>,
    /// The address of the host. No phone may have it.
    pub host: Ipv4Addr,
    /// Whether a phone can order a stream. Only for phones that are simulated too: each order takes
    /// memory, and one can bring many packets without end.
    pub takes_orders: bool,
}

/// A simulated data network. It knows only the phones that ordered a stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataNetwork {
    config: Config,
    /// The streams that it was told to begin, by the [key](rusty_core_codec::stream::Key::stream) of
    /// each. One that ended stays, so that a copy of its order does not start it again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pushes: BTreeMap<u64, Push>,
}

/// A stream that a host begins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Push {
    /// Through which it was ordered.
    upf: NodeId,
    phone: SocketAddrV4,
    /// With the number of the next packet.
    schedule: Schedule,
    /// The number of the next burst, and when it should be sent.
    burst: u64,
    at: Time,
    /// `None` if there are no more.
    due: Option<TimerId>,
}

/// What a data network waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// It is time for the next burst of the stream with this key.
    Push(u64),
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
    /// A phone told the host to begin a stream.
    TrafficOrdered {
        /// The phone.
        by: Ipv4Addr,
    },
    /// A phone told the host that a stream has ended.
    TrafficEnded {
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
        Self {
            config,
            pushes: BTreeMap::new(),
        }
    }

    fn receive(&mut self, upf: NodeId, packet: &IpPacket, ctx: &mut Ctx<'_, Self>) {
        let ping = Echo::decode(&packet.octets)
            .filter(|echo| echo.kind == EchoKind::Request && echo.destination == self.config.host);
        // An answer is as long as its ping, so it always fits.
        let Some((from, octets)) =
            ping.and_then(|ping| Some((ping.source, ping.reply().encode()?)))
        else {
            let load = LoadPacket::decode(&packet.octets)
                .filter(|load| load.destination == self.host(load::PORT));
            if let Some(load) = load {
                return self.receive_load(load, (upf, packet), ctx);
            }
            let order = Order::decode(&packet.octets)
                .filter(|order| order.destination == self.host(ORDER_PORT))
                .filter(|_| self.config.takes_orders);
            return match order {
                Some(order) => self.receive_order(&order, upf, ctx),
                None => ctx.emit(|| Event::Dropped),
            };
        };
        ctx.emit(|| Event::PingAnswered { from });
        let answer = IpPacket {
            octets,
            // The answer to an example is an example for as many.
            stands_for: packet.stands_for,
            departure: None,
        };
        ctx.send(upf, answer);
    }
}

impl DataNetwork {
    const fn host(&self, port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(self.config.host, port)
    }

    fn receive_load(
        &self,
        load: LoadPacket,
        (upf, packet): (NodeId, &IpPacket),
        ctx: &mut Ctx<'_, Self>,
    ) {
        let from = *load.source.ip();
        ctx.emit(|| Event::TrafficReceived {
            from,
            amount: packet.amount(),
        });
        let Some(wanted) = load.wanted else { return };
        if packet.stands_for.is_some_and(|example| example.before > 0) {
            // Only the first packet of a burst asks.
            return;
        }
        // The answer to an example is an example.
        let is_real = packet.stands_for.is_none();
        self.send((upf, load.source), wanted, load.number, is_real, ctx);
    }

    /// Sends a burst whose first packet has this number.
    fn send(
        &self,
        (upf, phone): (NodeId, SocketAddrV4),
        burst: Burst,
        number: u64,
        is_real: bool,
        ctx: &mut Ctx<'_, Self>,
    ) {
        ctx.emit(|| Event::TrafficSent {
            to: *phone.ip(),
            amount: burst.amount(),
        });
        let first = LoadPacket {
            source: self.host(load::PORT),
            destination: phone,
            wanted: None,
            number,
        };
        for packet in burst.send(first, is_real) {
            ctx.send(upf, packet);
        }
    }

    fn receive_order(&mut self, order: &Order, upf: NodeId, ctx: &mut Ctx<'_, Self>) {
        let phone = order.source;
        let by = *phone.ip();
        let has_ended = order.schedule.until <= order.schedule.start;
        ctx.emit(|| {
            if has_ended {
                Event::TrafficEnded { by }
            } else {
                Event::TrafficOrdered { by }
            }
        });
        let Schedule { key, revision, .. } = order.schedule;
        if let Some(known) = self.pushes.get(&key.stream) {
            if (known.schedule.key.turn, known.schedule.revision) >= (key.turn, revision) {
                // It came twice, or late.
                return;
            }
            if let Some(due) = known.due {
                ctx.cancel_timer(due);
            }
        }
        let Place { burst, at } = order.schedule.beginning();
        self.plan(
            (upf, phone),
            order.schedule,
            (burst, Time::ZERO.after(at)),
            ctx,
        );
    }

    /// Waits until a burst is due, if it comes before the end. `before` is the time of the one before, or
    /// of the start. A burst that should be on its way already goes out at once.
    fn plan(
        &mut self,
        (upf, phone): (NodeId, SocketAddrV4),
        schedule: Schedule,
        (burst, before): (u64, Time),
        ctx: &mut Ctx<'_, Self>,
    ) {
        let key = schedule.key;
        let at = before.after(schedule.stream.wait(key, burst));
        let due = (at < Time::ZERO.after(schedule.until)).then(|| {
            let (wait, timer) = (at.since(ctx.now()), Timer::Push(key.stream));
            if schedule.is_habit && at > ctx.now() {
                ctx.set_own_timer(wait, timer)
            } else {
                ctx.set_timer(wait, timer)
            }
        });
        let push = Push {
            upf,
            phone,
            schedule,
            burst,
            at,
            due,
        };
        self.pushes.insert(key.stream, push);
    }

    fn push(&mut self, stream: u64, ctx: &mut Ctx<'_, Self>) {
        let Some(push) = self.pushes.remove(&stream) else {
            return;
        };
        let Push {
            upf,
            phone,
            mut schedule,
            burst: number,
            at,
            ..
        } = push;
        let Some(burst) = schedule.stream.downlink(schedule.key, number) else {
            return;
        };
        self.send((upf, phone), burst, schedule.number, schedule.real, ctx);
        schedule.number = schedule.number.saturating_add(burst.amount().packets);
        self.plan((upf, phone), schedule, (number.saturating_add(1), at), ctx);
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
            Input::Timer(Timer::Push(stream)) => self.push(stream, ctx),
        }
    }
}
