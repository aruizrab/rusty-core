//! What can get full (ADR 22): the cells, the links behind them, and the core functions.

use std::{
    collections::VecDeque,
    mem,
    num::{NonZeroU32, NonZeroU64},
    time::Duration,
};

use rusty_core_codec::traffic::{Amount, Example, IpPacket};
use rusty_core_gnb::{self as gnb, Downlink, Uplink};
use rusty_core_limits::{Busy, Cell, Direction, Passed, Removed, Signal, delay_at};
use rusty_core_node::{EventId, NodeId, Time};
use rusty_core_radio::Level;
use rusty_core_scenario::EventLimit;
use rusty_core_sim::{Carried, Nodes, Released, Report, Reports, pairs};
use rusty_core_types::{
    Gather as _, Random,
    collections::{BTreeMap, BTreeSet},
    mix,
};
use serde::{Deserialize, Serialize};

use self::{
    changes::{About, Changes},
    fullness::{Fullness, Where},
    functions::Functions,
    links::Links,
    load::{Load, cut, packet, sent_over, stands_for},
    priority::{Guarantees, Priority, SIGNALING, USUAL},
    usage::{take_ended, time_there},
};
pub(crate) use self::{fullness::Where as Place, load::encoded_octets, usage::Usage};

use crate::{AnyNode, Event, Message};

pub(crate) mod changes;
mod fullness;
mod functions;
mod links;
mod load;
mod pipe;
mod priority;
mod scenario;
mod usage;

pub(crate) use scenario::{limits_of, network_limits};

/// With so many arrivals or fewer, nobody looks for those that have passed.
const LEAST_ARRIVALS: usize = 1024;

/// What carries something for which there is no limit any more, while something still waits before it. It takes less
/// than a nanosecond for each packet.
const UNLIMITED: NonZeroU64 = NonZeroU64::new(1_000_000_000_000_000).unwrap();

/// What one cell can carry. What is absent has no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellLimits {
    /// Bits per second to phones that hear it as well as possible.
    pub downlink: Option<NonZeroU64>,
    /// Bits per second from such phones.
    pub uplink: Option<NonZeroU64>,
    /// How long everything takes from when it is sent until it arrives, in nanoseconds.
    pub delay: Random,
    /// How many octets of a phone can be there in each direction that are not sent yet.
    pub queue: Option<u64>,
    /// The most phones that can be connected. Those that the network calls, emergency calls and priority
    /// users get in anyway.
    pub phones: Option<u32>,
}

impl CellLimits {
    /// What the gNB has to know, so that it guarantees no more.
    pub(crate) const fn capacity(&self) -> gnb::Capacity {
        gnb::Capacity {
            downlink: self.downlink,
            uplink: self.uplink,
        }
    }
}

/// What one link can carry in each direction, apart from the other one. What is absent has no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkLimits {
    /// Bits per second. They count the IP packets on N3, N6 and N9 and in the tunnels between gNBs, with the
    /// headers of tunnels, and the messages themselves on N2, N4 and Xn.
    pub rate: Option<NonZeroU64>,
    /// How long everything takes from when it is sent until it arrives, in nanoseconds.
    pub delay: Random,
    /// How many octets can be there that are not sent yet, if there is a rate. It should have room for the
    /// longest message on N2 and Xn, or that one goes only once nothing else is there.
    pub queue: Option<u64>,
}

/// Which links between the nodes there are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LinkKind {
    /// Between a gNB and the AMF.
    N2,
    /// Between a gNB and the UPF.
    N3,
    /// Between the SMF and the UPF.
    N4,
    /// Between the UPF and a data network.
    N6,
    /// Between two UPFs.
    N9,
    /// Between two gNBs, for signaling and packets.
    Xn,
    /// Between two core functions that call each other. Such messages have no size here, so only a delay means
    /// something.
    Sbi,
}

/// What one core function can do. What is absent has no limit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionLimits {
    /// How many messages it handles at the same time.
    pub at_once: NonZeroU32,
    /// How long it needs for each message. It handles and answers it when this is over.
    pub time: Duration,
    /// The same for those with one of these names in the event tables.
    pub times: BTreeMap<String, Duration>,
    /// How many messages can wait while it handles as many as it can.
    pub queue: Option<u32>,
    /// What a UPF does with user packets, apart from its other messages.
    pub user_plane: UserPlaneLimits,
}

impl FunctionLimits {
    /// Whether one message can wait for another.
    fn makes_messages_wait(&self) -> bool {
        let mut times = self.times.values().chain([&self.time]);
        self.at_once != NonZeroU32::MAX && times.any(|time| !time.is_zero())
    }
}

/// What a UPF can do with user packets in both directions together. A packet takes as long as the slower of the two
/// numbers says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPlaneLimits {
    /// Packets per second.
    pub packets: Option<NonZeroU64>,
    /// Bits per second, with the headers of tunnels.
    pub rate: Option<NonZeroU64>,
    /// How many octets can be there that are not handled yet.
    pub queue: Option<u64>,
}

/// What a network can carry. What is absent has no limit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkLimits {
    /// The cell of each gNB.
    pub cells: BTreeMap<NodeId, CellLimits>,
    /// Each link of a kind.
    pub links: BTreeMap<LinkKind, LinkLimits>,
    /// The links of single gNBs, instead of what holds for all of a kind: N2, N3, and what they send on Xn. A kind that
    /// is absent has no limits there.
    pub of_gnbs: BTreeMap<NodeId, BTreeMap<LinkKind, LinkLimits>>,
    /// The links of single UPFs, in the same way: N3, N4 and N6. On N3, they count before those of gNBs.
    pub of_upfs: BTreeMap<NodeId, BTreeMap<LinkKind, LinkLimits>>,
    /// The links on N3 between a gNB and a UPF, where neither of the two says everything.
    pub of_pairs: BTreeMap<(NodeId, NodeId), LinkLimits>,
    /// The core functions.
    pub functions: BTreeMap<NodeId, FunctionLimits>,
    /// For how long they are busy with each message, if only some of the phones of a real place are there.
    pub busy: Busy,
}

/// Something that can get full.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Limit {
    /// What the cell of a gNB carries to its phones.
    Downlink,
    /// What it carries from them.
    Uplink,
    /// One direction of a link between a gNB and the AMF.
    N2,
    /// One direction of a link between a gNB and the UPF.
    N3,
    /// One direction of a link between the SMF and the UPF.
    N4,
    /// One direction of a link between the UPF and a data network.
    N6,
    /// One direction of a link between two UPFs.
    N9,
    /// One direction of a link between two gNBs.
    Xn,
    /// One direction between two core functions. It never gets full.
    Sbi,
    /// The messages in a core function.
    Function,
    /// The user packets in a UPF.
    UserPlane,
}

impl Limit {
    /// As a scenario calls it. `None` if it never gets full.
    pub(crate) const fn in_words(self) -> Option<EventLimit> {
        Some(match self {
            Self::Downlink => EventLimit::Downlink,
            Self::Uplink => EventLimit::Uplink,
            Self::N2 => EventLimit::N2,
            Self::N3 => EventLimit::N3,
            Self::N4 => EventLimit::N4,
            Self::N6 => EventLimit::N6,
            Self::N9 => EventLimit::N9,
            Self::Xn => EventLimit::Xn,
            Self::Sbi => return None,
            Self::Function => EventLimit::Function,
            Self::UserPlane => EventLimit::UserPlane,
        })
    }
}

/// What a limit did. The node of the event is where the limit is: the gNB of a cell, the sender on a link, or the
/// function.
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
        /// How many packets of the same burst come before it.
        before: u64,
        /// What goes on, if the message stands for several packets and some had room. This event
        /// is then the cause of its arrival.
        rest: Option<Amount>,
    },
    /// A message on N2 or Xn found no room. SCTP sends it again, and what comes after it waits until then.
    SentAgain {
        /// The limit.
        limit: Limit,
        /// The other end.
        peer: NodeId,
        /// When.
        at: Time,
    },
    /// The limit became full.
    Full {
        /// The limit.
        limit: Limit,
        /// The other end of a link. A cell has many.
        peer: Option<NodeId>,
    },
    /// The limit is no longer full.
    Free {
        /// The limit.
        limit: Limit,
        /// The other end of a link.
        peer: Option<NodeId>,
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
        /// The other end, if this is a link.
        peer: Option<NodeId>,
        /// For how long, in nanoseconds.
        nanos: u64,
        /// Which part of the message this is, if it is not all of it.
        part: Option<Example>,
        /// Whether more parts are to come.
        more: bool,
    },
}

impl LimitEvent {
    /// The limit.
    #[must_use]
    pub const fn limit(&self) -> Limit {
        match *self {
            Self::Dropped { limit, .. }
            | Self::SentAgain { limit, .. }
            | Self::Full { limit, .. }
            | Self::Free { limit, .. }
            | Self::Returned { limit, .. }
            | Self::Waited { limit, .. } => limit,
        }
    }

    /// The other end. The events of a cell that are not about a single phone have none.
    #[must_use]
    pub const fn peer(&self) -> Option<NodeId> {
        match *self {
            Self::Dropped { peer, .. }
            | Self::SentAgain { peer, .. }
            | Self::Returned { peer, .. } => Some(peer),
            Self::Full { peer, .. } | Self::Free { peer, .. } | Self::Waited { peer, .. } => peer,
        }
    }
}

/// The limits of a run, and what waits at them.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Limits {
    cells: BTreeMap<NodeId, CellState>,
    /// What the cells carry without any step.
    usual_cells: BTreeMap<NodeId, CellLimits>,
    changes: Changes,
    /// Whether steps can be added that change limits.
    can_grow: bool,
    /// When the last message arrives on each way, if a delay can change.
    #[serde(with = "pairs")]
    last_arrivals: BTreeMap<Way, Time>,
    /// With how many of them to look for those that have passed.
    most_arrivals: usize,
    /// Whether a delay varies without any step.
    varies: bool,
    /// Of the delays that vary.
    seed: u64,
    links: Links,
    functions: Functions,
    /// When which cell has to act next.
    wakes: BTreeSet<(Time, NodeId, Direction)>,
    /// What a fault delays before it leaves, and until when. In the order of the times and causes.
    delayed: VecDeque<(Time, Carried<Message>)>,
    /// What goes back because a phone left, and since when.
    left: VecDeque<(Time, Carried<Message>)>,
    /// The gNB and the phone if a connection to this gNB still waits.
    connecting: BTreeSet<(NodeId, NodeId)>,
    /// The gNBs and phones without a connection to each other since this moment, and in which direction nothing more is
    /// sent. What a phone sends next comes after that.
    let_go: Vec<(Time, NodeId, NodeId, Direction)>,
    /// Which message brought each phone to the gNB where it is. An old copy of an earlier one moves nobody.
    arrived_with: BTreeMap<NodeId, EventId>,
    /// What each phone measured last.
    signals: BTreeMap<NodeId, Heard>,
    full_after: Duration,
    /// What cells did in this interval that have no limit any more.
    ended: Vec<(Where, Usage)>,
}

/// Where nothing overtakes: a link or cell, the sender, the receiver, and whether it is signaling. On most links,
/// signaling and packets have one way.
type Way = (Limit, NodeId, NodeId, bool);

#[derive(Clone, Default, Serialize, Deserialize)]
struct CellState {
    /// Also there if there is no limit any more, until nothing waits.
    down: Option<Side>,
    up: Option<Side>,
    /// What holds now.
    limits: CellLimits,
    /// When the last message to each phone was sent completely.
    last_sent: BTreeMap<NodeId, Time>,
}

/// One direction of a cell.
#[derive(Clone, Serialize, Deserialize)]
struct Side {
    cell: Cell<NodeId, Waiting>,
    guarantees: Guarantees,
    fullness: Fullness,
    /// Its entry in the wakes.
    wake: Option<Time>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Waiting {
    carried: Carried<Message>,
    /// How many octets came in.
    octets: u64,
    /// How long it would have taken alone, or a single packet of it.
    alone: Duration,
    too_long: Time,
}

const fn varies(delay: Random) -> bool {
    !matches!(delay, Random::Fixed(_))
}

impl Limits {
    pub(crate) fn new(limits: &NetworkLimits, full_after: Duration, seed: u64) -> Self {
        let of_gnbs = limits.of_gnbs.values();
        let own = of_gnbs.chain(limits.of_upfs.values());
        let mut links = own.chain([&limits.links]).flat_map(BTreeMap::values);
        let mut of_cells = limits.cells.values();
        let varies =
            links.any(|link| varies(link.delay)) || of_cells.any(|cell| varies(cell.delay));
        let cells = limits.cells.iter().map(|(&gnb, &limits)| {
            let mut state = CellState::default();
            state.change(Time::ZERO, limits);
            (gnb, state)
        });
        Self {
            cells: cells.gather(),
            usual_cells: limits.cells.clone(),
            links: Links::new(limits),
            functions: Functions::new(&limits.functions, limits.busy),
            full_after,
            varies,
            seed,
            ..Self::default()
        }
    }

    /// Adds what steps change during the run.
    pub(crate) fn add(&mut self, changes: Changes) {
        self.changes.add(changes);
    }

    /// Steps can be added while the run goes on, so notes what they need to know.
    pub(crate) const fn remember(&mut self) {
        self.can_grow = true;
    }

    /// A step begins or is undone. If it changes limits, what waits already goes on with the new ones, and nothing of it
    /// is lost. The answer is what to tell a gNB if it takes more or fewer phones or guarantees from now on. It is never
    /// empty.
    pub(crate) fn step(
        &mut self,
        now: Time,
        step: u32,
        holds: bool,
    ) -> Option<(NodeId, Vec<Message>)> {
        self.last_arrivals.retain(|_, last| *last > now);
        match self.changes.about(step)? {
            About::Cell(gnb) => {
                let usual = self.usual_cells.get(&gnb).copied().unwrap_or_default();
                let before = self.changes.cell(gnb, usual);
                self.changes.turn(step, holds);
                let limits = self.changes.cell(gnb, usual);
                self.cells.entry(gnb).or_default().change(now, limits);
                for direction in [Direction::Down, Direction::Up] {
                    self.wake_later(gnb, direction);
                }
                let phones = (limits.phones != before.phones)
                    .then_some(gnb::Command::TakePhones(limits.phones));
                let carries = (limits.capacity() != before.capacity())
                    .then(|| gnb::Command::Carry(limits.capacity()));
                let commands = phones.into_iter().chain(carries).map(Message::from);
                let commands: Vec<_> = commands.collect();
                (!commands.is_empty()).then_some((gnb, commands))
            }
            About::Links(links) => {
                self.changes.turn(step, holds);
                self.links.change(now, links, &self.changes);
                None
            }
            About::Function(node) => {
                self.changes.turn(step, holds);
                self.functions.change(now, node, &self.changes);
                None
            }
        }
    }

    /// What to tell a gNB that starts again about its cell, if steps can change that: how many phones it takes now,
    /// and how much it guarantees. It still goes by what it heard before it was off.
    pub(crate) fn told_at_start(
        &self,
        gnb: NodeId,
    ) -> impl DoubleEndedIterator<Item = Message> + use<> {
        let cell = self.cells.get(&gnb).filter(|_| self.changes.has_cells());
        let commands = cell.map(|cell| {
            let phones = gnb::Command::TakePhones(cell.limits.phones);
            [phones, gnb::Command::Carry(cell.limits.capacity())]
        });
        commands.into_iter().flatten().map(Message::from)
    }

    /// The seed of the delays that vary.
    pub(crate) const fn seed(&self) -> u64 {
        self.seed
    }

    /// When something arrives that goes on its way now or at a later time, and then takes so long. Nothing overtakes
    /// what was sent before it, also if that took longer (ADR 22), but for what a fault makes later.
    fn arrival(&mut self, now: Time, at: Time, delay: Random, carried: &Carried<Message>) -> Time {
        let keeps_order = at <= now && (self.varies || self.can_grow || self.changes.has_delays());
        if let Random::Fixed(nanos) = delay
            && !keeps_order
        {
            return at.after(Duration::from_nanos(nanos));
        }
        let limit = match place(carried) {
            Some((_, _, direction)) => direction.into(),
            None => match links::kind(&carried.message) {
                Some(kind) => kind.into(),
                None => return at,
            },
        };
        let arrival = at.after(delay_at(delay, self.seed_of(limit, carried), at));
        if !keeps_order {
            return arrival;
        }
        if self.last_arrivals.len() >= self.most_arrivals {
            self.last_arrivals.retain(|_, last| *last > now);
            // So that this takes little time for each message.
            self.most_arrivals = (self.last_arrivals.len() * 2).max(LEAST_ARRIVALS);
        }
        let is_signaling = matches!(carried.message, Message::Xn(_));
        let way = (limit, carried.from, carried.to, is_signaling);
        let last = self.last_arrivals.entry(way).or_default();
        *last = arrival.max(*last);
        *last
    }

    /// Each direction of a link, and each phone in a cell, has delays of its own.
    fn seed_of(&self, limit: Limit, carried: &Carried<Message>) -> u64 {
        let way = [limit as u64, carried.from.as_u64(), carried.to.as_u64()];
        way.into_iter()
            .fold(mix(self.seed), |seed, part| mix(seed ^ part))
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

    /// What each limit did in the interval that ends now, in the order of the nodes.
    pub(crate) fn measure(&mut self, end: Time) -> Vec<(Where, Usage)> {
        let mut all = Vec::new();
        take_ended(&mut self.ended, &mut all);
        for (&gnb, cell) in &mut self.cells {
            for direction in [Direction::Down, Direction::Up] {
                let has_limit = cell.rate(direction).is_some();
                let usage = (cell.side(direction)).map(|side| side.fullness.usage.close(end));
                let usage = usage.filter(|usage| has_limit || !usage.is_nothing());
                all.extend(usage.map(|usage| (of_cell(gnb, direction), usage)));
            }
        }
        self.links.measure(end, &self.changes, &mut all);
        self.functions.measure(end, &mut all);
        all.sort_by_key(|&(at, _)| at);
        // What ended comes before what is there now, and this keeps the first one of the same limit.
        all.dedup_by(|(at, usage), (at_before, before)| {
            let is_same = at == at_before;
            if is_same {
                usage.add(before);
                *before = mem::take(usage);
            }
            is_same
        });
        all
    }

    /// How many messages it holds.
    pub(crate) fn keeps(&self) -> usize {
        let sides = self.cells.values().flat_map(|cell| [&cell.up, &cell.down]);
        let in_cells: usize = sides.flatten().map(|side| side.fullness.count()).sum();
        in_cells
            + self.links.keeps()
            + self.functions.keeps()
            + self.delayed.len()
            + self.left.len()
    }

    /// A phone has measured how well it hears its cell, and that of its second gNB.
    pub(crate) fn heard(&mut self, phone: NodeId, sinr: Level, second: Option<(NodeId, Level)>) {
        if self.can_grow || !self.cells.is_empty() || self.changes.has_cells() {
            let heard = Heard {
                first: whole_db(sinr),
                second: second.map(|(gnb, sinr)| (gnb, whole_db(sinr))),
            };
            self.signals.insert(phone, heard);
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
                self.let_go.push((now, gnb, phone, Direction::Up));
            }
        }
    }

    /// A gNB has let a phone go that it had not heard for long. It cannot tell the phone, so nothing else says here that
    /// what waits for the phone is not sent.
    pub(crate) fn lost(&mut self, now: Time, gnb: NodeId, phone: NodeId) {
        let down = self.cells.get(&gnb).and_then(|cell| cell.down.as_ref());
        if down.is_some_and(|down| down.cell.has(phone)) {
            self.let_go.push((now, gnb, phone, Direction::Down));
        }
    }

    /// Takes back what waits from or for phones that have just lost their connection.
    fn take_back_from(&mut self, now: Time, reports: &mut Reports<'_, Event>) {
        for (_, gnb, phone, direction) in std::mem::take(&mut self.let_go) {
            self.take_back(now, (gnb, phone, direction), reports);
        }
    }

    pub(crate) fn leave(
        &mut self,
        now: Time,
        at: Time,
        carried: Carried<Message>,
        nodes: &dyn Nodes<AnyNode>,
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
            let Some((place, limits)) = self.links.of(&carried, &self.changes) else {
                return Some((at, carried));
            };
            let Some(rate) = self.links.rate_of(now, place, limits) else {
                return Some((self.arrival(now, at, limits.delay, &carried), carried));
            };
            if at > now {
                self.delay(at, carried);
            } else {
                let full_after = self.full_after;
                self.links
                    .push(now, place, (rate, limits), full_after, carried, reports);
            }
            return None;
        };
        let Some(state) = self.cells.get_mut(&gnb) else {
            return Some((at, carried));
        };
        if let Some(mut side) = state.ended(direction) {
            let usage = side.fullness.usage.close(now);
            self.ended.push((of_cell(gnb, direction), usage));
        }
        if state.side(direction).is_none() {
            let delay = state.limits.delay;
            return Some((self.arrival(now, at, delay, &carried), carried));
        }
        if at > now {
            self.delay(at, carried);
            return None;
        }
        if let Message::Uplink(Uplink::Connect { .. }) = carried.message {
            self.connecting.insert((gnb, phone));
        }
        let signal = signal(&self.signals, phone, (gnb, direction));
        let priority = Priority::of(&carried.message, (gnb, phone), nodes);
        let queue = state.limits.queue;
        let side = state.side(direction)?;
        side.push(
            now,
            (gnb, phone, direction),
            (carried, priority),
            (queue, signal, self.full_after),
            reports,
        );
        self.wake_later(gnb, direction);
        None
    }

    /// A message has reached a node. The answer is the message if the node handles it at once.
    pub(crate) fn arrive(
        &mut self,
        now: Time,
        carried: Carried<Message>,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Carried<Message>> {
        (self.functions).arrive(now, self.full_after, carried, reports)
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
        let link = self.links.next_time();
        let let_go = self.let_go.first().map(|&(since, ..)| since);
        let first = wake.into_iter().chain(delayed).chain(left);
        let function = self.functions.next_time();
        first.chain(link).chain(let_go).chain(function).min()
    }

    pub(crate) fn release(
        &mut self,
        now: Time,
        nodes: &dyn Nodes<AnyNode>,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Released<Message>> {
        self.take_back_from(now, reports);
        if let Some((since, carried)) = self.left.pop_front() {
            return Some(Released::Left(since, carried));
        }
        if let Some((_, carried)) = self.delayed.pop_front_if(|(time, _)| *time <= now) {
            let left = self.leave(now, now, carried, nodes, reports);
            return left.map(|(at, carried)| Released::Left(at, carried));
        }
        if self.functions.next_time().is_some_and(|time| time <= now) {
            return self.functions.act(now, reports).map(Released::Arrived);
        }
        let wake = self.wakes.first().copied();
        if let Some(time) = self.links.next_time()
            && wake.is_none_or(|(of_cell, ..)| time < of_cell)
        {
            let (delay, carried) = self.links.act(now, self.full_after, reports)?;
            let at = self.arrival(now, now, delay, &carried);
            return Some(Released::Left(at, carried));
        }
        let (_, gnb, direction) = wake?;
        let state = self.cells.get_mut(&gnb)?;
        let delay = state.limits.delay;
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
        let at = self.arrival(now, now, delay, &carried);
        Some(Released::Left(at, carried))
    }

    /// A node that restarts forgets what it had not sent yet: what a gNB had for phones, and what SCTP wanted to send
    /// or to send again, or in a function what it had not handled yet. What waits in a phone stays there, and what is on a
    /// link arrives.
    pub(crate) fn restarted(
        &mut self,
        now: Time,
        node: NodeId,
        reports: &mut Reports<'_, Event>,
    ) -> Vec<Carried<Message>> {
        let mut lost = self.functions.restarted(now, node, reports);
        lost.extend(self.links.restarted(node, reports));
        // Its signaling that a fault delays before a link has not left it either. It could find no room there, and then
        // nobody would send it again.
        for (until, carried) in mem::take(&mut self.delayed) {
            if carried.from == node && links::is_signaling(&carried.message) {
                lost.push(carried);
            } else {
                self.delayed.push_back((until, carried));
            }
        }
        let Some(state) = self.cells.get_mut(&node) else {
            return lost;
        };
        state.last_sent.clear();
        let Some(side) = &mut state.down else {
            return lost;
        };
        side.guarantees = Guarantees::default();
        for Removed { before, item } in side.cell.remove_all(now) {
            side.fullness.leaves(item.too_long, item.carried.cause);
            let mut carried = item.carried;
            cut(&mut carried.message, 0, before, u64::MAX);
            lost.push(carried);
        }
        side.fullness.usage.holds(now, 0);
        let at = of_cell(node, Direction::Down);
        side.fullness.free(at, reports);
        self.wake_later(node, Direction::Down);
        lost
    }

    /// Two nodes lost their connection, and with it all that waits between them.
    pub(crate) fn give_up(
        &mut self,
        now: Time,
        ends: [NodeId; 2],
        reports: &mut Reports<'_, Event>,
    ) -> Vec<Carried<Message>> {
        let mut lost = self.functions.give_up(now, ends, reports);
        lost.extend(self.links.give_up(now, ends, reports));
        for (until, carried) in mem::take(&mut self.delayed) {
            if links::is_between(ends, [carried.from, carried.to]) {
                lost.push(carried);
            } else {
                self.delayed.push_back((until, carried));
            }
        }
        lost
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
        // A gNB goes on sending to a phone that is silent, because it does not know yet.
        let is_silent = matches!(carried.message, Message::Uplink(Uplink::Silence));
        let mut is_old = false;
        if !is_silent && !matches!(carried.message, Message::Uplink(Uplink::Release)) {
            let newest = self.arrived_with.entry(phone).or_insert(carried.cause);
            is_old = carried.cause < *newest;
            *newest = carried.cause.max(*newest);
        }
        // Only cells in which something waits have to act.
        let left = self.wakes.iter().filter(|&&(_, gnb, direction)| {
            has_left(gnb, carried.to)
                && (!is_old || gnb == carried.to)
                && (!is_silent || direction == Direction::Up)
        });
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
        let signal_of = |phone| signal(signals, phone, (gnb, direction));
        side.guarantees.forget(phone);
        for Removed { before, item } in side.cell.remove(now, phone, signal_of) {
            side.fullness.leaves(item.too_long, item.carried.cause);
            let mut carried = item.carried;
            (side.fullness.usage).goes(now, item.octets - before, carried.cause);
            cut(&mut carried.message, 0, before, u64::MAX);
            // Its packets go on together.
            sent_over(&mut carried.message, Duration::ZERO);
            let amount = packet(&carried.message).map(IpPacket::amount);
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
        side.fullness.free(of_cell(gnb, direction), reports);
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

    const fn rate(&self, direction: Direction) -> Option<NonZeroU64> {
        match direction {
            Direction::Down => self.limits.downlink,
            Direction::Up => self.limits.uplink,
        }
    }

    /// Takes away what is not needed any more: if there is no limit, nothing has to wait for its turn once nothing is
    /// left of what waited.
    fn ended(&mut self, direction: Direction) -> Option<Side> {
        let rate = self.rate(direction);
        let side = match direction {
            Direction::Down => &mut self.down,
            Direction::Up => &mut self.up,
        };
        side.take_if(|side| rate.is_none() && side.fullness.count() == 0)
    }

    fn change(&mut self, now: Time, limits: CellLimits) {
        self.limits = limits;
        // What comes from the core has often waited on a link before.
        let down = |rate| Cell::that_remembers(rate, USUAL);
        for (side, rate, new) in [
            (&mut self.down, limits.downlink, down as fn(_) -> _),
            (&mut self.up, limits.uplink, Cell::new),
        ] {
            match (side, rate) {
                (Some(side), rate) => side.cell.set_rate(now, rate.unwrap_or(UNLIMITED)),
                (side @ None, Some(rate)) => *side = Some(Side::new(new(rate))),
                (None, None) => {}
            }
        }
    }
}

impl Side {
    fn new(cell: Cell<NodeId, Waiting>) -> Self {
        Self {
            cell,
            guarantees: Guarantees::default(),
            fullness: Fullness::default(),
            wake: None,
        }
    }

    /// When something is through, or has waited for too long.
    fn next_time(&self) -> Option<Time> {
        let too_long = self.fullness.next_time();
        self.cell.next_time().into_iter().chain(too_long).min()
    }

    fn push(
        &mut self,
        now: Time,
        (gnb, phone, direction): (NodeId, NodeId, Direction),
        (carried, priority): (Carried<Message>, Option<Priority>),
        (queue, signal, full_after): (Option<u64>, Signal, Duration),
        reports: &mut Reports<'_, Event>,
    ) {
        let load = Load::of(&carried.message);
        let traffic = load.traffic();
        let guarantees = &mut self.guarantees;
        let (level, queue) = priority.map_or((SIGNALING, None), |priority| {
            (guarantees.level(now, priority, traffic), queue)
        });
        // Those that come together wait for each other, so the last one counts.
        let alone = self.cell.time_alone(load.of_one(), signal);
        let too_long = now.after(alone).after(full_after);
        let fullness = &mut self.fullness;
        let to = (phone, level);
        self.cell
            .push_if_fits(now, to, load.arrival(), signal, queue, |room| {
                let at = of_cell(gnb, direction);
                let (octets, carried) =
                    fullness.admit((at, phone), carried, load, room, reports)?;
                fullness.enters(too_long, carried.cause);
                if let Some(priority) = priority {
                    let amount = Load::of(&carried.message).amount;
                    guarantees.use_up(now, (priority, level), traffic, amount);
                }
                fullness.usage.comes(now, octets, carried.cause);
                let waiting = Waiting {
                    carried,
                    octets,
                    alone,
                    too_long,
                };
                Some((octets, waiting))
            });
        // If nothing found room, nothing else may be there.
        fullness.free(of_cell(gnb, direction), reports);
    }

    /// Something is through, or has waited for too long.
    fn act(
        &mut self,
        now: Time,
        (gnb, direction): (NodeId, Direction),
        signals: &BTreeMap<NodeId, Heard>,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Carried<Message>> {
        let at = of_cell(gnb, direction);
        let signal_of = |phone| signal(signals, phone, (gnb, direction));
        let Some(passed) = self.cell.pop(now, signal_of) else {
            self.fullness.wait_too_long(now, at, reports);
            return None;
        };
        let Passed {
            since,
            before,
            octets,
            after,
            over,
            item,
            ..
        } = passed;
        let Waiting {
            mut carried,
            alone,
            too_long,
            ..
        } = item;
        let more = after > 0;
        if !more {
            self.fullness.leaves(too_long, carried.cause);
        }
        let whole = stands_for(&carried.message);
        if more || before > 0 {
            cut(&mut carried.message, 0, before, octets);
        }
        sent_over(&mut carried.message, over);
        let usage = &mut self.fullness.usage;
        usage.goes(now, octets, carried.cause);
        // Signaling goes first and hardly has a size, so it would only hide how long packets wait.
        if packet(&carried.message).is_some() {
            let stay = time_there(since, now, whole, stands_for(&carried.message));
            usage.went_on(stay, alone, carried.cause);
        }
        let waited = now.since(since).saturating_sub(alone);
        fullness::went_on(at, &carried, waited, (before, more), reports);
        self.fullness.free(at, reports);
        Some(carried)
    }
}

fn of_cell(gnb: NodeId, direction: Direction) -> Where {
    Where {
        node: gnb,
        peer: None,
        limit: direction.into(),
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

/// If a phone leaves cells with this message, whether that of a gNB is one of them. The second gNB is the
/// receiver.
const fn cells_left(carried: &Carried<Message>) -> Option<fn(NodeId, NodeId) -> bool> {
    match carried.message {
        Message::Uplink(Uplink::Arrive { stays: false, .. } | Uplink::Resume { .. }) => {
            Some(|gnb, to| gnb != to)
        }
        Message::Uplink(Uplink::Release | Uplink::Silence) => Some(|gnb, to| gnb == to),
        // It drops what it had.
        Message::Uplink(Uplink::Connect { .. }) => Some(|_, _| true),
        _ => None,
    }
}

/// The gNB, the phone and the direction of a message on the radio. Those that no radio has take no part.
const fn place(carried: &Carried<Message>) -> Option<(NodeId, NodeId, Direction)> {
    match carried.message {
        Message::Uplink(
            Uplink::Listen(_)
            | Uplink::StopListening(_)
            | Uplink::ListenForCall(_)
            | Uplink::StopListeningForCall(_)
            | Uplink::Silence
            | Uplink::Release,
        )
        | Message::Downlink(Downlink::Silence | Downlink::Signal) => None,
        Message::Uplink(_) => Some((carried.to, carried.from, Direction::Up)),
        Message::Downlink(_) => Some((carried.from, carried.to, Direction::Down)),
        _ => None,
    }
}

/// How well a phone hears its gNBs, in dB.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Heard {
    first: i8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    second: Option<(NodeId, i8)>,
}

/// The signal of a phone in the cell of a gNB. One that does not move measures nothing, and has the best.
fn signal(
    signals: &BTreeMap<NodeId, Heard>,
    phone: NodeId,
    (gnb, direction): (NodeId, Direction),
) -> Signal {
    signals
        .get(&phone)
        .map_or(Signal::best(direction), |heard| {
            let second = heard.second.filter(|(second, _)| *second == gnb);
            Signal::new(second.map_or(heard.first, |(_, db)| db), direction)
        })
}

fn whole_db(level: Level) -> i8 {
    let db = level.hundredths().div_euclid(100);
    i8::try_from(db).unwrap_or(if db < 0 { i8::MIN } else { i8::MAX })
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::{
        ngap::{NasPdu, RrcEstablishmentCause},
        traffic::TunnelDatagram,
    };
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
        delay: Random::Fixed(3_000_000),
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
                        // They go on together.
                        assert_eq!(packet.stands_for.map_or(0, |it| it.over_ns), 0);
                        format!("{packets} packets, not sent{}", after(packet))
                    }
                    _ => "signaling".to_owned(),
                },
                EventKind::Reported(Event::Limit(event)) => match event {
                    LimitEvent::Dropped { amount, .. } => {
                        format!("dropped {} of {}", amount.packets, amount.octets)
                    }
                    LimitEvent::SentAgain { at, .. } => {
                        format!("sent again at {}", at.as_nanos() / 1000)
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
        sim_with(LIMITS)
    }

    fn sim_with(limits: CellLimits) -> Sim<AnyNode, Between> {
        let cells = BTreeMap::from([(GNB, limits)]);
        let limits = NetworkLimits {
            cells,
            ..NetworkLimits::default()
        };
        let limits = Limits::new(&limits, Duration::from_millis(5), 1);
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
                departure: None,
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

    const VARIES: Random = Random::Uniform {
        from: 0,
        to: 1_000_000_000,
    };

    fn carried(from: NodeId, to: NodeId, message: Message) -> Carried<Message> {
        Carried {
            cause: EventId::default(),
            from,
            to,
            message,
        }
    }

    /// Two phones of a cell, two gNBs, both directions, and two kinds of links between the same nodes.
    #[test]
    fn each_way_has_delays_of_its_own() {
        let [one, other] = PHONES;
        let (elsewhere, core) = (NodeId::new(100, 1), NodeId::new(1, 0));
        let nas = |octets| Message::Uplink(Uplink::Nas(NasPdu(vec![0; octets])));
        let n2 = || Message::N2(vec![0; 10]);
        let ways = [
            (GNB, one, data(1)),
            (GNB, other, data(1)),
            (one, GNB, nas(10)),
            (elsewhere, one, data(1)),
            (GNB, core, n2()),
            (elsewhere, core, n2()),
            (core, GNB, n2()),
            (GNB, core, Message::N3(TunnelDatagram::new(vec![0; 10]))),
        ];
        let mut limits = Limits::new(&NetworkLimits::default(), Duration::ZERO, 1);
        let mut arrival = |(from, to, message)| {
            let carried = carried(from, to, message);
            limits.arrival(Time::ZERO, Time::ZERO, VARIES, &carried)
        };
        let count = ways.len();
        let arrivals: BTreeSet<_> = ways.clone().map(&mut arrival).into();
        assert_eq!(arrivals.len(), count, "{arrivals:?}");
        // The same way at the same time has the same.
        assert!(ways.map(arrival).iter().all(|it| arrivals.contains(it)));
    }

    /// More ways than it remembers, and only what is on its way for long has to stay.
    #[test]
    fn only_what_is_under_way_is_remembered() {
        let mut limits = Limits::new(&NetworkLimits::default(), Duration::ZERO, 1);
        limits.remember();
        let millis = |millis: u64| Random::Fixed(millis * 1_000_000);
        let mut send = |micros: u64, phone: NodeId, delay| {
            let now = Time::from_nanos(micros * 1000);
            let arrival = limits.arrival(now, now, delay, &carried(GNB, phone, data(1)));
            assert!(limits.last_arrivals.len() <= LEAST_ARRIVALS);
            arrival
        };
        let slow = send(0, PHONES[0], millis(10_000));
        for number in 0..5000 {
            send(u64::from(number) * 100, NodeId::new(300, number), millis(1));
        }
        assert_eq!(slow, Time::from_nanos(10_000_000_000));
        assert_eq!(send(500_000, PHONES[0], millis(1)), slow);
    }

    #[test]
    fn what_a_fault_makes_later_also_takes_time_that_varies() {
        let mut limits = Limits::new(&NetworkLimits::default(), Duration::ZERO, 1);
        let taken: BTreeSet<_> = (1..=5)
            .map(|seconds| {
                let at = Time::from_nanos(seconds * 100_000_000_000);
                let carried = carried(GNB, PHONES[0], data(1));
                limits.arrival(Time::ZERO, at, VARIES, &carried).since(at)
            })
            .collect();
        assert_eq!(taken.len(), 5, "{taken:?}");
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
        if let Message::Downlink(Downlink::Data { packet, .. }) = &mut whole {
            *packet = IpPacket {
                octets: vec![0; 1001],
                stands_for: None,
                departure: None,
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
        sim.hook_mut().limits.heard(one, level, None);
        let log = log(sim, vec![(one, data(1))]);
        assert_eq!(log, said([(800 * 9967 / 843 + 3000, "1 packets")]));
    }

    #[test]
    fn who_leaves_takes_nothing_more() {
        let [one, other] = PHONES;
        let mut sim = sim();
        // Its packets came one after the other.
        let mut burst = data(5);
        sent_over(&mut burst, Duration::from_millis(5));
        sim.send(GNB, one, burst, &mut ());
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

    /// What it still had to say is gone, but its gNB goes on.
    #[test]
    fn who_vanishes_says_nothing_more() {
        let [one, _] = PHONES;
        let mut sim = sim_with(CellLimits {
            uplink: LIMITS.downlink,
            ..LIMITS
        });
        sim.send(GNB, one, data(5), &mut ());
        for _ in 0..2 {
            let nas = NasPdu(vec![0; 100]);
            sim.send(one, GNB, Message::Uplink(Uplink::Nas(nas)), &mut ());
        }
        let mut seen = Log::default();
        sim.send(one, GNB, Message::Uplink(Uplink::Silence), &mut seen);
        sim.run_until(Time::from_nanos(100_000_000), &mut seen);
        let expected = [
            (0, "returned 0"),
            (0, "returned 0"),
            (0, "signaling"),
            (0, "signaling"),
            (0, "signaling"),
            (4000, "waited 3200"),
            (7000, "5 packets"),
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
        let limits = NetworkLimits {
            cells,
            ..NetworkLimits::default()
        };
        sim.hook_mut().limits = Limits::new(&limits, Duration::from_millis(5), 1);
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
            attempt: None,
            can_use_two: false,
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
            (
                Uplink::HearsSecond {
                    others: vec![GNB],
                    is_weak: false,
                },
                0,
            ),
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
        let example = include_str!("../../../../../scenarios/traffic.yaml");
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

    /// The one in the cell of its second gNB counts there, better or worse.
    #[test]
    fn a_phone_with_two_gnbs_has_a_signal_in_each_cell() {
        let [one, _] = PHONES;
        let level = |db: i32| Level::from_hundredths(db * 100);
        let weak = 800 * 9967 / 843 + 3000;
        for (first, second, gnb, expected) in [
            (-1, 40, GNB, 3800),
            (40, -1, GNB, weak),
            (40, -1, NodeId::new(100, 1), 3800),
            (-1, 40, NodeId::new(100, 1), weak),
        ] {
            let mut sim = sim();
            let limits = &mut sim.hook_mut().limits;
            limits.heard(one, level(first), Some((gnb, level(second))));
            let log = log(sim, vec![(one, data(1))]);
            assert_eq!(log, said([(expected, "1 packets")]), "{first} {second}");
        }
    }

    #[test]
    fn signals_of_any_strength_fit() {
        let whole = [-1, 0, 2999, 100_000, -100_000].map(Level::from_hundredths);
        assert_eq!(whole.map(whole_db), [-1, 0, 29, i8::MAX, i8::MIN]);
    }
}
