//! What can get full between the nodes (ADR 22). So far, these are the cells.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::NonZeroU64,
    time::Duration,
};

use rusty_core_codec::traffic::{Amount, Example, IpPacket};
use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_limits::{Cell, Direction, Passed, Removed, Signal, Size};
use rusty_core_node::{EventId, NodeId, Time};
use rusty_core_radio::Level;
use rusty_core_sim::{Carried, Released, Report, Reports};
use serde::{Deserialize, Serialize};

use crate::{Event, Message};

/// Signaling goes before everything else, and is never dropped.
const SIGNALING: u8 = 0;
/// All user packets, until the message for a phone says to which flow a packet belongs.
const DATA: u8 = 1;

/// What one cell can carry. What is absent has no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellLimits {
    /// Bits per second to phones that hear it as well as possible.
    pub downlink: Option<NonZeroU64>,
    /// Bits per second from such phones.
    pub uplink: Option<NonZeroU64>,
    /// How long everything takes from when it is sent until it arrives.
    pub delay: Duration,
    /// How many octets of a phone can be there in each direction that are not sent yet.
    pub queue: Option<u64>,
    /// The most phones that can be connected. Those that the network calls, emergency calls and priority
    /// users get in anyway.
    pub phones: Option<u32>,
}

/// Something that can get full.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Limit {
    /// What the cell of a gNB carries to its phones.
    Downlink,
    /// What it carries from them.
    Uplink,
}

/// What a limit did. The node of the event is where the limit is, such as the gNB of a cell.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum LimitEvent {
    /// A message, or a part of it, found no room.
    Dropped {
        /// The limit.
        limit: Limit,
        /// The other end.
        peer: NodeId,
        /// What is lost.
        amount: Amount,
        /// What goes on, if the message stands for several packets and some had room. This event
        /// is then the cause of its arrival.
        rest: Option<Amount>,
    },
    /// The limit became full.
    Full {
        /// The limit.
        limit: Limit,
    },
    /// The limit is no longer full.
    Free {
        /// The limit.
        limit: Limit,
    },
    /// A message, or a part of it, was not sent yet when the phone left the cell.
    Returned {
        /// The limit.
        limit: Limit,
        /// The phone.
        peer: NodeId,
        /// The user packets that come back to the sender. `None` for signaling.
        amount: Option<Amount>,
    },
    /// The message that the cause of this event sent, or a part of it, is through, and has waited for
    /// others or is only a part. This has its place in the event of its arrival, which names the same cause.
    /// Parts arrive in the order of these events.
    Waited {
        /// The limit.
        limit: Limit,
        /// For how long, in nanoseconds.
        nanos: u64,
        /// Which part of the message this is, if it is not all of it.
        part: Option<Example>,
        /// Whether more parts are to come.
        more: bool,
    },
}

/// The limits of a run, and what waits at them.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Limits {
    cells: BTreeMap<NodeId, CellState>,
    /// When which cell has to act next.
    wakes: BTreeSet<(Time, NodeId, Direction)>,
    /// What a fault delays before it leaves, and until when. In the order of the times and causes.
    delayed: VecDeque<(Time, Carried<Message>)>,
    /// What goes back because a phone left, and since when.
    left: VecDeque<(Time, Carried<Message>)>,
    /// The gNB and the phone if a connection to this gNB still waits.
    connecting: BTreeSet<(NodeId, NodeId)>,
    /// The gNBs that have just told a phone that it has no connection, and since when. What the phone sends next
    /// comes after that.
    let_go: Vec<(Time, NodeId, NodeId)>,
    /// Which message brought each phone to the gNB where it is. An old copy of an earlier one moves nobody.
    arrived_with: BTreeMap<NodeId, EventId>,
    /// The last signal that each phone measured, in dB.
    signals: BTreeMap<NodeId, i8>,
    full_after: Duration,
}

#[derive(Clone, Serialize, Deserialize)]
struct CellState {
    down: Option<Side>,
    up: Option<Side>,
    delay: Duration,
    queue: Option<u64>,
    /// When the last message to each phone was sent completely.
    last_sent: BTreeMap<NodeId, Time>,
}

/// One direction of a cell.
#[derive(Clone, Serialize, Deserialize)]
struct Side {
    cell: Cell<NodeId, Waiting>,
    /// When each message that is there has waited for so long that the cell is full.
    too_long: BTreeSet<(Time, EventId)>,
    /// How many messages are there.
    count: usize,
    is_full: bool,
    /// Its entry in the wakes.
    wake: Option<Time>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Waiting {
    carried: Carried<Message>,
    /// How long it would have taken alone, or a single packet of it.
    alone: Duration,
    too_long: Time,
}

impl Limits {
    pub(crate) fn new(cells: &BTreeMap<NodeId, CellLimits>, full_after: Duration) -> Self {
        let cells = cells.iter().map(|(&gnb, limits)| {
            let state = CellState {
                down: limits.downlink.map(Side::new),
                up: limits.uplink.map(Side::new),
                delay: limits.delay,
                queue: limits.queue,
                last_sent: BTreeMap::new(),
            };
            (gnb, state)
        });
        Self {
            cells: cells.collect(),
            full_after,
            ..Self::default()
        }
    }

    /// When a cell sent the last message to a phone completely, or now if something for or from it still
    /// waits. For what it sent itself, the receiver knows.
    pub(crate) fn last_kept(&self, now: Time, gnb: NodeId, phone: NodeId) -> Option<Time> {
        let cell = self.cells.get(&gnb)?;
        let sides = [&cell.down, &cell.up];
        if (sides.into_iter().flatten()).any(|side| side.cell.has(phone)) {
            return Some(now);
        }
        cell.last_sent.get(&phone).copied()
    }

    /// How many messages it holds.
    pub(crate) fn keeps(&self) -> usize {
        let sides = self.cells.values().flat_map(|cell| [&cell.up, &cell.down]);
        let in_cells: usize = sides.flatten().map(|side| side.count).sum();
        in_cells + self.delayed.len() + self.left.len()
    }

    /// A phone has measured how well it hears its cell.
    pub(crate) fn heard(&mut self, phone: NodeId, sinr: Level) {
        if !self.cells.is_empty() {
            self.signals.insert(phone, whole_db(sinr));
        }
    }

    /// A phone gets this message. If it has no connection any more, what waits from it is not sent.
    pub(crate) fn received(&mut self, now: Time, gnb: NodeId, phone: NodeId, message: &Message) {
        let ends = matches!(
            message,
            Message::Downlink(Downlink::Release | Downlink::NoConnection)
        );
        // An answer to what the phone sent before it began to connect again does not end that.
        if ends && !self.connecting.contains(&(gnb, phone)) {
            let up = self.cells.get(&gnb).and_then(|cell| cell.up.as_ref());
            if up.is_some_and(|up| up.cell.has(phone)) {
                self.let_go.push((now, gnb, phone));
            }
        }
    }

    /// Takes back what waits from phones that have just lost their connection.
    fn take_back_from(&mut self, now: Time, reports: &mut Reports<'_, Event>) {
        for (_, gnb, phone) in std::mem::take(&mut self.let_go) {
            self.take_back(now, (gnb, phone, Direction::Up), reports);
        }
    }

    pub(crate) fn leave(
        &mut self,
        now: Time,
        at: Time,
        carried: Carried<Message>,
        reports: &mut Reports<'_, Event>,
    ) -> Option<(Time, Carried<Message>)> {
        self.take_back_from(now, reports);
        if at <= now {
            self.phone_leaves(now, &carried, reports);
        } else if !self.cells.is_empty() && cells_left(&carried).is_some() {
            // The phone is there until then, even if nothing else holds this message.
            self.delay(at, carried);
            return None;
        }
        let Some((gnb, phone, direction)) = place(&carried) else {
            return Some((at, carried));
        };
        let Some(state) = self.cells.get_mut(&gnb) else {
            return Some((at, carried));
        };
        if state.side(direction).is_none() {
            return Some((at.after(state.delay), carried));
        }
        if at > now {
            self.delay(at, carried);
            return None;
        }
        if let Message::Uplink(Uplink::Connect { .. }) = carried.message {
            self.connecting.insert((gnb, phone));
        }
        let signal = signal(&self.signals, phone, direction);
        let queue = state.queue;
        let side = state.side(direction)?;
        side.push(
            now,
            (gnb, phone, direction),
            carried,
            (queue, signal, self.full_after),
            reports,
        );
        self.wake_later(gnb, direction);
        None
    }

    /// Keeps something until it leaves.
    fn delay(&mut self, until: Time, carried: Carried<Message>) {
        let key = (until, carried.cause);
        let place = (self.delayed).partition_point(|(time, other)| (*time, other.cause) < key);
        self.delayed.insert(place, (until, carried));
    }

    pub(crate) fn next_release(&self) -> Option<Time> {
        let wake = self.wakes.first().map(|&(time, ..)| time);
        let delayed = self.delayed.front().map(|&(time, _)| time);
        let left = self.left.front().map(|&(since, _)| since);
        let let_go = self.let_go.first().map(|&(since, ..)| since);
        let first = wake.into_iter().chain(delayed);
        first.chain(left).chain(let_go).min()
    }

    pub(crate) fn release(
        &mut self,
        now: Time,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Released<Message>> {
        self.take_back_from(now, reports);
        if let Some((since, carried)) = self.left.pop_front() {
            return Some(Released::Left(since, carried));
        }
        if let Some((_, carried)) = self.delayed.pop_front_if(|(time, _)| *time <= now) {
            let left = self.leave(now, now, carried, reports);
            return left.map(|(at, carried)| Released::Left(at, carried));
        }
        let &(_, gnb, direction) = self.wakes.first()?;
        let state = self.cells.get_mut(&gnb)?;
        let delay = state.delay;
        let signals = &self.signals;
        let passed = state
            .side(direction)?
            .act(now, (gnb, direction), signals, reports);
        self.wake_later(gnb, direction);
        let carried = passed?;
        if direction == Direction::Down
            && let Some(state) = self.cells.get_mut(&gnb)
        {
            state.last_sent.insert(carried.to, now);
        }
        if let Message::Uplink(Uplink::Connect { .. }) = carried.message {
            self.connecting.remove(&(carried.to, carried.from));
        }
        // Neither comes in parts.
        if let Message::Downlink(Downlink::HandOver { .. } | Downlink::Release) = carried.message {
            self.take_back(now, (gnb, carried.to, Direction::Down), reports);
        }
        Some(Released::Left(now.after(delay), carried))
    }

    /// A gNB that restarts forgets what it had not sent yet. What waits in a phone stays there.
    pub(crate) fn restarted(
        &mut self,
        now: Time,
        node: NodeId,
        reports: &mut Reports<'_, Event>,
    ) -> Vec<Carried<Message>> {
        let Some(state) = self.cells.get_mut(&node) else {
            return Vec::new();
        };
        state.last_sent.clear();
        let Some(side) = &mut state.down else {
            return Vec::new();
        };
        let lost = side.cell.remove_all(now).into_iter();
        let lost = lost.map(|Removed { before, item }| {
            let mut carried = item.carried;
            cut(&mut carried.message, before, u64::MAX);
            carried
        });
        side.too_long.clear();
        side.count = 0;
        side.free(node, Direction::Down, reports);
        self.wake_later(node, Direction::Down);
        lost.collect()
    }

    /// If a phone says with this message that it left a cell, takes back what waits for or from it there.
    fn phone_leaves(
        &mut self,
        now: Time,
        carried: &Carried<Message>,
        reports: &mut Reports<'_, Event>,
    ) {
        let phone = carried.from;
        let has_left = cells_left(carried).filter(|_| !self.cells.is_empty());
        let Some(has_left) = has_left else {
            return;
        };
        let mut is_old = false;
        if !matches!(carried.message, Message::Uplink(Uplink::Release)) {
            let newest = self.arrived_with.entry(phone).or_insert(carried.cause);
            is_old = carried.cause < *newest;
            *newest = carried.cause.max(*newest);
        }
        // Only cells in which something waits have to act.
        let left = self
            .wakes
            .iter()
            .filter(|&&(_, gnb, _)| has_left(gnb, carried.to) && (!is_old || gnb == carried.to));
        // In the order of the cells. This type of set exists already, so it adds little to the program.
        let mut in_order = BTreeSet::new();
        in_order.extend(left.map(|&(_, gnb, direction)| (now, gnb, direction)));
        for (_, gnb, direction) in in_order {
            self.take_back(now, (gnb, phone, direction), reports);
        }
    }

    /// The phone is not there any more, so nothing more is sent.
    fn take_back(
        &mut self,
        now: Time,
        (gnb, phone, direction): (NodeId, NodeId, Direction),
        reports: &mut Reports<'_, Event>,
    ) {
        let Some(state) = self.cells.get_mut(&gnb) else {
            return;
        };
        let Some(side) = state.side(direction) else {
            return;
        };
        if direction == Direction::Up {
            self.connecting.remove(&(gnb, phone));
        }
        let signals = &self.signals;
        let signal_of = |phone| signal(signals, phone, direction);
        for Removed { before, item } in side.cell.remove(now, phone, signal_of) {
            side.too_long.remove(&(item.too_long, item.carried.cause));
            side.count -= 1;
            let mut carried = item.carried;
            let amount = cut(&mut carried.message, before, u64::MAX);
            let mut back = returned(carried);
            back.cause = reports.add(Report {
                node: gnb,
                cause: Some(back.cause),
                event: Event::Limit(LimitEvent::Returned {
                    limit: direction.into(),
                    peer: phone,
                    amount,
                }),
            });
            self.left.push_back((now, back));
        }
        side.free(gnb, direction, reports);
        self.wake_later(gnb, direction);
    }

    /// Notes when a cell has to act next.
    fn wake_later(&mut self, gnb: NodeId, direction: Direction) {
        let side = self
            .cells
            .get_mut(&gnb)
            .and_then(|cell| cell.side(direction));
        let Some(side) = side else {
            return;
        };
        let next = side.next_time();
        let before = std::mem::replace(&mut side.wake, next);
        if next != before {
            if let Some(time) = before {
                self.wakes.remove(&(time, gnb, direction));
            }
            self.wakes.extend(next.map(|time| (time, gnb, direction)));
        }
    }
}

impl CellState {
    const fn side(&mut self, direction: Direction) -> Option<&mut Side> {
        match direction {
            Direction::Down => self.down.as_mut(),
            Direction::Up => self.up.as_mut(),
        }
    }
}

impl Side {
    const fn new(rate: NonZeroU64) -> Self {
        Self {
            cell: Cell::new(rate),
            too_long: BTreeSet::new(),
            count: 0,
            is_full: false,
            wake: None,
        }
    }

    /// When something is through, or has waited for too long.
    fn next_time(&self) -> Option<Time> {
        let too_long = self.too_long.first().map(|&(time, _)| time);
        self.cell.next_time().into_iter().chain(too_long).min()
    }

    fn push(
        &mut self,
        now: Time,
        (gnb, phone, direction): (NodeId, NodeId, Direction),
        mut carried: Carried<Message>,
        (queue, signal, full_after): (Option<u64>, Signal, Duration),
        reports: &mut Reports<'_, Event>,
    ) {
        // Those that come together wait for each other, so the last one counts.
        let (level, size, of_one) = if let Some(packet) = packet(&mut carried.message) {
            let amount = packet.amount();
            let there = self.cell.octets_of(now, phone);
            let room = queue.map_or(u64::MAX, |queue| queue.saturating_sub(there));
            let rest = fitting(amount, room);
            if rest != Some(amount) {
                let kept = rest.unwrap_or_default();
                let cause = Some(carried.cause);
                carried.cause = reports.add(Report {
                    node: gnb,
                    cause,
                    event: Event::Limit(LimitEvent::Dropped {
                        limit: direction.into(),
                        peer: phone,
                        amount: Amount {
                            packets: amount.packets.saturating_sub(kept.packets),
                            octets: amount.octets.saturating_sub(kept.octets),
                        },
                        rest,
                    }),
                });
                self.fill(gnb, direction, reports);
                if rest.is_none() {
                    // Nothing else may be there.
                    self.free(gnb, direction, reports);
                    return;
                }
                let before = packet.stands_for.map_or(0, |example| example.before);
                packet.stands_for = rest.map(|amount| Example { amount, before });
            }
            let rest = rest.unwrap_or_default();
            let each = octets_of_one(rest);
            (DATA, Size::burst(rest.octets, each), each)
        } else {
            let octets = signaling_octets(&carried.message);
            (SIGNALING, octets.into(), octets)
        };
        let alone = self.cell.time_alone(of_one, signal);
        let too_long = now.after(alone).after(full_after);
        self.too_long.insert((too_long, carried.cause));
        self.count += 1;
        let waiting = Waiting {
            carried,
            alone,
            too_long,
        };
        self.cell.push(now, (phone, level), size, signal, waiting);
    }

    /// Something is through, or has waited for too long.
    fn act(
        &mut self,
        now: Time,
        (gnb, direction): (NodeId, Direction),
        signals: &BTreeMap<NodeId, i8>,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Carried<Message>> {
        let signal_of = |phone| signal(signals, phone, direction);
        let Some(passed) = self.cell.pop(now, signal_of) else {
            if self.too_long.first().is_some_and(|&(time, _)| time <= now) {
                self.too_long.pop_first();
                self.fill(gnb, direction, reports);
            }
            return None;
        };
        let Passed {
            since,
            before,
            octets,
            after,
            item,
            ..
        } = passed;
        let Waiting {
            mut carried,
            alone,
            too_long,
        } = item;
        let more = after > 0;
        if !more {
            self.too_long.remove(&(too_long, carried.cause));
            self.count -= 1;
        }
        let waited = now.since(since).saturating_sub(alone);
        let mut part = None;
        if more || before > 0 {
            cut(&mut carried.message, before, octets);
            part = packet(&mut carried.message).and_then(|packet| packet.stands_for);
        }
        if part.is_some() || !waited.is_zero() {
            reports.add(Report {
                node: gnb,
                cause: Some(carried.cause),
                event: Event::Limit(LimitEvent::Waited {
                    limit: direction.into(),
                    nanos: u64::try_from(waited.as_nanos()).unwrap_or(u64::MAX),
                    part,
                    more,
                }),
            });
        }
        self.free(gnb, direction, reports);
        Some(carried)
    }

    fn fill(&mut self, gnb: NodeId, direction: Direction, reports: &mut Reports<'_, Event>) {
        if !self.is_full {
            self.is_full = true;
            let limit = direction.into();
            reports.add(report(gnb, LimitEvent::Full { limit }));
        }
    }

    /// Says that it is not full any more, once it is empty.
    fn free(&mut self, gnb: NodeId, direction: Direction, reports: &mut Reports<'_, Event>) {
        if self.is_full && self.count == 0 {
            self.is_full = false;
            let limit = direction.into();
            reports.add(report(gnb, LimitEvent::Free { limit }));
        }
    }
}

impl From<Direction> for Limit {
    fn from(direction: Direction) -> Self {
        match direction {
            Direction::Down => Self::Downlink,
            Direction::Up => Self::Uplink,
        }
    }
}

const fn report(node: NodeId, event: LimitEvent) -> Report<Event> {
    Report {
        node,
        cause: None,
        event: Event::Limit(event),
    }
}

/// On its way back to the sender.
fn returned(
    Carried {
        cause,
        from,
        to,
        message,
    }: Carried<Message>,
) -> Carried<Message> {
    let message = match message {
        Message::Uplink(uplink) => Message::UplinkNotSent(uplink),
        Message::Downlink(downlink) => Message::DownlinkNotSent(downlink),
        // Nothing else is in a cell.
        other => other,
    };
    Carried {
        cause,
        from: to,
        to: from,
        message,
    }
}

/// Changes a message for a burst to one for a part of it: so many octets, after so many others. The answer is
/// how much that is, or `None` for signaling.
fn cut(message: &mut Message, before: u64, octets: u64) -> Option<Amount> {
    let packet = packet(message)?;
    let all = packet.amount();
    let octets = octets.min(all.octets - before);
    if octets < all.octets {
        let each = octets_of_one(all);
        let packets_before = before / each;
        let packets = if before + octets < all.octets {
            octets / each
        } else {
            all.packets.saturating_sub(packets_before)
        };
        let gone = packet.stands_for.map_or(0, |example| example.before);
        packet.stands_for = Some(Example {
            amount: Amount { packets, octets },
            before: gone.saturating_add(packets_before),
        });
    }
    Some(packet.amount())
}

/// The octets of each packet but the last, which can be smaller.
fn octets_of_one(amount: Amount) -> u64 {
    amount.octets.div_ceil(amount.packets.max(1)).max(1)
}

/// If a phone leaves cells with this message, whether that of a gNB is one of them. The second gNB is the
/// receiver.
const fn cells_left(carried: &Carried<Message>) -> Option<fn(NodeId, NodeId) -> bool> {
    match carried.message {
        Message::Uplink(Uplink::Arrive { stays: false, .. }) => Some(|gnb, to| gnb != to),
        Message::Uplink(Uplink::Release) => Some(|gnb, to| gnb == to),
        // It drops what it had.
        Message::Uplink(Uplink::Connect { .. }) => Some(|_, _| true),
        _ => None,
    }
}

/// The gNB, the phone and the direction of a message on the radio. Those that no radio has take no part.
const fn place(carried: &Carried<Message>) -> Option<(NodeId, NodeId, Direction)> {
    match carried.message {
        Message::Uplink(Uplink::Listen(_) | Uplink::StopListening(_) | Uplink::Release) => None,
        Message::Uplink(_) => Some((carried.to, carried.from, Direction::Up)),
        Message::Downlink(_) => Some((carried.from, carried.to, Direction::Down)),
        _ => None,
    }
}

const fn packet(message: &mut Message) -> Option<&mut IpPacket> {
    match message {
        Message::Uplink(Uplink::Data { packet, .. })
        | Message::Downlink(Downlink::Data { packet, .. }) => Some(packet),
        _ => None,
    }
}

/// Only NAS messages are encoded on the radio, so nothing else has a size.
fn signaling_octets(message: &Message) -> u64 {
    match message {
        Message::Uplink(Uplink::Connect { nas, .. } | Uplink::Nas(nas))
        | Message::Downlink(Downlink::Nas(nas)) => nas.0.len() as u64,
        _ => 0,
    }
}

/// The signal of a phone. One that does not move measures nothing, and has the best.
fn signal(signals: &BTreeMap<NodeId, i8>, phone: NodeId, direction: Direction) -> Signal {
    signals
        .get(&phone)
        .map_or(Signal::best(direction), |&db| Signal::new(db, direction))
}

fn whole_db(level: Level) -> i8 {
    let db = level.hundredths().div_euclid(100);
    i8::try_from(db).unwrap_or(if db < 0 { i8::MIN } else { i8::MAX })
}

/// As many of these packets as have room, from the first one on.
fn fitting(amount: Amount, room: u64) -> Option<Amount> {
    if amount.octets <= room {
        return Some(amount);
    }
    let each = octets_of_one(amount);
    let packets = room / each;
    (packets > 0).then_some(Amount {
        packets,
        octets: packets * each,
    })
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::ngap::{NasPdu, RrcEstablishmentCause};
    use rusty_core_node::{EventKind, Input, Observer, RunEvent};
    use rusty_core_scenario::Scenario;
    use rusty_core_sim::Sim;
    use rusty_core_types::{PduSessionId, Qfi};

    use super::*;
    use crate::{AnyNode, Between, Simulation, Timer};

    const GNB: NodeId = NodeId::new(100, 0);
    const PHONES: [NodeId; 2] = [NodeId::new(200, 1), NodeId::new(200, 2)];

    /// At one megabit per second, an octet takes 8 microseconds.
    const LIMITS: CellLimits = CellLimits {
        downlink: NonZeroU64::new(1_000_000),
        uplink: None,
        delay: Duration::from_millis(3),
        queue: Some(1000),
        phones: None,
    };

    /// What arrives and what the limits say, each with its time in microseconds. The nodes do not
    /// exist, so what arrives is lost.
    #[derive(Default)]
    struct Log(Vec<(u64, String)>);

    impl Observer<AnyNode> for Log {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            let text = match &event.kind {
                EventKind::Lost(Input::Message { message, .. }) => match message.with_keys() {
                    Message::Downlink(Downlink::Data { packet, .. }) => {
                        format!("{} packets{}", packet.amount().packets, after(packet))
                    }
                    Message::DownlinkNotSent(Downlink::Data { packet, .. }) => {
                        let packets = packet.amount().packets;
                        format!("{packets} packets, not sent{}", after(packet))
                    }
                    _ => "signaling".to_owned(),
                },
                EventKind::Reported(Event::Limit(event)) => match event {
                    LimitEvent::Dropped { amount, .. } => {
                        format!("dropped {} of {}", amount.packets, amount.octets)
                    }
                    LimitEvent::Full { .. } => "full".to_owned(),
                    LimitEvent::Free { .. } => "free".to_owned(),
                    LimitEvent::Returned { amount, .. } => {
                        format!("returned {}", amount.map_or(0, |amount| amount.packets))
                    }
                    LimitEvent::Waited { nanos, .. } => format!("waited {}", nanos / 1000),
                },
                _ => return,
            };
            self.0.push((event.time.as_nanos() / 1000, text));
        }
    }

    fn after(packet: &IpPacket) -> String {
        match packet.stands_for {
            Some(Example { before, .. }) if before > 0 => format!(", after {before}"),
            _ => String::new(),
        }
    }

    fn sim() -> Sim<AnyNode, Between> {
        let cells = BTreeMap::from([(GNB, LIMITS)]);
        let limits = Limits::new(&cells, Duration::from_millis(5));
        let between = Between {
            limits,
            ..Between::default()
        };
        Sim::with_hook(1, between)
    }

    /// A message for many packets of 100 octets.
    fn data(packets: u64) -> Message {
        Message::Downlink(Downlink::Data {
            session: PduSessionId::new(1).unwrap(),
            flow: Qfi::new(1).unwrap(),
            packet: IpPacket {
                octets: vec![0; 100],
                stands_for: Some(
                    Amount {
                        packets,
                        octets: packets * 100,
                    }
                    .into(),
                ),
            },
        })
    }

    fn log(mut sim: Sim<AnyNode, Between>, messages: Vec<(NodeId, Message)>) -> Vec<(u64, String)> {
        let mut log = Log::default();
        for (phone, message) in messages {
            sim.send(GNB, phone, message, &mut log);
        }
        sim.run_until(Time::from_nanos(1_000_000_000), &mut log);
        log.0
    }

    fn said<const N: usize>(texts: [(u64, &str); N]) -> Vec<(u64, String)> {
        texts.map(|(time, text)| (time, text.to_owned())).into()
    }

    #[test]
    fn one_packet_alone_waits_for_nobody() {
        let log = log(sim(), vec![(PHONES[0], data(1))]);
        assert_eq!(log, said([(800 + 3000, "1 packets")]));
    }

    #[test]
    fn who_shares_a_cell_waits() {
        let [one, other] = PHONES;
        let log = log(sim(), vec![(one, data(1)), (other, data(2))]);
        let expected = [
            // 0.8 ms alone for each packet, and the other phone goes first.
            (2400, "waited 1600"),
            (800 + 3000, "1 packets"),
            (2400 + 3000, "2 packets"),
        ];
        assert_eq!(log, said(expected));
    }

    #[test]
    fn a_cell_is_full_when_somebody_waits_for_long() {
        let log = log(sim(), vec![(PHONES[0], data(10))]);
        let expected = [
            // 0.8 ms for one packet, and 5 ms more.
            (5800, "full"),
            (8000, "waited 7200"),
            (8000, "free"),
            (11_000, "10 packets"),
        ];
        assert_eq!(log, said(expected));
    }

    #[test]
    fn a_burst_waits_and_fills_the_cell_like_its_packets() {
        let [one, other] = PHONES;
        for (packets, theirs) in [(8, 1), (10, 3), (13, 12)] {
            let burst = vec![(other, data(theirs)), (one, data(packets))];
            let mut each = vec![(other, data(1)); usize::try_from(theirs).unwrap()];
            each.extend(vec![(one, data(1)); usize::try_from(packets).unwrap()]);
            let [burst, each] = [burst, each].map(|messages| {
                let log = log(sim(), messages);
                let lost = log.iter().filter(|(_, text)| text.starts_with("dropped"));
                let lost = lost.map(|(_, text)| text[8..].split(' ').next().unwrap());
                let lost: u64 = lost.map(|count| count.parse::<u64>().unwrap()).sum();
                let about = |start: &str| {
                    let mut log = log.iter().filter(|(_, text)| text.starts_with(start));
                    (log.clone().count(), log.next_back().cloned())
                };
                let longest = about("waited").1;
                (lost, about("full"), about("free"), longest)
            });
            assert_eq!(burst, each, "{packets} and {theirs}");
        }
    }

    #[test]
    fn what_finds_no_room_makes_the_cell_full() {
        let [one, _] = PHONES;
        let messages = vec![(one, data(8)), (one, data(5)), (one, data(1))];
        let expected = [
            (0, "dropped 3 of 300"),
            (0, "full"),
            (0, "dropped 1 of 100"),
            (6400, "waited 5600"),
            (8000, "waited 7200"),
            (8000, "free"),
            (6400 + 3000, "8 packets"),
            (8000 + 3000, "2 packets"),
        ];
        let mut log = log(sim(), messages);
        log.sort();
        let mut expected = said(expected);
        expected.sort();
        assert_eq!(log, expected);
    }

    #[test]
    fn an_empty_cell_that_drops_something_is_free_at_once() {
        let mut whole = data(1);
        if let Some(packet) = packet(&mut whole) {
            *packet = IpPacket {
                octets: vec![0; 1001],
                stands_for: None,
            };
        }
        let log = log(sim(), vec![(PHONES[0], whole)]);
        let expected = [(0, "dropped 1 of 1001"), (0, "full"), (0, "free")];
        assert_eq!(log, said(expected));
    }

    #[test]
    fn signaling_goes_first_and_takes_time() {
        let [one, other] = PHONES;
        let nas = Message::Downlink(Downlink::Nas(NasPdu(vec![0; 2000])));
        let release = Message::Downlink(Downlink::Release);
        let log = log(sim(), vec![(one, data(1)), (other, nas), (other, release)]);
        let expected = [
            (16_000, "waited 16000"),
            (16_800, "waited 16000"),
            (16_800, "free"),
        ];
        let limits = log.iter().filter(|(_, text)| text != "full");
        let limits = limits.filter(|(_, text)| !text.contains("packets") && text != "signaling");
        let limits: Vec<_> = limits.cloned().collect();
        assert_eq!(limits, said(expected));
        let arrived: Vec<_> = log
            .into_iter()
            .filter(|(time, _)| *time >= 19_000)
            .collect();
        let expected = [
            (19_000, "signaling"),
            (19_000, "signaling"),
            (19_800, "1 packets"),
        ];
        assert_eq!(arrived, said(expected));
    }

    #[test]
    fn a_weak_signal_takes_longer_but_is_no_waiting() {
        let mut sim = sim();
        let [one, _] = PHONES;
        // A little below 0 dB counts as -1 dB, which has 843 of 9967.
        let level = Level::from_hundredths(-1);
        sim.hook_mut().limits.heard(one, level);
        let log = log(sim, vec![(one, data(1))]);
        assert_eq!(log, said([(800 * 9967 / 843 + 3000, "1 packets")]));
    }

    #[test]
    fn who_leaves_takes_nothing_more() {
        let [one, other] = PHONES;
        let mut sim = sim();
        sim.send(GNB, one, data(5), &mut ());
        sim.send(GNB, other, data(1), &mut ());
        // Nothing is through until then, although three and a half packets are sent.
        let mut seen = Log::default();
        sim.run_until(Time::from_nanos(2_800_000), &mut seen);
        sim.send(GNB, one, Message::Downlink(Downlink::Release), &mut seen);
        assert_eq!(sim.waiting(), 3);
        sim.run_until(Time::from_nanos(100_000_000), &mut seen);
        let expected = [
            (2800, "returned 5"),
            (2800, "5 packets, not sent"),
            (3600, "waited 2800"),
            (5800, "signaling"),
            (6600, "1 packets"),
        ];
        assert_eq!(seen.0, said(expected));
        assert_eq!(sim.waiting(), 0);
    }

    #[test]
    fn a_large_burst_arrives_in_parts() {
        let [one, other] = PHONES;
        let limits = CellLimits {
            queue: None,
            ..LIMITS
        };
        let cells = BTreeMap::from([(GNB, limits)]);
        let mut sim = sim();
        sim.hook_mut().limits = Limits::new(&cells, Duration::from_millis(5));
        let mut seen = Log::default();
        // Ten milliseconds are enough for 12 packets.
        sim.send(GNB, one, data(30), &mut seen);
        sim.run_until(Time::from_nanos(10_000_000), &mut seen);
        sim.send(GNB, other, data(1), &mut seen);
        sim.run_until(Time::from_nanos(22_000_000), &mut seen);
        let release = Message::Downlink(Downlink::Release);
        sim.send(GNB, one, release, &mut seen);
        sim.run_until(Time::from_nanos(100_000_000), &mut seen);
        let expected = [
            (5800, "full"),
            // The last of 12 packets waits for the others.
            (9600, "waited 8800"),
            (12_600, "12 packets"),
            (19_200, "waited 18400"),
            // It has its turn after the second part.
            (20_000, "waited 9200"),
            (22_000, "returned 6"),
            (22_000, "free"),
            (22_000, "6 packets, not sent, after 24"),
            (22_200, "12 packets, after 12"),
            (23_000, "1 packets"),
            (25_000, "signaling"),
        ];
        assert_eq!(seen.0, said(expected));
    }

    #[test]
    fn who_connects_elsewhere_leaves_everything() {
        let [one, _] = PHONES;
        let elsewhere = NodeId::new(100, 1);
        let nas = || Uplink::Nas(NasPdu(vec![0; 1000]));
        let connect = Uplink::Connect {
            cause: RrcEstablishmentCause::MoData,
            s_tmsi: None,
            nas: NasPdu(Vec::new()),
        };
        let arrive = Uplink::Arrive {
            identity: 1,
            code: [0; 4],
            stays: false,
        };
        // It needs both gNBs then.
        let arrive_too = Uplink::Arrive {
            identity: 1,
            code: [0; 4],
            stays: true,
        };
        for (message, returned) in [
            (connect, 2),
            (arrive, 2),
            (arrive_too, 0),
            (Uplink::Release, 0),
            (Uplink::HearsBetter(GNB), 0),
        ] {
            let mut sim = sim();
            let mut seen = Log::default();
            sim.send(
                GNB,
                one,
                Message::Downlink(Downlink::Nas(NasPdu(vec![0; 100]))),
                &mut seen,
            );
            sim.send(GNB, one, data(1), &mut seen);
            // This direction has no limit, so nothing waits in it.
            sim.send(one, GNB, Message::Uplink(nas()), &mut seen);
            sim.send(one, elsewhere, Message::Uplink(message), &mut seen);
            sim.run_until(Time::from_nanos(1_000_000), &mut seen);
            let count = seen
                .0
                .iter()
                .filter(|(_, text)| text.starts_with("returned"));
            assert_eq!(count.count(), returned, "{:?}", seen.0);
        }
    }

    /// The phone is there until its message leaves, whatever has a limit.
    #[test]
    fn who_leaves_later_takes_everything_then() {
        let example = include_str!("../../../../scenarios/traffic.yaml");
        let faults = "timeline:\n  late: {at: 1ms, do: delay, by: 1ms, who: {interface: radio}}";
        let scenario = Scenario::parse(&example.replace("timeline:", faults)).unwrap();
        let late = scenario
            .timeline
            .keys()
            .position(|name| name.as_str() == "late");
        let late = u32::try_from(late.unwrap()).unwrap();
        let faults = Simulation::new(&scenario)
            .unwrap()
            .sim
            .hook()
            .faults
            .clone();
        let [phone, _] = PHONES;
        let elsewhere = NodeId::new(100, 1);
        let arrive = Uplink::Arrive {
            identity: 1,
            code: [0; 4],
            stays: false,
        };
        for (to, message) in [(GNB, Uplink::Release), (elsewhere, arrive)] {
            let mut sim = sim();
            sim.hook_mut().faults = faults.clone();
            let mut seen = Log::default();
            sim.send(GNB, phone, data(5), &mut seen);
            sim.run_until(Time::from_nanos(1_000_000), &mut seen);
            sim.hook_mut().faults.start(late);
            sim.send(phone, to, Message::Uplink(message), &mut seen);
            assert_eq!(sim.waiting(), 2);
            sim.run_until(Time::from_nanos(100_000_000), &mut seen);
            let expected = [
                (2000, "returned 5"),
                (2000, "5 packets, not sent"),
                (2000, "signaling"),
            ];
            let mut expected = said(expected);
            for log in [&mut seen.0, &mut expected] {
                log.sort();
            }
            assert_eq!(seen.0, expected);
        }
    }

    #[test]
    fn what_waits_is_counted() {
        let mut sim = sim();
        for phone in PHONES {
            sim.send(GNB, phone, data(1), &mut ());
            sim.send(GNB, phone, Message::Downlink(Downlink::Release), &mut ());
        }
        assert_eq!(sim.waiting(), 4);
    }

    #[test]
    fn signals_of_any_strength_fit() {
        let whole = [-1, 0, 2999, 100_000, -100_000].map(Level::from_hundredths);
        assert_eq!(whole.map(whole_db), [-1, 0, 29, i8::MAX, i8::MIN]);
    }
}
