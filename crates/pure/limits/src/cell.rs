//! One direction of a cell, which its phones share.

use alloc::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    vec::Vec,
};
use core::{iter, num::NonZeroU64, time::Duration};

use rusty_core_node::Time;
use serde::{Deserialize, Serialize};

use crate::Signal;

/// What one octet needs, in billionths of a bit. At `rate` bits per second, a cell does `rate` of these in
/// each nanosecond, so nothing has to be divided by the rate until somebody asks for a time.
const OCTET: u128 = 8_000_000_000;

/// How long the cell needs at most for one part of a large burst.
pub const PART: Duration = Duration::from_millis(10);

/// After how long each phone has a turn, if the cell can send a packet of each in that time.
pub const ROUND: Duration = Duration::from_millis(100);

/// How large something is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    octets: u64,
    /// The octets of each packet, if there are several. The last one can be smaller.
    each: u64,
}

impl Size {
    /// Packets of `each` octets, with `octets` together. The last one can be smaller.
    #[must_use]
    pub fn burst(octets: u64, each: u64) -> Self {
        let each = each.clamp(1, octets.max(1));
        Self { octets, each }
    }
}

impl From<u64> for Size {
    /// So many octets, which only go through together.
    fn from(octets: u64) -> Self {
        Self::burst(octets, octets)
    }
}

/// One direction of a cell. Phones of type `P` share it, and items of type `T` wait in it.
///
/// Every item has a level, and the lowest number goes first: as long as something of it is there, all above
/// stand still. Within a level, phones take turns, so that all get the same time on air. This is fair queueing:
/// whose next turn would be over first if all phones sent at once, each with the same time on air, is next. So who
/// sends little does not wait for those who send much, but for one turn at most. A phone sends its own items of a
/// level one after the other.
///
/// A turn is an item, or a part of a [burst](Size::burst): as many of its packets as the cell sends in [`PART`],
/// or in less if more phones wait than have a turn in a [`ROUND`], and at least one. So bursts leave the cell
/// little by little and mixed, as their packets do. Each part has the signal of its own time.
///
/// Turns end at whole nanoseconds, so what is left in between is lost: at most one nanosecond of the cell
/// for each turn.
///
/// Whoever holds a cell calls [`Cell::pop`] at each [`Cell::next_time`], before anything else that happens
/// at a later time. No call may name an earlier time than the one before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell<P: Ord, T> {
    rate: NonZeroU64,
    /// Until when the turn and the progress of the first level are counted.
    counted_until: Time,
    /// By their numbers. There are few, and none is empty.
    levels: Vec<(u8, Level<P, T>)>,
    /// The number of the next item. At the same time, the older one goes first.
    next_number: u64,
}

/// Something, or a part of it, whose turn in a cell is over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Passed<P, T> {
    /// Whose it was.
    pub phone: P,
    /// When it came.
    pub since: Time,
    /// How many of its octets went before.
    pub before: u64,
    /// How many are through now.
    pub octets: u64,
    /// How many are still to come.
    pub after: u64,
    /// What it is.
    pub item: T,
}

/// Something that a phone leaves behind in a cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removed<T> {
    /// How many of its octets are through.
    pub before: u64,
    /// What it is.
    pub item: T,
}

/// What waits in a level. As long as there is something, a phone has its turn.
///
/// Times on air are counted as the capacity that they take, in billionths of a bit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Level<P: Ord, T> {
    /// How much a phone would have got that was here all the time, if all sent at once.
    progress: u128,
    phones: BTreeMap<P, Queue<T>>,
    turn: Option<Turn<P>>,
    /// Those without a turn: at which progress their next one begins, the number of their first item, and whose it is.
    by_start: BTreeSet<(u128, u64, P)>,
    /// The same with the progress at which their first item would be done.
    by_end: BTreeSet<(u128, u64, P)>,
    /// Who would still have something if all sent at once. That can be somebody whose turns are over, or not be
    /// somebody whose next turn is late.
    ideal: BTreeMap<P, Ideal>,
    /// The same by where they have nothing any more. The number is always 0: with it, all three sets have one type,
    /// which keeps the program small.
    ideal_by_end: BTreeSet<(u128, u64, P)>,
}

/// Something of a phone if all sent at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Ideal {
    /// At which progress all of it would be sent.
    end: u128,
    share: (u16, u16),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Turn<P> {
    phone: P,
    /// How many octets of the first item get through.
    octets: u64,
    /// What it still needs.
    rest: u128,
}

/// The items of one phone in one level. It always has a first one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Queue<T> {
    first: Item<T>,
    /// At which progress of the level its next turn begins, or its present one began.
    start: u128,
    /// At which progress the first item would be done.
    end: u128,
    /// At which progress all of its items would be done.
    all_end: u128,
    /// The signal of its last turn, or that it came with.
    share: (u16, u16),
    behind: VecDeque<Item<T>>,
    /// The octets of those behind the first.
    octets_behind: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Item<T> {
    number: u64,
    size: Size,
    /// How many of its octets are through.
    before: u64,
    since: Time,
    /// How far the level went on between the item before it, if all sent at once, and this one.
    pause: u128,
    content: T,
}

impl<P: Ord + Copy, T: Clone> Cell<P, T> {
    /// An empty cell that carries so many bits per second for phones with the best signal.
    #[must_use]
    pub const fn new(rate: NonZeroU64) -> Self {
        Self {
            rate,
            counted_until: Time::ZERO,
            levels: Vec::new(),
            next_number: 0,
        }
    }

    /// Changes how much it carries from now on, also for what waits already.
    pub fn set_rate(&mut self, now: Time, rate: NonZeroU64) {
        self.count(now);
        self.rate = rate;
    }

    /// How long an item takes that has the cell for itself.
    #[must_use]
    pub fn time_alone(&self, octets: u64, signal: Signal) -> Duration {
        let nanos = needs(octets, signal.share()).div_ceil(u128::from(self.rate.get()));
        Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
    }

    /// Whether nothing is in it.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.levels.is_empty()
    }

    /// Whether something is in it for this phone.
    #[must_use]
    pub fn has(&self, phone: P) -> bool {
        self.levels
            .iter()
            .any(|(_, level)| level.phones.contains_key(&phone))
    }

    /// How many octets of this phone would not be sent yet, in all levels, if all phones sent at once. A part of an
    /// octet counts as one.
    #[must_use]
    pub fn octets_of(&mut self, now: Time, phone: P) -> u64 {
        self.count(now);
        let octets = self.levels.iter().filter_map(|(_, level)| {
            let Ideal { end, share } = level.ideal.get(&phone)?;
            let [with_this, with_best] = [share.0, share.1].map(u128::from);
            let octet = OCTET * with_best;
            // What an item needs is rounded up, which should not count as an octet.
            let rest = ((end - level.progress) * with_this).saturating_sub(octet / 1000);
            Some(u64::try_from(rest.div_ceil(octet)).unwrap_or(u64::MAX))
        });
        octets.fold(0, u64::saturating_add)
    }

    /// Puts an item behind the others of its phone and level. `signal` counts if its turn begins at once.
    pub fn push(
        &mut self,
        now: Time,
        (phone, level): (P, u8),
        size: impl Into<Size>,
        signal: Signal,
        item: T,
    ) {
        let size = size.into();
        self.count(now);
        let number = self.next_number;
        self.next_number += 1;
        let mut item = Item {
            number,
            size,
            before: 0,
            since: now,
            pause: 0,
            content: item,
        };
        let place = self.levels.partition_point(|&(it, _)| it < level);
        if self.levels.get(place).is_none_or(|&(it, _)| it != level) {
            self.levels.insert(place, (level, Level::default()));
        }
        let level = &mut self.levels[place].1;
        if let Some(queue) = level.phones.get_mut(&phone) {
            let start = queue.all_end.max(level.progress);
            item.pause = start - queue.all_end;
            queue.all_end = start + needs(size.octets, queue.share);
            queue.octets_behind = queue.octets_behind.saturating_add(size.octets);
            queue.behind.push_back(item);
            let (end, share) = (queue.all_end, queue.share);
            level.set_ideal(phone, Ideal { end, share });
            return;
        }
        let share = signal.share();
        let start = level.ideal.get(&phone).map_or(level.progress, |it| it.end);
        let end = start + needs(size.octets, share);
        level.set_ideal(phone, Ideal { end, share });
        let queue = Queue {
            first: item,
            start,
            end,
            all_end: end,
            share,
            behind: VecDeque::new(),
            octets_behind: 0,
        };
        level.wait(phone, queue);
        if level.turn.is_none() {
            level.begin_turn(self.rate, |_| signal);
        }
    }

    /// When the next item is through, or `None` if nothing is in it.
    #[must_use]
    pub fn next_time(&self) -> Option<Time> {
        let turn = self.levels.first()?.1.turn.as_ref()?;
        let nanos = turn.rest.div_ceil(u128::from(self.rate.get()));
        let nanos = u64::try_from(nanos).unwrap_or(u64::MAX);
        Some(Time::from_nanos(
            self.counted_until.as_nanos().saturating_add(nanos),
        ))
    }

    /// Takes the next item that is through by now, or a part of it. If there is more in this level, the
    /// next turn begins, with the signal that its phone has now.
    pub fn pop(&mut self, now: Time, signal_of: impl Fn(P) -> Signal) -> Option<Passed<P, T>> {
        let done = self.next_time()?;
        if done > now {
            return None;
        }
        self.count(done);
        let (_, level) = self.levels.first_mut()?;
        let Turn { phone, octets, .. } = level.turn.take()?;
        let mut queue = level.phones.remove(&phone)?;
        let start = queue.start + needs(octets, queue.share);
        let Item {
            size,
            before,
            since,
            ..
        } = queue.first;
        let after = size.octets - before - octets;
        let item = if after > 0 {
            let item = queue.first.content.clone();
            queue.first.before += octets;
            queue.go_on(start);
            level.wait(phone, queue);
            item
        } else if let Some(next) = queue.behind.pop_front() {
            queue.octets_behind = queue.octets_behind.saturating_sub(next.size.octets);
            let item = core::mem::replace(&mut queue.first, next).content;
            queue.go_on(start + queue.first.pause);
            level.wait(phone, queue);
            item
        } else {
            queue.first.content
        };
        if level.phones.is_empty() {
            self.levels.remove(0);
        } else {
            level.begin_turn(self.rate, signal_of);
        }
        Some(Passed {
            phone,
            since,
            before,
            octets,
            after,
            item,
        })
    }

    /// Takes out all that waits for a phone, because it leaves the cell, in the order in which it came. If it had its
    /// turn, the next one begins, with the signal that its phone has now.
    pub fn remove(
        &mut self,
        now: Time,
        phone: P,
        signal_of: impl Fn(P) -> Signal,
    ) -> Vec<Removed<T>> {
        self.count(now);
        let rate = self.rate;
        let mut items = Vec::new();
        self.levels.retain_mut(|(_, level)| {
            if let Some(queue) = level.phones.remove(&phone) {
                let number = queue.first.number;
                level.by_start.remove(&(queue.start, number, phone));
                level.by_end.remove(&(queue.end, number, phone));
                items.push(queue.first);
                items.extend(queue.behind);
                level.forget_ideal(phone);
                if level.turn.take_if(|turn| turn.phone == phone).is_some() {
                    level.begin_turn(rate, &signal_of);
                }
            }
            !level.phones.is_empty()
        });
        in_order(items)
    }

    /// Takes out all that waits for anybody, in the order in which it came.
    pub fn remove_all(&mut self, now: Time) -> Vec<Removed<T>> {
        self.count(now);
        let levels = core::mem::take(&mut self.levels).into_iter();
        let queues = levels.flat_map(|(_, level)| level.phones.into_values());
        let items = queues.flat_map(|queue| iter::once(queue.first).chain(queue.behind));
        in_order(items.collect())
    }

    /// Counts what was carried until now.
    fn count(&mut self, now: Time) {
        let carried = self.carried(now);
        if let Some((_, level)) = self.levels.first_mut() {
            if let Some(turn) = &mut level.turn {
                turn.rest = turn.rest.saturating_sub(carried);
            }
            level.go_on(carried);
        }
        self.counted_until = self.counted_until.max(now);
    }

    /// What the cell can carry from when it was counted until now.
    fn carried(&self, now: Time) -> u128 {
        let nanos = now.as_nanos().saturating_sub(self.counted_until.as_nanos());
        u128::from(nanos) * u128::from(self.rate.get())
    }
}

impl<P: Ord, T> Default for Level<P, T> {
    fn default() -> Self {
        Self {
            progress: 0,
            phones: BTreeMap::new(),
            turn: None,
            by_start: BTreeSet::new(),
            by_end: BTreeSet::new(),
            ideal: BTreeMap::new(),
            ideal_by_end: BTreeSet::new(),
        }
    }
}

impl<P: Ord + Copy, T> Level<P, T> {
    /// A phone waits for its next turn.
    fn wait(&mut self, phone: P, queue: Queue<T>) {
        let number = queue.first.number;
        self.by_start.insert((queue.start, number, phone));
        self.by_end.insert((queue.end, number, phone));
        self.phones.insert(phone, queue);
    }

    /// Chooses who is next. Nobody may have a turn.
    fn begin_turn(&mut self, rate: NonZeroU64, signal_of: impl Fn(P) -> Signal) {
        let (Some(&first), Some(&shortest)) = (self.by_start.first(), self.by_end.first()) else {
            return;
        };
        // Everybody's turn is over at its end, or this much after its start.
        let nanos = PART.min(ROUND / u32::try_from(self.phones.len()).unwrap_or(u32::MAX));
        let longest = nanos.as_nanos() * u128::from(rate.get());
        let (.., phone) = if shortest.0 <= first.0 + longest {
            shortest
        } else {
            first
        };
        let Some(queue) = self.phones.get_mut(&phone) else {
            return;
        };
        let Item {
            number,
            size,
            before,
            ..
        } = queue.first;
        self.by_start.remove(&(queue.start, number, phone));
        self.by_end.remove(&(queue.end, number, phone));
        let share = signal_of(phone).share();
        if share != queue.share {
            queue.hear(share);
            let end = queue.all_end;
            self.set_ideal(phone, Ideal { end, share });
        }
        let octets = part(size, before, longest, share);
        self.turn = Some(Turn {
            phone,
            octets,
            rest: needs(octets, share),
        });
    }

    /// What a phone would still have if all sent at once.
    fn set_ideal(&mut self, phone: P, ideal: Ideal) {
        self.forget_ideal(phone);
        if ideal.end > self.progress {
            self.ideal_by_end.insert((ideal.end, 0, phone));
            self.ideal.insert(phone, ideal);
        }
    }

    fn forget_ideal(&mut self, phone: P) {
        if let Some(Ideal { end, .. }) = self.ideal.remove(&phone) {
            self.ideal_by_end.remove(&(end, 0, phone));
        }
    }

    /// Goes on with this much, as if all sent at once.
    fn go_on(&mut self, mut carried: u128) {
        while let Some(&(end, _, phone)) = self.ideal_by_end.first() {
            let sharing = self.ideal.len() as u128;
            let until_next = (end - self.progress) * sharing;
            if until_next > carried {
                self.progress += carried / sharing;
                return;
            }
            carried -= until_next;
            self.progress = end;
            self.forget_ideal(phone);
        }
    }
}

impl<T> Queue<T> {
    /// The next turn begins at this progress of the level.
    fn go_on(&mut self, start: u128) {
        self.start = start;
        self.end = start + needs(self.first.size.octets - self.first.before, self.share);
    }

    /// All that is left needs more or less now.
    fn hear(&mut self, share: (u16, u16)) {
        let octets = self.octets_behind;
        let octets = octets.saturating_add(self.first.size.octets - self.first.before);
        let without = self.all_end.saturating_sub(needs(octets, self.share));
        self.all_end = without + needs(octets, share);
        self.share = share;
    }
}

fn in_order<T>(mut items: Vec<Item<T>>) -> Vec<Removed<T>> {
    items.sort_unstable_by_key(|item| item.number);
    let items = items.into_iter().map(|item| Removed {
        before: item.before,
        item: item.content,
    });
    items.collect()
}

/// How many octets go through in the next turn of something of which `before` are through.
fn part(Size { octets, each }: Size, before: u64, longest: u128, share: (u16, u16)) -> u64 {
    let [with_this, with_best] = [share.0, share.1].map(u128::from);
    let in_time = longest / OCTET * with_this / with_best;
    let packets = u64::try_from(in_time).unwrap_or(u64::MAX) / each;
    (octets - before).min(packets.max(1).saturating_mul(each))
}

/// How much of a cell so many octets need, if it carries this share of what it does with the best signal.
fn needs(octets: u64, (with_this, with_best): (u16, u16)) -> u128 {
    (u128::from(octets) * OCTET * u128::from(with_best)).div_ceil(u128::from(with_this))
}
