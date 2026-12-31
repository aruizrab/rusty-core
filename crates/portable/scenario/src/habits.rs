//! What phones do one after the other by themselves, and at which time of day.

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_types::{Supi, below};
use serde::{Serialize, Serializer};
use serde_json::Value as Json;

use crate::{GroupTraffic, Misbehavior, Name, Value, chance};

/// Behaviors, and how much of its time each phone spends on them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct GroupHabits {
    /// What the phones can do, by name.
    pub behaviors: BTreeMap<Name, GroupBehavior>,
    /// The parts of the day, the earliest first.
    pub parts: Vec<DayPart>,
    /// How much earlier or later than these a phone can begin its day.
    #[serde(serialize_with = "nanos", skip_serializing_if = "Duration::is_zero")]
    pub early_or_late: Duration,
}

/// Something that a phone does for a while.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct GroupBehavior {
    /// How many nanoseconds that takes on average. If absent, it always goes on until the next part of the
    /// day.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lasts: Option<Value>,
    /// What each phone sends and gets meanwhile. If absent, nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub traffic: Option<GroupTraffic>,
    /// How each phone misbehaves meanwhile, if it does. It has no traffic then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub misbehave: Option<Misbehavior>,
}

/// A part of the day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct DayPart {
    /// What it is called. If absent, nobody said how to divide the time, because there is only one
    /// behavior.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<Name>,
    /// The time of day at which it begins.
    #[serde(serialize_with = "nanos")]
    pub from: Duration,
    /// The percentage of the time for each behavior. They add up to 100.
    pub spend: BTreeMap<Name, u8>,
}

/// How long a day is.
const DAY: Duration = Duration::from_hours(24);

/// How much later than on time a phone begins its day, or how much earlier.
enum Shift {
    Later(Duration),
    Earlier(Duration),
}

impl GroupHabits {
    /// Whether phones misbehave in some of their turns.
    #[must_use]
    pub fn misbehave(&self) -> bool {
        let mut behaviors = self.behaviors.values();
        behaviors.any(|behavior| behavior.misbehave.is_some())
    }

    fn shift(&self, seed: u64, phone: Supi) -> Shift {
        let most = u64::try_from(self.early_or_late.as_nanos()).unwrap_or(u64::MAX);
        let drawn = below(
            most.saturating_mul(2).saturating_add(1),
            chance::bits("early_or_late", seed, &phone),
        );
        if drawn >= most {
            Shift::Later(Duration::from_nanos(drawn - most))
        } else {
            Shift::Earlier(Duration::from_nanos(most - drawn))
        }
    }

    /// What time of day it is for this phone if it really is `time`, less than a day.
    #[must_use]
    pub fn time_of_phone(&self, time: Duration, seed: u64, phone: Supi) -> Duration {
        // Who is late is behind the time.
        let shifted = match self.shift(seed, phone) {
            Shift::Later(by) => time.saturating_add(DAY).saturating_sub(by),
            Shift::Earlier(by) => time.saturating_add(by),
        };
        if shifted >= DAY {
            shifted.saturating_sub(DAY)
        } else {
            shifted
        }
    }

    /// How many nanoseconds a turn of this behavior takes on average for this phone. `None` if that is never
    /// asked.
    #[must_use]
    pub fn lasts(&self, behavior: &Name, seed: u64, phone: Supi) -> Option<u64> {
        let lasts = self.behaviors.get(behavior)?.lasts.as_ref()?;
        let drawn = lasts.of_phone(&purpose(behavior), seed, phone);
        Some(drawn.average())
    }

    /// Whether no phone has numbers of its own, so that all can share the same behaviors.
    #[must_use]
    pub fn is_the_same_for_all(&self) -> bool {
        self.behaviors.values().all(|behavior| {
            let lasts = behavior.lasts.as_ref();
            let traffic = behavior.traffic.as_ref();
            !lasts.is_some_and(Value::is_drawn_once)
                && traffic.is_none_or(GroupTraffic::is_the_same_for_all)
        })
    }

    /// What this phone drew once and keeps, besides the numbers of its traffic: how long its turns take on
    /// average, and how much later it begins its day, less than zero if that is earlier.
    pub(crate) fn drawn(&self, seed: u64, phone: Supi) -> impl Iterator<Item = (String, Json)> {
        let shift = (!self.early_or_late.is_zero()).then(|| {
            let nanos = |by: Duration| i64::try_from(by.as_nanos()).unwrap_or(i64::MAX);
            let shift = match self.shift(seed, phone) {
                Shift::Later(by) => nanos(by),
                Shift::Earlier(by) => -nanos(by),
            };
            ("early_or_late".to_owned(), shift.into())
        });
        let lengths = self.behaviors.iter().filter_map(move |(name, behavior)| {
            behavior.lasts.as_ref().filter(|it| it.is_drawn_once())?;
            Some((purpose(name), self.lasts(name, seed, phone)?.into()))
        });
        shift.into_iter().chain(lengths)
    }
}

/// What the hash is made for that decides how long turns take, which is the way to it in the file.
fn purpose(behavior: &Name) -> String {
    format!("behaviors/{behavior}/lasts")
}

fn nanos<S: Serializer>(time: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
    time.as_nanos().serialize(serializer)
}
