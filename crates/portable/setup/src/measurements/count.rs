//! How values are collected during an interval.
//!
//! Closing an interval returns each value with the event that caused it.

use rusty_core_node::EventId;
use serde::{Deserialize, Serialize};

/// The event that is counted now.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Now {
    pub(super) time: u64,
    pub(super) event: EventId,
}

type Value = (u64, Option<EventId>);

/// How often something happened, `CC` in TS 28.552 §3.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Counter {
    count: u64,
    last: Option<EventId>,
}

impl Counter {
    pub(super) fn add(&mut self, count: u64, now: Now) {
        self.count = self.count.saturating_add(count);
        self.last = Some(now.event);
    }

    pub(super) fn close(&mut self) -> Value {
        let Self { count, last } = std::mem::take(self);
        (count, last)
    }
}

/// How many of something there are.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Gauge {
    value: u64,
    /// When and why it got this value.
    since: u64,
    last: Option<EventId>,
    /// The sum over the interval of each value times how long it stood.
    area: u128,
    max: u64,
    reached: Option<EventId>,
}

impl Gauge {
    pub(super) const fn value(&self) -> u64 {
        self.value
    }

    pub(super) fn set(&mut self, value: u64, now: Now) {
        if value == self.value {
            return;
        }
        self.pass(now.time);
        self.value = value;
        self.last = Some(now.event);
        if value > self.max {
            self.max = value;
            self.reached = self.last;
        }
    }

    fn pass(&mut self, time: u64) {
        let stood = time.saturating_sub(self.since);
        self.area += u128::from(self.value) * u128::from(stood);
        self.since = time;
    }

    /// The mean and the maximum. TS 28.552 takes samples, but here each value counts for as long
    /// as it stood, so that nothing between two samples is missed.
    pub(super) fn close(&mut self, start: u64, end: u64) -> (Value, Value) {
        self.pass(end);
        let mean = rounded(std::mem::take(&mut self.area), u128::from(end - start));
        let max = (self.max, self.reached);
        // The next interval begins with what there is now.
        self.max = self.value;
        self.reached = self.last;
        ((mean, self.last), max)
    }
}

/// How long something took, in nanoseconds.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Times {
    sum: u128,
    count: u128,
    last: Option<EventId>,
    max: u64,
    reached: Option<EventId>,
}

impl Times {
    pub(super) fn add(&mut self, time: u64, now: Now) {
        self.sum += u128::from(time);
        self.count += 1;
        self.last = Some(now.event);
        if time > self.max || self.reached.is_none() {
            self.max = time;
            self.reached = self.last;
        }
    }

    /// The mean in microseconds, or nothing if nothing was timed.
    pub(super) fn close_microseconds(&mut self) -> Option<Value> {
        let times = std::mem::take(self);
        (times.count > 0).then(|| (rounded(times.sum, times.count * 1000), times.last))
    }

    /// The mean and the maximum in milliseconds, or nothing if nothing was timed.
    pub(super) fn close(&mut self) -> Option<(Value, Value)> {
        const MILLISECOND: u128 = 1_000_000;
        let times = std::mem::take(self);
        (times.count > 0).then(|| {
            let mean = rounded(times.sum, times.count * MILLISECOND);
            let max = rounded(u128::from(times.max), MILLISECOND);
            ((mean, times.last), (max, times.reached))
        })
    }
}

/// `value / by`, which TS 28.552 wants as a whole number.
pub(super) fn rounded(value: u128, by: u128) -> u64 {
    u64::try_from((value + by / 2) / by).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The event with this number.
    fn id(number: u64) -> EventId {
        serde_json::from_value(number.into()).unwrap()
    }

    fn at(time: u64, event: u64) -> Now {
        let event = id(event);
        Now { time, event }
    }

    #[test]
    fn a_value_counts_for_as_long_as_it_stood() {
        let mut gauge = Gauge::default();
        assert_eq!(gauge.close(0, 10), ((0, None), (0, None)));
        gauge.set(4, at(12, 1));
        gauge.set(2, at(17, 2));
        // 2 with 0, 5 with 4 and 3 with 2 make 26 tenths.
        assert_eq!(gauge.close(10, 20), ((3, Some(id(2))), (4, Some(id(1)))));
        // Nothing happens, so the value goes on, and so does its cause.
        assert_eq!(gauge.close(20, 30), ((2, Some(id(2))), (2, Some(id(2)))));
        // What was there at the beginning can be the maximum.
        gauge.set(0, at(34, 3));
        assert_eq!(gauge.close(30, 40), ((1, Some(id(3))), (2, Some(id(2)))));
    }

    #[test]
    fn a_counter_starts_again() {
        let mut counter = Counter::default();
        counter.add(2, at(1, 5));
        counter.add(1, at(1, 6));
        assert_eq!(counter.close(), (3, Some(id(6))));
        assert_eq!(counter.close(), (0, None));
    }

    #[test]
    fn times_are_whole_milliseconds() {
        let mut times = Times::default();
        times.add(2_400_000, at(1, 1));
        times.add(2_700_000, at(2, 2));
        times.add(2_000_000, at(3, 3));
        // The mean is 2.37.
        assert_eq!(times.close(), Some(((2, Some(id(3))), (3, Some(id(2))))));
        assert_eq!(times.close(), None);
        assert_eq!(times.close_microseconds(), None);
        times.add(1_400, at(4, 4));
        times.add(1_700, at(4, 5));
        assert_eq!(times.close_microseconds(), Some((2, Some(id(5)))));
        times.add(0, at(4, 4));
        assert_eq!(times.close(), Some(((0, Some(id(4))), (0, Some(id(4))))));
    }
}
