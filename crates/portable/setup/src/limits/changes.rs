//! How steps of a scenario change limits during a run.

use std::{
    num::{NonZeroU32, NonZeroU64},
    time::Duration,
};

use rusty_core_codec::session::BitRate;
use rusty_core_node::NodeId;
use rusty_core_scenario::{
    CellChange, FaultInterface, FunctionChange, LimitChange, LinkChange, MIN_QUEUE, Name, NewLimit,
    Quantity, Scenario, What,
};
use rusty_core_types::{Gather as _, Random, collections::BTreeMap};
use serde::{Deserialize, Serialize};

use super::{CellLimits, FunctionLimits, LinkKind, LinkLimits, links::Place};
use crate::SetupError;

/// The changes that a scenario makes, and which of them hold.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Changes {
    /// By the number of the step.
    all: BTreeMap<u32, Change>,
    /// The steps that hold now, in the order in which they began. Of several that change the same number, the
    /// last one counts.
    held: Vec<u32>,
}

#[derive(Clone, Serialize, Deserialize)]
enum Change {
    Cell(NodeId, OfCell),
    Links(Links, OfLink),
    Function(NodeId, OfFunction),
}

/// Links in one direction, or in both.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Links {
    kind: LinkKind,
    from: Option<NodeId>,
    to: Option<NodeId>,
}

/// What a step is about.
#[derive(Clone, Copy)]
pub(super) enum About {
    Cell(NodeId),
    Links(Links),
    Function(NodeId),
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct OfCell {
    downlink: Option<New>,
    uplink: Option<New>,
    delay: Option<NewDelay>,
    queue: Option<New>,
    phones: Option<New>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct OfLink {
    rate: Option<New>,
    delay: Option<NewDelay>,
    queue: Option<New>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct OfFunction {
    at_once: Option<New>,
    time: Option<New>,
    queue: Option<New>,
    packets: Option<New>,
    rate: Option<New>,
    packets_queue: Option<New>,
}

/// A number while a step holds. Times are in nanoseconds.
#[derive(Clone, Copy, Serialize, Deserialize)]
enum New {
    Share(u16),
    Is(u64),
    NoLimit,
}

/// A delay while a step holds.
#[derive(Clone, Copy, Serialize, Deserialize)]
enum NewDelay {
    Share(u16),
    Is(Random),
    None,
}

impl Changes {
    /// Prepares those of a scenario, whose first step has the number `first`.
    ///
    /// # Errors
    ///
    /// If a name belongs to no node.
    pub(crate) fn new(
        scenario: &Scenario,
        first: u32,
        find: impl Fn(&Name) -> Result<NodeId, SetupError>,
    ) -> Result<Self, SetupError> {
        let mut all = BTreeMap::new();
        for (step, number) in scenario.timeline.values().zip(first..) {
            let What::ChangeLimits(change) = &step.what else {
                continue;
            };
            let change = match change {
                LimitChange::Cell { gnb, change } => Change::Cell(find(gnb)?, change.into()),
                LimitChange::Links {
                    interface,
                    from,
                    to,
                    change,
                } => {
                    let Some(kind) = LinkKind::of(*interface) else {
                        continue;
                    };
                    let [from, to] = [from, to].map(|end| end.as_ref().map(&find).transpose());
                    let (from, to) = (from?, to?);
                    Change::Links(Links { kind, from, to }, change.into())
                }
                LimitChange::Function { function, change } => {
                    Change::Function(find(function)?, change.into())
                }
            };
            all.insert(number, change);
        }
        Ok(Self {
            all,
            held: Vec::new(),
        })
    }

    /// Adds those of steps that are added while the run goes on.
    pub(super) fn add(&mut self, new: Self) {
        self.all.extend(new.all);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Whether a cell can have other limits at some time.
    pub(super) fn has_cells(&self) -> bool {
        (self.all.values()).any(|change| matches!(change, Change::Cell(..)))
    }

    /// Whether something can take less time than what was sent before it.
    pub(super) fn has_delays(&self) -> bool {
        self.all.values().any(|change| match change {
            Change::Cell(_, change) => change.delay.is_some(),
            Change::Links(_, change) => change.delay.is_some(),
            Change::Function(..) => false,
        })
    }

    /// What a step changes, if it is about limits.
    pub(super) fn about(&self, step: u32) -> Option<About> {
        Some(match *self.all.get(&step)? {
            Change::Cell(gnb, _) => About::Cell(gnb),
            Change::Links(links, _) => About::Links(links),
            Change::Function(node, _) => About::Function(node),
        })
    }

    /// A step about limits begins, or is undone.
    pub(super) fn turn(&mut self, step: u32, holds: bool) {
        self.held.retain(|&held| held != step);
        if holds {
            self.held.push(step);
        }
    }

    fn holding(&self) -> impl Iterator<Item = &Change> {
        self.held.iter().filter_map(|step| self.all.get(step))
    }

    /// The limits of a cell that usually has these.
    pub(super) fn cell(&self, cell: NodeId, usual: CellLimits) -> CellLimits {
        self.holding().fold(usual, |limits, change| match change {
            Change::Cell(gnb, change) if *gnb == cell => CellLimits {
                downlink: change_rate(limits.downlink, usual.downlink, change.downlink),
                uplink: change_rate(limits.uplink, usual.uplink, change.uplink),
                delay: change_delay(limits.delay, usual.delay, change.delay),
                queue: change_number(limits.queue, usual.queue, change.queue),
                phones: change_count(limits.phones, usual.phones, change.phones),
            },
            _ => limits,
        })
    }

    /// The limits in one direction of a link that usually has these.
    pub(super) fn link(&self, place: Place, usual: LinkLimits) -> LinkLimits {
        self.holding().fold(usual, |limits, change| match change {
            Change::Links(links, change) if links.have(place) => LinkLimits {
                rate: change_rate(limits.rate, usual.rate, change.rate),
                delay: change_delay(limits.delay, usual.delay, change.delay),
                queue: change_queue(limits.queue, usual.queue, change.queue),
            },
            _ => limits,
        })
    }
}

impl Changes {
    /// The limits of a core function that usually has these.
    pub(super) fn function(&self, node: NodeId, usual: &FunctionLimits) -> FunctionLimits {
        let mut limits = usual.clone();
        for change in self.holding() {
            let Change::Function(it, change) = change else {
                continue;
            };
            if *it != node {
                continue;
            }
            limits.at_once = change_count(
                Some(limits.at_once.get()).filter(|&count| count < u32::MAX),
                Some(usual.at_once.get()).filter(|&count| count < u32::MAX),
                change.at_once,
            )
            .and_then(NonZeroU32::new)
            .unwrap_or(NonZeroU32::MAX);
            limits.time = change_time(limits.time, usual.time, change.time);
            match change.time {
                // Everything becomes slower or faster than usual, also what an older step has set.
                Some(New::Share(_)) => {
                    let times = usual.times.iter();
                    let times = times
                        .map(|(name, &time)| (name.clone(), change_time(time, time, change.time)));
                    limits.times = times.gather();
                }
                Some(New::Is(_) | New::NoLimit) => limits.times.clear(),
                None => {}
            }
            limits.queue = change_count(limits.queue, usual.queue, change.queue);
            let (packets, before) = (&mut limits.user_plane, usual.user_plane);
            packets.packets = change_rate(packets.packets, before.packets, change.packets);
            packets.rate = change_rate(packets.rate, before.rate, change.rate);
            packets.queue = change_queue(packets.queue, before.queue, change.packets_queue);
        }
        limits
    }
}

impl Links {
    pub(super) fn have(self, place: Place) -> bool {
        self.kind == place.kind
            && self.from.is_none_or(|from| from == place.from)
            && self.to.is_none_or(|to| to == place.to)
    }
}

impl LinkKind {
    /// The links of an interface. The radio has cells instead.
    pub(super) const fn of(interface: FaultInterface) -> Option<Self> {
        Some(match interface {
            FaultInterface::Radio => return None,
            FaultInterface::N2 => Self::N2,
            FaultInterface::N3 => Self::N3,
            FaultInterface::Xn => Self::Xn,
            FaultInterface::N4 => Self::N4,
            FaultInterface::N6 => Self::N6,
            FaultInterface::N9 => Self::N9,
            FaultInterface::Sbi => Self::Sbi,
        })
    }
}

impl From<&CellChange> for OfCell {
    fn from(change: &CellChange) -> Self {
        Self {
            downlink: change.downlink.map(|new| New::of(new, BitRate::get)),
            uplink: change.uplink.map(|new| New::of(new, BitRate::get)),
            delay: change.delay.map(NewDelay::from),
            queue: change.queue.map(|new| New::of(new, |octets| octets)),
            phones: change.phones.map(|new| New::of(new, u64::from)),
        }
    }
}

impl From<&LinkChange> for OfLink {
    fn from(change: &LinkChange) -> Self {
        Self {
            rate: change.rate.map(|new| New::of(new, BitRate::get)),
            delay: change.delay.map(NewDelay::from),
            queue: change.queue.map(|new| New::of(new, |octets| octets)),
        }
    }
}

impl From<&FunctionChange> for OfFunction {
    fn from(change: &FunctionChange) -> Self {
        let packets = change.user_plane;
        Self {
            at_once: change.at_once.map(|new| New::of(new, u64::from)),
            time: change.time.map(|new| New::of(new, nanos)),
            queue: change.queue.map(|new| New::of(new, u64::from)),
            packets: packets.packets.map(|new| New::of(new, |number| number)),
            rate: packets.rate.map(|new| New::of(new, BitRate::get)),
            packets_queue: packets.queue.map(|new| New::of(new, |octets| octets)),
        }
    }
}

impl New {
    fn of<T>(new: NewLimit<T>, number: impl FnOnce(T) -> u64) -> Self {
        match new {
            NewLimit::Share(percent) => Self::Share(percent),
            NewLimit::Is(value) => Self::Is(number(value)),
            NewLimit::None => Self::NoLimit,
        }
    }
}

impl From<NewLimit<Random>> for NewDelay {
    fn from(new: NewLimit<Random>) -> Self {
        match new {
            NewLimit::Share(percent) => Self::Share(percent),
            NewLimit::Is(delay) => Self::Is(delay),
            NewLimit::None => Self::None,
        }
    }
}

/// `now` is what holds if this step does not change it.
fn change_number(now: Option<u64>, usual: Option<u64>, new: Option<New>) -> Option<u64> {
    match new {
        None => now,
        Some(New::Share(percent)) => usual.map(|usual| usual.share(percent)),
        Some(New::Is(value)) => Some(value),
        Some(New::NoLimit) => None,
    }
}

/// The longest packet still fits. Without `scale`, a scenario with a smaller share is refused.
fn change_queue(now: Option<u64>, usual: Option<u64>, new: Option<New>) -> Option<u64> {
    let queue = change_number(now, usual, new);
    match new {
        Some(New::Share(_)) => queue.map(|queue| queue.max(MIN_QUEUE)),
        _ => queue,
    }
}

fn change_count(now: Option<u32>, usual: Option<u32>, new: Option<New>) -> Option<u32> {
    let count = change_number(now.map(u64::from), usual.map(u64::from), new);
    count.map(|count| u32::try_from(count).unwrap_or(u32::MAX))
}

fn change_rate(
    now: Option<NonZeroU64>,
    usual: Option<NonZeroU64>,
    new: Option<New>,
) -> Option<NonZeroU64> {
    let [now, usual] = [now, usual].map(|rate| rate.map(NonZeroU64::get));
    change_number(now, usual, new).and_then(NonZeroU64::new)
}

fn change_time(now: Duration, usual: Duration, new: Option<New>) -> Duration {
    // No time and no delay are the same.
    let there = |delay| Some(nanos(delay)).filter(|&nanos| nanos > 0);
    let nanos = change_number(there(now), there(usual), new);
    Duration::from_nanos(nanos.unwrap_or(0))
}

fn nanos(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}

fn change_delay(now: Random, usual: Random, new: Option<NewDelay>) -> Random {
    match new {
        None => now,
        Some(NewDelay::Share(percent)) => usual.share(percent),
        Some(NewDelay::Is(delay)) => delay,
        Some(NewDelay::None) => Random::default(),
    }
}
