//! What is the same for every limit: when it is full, and what it says about it.

use std::time::Duration;

use rusty_core_codec::traffic::Amount;
use rusty_core_node::{EventId, NodeId, Time};
use rusty_core_sim::{Carried, Report, Reports};
use rusty_core_types::collections::BTreeSet;
use serde::{Deserialize, Serialize};

use super::{
    Limit, LimitEvent,
    load::{Load, stands_for, stands_for_mut},
    usage::Usage,
};
use crate::{Event, Message};

/// A limit, as its events name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Where {
    pub(crate) node: NodeId,
    pub(crate) limit: Limit,
    /// The other end of a link.
    pub(crate) peer: Option<NodeId>,
}

/// What is in a limit, and whether it is full.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Fullness {
    /// When each message that is there has waited for so long that the limit is full.
    too_long: BTreeSet<(Time, EventId)>,
    /// How many messages are there.
    count: usize,
    is_full: bool,
    pub(super) usage: Usage,
}

impl Fullness {
    pub(super) const fn count(&self) -> usize {
        self.count
    }

    pub(super) const fn is_full(&self) -> bool {
        self.is_full
    }

    /// When something has waited for too long.
    pub(super) fn next_time(&self) -> Option<Time> {
        self.too_long.first().map(|&(time, _)| time)
    }

    pub(super) fn enters(&mut self, too_long: Time, cause: EventId) {
        self.too_long.insert((too_long, cause));
        self.count += 1;
    }

    pub(super) fn leaves(&mut self, too_long: Time, cause: EventId) {
        self.too_long.remove(&(too_long, cause));
        self.count -= 1;
    }

    /// Lets in as much of a message as has room, and says what is lost. The answer is how many octets go on. If
    /// nothing does, the limit can be [free](Self::free) at once.
    pub(super) fn admit(
        &mut self,
        (at, peer): (Where, NodeId),
        mut carried: Carried<Message>,
        load: Load,
        room: u64,
        reports: &mut Reports<'_, Event>,
    ) -> Option<(u64, Carried<Message>)> {
        let rest = load.fitting(room);
        if rest != Some(load) {
            let all = load.amount;
            let kept = rest.map(|rest| rest.amount);
            let Amount { packets, octets } = kept.unwrap_or_default();
            let cause = Some(carried.cause);
            let lost = all.packets.saturating_sub(packets);
            self.usage.dropped(lost, carried.cause);
            let before = stands_for(&carried.message).map_or(0, |example| example.before);
            carried.cause = reports.add(Report {
                node: at.node,
                cause,
                event: Event::Limit(LimitEvent::Dropped {
                    limit: at.limit,
                    peer,
                    amount: Amount {
                        packets: lost,
                        octets: all.octets.saturating_sub(octets),
                    },
                    before: u64::from(before).saturating_add(packets),
                    rest: kept,
                }),
            });
            self.fill(at, reports);
            if let Some(amount) = kept
                && let Some(example) = stands_for_mut(&mut carried.message).and_then(Option::as_mut)
            {
                example.amount = amount;
            }
        }
        rest.map(|rest| (rest.octets(), carried))
    }

    pub(super) fn wait_too_long(&mut self, now: Time, at: Where, reports: &mut Reports<'_, Event>) {
        if self.next_time().is_some_and(|time| time <= now) {
            self.too_long.pop_first();
            self.fill(at, reports);
        }
    }

    /// Says that it is full, if that is new. The answer is the event that says so.
    pub(super) fn fill(&mut self, at: Where, reports: &mut Reports<'_, Event>) -> Option<EventId> {
        if self.is_full {
            return None;
        }
        self.is_full = true;
        let Where { node, limit, peer } = at;
        Some(reports.add(report(node, LimitEvent::Full { limit, peer })))
    }

    /// Says that it is not full any more, once it is empty.
    pub(super) fn free(&mut self, at: Where, reports: &mut Reports<'_, Event>) {
        if self.count == 0 {
            self.empty(at, reports);
        }
    }

    /// Says that it is not full any more, if it was. The answer is the event that says so.
    pub(super) fn empty(&mut self, at: Where, reports: &mut Reports<'_, Event>) -> Option<EventId> {
        if !self.is_full {
            return None;
        }
        self.is_full = false;
        let Where { node, limit, peer } = at;
        Some(reports.add(report(node, LimitEvent::Free { limit, peer })))
    }
}

/// Says how long a message waited that is through, if it did, or if it is only a part.
pub(super) fn went_on(
    at: Where,
    carried: &Carried<Message>,
    waited: Duration,
    (before, more): (u64, bool),
    reports: &mut Reports<'_, Event>,
) {
    let is_part = more || before > 0;
    if !is_part && waited.is_zero() {
        return;
    }
    let part = stands_for(&carried.message).filter(|_| is_part);
    reports.add(Report {
        node: at.node,
        cause: Some(carried.cause),
        event: Event::Limit(LimitEvent::Waited {
            limit: at.limit,
            peer: at.peer,
            nanos: u64::try_from(waited.as_nanos()).unwrap_or(u64::MAX),
            part,
            more,
        }),
    });
}

const fn report(node: NodeId, event: LimitEvent) -> Report<Event> {
    Report {
        node,
        cause: None,
        event: Event::Limit(event),
    }
}
