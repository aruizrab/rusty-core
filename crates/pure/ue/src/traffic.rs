//! The test traffic of a phone: bursts of packets to a host, which can send some back.

use core::{net::Ipv4Addr, time::Duration};

use rusty_core_codec::{
    load::LoadPacket,
    traffic::{Amount, IpPacket},
};
use rusty_core_node::{Time, TimerId};
use rusty_core_types::{PduSessionId, Qfi};
use serde::{Deserialize, Serialize};

use crate::{Ctx, Event, Phone, SendFailure, Timer, Timing, Traffic};

/// How much traffic a phone had since it was created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrafficCounts {
    /// What it sent.
    pub sent: Amount,
    /// What it asked hosts to send back.
    pub wanted: Amount,
    /// What came back.
    pub received: Amount,
    /// How many bursts it could not send.
    pub bursts_not_sent: u64,
}

/// The traffic of a phone, and what it did so far.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct OwnTraffic {
    plan: Option<Plan>,
    counts: TrafficCounts,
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
        self.stop(ctx);
        self.plan = Some(Plan {
            session,
            host,
            traffic,
            until,
            next: set_timer(&traffic, until, ctx),
        });
    }

    pub(crate) fn stop(&mut self, ctx: &mut Ctx<'_>) {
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
        };
        let packets = traffic.uplink.send(first, traffic.real);
        let mut sent = packets.map(|packet| self.send_packet(session, flow, packet, ctx));
        // Only the first packet asks for something. What is more than the session may send does not count.
        let first = sent.next().unwrap_or_default();
        let amount = sent.fold(first, Amount::plus);
        let counts = &mut self.traffic.counts;
        counts.sent = counts.sent.plus(amount);
        if let Some(downlink) = traffic.downlink.filter(|_| first.packets > 0) {
            counts.wanted = counts.wanted.plus(downlink.amount());
        }
        if amount.packets == 0 {
            return;
        }
        ctx.emit(|| Event::BurstSent { session, amount });
    }

    /// Takes a packet if it is traffic that the phone asked for and still waits for.
    pub(crate) fn receive_traffic(
        &mut self,
        session: PduSessionId,
        packet: &IpPacket,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let (Some(plan), Ok((address, _)), Some(load)) = (
            &self.traffic.plan,
            self.way_out(session),
            LoadPacket::decode(&packet.octets),
        ) else {
            return false;
        };
        let amount = packet.amount();
        let counts = &mut self.traffic.counts;
        let received = counts.received.plus(amount);
        let fits = plan.session == session
            && (load.source, load.destination) == (plan.host, address)
            && received.packets <= counts.wanted.packets
            && received.octets <= counts.wanted.octets;
        if fits {
            counts.received = received;
            ctx.emit(|| Event::TrafficReceived { session, amount });
        }
        fits
    }
}
