//! The test traffic of a phone: streams of packets that it exchanges with a host, one for each of its
//! apps.
//!
//! A stream runs while the phone has the data session that it uses. When it opens that again, the
//! stream starts over.

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::net::{Ipv4Addr, SocketAddrV4};

use rusty_core_codec::{
    load::{self, Burst, LoadPacket, port_of, stream_of},
    stream::{Key, ORDER_PORT, Order, Place, Schedule},
    traffic::{Amount, IpPacket, Ipv4Header},
    udp::UDP,
};
use rusty_core_node::{Time, TimerId};
use rusty_core_types::{PduSessionId, Qfi, mix};
use serde::{Deserialize, Serialize};

use crate::arrivals::{Arrival, Arrivals};
use crate::unsent::What;
use crate::{App, Ctx, Event, Phone, SendFailure, State, Timer, Traffic};

/// How much traffic a phone had since it was created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrafficCounts {
    /// What it sent.
    pub sent: Amount,
    /// What it asked hosts to send, also what they will send later. Of a long stream that a host begins, it
    /// has at least what came until now.
    pub wanted: Amount,
    /// What came, without copies.
    pub received: Amount,
    /// What came again.
    pub repeated: Amount,
    /// What came so late that it does not know whether it came before.
    pub too_late: Amount,
    /// How many bursts it could not send.
    pub bursts_not_sent: u64,
}

/// The traffic of a phone, and what it did so far.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct OwnTraffic {
    traffic: Traffic,
    /// Of each stream, in the same order.
    progress: Box<[Progress]>,
    counts: TrafficCounts,
}

/// Where a phone is in one of its streams.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Progress {
    key: Key,
    runs: bool,
    /// The number of the next burst of the phone.
    burst: u64,
    /// `None` if the stream does not run, if there are no more bursts, or if the host sends by itself.
    next: Option<TimerId>,
    /// How many packets it asked for since the phone exists. Each stream numbers its own, or those of
    /// a stream that the host begins would leave gaps between those of the others.
    wanted: u64,
    arrivals: Arrivals,
    /// What it still has to count of a stream that it ordered.
    ordered: Option<Box<Ordered>>,
}

/// A stream that a host begins, of which the phone has not counted everything yet.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Ordered {
    schedule: Schedule,
    place: Place,
    /// When it goes on.
    next: TimerId,
}

/// How many numbers a phone leaves out if it orders a stream anew before it has counted all of the old
/// one, which the host goes on with until it knows. This is our choice, more than can come until then.
const LEFT_OUT: u64 = 1 << 32;

/// A burst of the phone, or an order for a stream that the host begins.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Due {
    stream: u8,
    burst: u64,
}

impl OwnTraffic {
    pub(crate) fn new(traffic: Traffic) -> Self {
        let progress = traffic.apps.iter().map(|app| Progress {
            key: Key::new(traffic.key, app.key),
            runs: false,
            burst: 0,
            next: None,
            wanted: 0,
            arrivals: Arrivals::default(),
            ordered: None,
        });
        Self {
            progress: progress.collect(),
            traffic,
            counts: TrafficCounts::default(),
        }
    }

    pub(crate) const fn counts(&self) -> TrafficCounts {
        self.counts
    }

    /// How many streams it has, and how much it remembers of what is missing in all of them.
    pub(crate) fn size(&self) -> [usize; 2] {
        let missing = self.progress.iter().map(|it| it.arrivals.len());
        [self.progress.len(), missing.sum()]
    }

    /// The number of the first packet that each stream ever gets. Another phone that had its address
    /// before has another one, so that what is still on its way to that one does not count here. The
    /// upper half of the numbers stays free, or they could end.
    const fn first_number(&self) -> u64 {
        mix(self.traffic.key) >> 17
    }

    fn app(&self, stream: u8) -> Option<(&App, &Progress)> {
        let stream = usize::from(stream);
        Some((self.traffic.apps.get(stream)?, self.progress.get(stream)?))
    }

    /// Counts what a stream asked for.
    fn want(&mut self, stream: u8, amount: Amount) {
        self.counts.wanted = self.counts.wanted.plus(amount);
        if let Some(progress) = self.progress.get_mut(usize::from(stream)) {
            progress.wanted = progress.wanted.saturating_add(amount.packets);
        }
    }

    /// Counts what a host sends from this place on, or a part of it, and goes on in time.
    fn count(&mut self, stream: u8, schedule: Schedule, place: Place, ctx: &mut Ctx<'_>) {
        let (amount, rest) = schedule.count(place);
        self.want(stream, amount);
        let ordered = rest.map(|place| {
            let wait = Time::ZERO.after(place.at).since(ctx.now());
            let next = ctx.set_timer(wait, Timer::Count(stream));
            Box::new(Ordered {
                schedule,
                place,
                next,
            })
        });
        if let Some(progress) = self.progress.get_mut(usize::from(stream)) {
            progress.ordered = ordered;
        }
    }

    /// Sets the timer for the next burst of a stream, if there is one before the end.
    fn plan(&mut self, stream: u8, ctx: &mut Ctx<'_>) {
        let until = self.traffic.until;
        let Some((app, progress)) = self.app(stream) else {
            return;
        };
        let wait = app.stream.wait(progress.key, progress.burst);
        let next = (ctx.now().after(wait) < until).then(|| {
            let timer = Timer::Burst(stream);
            ctx.set_timer(wait, timer)
        });
        if let Some(progress) = self.progress.get_mut(usize::from(stream)) {
            progress.next = next;
        }
    }
}

impl Progress {
    fn stop(&mut self, ctx: &mut Ctx<'_>) {
        self.runs = false;
        self.burst = 0;
        self.key.turn = self.key.turn.saturating_add(1);
        if let Some(next) = self.next.take() {
            ctx.cancel_timer(next);
        }
    }
}

impl Phone {
    /// Starts the streams whose data session is open by now, and stops those that have none any more.
    pub(crate) fn follow_sessions(&mut self, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let sessions = match &self.state {
            State::Registered(registered) => Some(&registered.sessions),
            State::Deregistered(_) | State::Registering(_) | State::Leaving(_) => None,
        };
        let is_open = |session: PduSessionId| {
            sessions.is_some_and(|sessions| sessions.open().any(|(id, _)| id == session))
        };
        let mut started = Vec::new();
        for (stream, (app, progress)) in
            (0..).zip(own.traffic.apps.iter().zip(own.progress.iter_mut()))
        {
            match (progress.runs, is_open(app.session)) {
                (false, true) => {
                    progress.runs = true;
                    started.push((stream, app.session, app.stream.uplink.is_some()));
                }
                (true, false) => progress.stop(ctx),
                (true, true) | (false, false) => {}
            }
        }
        for (stream, session, is_begun_by_phone) in started {
            if is_begun_by_phone {
                if let Some(own) = &mut self.traffic {
                    own.plan(stream, ctx);
                }
            } else {
                self.send_in(session, What::Traffic(Due { stream, burst: 0 }), ctx);
            }
        }
    }

    /// Counts the next part of a stream that a host begins.
    pub(crate) fn count_on(&mut self, stream: u8, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let progress = own.progress.get_mut(usize::from(stream));
        if let Some(ordered) = progress.and_then(|progress| progress.ordered.take()) {
            own.count(stream, ordered.schedule, ordered.place, ctx);
        }
    }

    /// Sends the burst of a stream that is due, and plans the next one.
    pub(crate) fn burst_is_due(&mut self, stream: u8, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let Some((app, progress)) = own.app(stream) else {
            return;
        };
        let (session, burst) = (app.session, progress.burst);
        if let Some(progress) = own.progress.get_mut(usize::from(stream)) {
            progress.burst = burst.saturating_add(1);
        }
        own.plan(stream, ctx);
        self.send_in(session, What::Traffic(Due { stream, burst }), ctx);
    }

    /// Reports a burst or an order that the phone could not send.
    pub(crate) fn burst_not_sent(&mut self, due: Due, reason: SendFailure, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let failed = &mut own.counts.bursts_not_sent;
        *failed = failed.saturating_add(1);
        if let Some((app, _)) = own.app(due.stream) {
            ctx.emit(|| Event::BurstNotSent {
                session: app.session,
                stream: Arc::clone(&app.name),
                reason,
            });
        }
    }

    /// What a flow is chosen by for a burst or an order.
    pub(crate) fn header_of(&self, due: Due) -> Ipv4Header {
        let own = self.traffic.as_ref();
        let app = own.and_then(|own| own.app(due.stream));
        let is_order = app.is_some_and(|(app, _)| app.stream.uplink.is_none());
        let port = if is_order { ORDER_PORT } else { load::PORT };
        Ipv4Header {
            traffic_class: 0,
            protocol: UDP,
            source: Ipv4Addr::UNSPECIFIED,
            destination: own.map_or(Ipv4Addr::UNSPECIFIED, |own| own.traffic.host),
            ports: Some((port_of(due.stream), port)),
        }
    }

    /// Sends a burst, or tells the host to begin a stream.
    pub(crate) fn send_burst(
        &mut self,
        (session, due): (PduSessionId, Due),
        (from, flow): (Ipv4Addr, Qfi),
        ctx: &mut Ctx<'_>,
    ) {
        let Some(own) = &mut self.traffic else { return };
        let Some((app, progress)) = own.app(due.stream) else {
            return;
        };
        let stream = app.stream;
        let (key, name) = (progress.key, Arc::clone(&app.name));
        let (host, real) = (own.traffic.host, own.traffic.real);
        let source = SocketAddrV4::new(from, port_of(due.stream));
        let mut number = own.first_number().saturating_add(progress.wanted);
        let Some(uplink) = stream.uplink(key, due.burst) else {
            let progress = own.progress.get_mut(usize::from(due.stream));
            if let Some(progress) = progress
                && let Some(before) = progress.ordered.take()
            {
                ctx.cancel_timer(before.next);
                progress.wanted = progress.wanted.saturating_add(LEFT_OUT);
                number = number.saturating_add(LEFT_OUT);
            }
            let schedule = Schedule {
                stream,
                key,
                start: ctx.now().since(Time::ZERO),
                until: own.traffic.until.since(Time::ZERO),
                real,
                number,
            };
            if schedule.count(schedule.beginning()).0 == Amount::default() {
                return;
            }
            let order = Order {
                source,
                destination: SocketAddrV4::new(host, ORDER_PORT),
                schedule,
            };
            let sent = self.send_packet(session, flow, order.encode(), ctx);
            // If it is more than the session may send, the host never begins.
            if self.count_sent(due.stream, sent, None)
                && let Some(own) = &mut self.traffic
            {
                own.count(due.stream, schedule, schedule.beginning(), ctx);
                ctx.emit(|| Event::TrafficOrdered {
                    session,
                    stream: name,
                });
            }
            return;
        };
        let downlink = stream.downlink(key, due.burst);
        let first = LoadPacket {
            source,
            destination: SocketAddrV4::new(host, load::PORT),
            wanted: downlink,
            number,
        };
        let packets = uplink.send(first, real);
        let mut sent = packets.map(|packet| self.send_packet(session, flow, packet, ctx));
        // Only the first packet asks for something. What is more than the session may send does not count.
        let first = sent.next().unwrap_or_default();
        let amount = sent.fold(first, Amount::plus);
        let wanted = downlink.filter(|_| first.packets > 0);
        if self.count_sent(due.stream, amount, wanted.map(Burst::amount)) {
            ctx.emit(|| Event::BurstSent {
                session,
                stream: name,
                amount,
            });
        }
    }

    /// Counts what went on of a burst or an order, and what that asked for. Returns whether it was anything.
    fn count_sent(&mut self, stream: u8, sent: Amount, wanted: Option<Amount>) -> bool {
        if sent.packets > 0
            && let Some(own) = &mut self.traffic
        {
            own.counts.sent = own.counts.sent.plus(sent);
            if let Some(wanted) = wanted {
                own.want(stream, wanted);
            }
        }
        sent.packets > 0
    }

    /// Takes a packet if it is traffic that the phone asked for. If it came before, it only counts
    /// as repeated.
    pub(crate) fn receive_traffic(
        &mut self,
        session: PduSessionId,
        packet: &IpPacket,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let (Ok(address), Some(load)) = (self.way_out(session), LoadPacket::decode(&packet.octets))
        else {
            return false;
        };
        let Some(own) = &mut self.traffic else {
            return false;
        };
        let first_number = own.first_number();
        let Some(index) = stream_of(load.destination.port()).map(usize::from) else {
            return false;
        };
        let (Some(app), Some(progress)) =
            (own.traffic.apps.get(index), own.progress.get_mut(index))
        else {
            return false;
        };
        let is_ours = app.session == session
            && *load.destination.ip() == address
            && load.source == SocketAddrV4::new(own.traffic.host, load::PORT);
        let amount = packet.amount();
        let stream = Arc::clone(&app.name);
        let before = packet
            .stands_for
            .map_or(0, |example| u64::from(example.before));
        let start = load.number.checked_sub(first_number);
        let start = start.and_then(|start| start.checked_add(before));
        let packets = start.and_then(|start| Some(start..start.checked_add(amount.packets)?));
        let counts = &mut own.counts;
        let Some(packets) = packets.filter(|packets| is_ours && packets.end <= progress.wanted)
        else {
            return false;
        };
        let received = counts.received.plus(amount);
        match progress.arrivals.look(&packets) {
            Arrival::Again => {
                counts.repeated = counts.repeated.plus(amount);
                ctx.emit(|| Event::TrafficRepeated {
                    session,
                    stream,
                    amount,
                });
            }
            Arrival::TooLate => {
                counts.too_late = counts.too_late.plus(amount);
                ctx.emit(|| Event::TrafficTooLate {
                    session,
                    stream,
                    amount,
                });
            }
            Arrival::First if received.octets <= counts.wanted.octets => {
                counts.received = received;
                progress.arrivals.add(&packets);
                ctx.emit(|| Event::TrafficReceived {
                    session,
                    stream,
                    amount,
                });
            }
            Arrival::First => return false,
        }
        true
    }
}
