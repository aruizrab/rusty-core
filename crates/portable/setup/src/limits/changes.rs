//! How steps of a scenario change limits during a run.

use std::{collections::BTreeMap, num::NonZeroU64};

use rusty_core_codec::session::BitRate;
use rusty_core_node::NodeId;
use rusty_core_scenario::{
    CellChange, FaultInterface, LimitChange, LinkChange, Name, NewLimit, Quantity, Scenario, What,
};
use rusty_core_types::Random;
use serde::{Deserialize, Serialize};

use super::{CellLimits, LinkKind, LinkLimits, links::Place};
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

/// A number while a step holds.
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
        })
    }

    /// What a step changes, if it is about limits.
    pub(super) fn about(&self, step: u32) -> Option<About> {
        Some(match *self.all.get(&step)? {
            Change::Cell(gnb, _) => About::Cell(gnb),
            Change::Links(links, _) => About::Links(links),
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
                phones: change_number(
                    limits.phones.map(u64::from),
                    usual.phones.map(u64::from),
                    change.phones,
                )
                .map(|phones| u32::try_from(phones).unwrap_or(u32::MAX)),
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
                queue: change_number(limits.queue, usual.queue, change.queue),
            },
            _ => limits,
        })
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

fn change_rate(
    now: Option<NonZeroU64>,
    usual: Option<NonZeroU64>,
    new: Option<New>,
) -> Option<NonZeroU64> {
    let [now, usual] = [now, usual].map(|rate| rate.map(NonZeroU64::get));
    change_number(now, usual, new).and_then(NonZeroU64::new)
}

fn change_delay(now: Random, usual: Random, new: Option<NewDelay>) -> Random {
    match new {
        None => now,
        Some(NewDelay::Share(percent)) => usual.share(percent),
        Some(NewDelay::Is(delay)) => delay,
        Some(NewDelay::None) => Random::default(),
    }
}
