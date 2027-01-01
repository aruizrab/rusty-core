//! One direction of a link, which sends one thing after the other.

use alloc::collections::VecDeque;
use core::{num::NonZeroU64, time::Duration};

use rusty_core_node::Time;
use serde::{Deserialize, Serialize};

use crate::{
    PART, Size,
    memory::{SLOT, end_of, forgotten},
    size::OCTET,
};

/// The rate for something that only has a number of packets per second is so high that no packet needs longer for its
/// octets: as if each had 128 KiB.
const LARGEST: u64 = 8 * 128 * 1024;

/// One direction of a link. Items of type `T` wait in it, and those that wait go through in the order in which they
/// came.
///
/// A [burst](Size::burst) goes through in parts, each of as many packets as the link sends in [`PART`], and at
/// least one. A part says over what time its packets went, because the next limit has to know: the part
/// arrives with its last packet, but the others came before. So a link also remembers when it did nothing
/// in the last [`PART`]. Packets that came over some time use what was free after they came, and only the
/// others wait. No moment is used twice. So a part can be through before something that came a little earlier
/// and waits: its packets were there first.
///
/// It can also do only so many packets per second. Then a packet takes as long as its octets or as this says, whichever
/// is longer.
///
/// Whoever holds a link calls [`Link::pop`] at each [`Link::next_time`], before anything else that happens at a
/// later time. No call may name an earlier time than the one before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link<T> {
    rate: NonZeroU64,
    /// What each packet needs at least, in billionths of a bit.
    each_needs: u128,
    /// Until when the work and the free moments are counted.
    counted_until: Time,
    /// What went through in free moments, and only has to be taken.
    done: VecDeque<Sent<T>>,
    /// The first one is being sent.
    waiting: VecDeque<Item<T>>,
    /// The size of all that wait and are not through, in billionths of a bit.
    backlog: u128,
    /// How much it could have sent in each slot of time and did not.
    free: VecDeque<(u64, u128)>,
}

/// Something that comes to a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arrival {
    /// How large it is.
    pub size: Size,
    /// Over what time until now its packets came. Zero if all come now.
    pub over: Duration,
}

/// Something, or a part of it, that is through a link.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent<T> {
    /// When it came.
    pub since: Time,
    /// How many of its octets went before.
    pub before: u64,
    /// How many are through now.
    pub octets: u64,
    /// How many are still to come.
    pub after: u64,
    /// Over what time until now they went through.
    pub over: Duration,
    /// What it is.
    pub item: T,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Item<T> {
    size: Size,
    /// How many of its octets are through.
    before: u64,
    since: Time,
    /// How many octets go through next.
    octets: u64,
    /// What they still need, in billionths of a bit.
    rest: u128,
    /// The same for all that are not through.
    left: u128,
    /// When the first of their packets went. `None` if that is when those before it are through.
    begin: Option<Time>,
    content: T,
}

impl<T: Clone> Link<T> {
    /// An empty link that carries so many bits per second.
    #[must_use]
    pub const fn new(rate: NonZeroU64) -> Self {
        Self {
            rate,
            each_needs: 0,
            counted_until: Time::ZERO,
            done: VecDeque::new(),
            waiting: VecDeque::new(),
            backlog: 0,
            free: VecDeque::new(),
        }
    }

    /// Changes how much it carries from now on, also for what waits already.
    pub fn set_rate(&mut self, now: Time, rate: NonZeroU64) {
        self.set_speed(now, Some(rate), None);
    }

    /// The same if it can also do only so many packets per second. Without a rate, only they count. At least one of the
    /// two has to be there, or nothing changes.
    pub fn set_speed(&mut self, now: Time, rate: Option<NonZeroU64>, packets: Option<NonZeroU64>) {
        self.count(now);
        let of_packets = packets
            .map(|packets| packets.saturating_mul(const { NonZeroU64::new(LARGEST).unwrap() }));
        let Some(rate) = rate.or(of_packets) else {
            return;
        };
        self.rate = rate;
        let each_needs = packets.map_or(0, |packets| {
            (u128::from(rate.get()) * 1_000_000_000).div_ceil(u128::from(packets.get()))
        });
        let before = core::mem::replace(&mut self.each_needs, each_needs);
        if before != each_needs {
            self.backlog = 0;
            for item in &mut self.waiting {
                item.convert(before, each_needs);
                self.backlog += item.waits(each_needs);
            }
            // What was free was counted in the old way.
            self.free.clear();
        }
    }

    /// How long a packet of so many octets takes that has the link for itself.
    #[must_use]
    pub fn time_alone(&self, octets: u64) -> Duration {
        Duration::from_nanos(self.nanos_for(work(octets.into(), octets, self.each_needs)))
    }

    /// Whether nothing is in it.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.done.is_empty() && self.waiting.is_empty()
    }

    /// How many octets of this it could take now, if so many octets may wait. What went through in free moments
    /// needs no room.
    #[must_use]
    pub fn room(&mut self, now: Time, arrival: Arrival, queue: u64) -> u64 {
        self.count(now);
        let free: u128 = self.usable(arrival).map(|(_, free)| free).sum();
        let free = size_of(free, arrival.size, self.each_needs);
        let room = free + needs(queue).saturating_sub(self.backlog);
        u64::try_from(room / OCTET).unwrap_or(u64::MAX)
    }

    /// Puts something behind all that waits. Only its first octets come in, as many as [`Link::room`] and the
    /// size of its packets allow. The answer is for how long it was busy with them before now, in moments that were free.
    pub fn push(&mut self, now: Time, arrival: Arrival, octets: u64, item: T) -> Duration {
        self.count(now);
        let size = Size::burst(octets, arrival.size.each);
        let all = work(size, octets, self.each_needs);
        let mut from_free = 0;
        let mut begin = None;
        let usable: VecDeque<_> = self.usable(arrival).collect();
        for (index, free) in usable {
            let used = free.min(all - from_free);
            if used > 0
                && let Some((slot, left)) = self.free.get_mut(index)
            {
                begin.get_or_insert(Time::from_nanos(*slot * SLOT).max(came_from(now, arrival)));
                *left -= used;
                from_free += used;
            }
        }
        if !self.waiting.is_empty() && from_free < all {
            // Its first packets go after those that wait already.
            begin = None;
        }
        let before = Duration::from_nanos(self.nanos_for(from_free));
        let mut item = Item {
            size,
            before: 0,
            since: now,
            octets: 0,
            rest: 0,
            left: all,
            begin,
            content: item,
        };
        loop {
            item.next_part(self.rate, self.each_needs);
            let used = item.rest.min(from_free);
            item.rest -= used;
            item.left -= used;
            from_free -= used;
            if item.rest > 0 {
                break;
            }
            let begin = item.begin.unwrap_or(now);
            let sent = item.sent(now, begin);
            let is_last = sent.after == 0;
            self.done.push_back(sent);
            if is_last {
                return before;
            }
            item.begin = self.waiting.is_empty().then_some(now);
        }
        if self.waiting.is_empty() {
            item.begin.get_or_insert(now);
        }
        self.backlog += item.waits(self.each_needs);
        self.waiting.push_back(item);
        before
    }

    /// When the next item or part is through, or `None` if nothing is in it.
    #[must_use]
    pub fn next_time(&self) -> Option<Time> {
        if !self.done.is_empty() {
            return Some(self.counted_until);
        }
        let nanos = self.nanos_for(self.waiting.front()?.rest);
        Some(after(self.counted_until, nanos))
    }

    /// Takes the next item that is through by now, or a part of it.
    pub fn pop(&mut self, now: Time) -> Option<Sent<T>> {
        if let Some(sent) = self.done.pop_front() {
            return Some(sent);
        }
        let end = self.next_time().filter(|&end| end <= now)?;
        self.count(end);
        let item = self.waiting.front_mut()?;
        let sent = item.sent(end, item.begin.unwrap_or(end));
        if sent.after > 0 {
            item.next_part(self.rate, self.each_needs);
        } else {
            self.waiting.pop_front();
        }
        if let Some(next) = self.waiting.front_mut() {
            next.begin = Some(end);
        }
        Some(sent)
    }

    /// Takes out all that is not through, because the link is lost, in the order in which it came. Each says how many
    /// of its octets are through.
    pub fn remove_all(&mut self, now: Time) -> impl Iterator<Item = (u64, T)> + use<T> {
        self.count(now);
        self.backlog = 0;
        let waiting = core::mem::take(&mut self.waiting);
        waiting.into_iter().map(|item| (item.before, item.content))
    }

    /// The free moments that the packets of this can use, by their place, and how much of each. The packets came evenly
    /// over their time, and each uses only what is after it.
    fn usable(&self, arrival: Arrival) -> impl Iterator<Item = (usize, u128)> + use<'_, T> {
        let now = self.counted_until.as_nanos();
        let begin = came_from(self.counted_until, arrival).as_nanos();
        let over = u128::from(now - begin);
        let all = work(arrival.size, arrival.size.octets, self.each_needs);
        let mut used = 0;
        let slots = self.free.iter().enumerate();
        slots.filter_map(move |(index, &(slot, free))| {
            let from = (slot * SLOT).max(begin);
            let to = end_of(slot).min(now);
            let nanos = to.checked_sub(from).filter(|&nanos| nanos > 0)?;
            let here = all * u128::from(to - begin) / over - used;
            let usable = free.min(self.carries(nanos)).min(here);
            used += usable;
            (usable > 0).then_some((index, usable))
        })
    }

    /// Counts what was sent until now, or could have been.
    fn count(&mut self, now: Time) {
        let [from, to] = [self.counted_until, now].map(Time::as_nanos);
        if to <= from {
            return;
        }
        self.counted_until = now;
        let forgotten = forgotten(to);
        if let Some(item) = self.waiting.front_mut() {
            let carried = u128::from(to - from) * u128::from(self.rate.get());
            let work = carried.min(item.rest);
            let before = item.waits(self.each_needs);
            item.rest -= work;
            item.left -= work;
            self.backlog -= before - item.waits(self.each_needs);
        } else {
            let mut from = from.max(forgotten / SLOT * SLOT);
            while from < to {
                let slot = from / SLOT;
                let end = to.min(end_of(slot));
                let more = self.carries(end - from);
                match self.free.back_mut() {
                    Some((last, free)) if *last == slot => *free += more,
                    _ => self.free.push_back((slot, more)),
                }
                from = end;
            }
        }
        while (self.free.front()).is_some_and(|&(slot, _)| end_of(slot) <= forgotten) {
            self.free.pop_front();
        }
    }

    fn carries(&self, nanos: u64) -> u128 {
        u128::from(nanos) * u128::from(self.rate.get())
    }

    fn nanos_for(&self, work: u128) -> u64 {
        u64::try_from(work.div_ceil(u128::from(self.rate.get()))).unwrap_or(u64::MAX)
    }
}

impl<T: Clone> Item<T> {
    /// Its next packets have their turn.
    fn next_part(&mut self, rate: NonZeroU64, each_needs: u128) {
        let longest = PART.as_nanos() * u128::from(rate.get());
        let Size { octets, each } = self.size;
        let packets = longest / needs(each).max(each_needs);
        let packets = u64::try_from(packets).unwrap_or(u64::MAX).max(1);
        self.octets = (octets - self.before).min(packets.saturating_mul(each));
        self.rest = work(self.size, self.octets, each_needs);
    }

    /// The size of what is not through.
    fn waits(&self, each_needs: u128) -> u128 {
        size_of(self.left, self.size, each_needs)
    }

    /// Goes on when each packet needs something else at least.
    fn convert(&mut self, before: u128, each_needs: u128) {
        // What is still to do of the part, in billionths, because the product of both needs too many digits.
        const ALL: u128 = 1_000_000_000;
        let part = work(self.size, self.octets, before).max(1);
        let rest = (self.rest * ALL).div_ceil(part);
        let later = self.size.octets - self.before - self.octets;
        self.rest = (work(self.size, self.octets, each_needs) / ALL * rest)
            + (work(self.size, self.octets, each_needs) % ALL * rest).div_ceil(ALL);
        self.left = self.rest + work(self.size, later, each_needs);
    }

    /// They are through.
    fn sent(&mut self, now: Time, begin: Time) -> Sent<T> {
        let before = self.before;
        self.before += self.octets;
        let over = self.size.over(self.octets, now.since(begin.min(now)));
        Sent {
            since: self.since,
            before,
            octets: self.octets,
            after: self.size.octets - self.before,
            over,
            item: self.content.clone(),
        }
    }
}

/// When the first packet of something came.
fn came_from(now: Time, arrival: Arrival) -> Time {
    let over = nanos(arrival.over.min(PART));
    Time::from_nanos(now.as_nanos().saturating_sub(over))
}

fn after(time: Time, nanos: u64) -> Time {
    Time::from_nanos(time.as_nanos().saturating_add(nanos))
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

fn needs(octets: u64) -> u128 {
    u128::from(octets) * OCTET
}

/// What so many octets need, in packets of this size, of which the last one can be smaller.
fn work(Size { each, .. }: Size, octets: u64, each_needs: u128) -> u128 {
    if each_needs == 0 {
        return needs(octets);
    }
    let (packets, last) = (octets / each, octets % each);
    let last = if last == 0 {
        0
    } else {
        needs(last).max(each_needs)
    };
    u128::from(packets) * needs(each).max(each_needs) + last
}

/// The size of what still needs so much, in billionths of a bit.
fn size_of(work_left: u128, size: Size, each_needs: u128) -> u128 {
    if each_needs == 0 {
        return work_left;
    }
    let all = work(size, size.octets, each_needs).max(1);
    work_left.saturating_mul(size.octets.into()) / all * OCTET
}
