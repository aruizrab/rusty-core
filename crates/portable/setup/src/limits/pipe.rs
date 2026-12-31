//! Messages that go through one after the other, on a link or in a UPF, and when there is no room for more.

use std::{num::NonZeroU64, time::Duration};

use rusty_core_limits::Link;
use rusty_core_node::{NodeId, Time};
use rusty_core_sim::{Carried, Reports};
use serde::{Deserialize, Serialize};

use super::{
    fullness::{self, Fullness, Where},
    load::{Load, cut, sent_over, stands_for},
    usage::{Usage, time_there},
};
use crate::{Event, Message};

/// Bits per second, and packets per second.
pub(super) type Speed = (Option<NonZeroU64>, Option<NonZeroU64>);

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Pipe {
    link: Link<Waiting>,
    /// How many octets can wait.
    queue: Option<u64>,
    fullness: Fullness,
}

#[derive(Clone, Serialize, Deserialize)]
struct Waiting {
    carried: Carried<Message>,
    /// When it came for the first time.
    since: Time,
    /// How long it would have taken alone, or a single packet of it.
    alone: Duration,
    header: u64,
    too_long: Time,
}

impl Pipe {
    pub(super) fn new(speed: Speed, queue: Option<u64>) -> Self {
        let mut link = Link::new(super::UNLIMITED);
        link.set_speed(Time::ZERO, speed.0, speed.1);
        Self {
            link,
            queue,
            fullness: Fullness::default(),
        }
    }

    /// What waits goes on with this.
    pub(super) fn change(&mut self, now: Time, speed: Speed, queue: Option<u64>) {
        self.link.set_speed(now, speed.0, speed.1);
        self.queue = queue;
    }

    /// How many messages are there.
    pub(super) const fn count(&self) -> usize {
        self.fullness.count()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.link.is_empty()
    }

    /// When something is through or has waited for too long.
    pub(super) fn next_time(&self) -> Option<Time> {
        let too_long = self.fullness.next_time();
        self.link.next_time().into_iter().chain(too_long).min()
    }

    /// What is through, if something is.
    pub(super) fn act(
        &mut self,
        now: Time,
        at: Where,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Carried<Message>> {
        let sent = self.link.pop(now)?;
        let Waiting {
            mut carried,
            since,
            alone,
            header,
            too_long,
        } = sent.item;
        let more = sent.after > 0;
        if !more {
            self.fullness.leaves(too_long, carried.cause);
        }
        let whole = stands_for(&carried.message);
        if more || sent.before > 0 {
            cut(&mut carried.message, header, sent.before, sent.octets);
        }
        sent_over(&mut carried.message, sent.over);
        let (packets, took) = time_there(since, now, whole, stands_for(&carried.message));
        let usage = &mut self.fullness.usage;
        usage.goes(now, sent.octets);
        usage.went_on(packets, took, alone, carried.cause);
        let waited = now.since(since).saturating_sub(alone);
        fullness::went_on(at, &carried, waited, (sent.before, more), reports);
        Some(carried)
    }

    /// Takes something in that is lost if it finds no room, or the part of it that finds none. The answer is whether
    /// something of it came in.
    pub(super) fn send(
        &mut self,
        now: Time,
        at: (Where, NodeId),
        full_after: Duration,
        carried: Carried<Message>,
        reports: &mut Reports<'_, Event>,
    ) -> bool {
        let load = Load::of(&carried.message);
        let room = self.room(now, load);
        let rest = self.fullness.admit(at, carried, load, room, reports);
        let Some((octets, carried)) = rest else {
            return false;
        };
        self.enter(now, load, octets, full_after, (now, carried));
        true
    }

    /// How many octets of this have room.
    pub(super) fn room(&mut self, now: Time, load: Load) -> u64 {
        let queue = self.queue;
        queue.map_or(u64::MAX, |queue| self.link.room(now, load.arrival(), queue))
    }

    /// Takes in so many octets of something that came at a time.
    pub(super) fn enter(
        &mut self,
        now: Time,
        load: Load,
        octets: u64,
        full_after: Duration,
        (since, carried): (Time, Carried<Message>),
    ) {
        let alone = self.link.time_alone(load.of_one());
        let too_long = now.after(alone).after(full_after);
        self.fullness.enters(too_long, carried.cause);
        self.fullness.usage.comes(now, octets, carried.cause);
        let waiting = Waiting {
            carried,
            since,
            alone,
            header: load.header,
            too_long,
        };
        let before = self.link.push(now, load.arrival(), octets, waiting);
        self.fullness.usage.was_busy(before);
    }

    /// Takes away all that is not through, with the time when it came.
    pub(super) fn take(&mut self, now: Time) -> Vec<(Time, Carried<Message>)> {
        let waiting = self.link.remove_all(now);
        self.fullness.usage.holds(now, 0);
        let taken = waiting.map(|(before, waiting)| {
            let mut carried = waiting.carried;
            self.fullness.leaves(waiting.too_long, carried.cause);
            cut(&mut carried.message, waiting.header, before, u64::MAX);
            (waiting.since, carried)
        });
        taken.collect()
    }

    /// Ends an interval, and says what happened in it.
    pub(super) fn measure(&mut self, end: Time) -> Usage {
        self.fullness.usage.close(end)
    }

    pub(super) fn wait_too_long(&mut self, now: Time, at: Where, reports: &mut Reports<'_, Event>) {
        self.fullness.wait_too_long(now, at, reports);
    }

    pub(super) fn fill(&mut self, at: Where, reports: &mut Reports<'_, Event>) {
        self.fullness.fill(at, reports);
    }

    /// Says that it is not full any more, once it is empty.
    pub(super) fn free(&mut self, at: Where, reports: &mut Reports<'_, Event>) {
        self.fullness.free(at, reports);
    }
}
