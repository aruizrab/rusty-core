//! The test traffic of a phone: bursts of packets to a host, which can send some back.

use alloc::boxed::Box;
use core::{net::Ipv4Addr, time::Duration};

use rusty_core_codec::{
    load::LoadPacket,
    push::{PushOrder, Schedule},
    traffic::{Amount, IpPacket},
};
use rusty_core_node::{Time, TimerId};
use rusty_core_types::{PduSessionId, Qfi};
use serde::{Deserialize, Serialize};

use crate::arrivals::Arrivals;
use crate::{Ctx, Event, Message, Phone, SendFailure, Timer, Timing, Traffic, Uplink};

/// How much traffic a phone had since it was created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrafficCounts {
    /// What it sent.
    pub sent: Amount,
    /// What it asked hosts to send, also what they will send later.
    pub wanted: Amount,
    /// What came, without copies.
    pub received: Amount,
    /// What came again.
    pub repeated: Amount,
    /// How many bursts it could not send.
    pub bursts_not_sent: u64,
}

/// The traffic of a phone, and what it did so far.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct OwnTraffic {
    plan: Option<Plan>,
    /// Few phones have one.
    order: Option<Box<Order>>,
    counts: TrafficCounts,
    arrivals: Arrivals,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Plan {
    session: PduSessionId,
    host: Ipv4Addr,
    traffic: Traffic,
    until: Time,
    /// `None` once there are no more bursts.
    next: Option<TimerId>,
}

/// Traffic that a host sends on its own.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Order {
    session: PduSessionId,
    host: Ipv4Addr,
    /// `None` once the host was told.
    schedule: Option<Schedule>,
}

impl OwnTraffic {
    pub(crate) const fn counts(&self) -> TrafficCounts {
        self.counts
    }

    pub(crate) fn start(
        &mut self,
        session: PduSessionId,
        host: Ipv4Addr,
        (traffic, until): (Traffic, Time),
        ctx: &mut Ctx<'_>,
    ) {
        self.stop_bursts(ctx);
        self.plan = Some(Plan {
            session,
            host,
            traffic,
            until,
            next: set_timer(&traffic, until, ctx),
        });
    }

    /// The order goes out with [`Phone::send_order`].
    pub(crate) fn order(&mut self, session: PduSessionId, host: Ipv4Addr, schedule: Schedule) {
        self.order = Some(Box::new(Order {
            session,
            host,
            schedule: Some(schedule),
        }));
    }

    pub(crate) fn stop(&mut self, ctx: &mut Ctx<'_>) {
        self.order = None;
        self.stop_bursts(ctx);
    }

    /// Whether the phone has traffic with this host in this session.
    fn is_with(&self, session: PduSessionId, host: Ipv4Addr) -> bool {
        let plan = self.plan.as_ref().map(|plan| (plan.session, plan.host));
        let order = self.order.as_ref().map(|order| (order.session, order.host));
        [plan, order].contains(&Some((session, host)))
    }

    fn stop_bursts(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(next) = self.plan.take().and_then(|plan| plan.next) {
            ctx.cancel_timer(next);
        }
    }
}

/// Sets the timer for the next burst, if there is one before `until`. The random stream belongs
/// to this phone, so nothing that others do changes when it sends.
fn set_timer(traffic: &Traffic, until: Time, ctx: &mut Ctx<'_>) -> Option<TimerId> {
    let wait = match traffic.timing {
        Timing::Steady => traffic.every,
        Timing::Random => {
            let most = traffic.every.saturating_mul(2).as_nanos();
            let most = u64::try_from(most).unwrap_or(u64::MAX);
            Duration::from_nanos(ctx.random_below(most.max(1)))
        }
    };
    // Without any wait, time could stand still.
    let wait = wait.max(Duration::from_nanos(1));
    (ctx.now().after(wait) < until).then(|| ctx.set_timer(wait, Timer::Burst))
}

impl Phone {
    /// Plans the next burst. Returns the session of the one that is due.
    pub(crate) fn burst_is_due(&mut self, ctx: &mut Ctx<'_>) -> Option<PduSessionId> {
        let plan = self.traffic.plan.as_mut()?;
        plan.next = set_timer(&plan.traffic, plan.until, ctx);
        Some(plan.session)
    }

    /// Reports a burst that the phone could not send.
    pub(crate) fn burst_not_sent(
        &mut self,
        session: PduSessionId,
        reason: SendFailure,
        ctx: &mut Ctx<'_>,
    ) {
        let failed = &mut self.traffic.counts.bursts_not_sent;
        *failed = failed.saturating_add(1);
        ctx.emit(|| Event::BurstNotSent { session, reason });
    }

    /// Sends a burst of the current traffic, to which every burst that waits belongs.
    pub(crate) fn send_burst(
        &mut self,
        session: PduSessionId,
        (from, flow): (Ipv4Addr, Qfi),
        ctx: &mut Ctx<'_>,
    ) {
        let Some(Plan { host, traffic, .. }) = self.traffic.plan else {
            return;
        };
        let first = LoadPacket {
            source: from,
            destination: host,
            wanted: traffic.downlink,
            number: self.traffic.counts.wanted.packets,
        };
        for packet in traffic.uplink.send(first, traffic.real) {
            let uplink = Uplink::Data {
                session,
                flow,
                packet,
            };
            ctx.send(self.gnb, Message::Uplink(uplink));
        }
        let amount = traffic.uplink.amount();
        let counts = &mut self.traffic.counts;
        counts.sent = counts.sent.plus(amount);
        if let Some(downlink) = traffic.downlink {
            counts.wanted = counts.wanted.plus(downlink.amount());
        }
        ctx.emit(|| Event::BurstSent { session, amount });
    }

    /// Tells a host what to send on its own, if that waits for the data session and it is open.
    pub(crate) fn send_order(&mut self, ctx: &mut Ctx<'_>) {
        let Some(order) = &self.traffic.order else {
            return;
        };
        let (session, host) = (order.session, order.host);
        let (Some(schedule), Ok((from, flow))) = (order.schedule, self.way_out(session)) else {
            return;
        };
        if let Some(order) = &mut self.traffic.order {
            order.schedule = None;
        }
        let schedule = Schedule {
            start: ctx.now().since(Time::ZERO),
            first: self.traffic.counts.wanted.packets,
            ..schedule
        };
        let amount = schedule.amount();
        if amount == Amount::default() {
            return;
        }
        let packet = PushOrder {
            source: from,
            destination: host,
            schedule,
        };
        let packet = packet.encode();
        let counts = &mut self.traffic.counts;
        counts.sent = counts.sent.plus(packet.amount());
        counts.wanted = counts.wanted.plus(amount);
        let uplink = Uplink::Data {
            session,
            flow,
            packet,
        };
        ctx.send(self.gnb, Message::Uplink(uplink));
        ctx.emit(|| Event::PushOrdered { session, amount });
    }

    /// Takes a packet if it is traffic that the phone asked for. If it came before, it only counts
    /// as repeated.
    pub(crate) fn receive_traffic(
        &mut self,
        session: PduSessionId,
        packet: &IpPacket,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let (Ok((address, _)), Some(load)) =
            (self.way_out(session), LoadPacket::decode(&packet.octets))
        else {
            return false;
        };
        let amount = packet.amount();
        let is_ours = load.destination == address && self.traffic.is_with(session, load.source);
        let OwnTraffic {
            counts, arrivals, ..
        } = &mut self.traffic;
        let end = load.number.checked_add(amount.packets);
        let Some(end) = end.filter(|&end| is_ours && end <= counts.wanted.packets) else {
            return false;
        };
        let received = counts.received.plus(amount);
        if arrivals.has_any(load.number..end) {
            counts.repeated = counts.repeated.plus(amount);
            ctx.emit(|| Event::TrafficRepeated { session, amount });
        } else if received.octets <= counts.wanted.octets {
            counts.received = received;
            arrivals.add(load.number..end);
            ctx.emit(|| Event::TrafficReceived { session, amount });
        } else {
            return false;
        }
        true
    }
}
