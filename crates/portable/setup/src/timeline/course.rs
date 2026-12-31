//! The arithmetic behind a group with an average.
//!
//! Each member is there or away, and changes that by itself at a rate that only depends on the
//! average at that moment. Whoever is there leaves at the rate `1 / stay`, and whoever is away comes at
//! the rate `share / (1 - share) / stay`, so that the share stays as it is. While it falls, each one who is there
//! also leaves at the rate at which it falls, divided by the share. While it rises, each one who is away also
//! comes at the rate at which it rises, divided by the rest. So at every moment, the chance of each
//! member to be there is the share.
//!
//! One random number is enough for the time until the next change: the sum of the rates over that time follows
//! an exponential distribution with the average 1.

use std::time::Duration;

use rusty_core_node::Time;
use rusty_core_scenario::Part;
use serde::{Deserialize, Serialize};

/// How the share of those who are there goes on from some moment, until something changes it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) struct Course {
    start: Time,
    /// The share before, from 0 to 1.
    before: f64,
    /// The share once `ramp` has passed.
    after: f64,
    /// It changes in a straight line for so long.
    ramp: Duration,
    /// How long a member stays on average, if the share is always the same.
    stay: Duration,
}

/// This part of so many, from 0 to 1.
pub(super) fn share(part: Part, of: usize) -> f64 {
    match part {
        Part::Share(percent) => f64::from(percent) / 100.0,
        Part::Count(count) => {
            let of = u32::try_from(of).unwrap_or(u32::MAX).max(1);
            (f64::from(count) / f64::from(of)).min(1.0)
        }
    }
}

impl Course {
    pub(super) const fn new(
        start: Time,
        [before, after]: [f64; 2],
        ramp: Duration,
        stay: Duration,
    ) -> Self {
        Self {
            start,
            before,
            after,
            ramp,
            stay,
        }
    }

    /// The share at this moment, which is not before the start.
    pub(super) fn share(&self, now: Time) -> f64 {
        let past = now.since(self.start);
        if past >= self.ramp {
            return self.after;
        }
        let progress = past.as_secs_f64() / self.ramp.as_secs_f64();
        self.before + (self.after - self.before) * progress
    }

    /// The chance of a member to change sides at the start.
    pub(super) fn chance_at_start(&self, is_there: bool) -> f64 {
        if !self.ramp.is_zero() {
            return 0.0;
        }
        let change = self.after - self.before;
        if is_there && change < 0.0 {
            -change / self.before
        } else if !is_there && change > 0.0 {
            change / (1.0 - self.before)
        } else {
            0.0
        }
    }

    /// When a member that is there or away at `now` changes that. `drawn` is a random number between 0 and
    /// 1, without these two. `None` if it never does.
    pub(super) fn next(&self, now: Time, is_there: bool, drawn: f64) -> Option<Time> {
        let mut left = -libm::log(drawn);
        let mut from = now;
        let end = self.start.after(self.ramp);
        if now < end && self.is_changing() {
            let on_the_way = self.sum(is_there, now, end);
            if on_the_way >= left {
                return Some(self.find(is_there, now, end, left));
            }
            left -= on_the_way;
            from = end;
        }
        let rate = self.rate_after(is_there)?;
        let time = left / rate * self.stay.as_secs_f64();
        // What does not fit is after the end of every run.
        let time = Duration::try_from_secs_f64(time).ok()?;
        Some(from.after(time).max(now.after(LEAST)))
    }

    fn is_changing(&self) -> bool {
        (self.after - self.before).abs() > 0.0
    }

    /// The rate at which a member changes sides once the share is the new one, for each `stay`. `None` if it
    /// never does.
    fn rate_after(&self, is_there: bool) -> Option<f64> {
        let share = self.after;
        if is_there {
            // Nobody leaves if everybody is to be there.
            return (share < 1.0).then_some(1.0);
        }
        (share > 0.0).then(|| share / (1.0 - share))
    }

    /// The sum of the rate of a member over the time between two moments of the ramp.
    fn sum(&self, is_there: bool, from: Time, to: Time) -> f64 {
        let stays = to.since(from).as_secs_f64() / self.stay.as_secs_f64();
        let [first, last] = [from, to].map(|time| self.share(time));
        let change = last - first;
        if is_there {
            let falls = if change < 0.0 {
                -libm::log(last / first)
            } else {
                0.0
            };
            return stays + falls;
        }
        if first >= 1.0 {
            // Nobody can be away.
            return f64::INFINITY;
        }
        // Without a visible change, the rate is always the same.
        let rest = -libm::log1p(-change / (1.0 - first));
        let mean = if change == 0.0 {
            1.0 / (1.0 - first)
        } else {
            rest / change
        };
        // `share / (1 - share)` is `1 / (1 - share) - 1`.
        stays * (mean - 1.0) + rest.max(0.0)
    }

    /// The moment between these two at which the sum of the rate reaches `wanted`.
    fn find(&self, is_there: bool, now: Time, end: Time, wanted: f64) -> Time {
        let mut early = Duration::ZERO;
        let mut late = end.since(now);
        while late.saturating_sub(early) > LEAST {
            let middle = early + late.saturating_sub(early) / 2;
            if self.sum(is_there, now, now.after(middle)) >= wanted {
                late = middle;
            } else {
                early = middle;
            }
        }
        now.after(late)
    }
}

/// The shortest time between two changes of the same member.
const LEAST: Duration = Duration::from_nanos(1);

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    fn at(time: Duration) -> Time {
        Time::ZERO.after(time)
    }

    /// The rate at which a member changes sides at a moment of the ramp, for each hour, as the text at the
    /// top says.
    fn rate(course: &Course, is_there: bool, now: Time) -> f64 {
        let hours = |time: Duration| time.as_secs_f64() / HOUR.as_secs_f64();
        let share = course.share(now);
        let slope = (course.after - course.before) / hours(course.ramp);
        let ordinary = 1.0 / hours(course.stay);
        if is_there {
            ordinary + (-slope).max(0.0) / share
        } else {
            (share * ordinary + slope.max(0.0)) / (1.0 - share)
        }
    }

    /// The sum of the rates up to the moment that it finds is what was drawn.
    #[test]
    fn finds_the_moment_that_the_rates_give() {
        for (before, after) in [
            (0.1, 0.9),
            (0.9, 0.1),
            (0.0, 1.0),
            (1.0, 0.0),
            (0.5, 0.500_001),
        ] {
            for is_there in [true, false] {
                let course = Course::new(at(HOUR), [before, after], 3 * HOUR, 2 * HOUR);
                let start = at(HOUR + HOUR / 2);
                for drawn in [0.999, 0.9, 0.5, 0.3] {
                    let Some(found) = course.next(start, is_there, drawn) else {
                        panic!("{before} {after} {is_there}");
                    };
                    if found >= at(4 * HOUR) {
                        continue;
                    }
                    let step = found.since(start) / 10_000;
                    let middles = (0..10_000).map(|n| start.after(step * n + step / 2));
                    let rates = middles.map(|time| rate(&course, is_there, time));
                    let sum = rates.sum::<f64>() * step.as_secs_f64() / HOUR.as_secs_f64();
                    let wanted = -libm::log(drawn);
                    let off = (sum - wanted).abs();
                    assert!(
                        off < 1e-3 * wanted + 1e-9,
                        "{sum} instead of {wanted}: {course:?} {is_there}"
                    );
                }
            }
        }
    }

    #[test]
    fn nobody_changes_an_average_of_all_or_none() {
        for share in [0.0, 1.0] {
            let course = Course::new(at(HOUR), [share, share], Duration::ZERO, HOUR);
            let is_there = share > 0.5;
            assert_eq!(course.next(at(HOUR), is_there, 1e-9), None);
            assert!(course.chance_at_start(is_there).abs() < 1e-9);
        }
        for ramp in [Duration::ZERO, HOUR] {
            let course = Course::new(at(HOUR), [0.4, 0.0], ramp, HOUR);
            assert_eq!(course.next(at(3 * HOUR), false, 0.5), None);
            // Everybody has left when it ends.
            if !ramp.is_zero() {
                let last = course.next(at(HOUR), true, 1e-9).unwrap();
                assert!(last <= at(2 * HOUR), "{last:?}");
            }
        }
    }

    #[test]
    fn a_number_is_a_share_of_all() {
        let shares =
            [Part::Share(30), Part::Count(60), Part::Count(300)].map(|part| share(part, 200));
        assert_eq!(shares.map(|share| format!("{share}")), ["0.3", "0.3", "1"]);
    }
}
