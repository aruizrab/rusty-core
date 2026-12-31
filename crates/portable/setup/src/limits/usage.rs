//! How much each limit is used during an interval.

use std::time::Duration;

use rusty_core_codec::traffic::Example;
use rusty_core_limits::PART;
use rusty_core_node::{EventId, Time};
use serde::{Deserialize, Serialize};

/// All that a limit can do at once.
pub(super) const ALL: u64 = 1_000_000;

/// What a limit did since the last interval ended.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Usage {
    /// Until when the times are counted, in nanoseconds.
    counted_until: u64,
    /// What is there now: octets, or messages that wait in a function.
    there: u64,
    /// How much of [`ALL`] is busy now.
    busy: u64,
    /// The sum of what was there, times how long.
    pub(crate) there_for: u128,
    /// The most that was there for some time.
    pub(crate) most: u64,
    /// The same sum of what was busy.
    busy_for: u128,
    /// How many packets or messages went through.
    pub(crate) through: u64,
    /// For how long they waited for others, all together and at most, in nanoseconds.
    pub(crate) waited: u128,
    pub(crate) longest: u64,
    /// For how long they were there, all together.
    pub(crate) took: u128,
    /// How many found no room.
    pub(crate) dropped: u64,
    /// The last event that changed something.
    pub(crate) last: Option<EventId>,
}

impl Usage {
    /// Something came that has so many octets.
    pub(super) fn comes(&mut self, now: Time, octets: u64, cause: EventId) {
        self.last = Some(cause);
        self.holds(now, self.there.saturating_add(octets));
    }

    /// So many octets are through, or gone.
    pub(super) fn goes(&mut self, now: Time, octets: u64) {
        self.holds(now, self.there.saturating_sub(octets));
    }

    /// So many octets are there from now on. As long as there are some, it is busy.
    pub(super) fn holds(&mut self, now: Time, octets: u64) {
        self.set(now, octets, if octets > 0 { ALL } else { 0 });
    }

    /// So much is there from now on, and so much of [`ALL`] is busy.
    pub(super) fn set(&mut self, now: Time, there: u64, busy: u64) {
        self.count(now);
        self.there = there;
        self.busy = busy;
    }

    /// It was also busy for this time, which was over already.
    pub(super) fn was_busy(&mut self, time: Duration) {
        self.busy_for += time.as_nanos() * u128::from(ALL);
    }

    /// So many packets or messages went on, each after such a time, of which it would have needed `alone` in any case.
    pub(super) fn went_on(&mut self, count: u64, took: Duration, alone: Duration, cause: EventId) {
        let waited = took.saturating_sub(alone).as_nanos();
        self.last = Some(cause);
        self.through += count;
        self.took += took.as_nanos() * u128::from(count);
        self.waited += waited * u128::from(count);
        self.longest = self.longest.max(u64::try_from(waited).unwrap_or(u64::MAX));
    }

    pub(super) fn dropped(&mut self, count: u64, cause: EventId) {
        self.last = Some(cause);
        self.dropped = self.dropped.saturating_add(count);
    }

    /// Ends the interval, and begins the next one with what is there.
    pub(super) fn close(&mut self, end: Time) -> Self {
        self.count(end);
        let next = Self {
            counted_until: self.counted_until,
            there: self.there,
            busy: self.busy,
            ..Self::default()
        };
        std::mem::replace(self, next)
    }

    /// Takes in what the same limit did when it was there before, in the same interval.
    pub(super) fn add(&mut self, before: &Self) {
        self.there_for += before.there_for;
        self.most = self.most.max(before.most);
        self.busy_for += before.busy_for;
        self.through += before.through;
        self.waited += before.waited;
        self.longest = self.longest.max(before.longest);
        self.took += before.took;
        self.dropped = self.dropped.saturating_add(before.dropped);
        self.last = self.last.max(before.last);
    }

    /// For how many nanoseconds of an interval it was busy with all it can do. Some of what it did at the start can
    /// belong to the interval before, so this never says more than there are.
    pub(crate) fn busy_for(&self, interval: u64) -> u128 {
        (self.busy_for / u128::from(ALL)).min(interval.into())
    }

    fn count(&mut self, now: Time) {
        let now = now.as_nanos();
        let stood = now.saturating_sub(self.counted_until);
        if stood == 0 {
            return;
        }
        self.counted_until = now;
        self.there_for += u128::from(self.there) * u128::from(stood);
        self.busy_for += u128::from(self.busy) * u128::from(stood);
        self.most = self.most.max(self.there);
    }
}

/// How many packets a message or a part of it is, and how long each was there on average. The last one came `since`,
/// and the last one of the part is through `now`. The packets `before` came one after the other, and so they are
/// through in the part that is `now` sent.
pub(super) fn time_there(
    since: Time,
    now: Time,
    before: Option<Example>,
    sent: Option<Example>,
) -> (u64, Duration) {
    let there = now.since(since);
    let (Some(before), Some(sent)) = (before, sent) else {
        return (1, there);
    };
    let packets = |example: Example| u128::from(example.amount.packets.max(1));
    let (all, part) = (packets(before), packets(sent));
    let earlier = u128::from(sent.before.saturating_sub(before.before));
    // Twice the mean number of packets of the burst that came after one of this part.
    let after = (2 * all).saturating_sub(2 * earlier + part + 1);
    let came = u128::from(before.over_ns).min(PART.as_nanos()) * after / (2 * all);
    let went = u128::from(sent.over_ns) * (part - 1) / (2 * part);
    let nanos = (there.as_nanos() + came).saturating_sub(went);
    let nanos = u64::try_from(nanos).unwrap_or(u64::MAX);
    (sent.amount.packets, Duration::from_nanos(nanos))
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::traffic::Amount;

    use super::*;

    const MILLISECOND: u64 = 1_000_000;

    fn at(milliseconds: u64) -> Time {
        Time::from_nanos(milliseconds * MILLISECOND)
    }

    fn cause(number: u64) -> EventId {
        serde_json::from_value(number.into()).unwrap()
    }

    #[test]
    fn what_is_there_counts_for_as_long_as_it_is() {
        let mut usage = Usage::default();
        usage.comes(at(1), 500, cause(1));
        // This is through at the same moment, so it never waited.
        usage.comes(at(2), 9_000, cause(2));
        usage.goes(at(2), 9_000);
        usage.comes(at(2), 300, cause(3));
        usage.goes(at(4), 500);
        let first = usage.close(at(5));
        assert_eq!(
            first.there_for,
            u128::from((500 + 2 * 800 + 300) * MILLISECOND)
        );
        assert_eq!((first.most, first.last), (800, Some(cause(3))));
        assert_eq!(first.busy_for(5 * MILLISECOND), u128::from(4 * MILLISECOND));
        // The rest is still there.
        usage.goes(at(7), 300);
        let second = usage.close(at(10));
        assert_eq!((second.most, second.last), (300, None));
        assert_eq!(
            second.busy_for(5 * MILLISECOND),
            u128::from(2 * MILLISECOND)
        );
        assert_eq!(usage.close(at(15)).most, 0);
        // What it did in free moments counts too, but there is no more than all.
        usage.was_busy(Duration::from_millis(2));
        let third = usage.close(at(16));
        assert_eq!(third.busy_for(MILLISECOND), u128::from(MILLISECOND));
        assert_eq!(third.busy_for(9 * MILLISECOND), u128::from(2 * MILLISECOND));
    }

    #[test]
    fn a_limit_that_comes_back_goes_on_counting() {
        let mut before = Usage::default();
        before.went_on(
            2,
            Duration::from_nanos(50),
            Duration::from_nanos(10),
            cause(4),
        );
        before.dropped(3, cause(5));
        let mut usage = Usage::default();
        usage.went_on(
            1,
            Duration::from_nanos(5),
            Duration::from_nanos(10),
            cause(6),
        );
        usage.dropped(1, cause(7));
        usage.add(&before);
        assert_eq!((usage.through, usage.took), (3, 105));
        assert_eq!((usage.waited, usage.longest), (80, 40));
        assert_eq!((usage.dropped, usage.last), (4, Some(cause(7))));
    }

    #[test]
    fn packets_of_a_burst_come_and_go_one_after_the_other() {
        let example = |packets, before, over| {
            Some(Example {
                amount: Amount {
                    packets,
                    octets: packets * 100,
                },
                before,
                over_ns: over * MILLISECOND,
            })
        };
        // Ten packets came in 10 ms, the last one at 10 ms. As they came, they went on.
        let ten = example(10, 0, 10);
        let (packets, time) = time_there(at(10), at(10), ten, ten);
        assert_eq!((packets, time), (10, Duration::ZERO));
        // All at once, and one is through every millisecond: the first needs 1 ms, and the last one 10 ms.
        let time = |now, before, sent| time_there(at(10), at(now), before, sent);
        let half = |first| example(5, first, 5);
        let burst = example(10, 0, 0);
        assert_eq!(time(15, burst, half(0)), (5, Duration::from_millis(3)));
        assert_eq!(time(20, burst, half(5)), (5, Duration::from_millis(8)));
        // The same for the later part of something that was cut before.
        let cut = example(10, 40, 0);
        assert_eq!(time(20, cut, half(45)), (5, Duration::from_millis(8)));
        // The second half of what came in 10 ms goes on alone: its first packet came at 6 ms.
        assert_eq!(time(15, ten, half(5)), (5, Duration::from_millis(5)));
        assert_eq!(time(12, None, None), (1, Duration::from_millis(2)));
    }
}
