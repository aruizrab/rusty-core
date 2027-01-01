//! What a phone does by itself at which time: one behavior after the other, in turns.
//!
//! The turns follow from a key and the time alone. So nothing that happens in a run changes which turn a
//! phone is in, only whether it shows.

use alloc::{sync::Arc, vec::Vec};
use core::time::Duration;

use rusty_core_types::{Random, below, mix};
use serde::{Deserialize, Serialize};

use crate::{App, Misbehavior};

/// What a phone does by itself, and when. It serializes without sharing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Habits {
    /// What it can do. Phones that do the same share this.
    pub plan: Arc<Plan>,
    /// Decides the turns. No other phone has the same.
    pub key: u64,
    /// What time of day it is for this phone when the run starts, less than [`DAY`].
    pub starts_at: Duration,
}

/// Behaviors, and how much of its time a phone spends on each.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// What it can do.
    pub behaviors: Vec<Behavior>,
    /// The parts of its day, the earliest first and each at another time. A single one never ends.
    pub parts: Vec<Part>,
}

/// Something that a phone does for a while.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Behavior {
    /// What it is called.
    pub name: Arc<str>,
    /// How many nanoseconds a turn takes on average. The shorter that is, the longer it takes to find out
    /// where a phone is that did not show its turns for a while.
    pub lasts: u64,
    /// What it sends and gets meanwhile. Nothing if it rests or misbehaves.
    pub apps: Arc<[App]>,
    /// How it misbehaves meanwhile, if it does, and the time between two messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub misbehaves: Option<(Misbehavior, Duration)>,
}

/// A part of the day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    /// What it is called, if it has a name.
    pub name: Option<Arc<str>>,
    /// The time of day at which it begins. It lasts until the next one.
    pub from: Duration,
    /// The places of some [behaviors](Plan::behaviors), each with its share of the time. With a single
    /// one, the phone has one turn of it, however long that takes.
    pub spend: Vec<(u8, u8)>,
}

/// How long a day is.
pub const DAY: Duration = Duration::from_hours(24);

/// A time in which a phone has one behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Turn {
    /// Counts the parts of all days, from the first one on the day before the run.
    part: u64,
    /// Counts the turns in this part.
    number: u64,
    behavior: u8,
    /// When it begins and ends, from the start of the run. It ends just before that.
    pub(crate) begins: Duration,
    pub(crate) ends: Duration,
}

/// What a random number is for.
#[derive(Clone, Copy)]
enum Purpose {
    Behavior,
    Length,
}

impl Habits {
    /// The turn at the start of the run.
    pub(crate) fn first(&self) -> Turn {
        self.first_of(self.part_at(Duration::ZERO))
    }

    /// The turn at this time, if `turn` is the same or one before it.
    pub(crate) fn at(&self, mut turn: Turn, now: Duration) -> Turn {
        let part = self.part_at(now);
        if part > turn.part {
            turn = self.first_of(part);
        }
        while turn.ends <= now {
            turn = self.next(turn);
        }
        turn
    }

    pub(crate) fn behavior(&self, turn: Turn) -> Option<&Behavior> {
        self.plan.behaviors.get(usize::from(turn.behavior))
    }

    pub(crate) fn part(&self, turn: Turn) -> Option<&Part> {
        self.plan.parts.get(self.place(turn.part))
    }

    /// Whether the phone misbehaves in some turns, and in one of these ways if any are given.
    pub(crate) fn misbehave(&self, is_meant: impl Fn(Misbehavior) -> bool) -> bool {
        let mut ways = self.plan.behaviors.iter().filter_map(|it| it.misbehaves);
        ways.any(|(how, _)| is_meant(how))
    }

    fn count(&self) -> u64 {
        u64::try_from(self.plan.parts.len()).unwrap_or(1).max(1)
    }

    /// Where a part is in its day.
    fn place(&self, part: u64) -> usize {
        usize::try_from(part % self.count()).unwrap_or_default()
    }

    /// How long after the start of the day before the run this is.
    fn local(&self, now: Duration) -> Duration {
        now.saturating_add(DAY).saturating_add(self.starts_at)
    }

    /// The number of the part at this time.
    fn part_at(&self, now: Duration) -> u64 {
        if self.count() == 1 {
            return 0;
        }
        let local = self.local(now);
        let days = local.as_secs() / DAY.as_secs();
        let time =
            local.saturating_sub(DAY.saturating_mul(u32::try_from(days).unwrap_or(u32::MAX)));
        let begun = self.plan.parts.iter().take_while(|part| part.from <= time);
        let begun = u64::try_from(begun.count()).unwrap_or_default();
        // Before the first one, the last one of the day before goes on.
        (days.saturating_mul(self.count()).saturating_add(begun)).saturating_sub(1)
    }

    /// When a part begins, from the start of the run. The run starts within one.
    fn begins(&self, part: u64) -> Duration {
        let days = u32::try_from(part / self.count()).unwrap_or(u32::MAX);
        let from = self.plan.parts.get(self.place(part));
        let from = from.map_or(Duration::ZERO, |part| part.from);
        let local = DAY.saturating_mul(days).saturating_add(from);
        local.saturating_sub(self.local(Duration::ZERO))
    }

    /// The first turn of a part. Its behavior is drawn by the shares of the time, because the part begins in
    /// the middle of what the phone would have done before.
    fn first_of(&self, part: u64) -> Turn {
        self.turn((part, 0), self.begins(part), |share, _| share)
    }

    fn next(&self, turn: Turn) -> Turn {
        if self.count() > 1 && turn.ends >= self.begins(turn.part.saturating_add(1)) {
            return self.first_of(turn.part.saturating_add(1));
        }
        // Short ones have to come more often.
        let number = (turn.part, turn.number.saturating_add(1));
        let weight = |share: u64, lasts: u64| {
            let weight = (u128::from(share) << 64) / u128::from(lasts.max(1));
            u64::try_from(weight / 100).unwrap_or(u64::MAX).max(1)
        };
        self.turn(number, turn.ends, weight)
    }

    /// A turn that begins then. `weight` gets the share and the length of each behavior.
    fn turn(
        &self,
        (part, number): (u64, u64),
        begins: Duration,
        weight: impl Fn(u64, u64) -> u64,
    ) -> Turn {
        let bits = |purpose: Purpose| {
            let turn = mix(mix(self.key ^ part) ^ number);
            mix(turn ^ purpose as u64)
        };
        let spend = self.plan.parts.get(self.place(part));
        let spend = spend.map_or(&[][..], |part| &part.spend);
        let lasts = |behavior: u8| {
            let behavior = self.plan.behaviors.get(usize::from(behavior));
            behavior.map_or(u64::MAX, |behavior| behavior.lasts)
        };
        let weights = spend
            .iter()
            .map(|(behavior, share)| (*behavior, weight((*share).into(), lasts(*behavior))));
        let all = weights
            .clone()
            .fold(0, |all: u64, (_, weight)| all.saturating_add(weight));
        let mut left = below(all, bits(Purpose::Behavior));
        let mut weights = weights;
        let drawn = weights.find(|(_, weight)| {
            let is_it = left < *weight;
            left = left.saturating_sub(*weight);
            is_it
        });
        let behavior = drawn.map_or(0, |(behavior, _)| behavior);
        let end = if self.count() == 1 {
            Duration::MAX
        } else {
            self.begins(part.saturating_add(1))
        };
        let ends = if spend.len() < 2 {
            end
        } else {
            let average = lasts(behavior);
            let length = Random::Exponential {
                average,
                at_most: None,
            };
            let length = length.draw(bits(Purpose::Length)).max(1);
            begins.saturating_add(Duration::from_nanos(length)).min(end)
        };
        Turn {
            part,
            number,
            behavior,
            begins,
            ends,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const MINUTE: Duration = Duration::from_secs(60);

    /// Rest, browsing and streaming of 20, 3 and 15 minutes.
    fn plan(parts: Vec<Part>) -> Arc<Plan> {
        let behaviors = [("rest", 20), ("browse", 3), ("stream", 15)];
        let behaviors = behaviors.map(|(name, minutes)| Behavior {
            name: name.into(),
            lasts: minutes * 60_000_000_000,
            apps: Arc::default(),
            misbehaves: None,
        });
        Arc::new(Plan {
            behaviors: behaviors.into(),
            parts,
        })
    }

    fn part(hour: u64, spend: &[(u8, u8)]) -> Part {
        Part {
            name: None,
            from: Duration::from_secs(hour * 3600),
            spend: spend.into(),
        }
    }

    fn habits(plan: &Arc<Plan>, phone: u64, starts_at: Duration) -> Habits {
        Habits {
            plan: Arc::clone(plan),
            key: mix(phone),
            starts_at,
        }
    }

    /// How many of 1000 phones do each at this time.
    fn shares(plan: &Arc<Plan>, starts_at: Duration, now: Duration) -> [u64; 3] {
        let phones = 60_000;
        let mut found = [0; 3];
        for phone in 0..phones {
            let habits = habits(plan, phone, starts_at);
            found[usize::from(habits.at(habits.first(), now).behavior)] += 1000;
        }
        found.map(|found| found / phones)
    }

    fn assert_near(found: [u64; 3], expected: [u64; 3]) {
        let is_near = found
            .iter()
            .zip(expected)
            .all(|(found, expected)| found.abs_diff(expected) <= 8);
        assert!(is_near, "{found:?} instead of {expected:?}");
    }

    #[test]
    fn the_shares_hold_at_every_moment() {
        let plan = plan(vec![part(0, &[(0, 70), (1, 20), (2, 10)])]);
        for minutes in [0, 1, 5, 20, 60, 600] {
            let found = shares(&plan, Duration::ZERO, MINUTE * minutes);
            assert_near(found, [700, 200, 100]);
        }
    }

    #[test]
    fn the_shares_change_with_the_part_of_the_day() {
        let night = part(22, &[(0, 100)]);
        let day = part(7, &[(0, 50), (1, 50)]);
        let evening = part(18, &[(0, 20), (2, 80)]);
        let plan = plan(vec![day, evening, night]);
        let starts_at = MINUTE * 60 * 5;
        for (hours, expected) in [
            // The night of the day before.
            (0, [1000, 0, 0]),
            (2, [500, 500, 0]),
            (12, [500, 500, 0]),
            (13, [200, 0, 800]),
            (17, [1000, 0, 0]),
            (24 + 13, [200, 0, 800]),
        ] {
            assert_near(shares(&plan, starts_at, MINUTE * 60 * hours), expected);
        }
    }

    #[test]
    fn a_part_begins_and_ends_on_time() {
        let plan = plan(vec![part(6, &[(1, 100)]), part(22, &[(0, 100)])]);
        let habits = habits(&plan, 1, MINUTE * 60 * 21);
        let mut turn = habits.first();
        let mut found = vec![];
        for _ in 0..4 {
            found.push((turn.behavior, turn.begins, turn.ends));
            turn = habits.next(turn);
        }
        let hours = |hours| MINUTE * 60 * hours;
        let expected = [
            (1, hours(0), hours(1)),
            (0, hours(1), hours(9)),
            (1, hours(9), hours(25)),
            (0, hours(25), hours(33)),
        ];
        assert_eq!(found, expected);
    }

    /// So that a phone that hides its turns for a while is where it would be anyway.
    #[test]
    fn a_turn_does_not_depend_on_who_asked_before() {
        let night = part(22, &[(0, 60), (1, 40)]);
        let day = part(7, &[(0, 50), (1, 50)]);
        let plan = plan(vec![day, night]);
        for phone in 0..50 {
            let habits = habits(&plan, phone, MINUTE * 60 * 20);
            let first = habits.first();
            let mut turn = first;
            for minutes in 0..2000 {
                let now = MINUTE * minutes;
                turn = habits.at(turn, now);
                assert_eq!(turn, habits.at(first, now));
                assert!(turn.begins <= now && now < turn.ends);
            }
        }
    }

    /// Turns are as long as they should be, apart from those that the end of a part cuts short.
    #[test]
    fn turns_have_their_average_length() {
        let plan = plan(vec![part(0, &[(0, 70), (1, 20), (2, 10)])]);
        let habits = habits(&plan, 1, Duration::ZERO);
        let mut turn = habits.first();
        let mut lengths = [(0_u32, Duration::ZERO); 3];
        for _ in 0..200_000 {
            let (count, all) = &mut lengths[usize::from(turn.behavior)];
            *count += 1;
            *all += turn.ends.checked_sub(turn.begins).unwrap();
            turn = habits.next(turn);
        }
        for ((count, all), minutes) in lengths.into_iter().zip([20, 3, 15]) {
            let average = all / count;
            let expected = MINUTE * minutes;
            assert!(average.abs_diff(expected) < expected / 40, "{average:?}");
        }
    }
}
