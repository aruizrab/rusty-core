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

    /// Something went on, whose packets would have needed `alone` in any case, each of them.
    pub(super) fn went_on(&mut self, stay: Stay, alone: Duration, cause: EventId) {
        let Stay {
            packets,
            mean,
            longest,
        } = stay;
        let count = u128::from(packets);
        self.last = Some(cause);
        self.through += packets;
        self.took += mean.as_nanos() * count;
        self.waited += mean.saturating_sub(alone).as_nanos() * count;
        let waited = longest.saturating_sub(alone).as_nanos();
        self.longest = self.longest.max(u64::try_from(waited).unwrap_or(u64::MAX));
    }

    /// Whether nothing was there that had to wait, or that something else could have waited for.
    pub(super) const fn is_nothing(&self) -> bool {
        self.there_for == 0 && self.busy_for == 0 && self.waited == 0 && self.dropped == 0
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

/// How long the packets of a message were at a limit, or of a part of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stay {
    pub(super) packets: u64,
    pub(super) mean: Duration,
    pub(super) longest: Duration,
}

impl Stay {
    /// Of a single one.
    pub(super) const fn of_one(took: Duration) -> Self {
        Self {
            packets: 1,
            mean: took,
            longest: took,
        }
    }
}

/// How many packets a message or a part of it is, and how long they were there. The last one came `since`, and the last one of the part is through `now`. The packets `before` came one after the other, and so they are
/// through in the part that is `now` sent.
pub(super) fn time_there(
    since: Time,
    now: Time,
    before: Option<Example>,
    sent: Option<Example>,
) -> Stay {
    let there = now.since(since);
    let (Some(before), Some(sent)) = (before, sent) else {
        return Stay::of_one(there);
    };
    let packets = |example: Example| u128::from(example.amount.packets.max(1));
    let (all, part) = (packets(before), packets(sent));
    let earlier = u128::from(sent.before.saturating_sub(before.before));
    let came_over = u128::from(before.over_ns).min(PART.as_nanos());
    // Of one packet, or the mean of some: twice how many of the burst came after it, and twice how many of this part
    // went after it.
    let time = |came_after: u128, went_after: u128| {
        let came = came_over * came_after / (2 * all);
        let went = u128::from(sent.over_ns) * went_after / (2 * part);
        let nanos = (there.as_nanos() + came).saturating_sub(went);
        Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
    };
    let after_first = (2 * all).saturating_sub(2 * earlier + 2);
    let after_last = (2 * all).saturating_sub(2 * earlier + 2 * part);
    Stay {
        packets: sent.amount.packets,
        mean: time(u128::midpoint(after_first, after_last), part - 1),
        // They come and go evenly, so it is the first or the last one.
        longest: time(after_first, 2 * (part - 1)).max(time(after_last, 0)),
    }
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
        let stay = |packets, mean, longest| Stay {
            packets,
            mean: Duration::from_nanos(mean),
            longest: Duration::from_nanos(longest),
        };
        let alone = Duration::from_nanos(10);
        let mut before = Usage::default();
        assert!(before.is_nothing());
        before.went_on(stay(2, 50, 70), alone, cause(4));
        before.dropped(3, cause(5));
        assert!(!before.is_nothing());
        let mut usage = Usage::default();
        usage.went_on(stay(1, 5, 5), alone, cause(6));
        usage.dropped(1, cause(7));
        usage.add(&before);
        assert_eq!((usage.through, usage.took), (3, 105));
        assert_eq!((usage.waited, usage.longest), (80, 60));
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
        let time = |now, before, sent| {
            let stay = time_there(at(10), at(now), before, sent);
            let millis = |time: Duration| time.as_secs_f64() * 1e3;
            (stay.packets, millis(stay.mean), millis(stay.longest))
        };
        // Ten packets came in 10 ms, the last one at 10 ms. As they came, they went on.
        let ten = example(10, 0, 10);
        assert_eq!(time(10, ten, ten), (10, 0.0, 0.0));
        // All at once, and one is through every millisecond: the first needs 1 ms, and the last one 10 ms.
        let half = |first| example(5, first, 5);
        let burst = example(10, 0, 0);
        assert_eq!(time(15, burst, half(0)), (5, 3.0, 5.0));
        assert_eq!(time(20, burst, half(5)), (5, 8.0, 10.0));
        // The same for the later part of something that was cut before.
        let cut = example(10, 40, 0);
        assert_eq!(time(20, cut, half(45)), (5, 8.0, 10.0));
        // The second half of what came in 10 ms goes on alone: its first packet came at 6 ms.
        assert_eq!(time(15, ten, half(5)), (5, 5.0, 5.0));
        // They came slowly and all go at once, so the first one of them waits longest.
        assert_eq!(time(10, ten, example(10, 0, 0)), (10, 4.5, 9.0));
        assert_eq!(time(12, None, None), (1, 2.0, 2.0));
    }
}
