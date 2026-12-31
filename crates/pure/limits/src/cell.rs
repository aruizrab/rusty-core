//! One direction of a cell, which its phones share.

use alloc::{collections::VecDeque, vec::Vec};
use core::{num::NonZeroU64, time::Duration};

use rusty_core_node::Time;
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde::{Deserialize, Serialize};

use crate::{
    Arrival, PART, Signal, Size,
    memory::Memory,
    size::{OCTET, needs, part},
};

/// Where the progress of a level begins. It can also go back a little, and is never close to zero.
const BEGIN: u128 = 1 << 124;

/// After how long each phone has a turn, if the cell can send a packet of each in that time.
pub const ROUND: Duration = Duration::from_millis(100);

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
pub struct Cell<P: Ord + Clone, T> {
    rate: NonZeroU64,
    /// Until when the turn and the progress of the first level are counted.
    counted_until: Time,
    /// By their numbers. There are few, and only those of a cell that remembers can be empty.
    levels: Vec<(u8, Level<P, T>)>,
    /// The number of the next item. At the same time, the older one goes first.
    next_number: u64,
    /// Whether it remembers the last [`PART`], for what comes over some time.
    remembers: bool,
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
    /// Over what time until now they went through. Zero for a single packet, which arrives as a whole.
    pub over: Duration,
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
struct Level<P: Ord + Clone, T> {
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
    /// The same by where they have nothing any more. The number is always 0: with it, all these sets have one type,
    /// which keeps the program small.
    ideal_by_end: BTreeSet<(u128, u64, P)>,
    /// Who had something not long ago, by where that ended. Only a cell that remembers has these.
    ended: BTreeMap<P, Ideal>,
    ended_by_end: BTreeSet<(u128, u64, P)>,
    memory: Memory,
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
    since: Time,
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
    /// How far the level went on between the item before it, if all sent at once, and this one. Less than zero if its
    /// packets came before.
    pause: i128,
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
            remembers: false,
        }
    }

    /// The same for a cell to which bursts come [over some time](Arrival::over) in this level.
    #[must_use]
    pub fn that_remembers(rate: NonZeroU64, level: u8) -> Self {
        Self {
            levels: alloc::vec![(level, Level::default())],
            remembers: true,
            ..Self::new(rate)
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
        self.first_busy().is_none()
    }

    /// Whether something is in it for this phone.
    #[must_use]
    pub fn has(&self, phone: P) -> bool {
        self.levels
            .iter()
            .any(|(_, level)| level.phones.contains_key(&phone))
    }

    /// How many octets of this phone and level would not be sent yet if all phones sent at once. A part of an octet
    /// counts as one.
    #[must_use]
    pub fn octets_of(&mut self, now: Time, (phone, level): (P, u8)) -> u64 {
        self.count(now);
        let level = self.levels.iter().find(|&&(it, _)| it == level);
        level.map_or(0, |(_, level)| level.octets_of(phone))
    }

    /// Puts an item behind the others of its phone and level. `signal` counts if its turn begins at once.
    pub fn push(&mut self, now: Time, to: (P, u8), size: impl Into<Size>, signal: Signal, item: T) {
        let size = size.into();
        let arrival = Arrival {
            size,
            over: Duration::ZERO,
        };
        self.push_if_fits(now, to, arrival, signal, None, |_| {
            Some((size.octets, item))
        });
    }

    /// Puts something in that perhaps came over some time, if it finds room. `queue` is how many octets of a phone can
    /// be there in this level that would not be sent yet if all sent at once. `fit` gets how many octets have room, says how many
    /// come in, and what they are.
    pub fn push_if_fits(
        &mut self,
        now: Time,
        (phone, level): (P, u8),
        arrival: Arrival,
        signal: Signal,
        queue: Option<u64>,
        fit: impl FnOnce(u64) -> Option<(u64, T)>,
    ) {
        self.count(now);
        let rate = self.rate;
        let place = self.levels.partition_point(|&(it, _)| it < level);
        if self.levels.get(place).is_none_or(|&(it, _)| it != level) {
            self.levels.insert(place, (level, Level::default()));
        }
        let level = &mut self.levels[place].1;
        let there = level.octets_of(phone);
        let share = (level.phones.get(&phone)).map_or(signal.share(), |queue| queue.share);
        let start = level.start_of(phone, now, arrival, share, rate);
        // What would be sent already needs no room.
        let sent = octets_in(level.progress.saturating_sub(start), share);
        let room = queue.map_or(u64::MAX, |queue| {
            queue.saturating_sub(there).saturating_add(sent)
        });
        let Some((octets, item)) = fit(room) else {
            return;
        };
        let size = Size::burst(octets, arrival.size.each);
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
        let end = start + needs(octets, share);
        level.set_ideal(phone, Ideal { end, share }, self.remembers);
        if let Some(queue) = level.phones.get_mut(&phone) {
            item.pause = start.cast_signed() - queue.all_end.cast_signed();
            queue.all_end = end;
            queue.octets_behind = queue.octets_behind.saturating_add(octets);
            queue.behind.push_back(item);
            return;
        }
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
            level.begin_turn((now, rate), |_| signal, self.remembers);
        }
    }

    /// When the next item is through, or `None` if nothing is in it.
    #[must_use]
    pub fn next_time(&self) -> Option<Time> {
        let turn = self.first_busy()?.1.turn.as_ref()?;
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
        let place = self.first_busy()?.0;
        let level = &mut self.levels[place].1;
        let turn = level.turn.take()?;
        let Turn { phone, octets, .. } = turn;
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
            queue.go_on(start.strict_add_signed(queue.first.pause));
            level.wait(phone, queue);
            item
        } else {
            queue.first.content
        };
        if !level.phones.is_empty() {
            level.begin_turn((done, self.rate), signal_of, self.remembers);
        } else if !self.remembers {
            self.levels.remove(place);
        }
        Some(Passed {
            phone,
            since,
            before,
            octets,
            after,
            over: size.over(octets, done.since(turn.since)),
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
        let (rate, remembers) = (self.rate, self.remembers);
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
                    level.begin_turn((now, rate), &signal_of, remembers);
                }
            }
            remembers || !level.phones.is_empty()
        });
        in_order(items)
    }

    /// Takes out all that waits for anybody, in the order in which it came.
    pub fn remove_all(&mut self, now: Time) -> Vec<Removed<T>> {
        self.count(now);
        let mut items = Vec::new();
        for (_, level) in &mut self.levels {
            // What it did before still happened.
            let empty = Level {
                progress: level.progress,
                memory: core::mem::take(&mut level.memory),
                ..Level::default()
            };
            for queue in core::mem::replace(level, empty).phones.into_values() {
                items.push(queue.first);
                items.extend(queue.behind);
            }
        }
        if !self.remembers {
            self.levels.clear();
        }
        in_order(items)
    }

    /// The level that is served now, and its place in the list.
    fn first_busy(&self) -> Option<(usize, &Level<P, T>)> {
        let mut levels = self.levels.iter().map(|(_, level)| level).enumerate();
        levels.find(|(_, level)| !level.phones.is_empty())
    }

    /// Counts what was carried until now.
    fn count(&mut self, now: Time) {
        if now <= self.counted_until {
            return;
        }
        let from = self.counted_until;
        self.counted_until = now;
        let rate = self.rate;
        for (_, level) in &mut self.levels {
            let is_busy = !level.phones.is_empty();
            if let Some(turn) = &mut level.turn {
                turn.rest = turn.rest.saturating_sub(carried(rate, from, now));
            }
            if self.remembers {
                for (from, to) in Memory::slots(from, now, is_busy) {
                    level.memory.begin(from, level.progress);
                    let unused = level.go_on(carried(rate, from, to), true);
                    level.memory.add_unused(unused);
                }
                level.forget_ended(rate);
            } else {
                level.go_on(carried(rate, from, now), false);
            }
            if is_busy {
                // Those above stand still.
                return;
            }
        }
    }
}

/// What a cell can carry between these times.
fn carried(rate: NonZeroU64, from: Time, to: Time) -> u128 {
    let nanos = to.as_nanos().saturating_sub(from.as_nanos());
    u128::from(nanos) * u128::from(rate.get())
}

impl<P: Ord + Clone, T> Default for Level<P, T> {
    fn default() -> Self {
        Self {
            progress: BEGIN,
            phones: BTreeMap::new(),
            turn: None,
            by_start: BTreeSet::new(),
            by_end: BTreeSet::new(),
            ideal: BTreeMap::new(),
            ideal_by_end: BTreeSet::new(),
            ended: BTreeMap::new(),
            ended_by_end: BTreeSet::new(),
            memory: Memory::default(),
        }
    }
}

impl<P: Ord + Copy, T> Level<P, T> {
    fn octets_of(&self, phone: P) -> u64 {
        let Some(Ideal { end, share }) = self.ideal.get(&phone) else {
            return 0;
        };
        let [with_this, with_best] = [share.0, share.1].map(u128::from);
        let octet = OCTET * with_best;
        // What an item needs is rounded up, which should not count as an octet.
        let rest = ((end - self.progress) * with_this).saturating_sub(octet / 1000);
        u64::try_from(rest.div_ceil(octet)).unwrap_or(u64::MAX)
    }

    /// A phone waits for its next turn.
    fn wait(&mut self, phone: P, queue: Queue<T>) {
        let number = queue.first.number;
        self.by_start.insert((queue.start, number, phone));
        self.by_end.insert((queue.end, number, phone));
        self.phones.insert(phone, queue);
    }

    /// Chooses who is next. Nobody may have a turn.
    fn begin_turn(
        &mut self,
        (now, rate): (Time, NonZeroU64),
        signal_of: impl Fn(P) -> Signal,
        remembers: bool,
    ) {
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
            self.set_ideal(phone, Ideal { end, share }, remembers);
        }
        let octets = part(size, before, longest, share);
        self.turn = Some(Turn {
            phone,
            octets,
            rest: needs(octets, share),
            since: now,
        });
    }

    /// What a phone would still have if all sent at once.
    fn set_ideal(&mut self, phone: P, ideal: Ideal, remembers: bool) {
        self.forget_ideal(phone);
        if ideal.end > self.progress {
            self.ideal_by_end.insert((ideal.end, 0, phone));
            self.ideal.insert(phone, ideal);
        } else if remembers {
            self.has_ended(phone, ideal);
        }
    }

    fn forget_ideal(&mut self, phone: P) {
        if let Some(Ideal { end, .. }) = self.ideal.remove(&phone) {
            self.ideal_by_end.remove(&(end, 0, phone));
        }
        if let Some(Ideal { end, .. }) = self.ended.remove(&phone) {
            self.ended_by_end.remove(&(end, 0, phone));
        }
    }

    fn has_ended(&mut self, phone: P, ideal: Ideal) {
        self.ended_by_end.insert((ideal.end, 0, phone));
        self.ended.insert(phone, ideal);
    }

    /// The progress never goes back to where these ended.
    fn forget_ended(&mut self, rate: NonZeroU64) {
        let longest = PART.as_nanos() * u128::from(rate.get());
        while let Some(&(end, _, phone)) = self.ended_by_end.first()
            && end + longest <= self.progress
        {
            self.forget_ideal(phone);
        }
    }

    /// Goes on with this much, as if all sent at once. Returns what nobody would have used.
    fn go_on(&mut self, mut carried: u128, remembers: bool) -> u128 {
        while let Some(&(end, _, phone)) = self.ideal_by_end.first() {
            let sharing = self.ideal.len() as u128;
            let until_next = (end - self.progress) * sharing;
            if until_next > carried {
                self.progress += carried / sharing;
                return 0;
            }
            carried -= until_next;
            self.progress = end;
            let ideal = self.ideal.get(&phone).copied();
            self.forget_ideal(phone);
            if let Some(ideal) = ideal.filter(|_| remembers) {
                self.has_ended(phone, ideal);
            }
        }
        carried
    }

    /// At which progress the turn of something begins that comes now. If its packets came before, evenly over some
    /// time, some would be sent already if all sent at once. So it goes back, and the others have a little less.
    fn start_of(
        &mut self,
        phone: P,
        now: Time,
        arrival: Arrival,
        share: (u16, u16),
        rate: NonZeroU64,
    ) -> u128 {
        if let Some(ideal) = self.ideal.get(&phone) {
            return ideal.end;
        }
        let over = arrival.over.min(PART);
        if over.is_zero() {
            return self.progress;
        }
        let last = self.ended.get(&phone).map(|ideal| ideal.end);
        let work = needs(arrival.size.octets, share);
        let early = self
            .memory
            .take(now, over, (work, last), (self.progress, rate));
        if early.others_lose > 0 {
            self.progress -= early.others_lose;
            while let Some(&(end, _, phone)) = self.ended_by_end.last()
                && end > self.progress
            {
                self.ended_by_end.remove(&(end, 0, phone));
                if let Some(ideal) = self.ended.remove(&phone) {
                    self.ideal_by_end.insert((end, 0, phone));
                    self.ideal.insert(phone, ideal);
                }
            }
        }
        // Its own last thing can still be there now.
        let last = self.ideal.get(&phone).map_or(0, |ideal| ideal.end);
        last.max(self.progress - early.got)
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

/// How many octets that much of a cell is enough for.
fn octets_in(work: u128, (with_this, with_best): (u16, u16)) -> u64 {
    let octets = work / OCTET * u128::from(with_this) / u128::from(with_best);
    u64::try_from(octets).unwrap_or(u64::MAX)
}
