//! A function that needs time for each message.

use alloc::{collections::VecDeque, vec::Vec};
use core::{num::NonZeroU32, time::Duration};

use rusty_core_node::Time;
use serde::{Deserialize, Serialize};

/// Handles some messages at the same time, each for a time of its own. The others wait, and go on in the order in
/// which they came. `K` is the kind of a message, which decides how long it takes.
///
/// Whoever holds it calls [`Server::pop`] at each [`Server::next_time`], before anything else that happens at a later
/// time. No call may name an earlier time than the one before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server<T, K> {
    at_once: NonZeroU32,
    /// What it handles, and when it is done with it, in this order.
    handled: VecDeque<(Time, Item<T>)>,
    /// What it has handled, but is still busy with for those that are not there, in the order in which that ends.
    after: VecDeque<Others<K>>,
    waiting: VecDeque<Item<T>>,
}

/// For how many a [`Server`] is busy with each one, because the others are not there: 20 if a scenario has 5% of the
/// phones of a real place.
///
/// The one that is there goes on as if it had been the first of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Busy {
    /// So many of 100,000 are there.
    parts: NonZeroU32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Item<T> {
    since: Time,
    /// When it began to be handled, or `since` if that is still to come.
    begin: Time,
    /// While it is handled, this is for the others like it that are not there.
    takes: Duration,
    busy: Busy,
    content: T,
}

/// Those that are not there, one after the other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Others<K> {
    /// When it is done with the one that it has begun. A change does not move this.
    begun: Time,
    /// How many wait behind that one.
    waiting: u64,
    /// How long each of these takes.
    takes: Duration,
    /// When it is done with all of them.
    end: Time,
    kind: K,
}

/// Something that is handled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done<T> {
    /// For how long it waited before.
    pub waited: Duration,
    /// What it is.
    pub item: T,
}

/// All, in parts of 100,000.
const WHOLE: NonZeroU32 = NonZeroU32::new(100_000).unwrap();

impl Busy {
    /// For itself only.
    pub const ONCE: Self = Self { parts: WHOLE };

    /// If so many of 100,000 are there. More count as all.
    #[must_use]
    pub fn new(parts: NonZeroU32) -> Self {
        Self { parts }
    }

    /// How long it is busy with something that takes so long.
    fn time(self, takes: Duration) -> Duration {
        let nanos =
            takes.as_nanos().saturating_mul(WHOLE.get().into()) / u128::from(self.parts.get());
        Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
    }

    /// After how long waiting something is full, if that is so long when all are there.
    ///
    /// With a hundredth of them, each waits a hundred times as long behind another one, so chance alone makes waits
    /// longer. But if too many come, they wait as long as before. In between is the square root, ten times as long,
    /// because chance grows with the square root of a number.
    #[must_use]
    pub fn full_after(self, time: Duration) -> Duration {
        let square = time.as_nanos().saturating_mul(time.as_nanos());
        let square = square.saturating_mul(WHOLE.get().into()) / u128::from(self.parts.get());
        Duration::from_nanos(u64::try_from(square.isqrt()).unwrap_or(u64::MAX))
    }
}

impl Default for Busy {
    fn default() -> Self {
        Self::ONCE
    }
}

impl<K> Others<K> {
    /// It is busy with them for so long, from now on. The first of them takes what is left if the others take so long.
    fn new(now: Time, time: Duration, takes: Duration, kind: K) -> Self {
        let (waiting, begun) = split(time, takes);
        Self {
            begun: now.after(begun),
            waiting,
            takes,
            end: now.after(time),
            kind,
        }
    }

    /// From now on, each that has not begun takes so long.
    fn change(&mut self, now: Time, takes: Duration) {
        if self.begun <= now {
            let (waiting, begun) = split(self.end.since(now), self.takes);
            (self.waiting, self.begun) = (waiting, now.after(begun));
        }
        self.takes = takes;
        let nanos = u128::from(self.waiting) * takes.as_nanos();
        let left = Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX));
        self.end = self.begun.after(left);
    }
}

/// How many that take so long fit into a time, and what is left of it.
fn split(time: Duration, takes: Duration) -> (u64, Duration) {
    let count = time.as_nanos().checked_div(takes.as_nanos()).unwrap_or(0);
    let rest = time.as_nanos().checked_rem(takes.as_nanos()).unwrap_or(0);
    let of_u64 = |number| u64::try_from(number).unwrap_or(u64::MAX);
    (of_u64(count), Duration::from_nanos(of_u64(rest)))
}

impl<T, K> Server<T, K> {
    /// One that has nothing to do and handles so many at the same time.
    #[must_use]
    pub const fn new(at_once: NonZeroU32) -> Self {
        Self {
            at_once,
            handled: VecDeque::new(),
            after: VecDeque::new(),
            waiting: VecDeque::new(),
        }
    }

    /// How many wait.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// Since when the one waits that has waited longest.
    #[must_use]
    pub fn waits_since(&self) -> Option<Time> {
        self.waiting.front().map(|item| item.since)
    }

    /// How many are here, with those that it handles.
    #[must_use]
    pub fn count(&self) -> usize {
        self.handled.len() + self.waiting.len()
    }

    /// How many places are taken, also by those that are not there.
    pub fn handles(&mut self, now: Time) -> usize {
        self.rest(now);
        self.handled.len() + self.after.len()
    }

    /// How many it handles at the same time at most.
    #[must_use]
    pub const fn at_once(&self) -> NonZeroU32 {
        self.at_once
    }

    /// Whether it has nothing to do.
    pub fn is_idle(&mut self, now: Time) -> bool {
        self.rest(now);
        self.count() == 0 && self.after.is_empty()
    }

    /// Whether the next one has to wait.
    pub fn is_busy(&mut self, now: Time) -> bool {
        self.rest(now);
        self.has_no_room()
    }

    fn has_no_room(&self) -> bool {
        let busy = self.handled.len() + self.after.len();
        busy >= usize::try_from(self.at_once.get()).unwrap_or(usize::MAX)
    }

    /// Forgets what it is no longer busy with.
    fn rest(&mut self, now: Time) {
        while self
            .after
            .pop_front_if(|others| others.end <= now)
            .is_some()
        {}
    }

    /// Puts something behind all that wait. It takes so long to handle, and it is busy with it for as many.
    pub fn push(&mut self, now: Time, (takes, busy): (Duration, Busy), item: T) {
        self.waiting.push_back(Item {
            since: now,
            begin: now,
            takes,
            busy,
            content: item,
        });
        self.go_on(now);
    }

    /// When it is done with the next one, or has a place again.
    #[must_use]
    pub fn next_time(&self) -> Option<Time> {
        let has_place = self.after.front().map(|others| others.end);
        let done = self.handled.front().map(|(end, _)| *end);
        done.into_iter().chain(has_place).min()
    }

    /// Takes the next one that is handled by now. If there is none, it can still have begun with others.
    pub fn pop(&mut self, now: Time, kind: impl Fn(&T) -> K) -> Option<Done<T>> {
        let Some((end, item)) = self.handled.pop_front_if(|(end, _)| *end <= now) else {
            self.go_on(now);
            return None;
        };
        let others = item.busy.time(item.takes).saturating_sub(item.takes);
        if !others.is_zero() {
            let others = Others::new(end, others, item.takes, kind(&item.content));
            let place = (self.after).partition_point(|other| other.end <= others.end);
            self.after.insert(place, others);
        }
        self.go_on(end);
        Some(Done {
            waited: item.begin.since(item.since),
            item: item.content,
        })
    }

    /// Changes how many it handles at the same time, and how long those of each kind take that still wait, also those
    /// that are not there. It ends what it has begun as before.
    pub fn change(
        &mut self,
        now: Time,
        at_once: NonZeroU32,
        kind: impl Fn(&T) -> K,
        takes: impl Fn(&K) -> Duration,
    ) {
        self.at_once = at_once;
        let handled = self.handled.iter_mut().map(|(_, item)| item);
        for item in handled.chain(&mut self.waiting) {
            item.takes = takes(&kind(&item.content));
        }
        for others in &mut self.after {
            others.change(now, takes(&others.kind));
        }
        (self.after.make_contiguous()).sort_by_key(|others| others.end);
        self.go_on(now);
    }

    /// Takes out what is not done, in the order in which it came, if it is one of these.
    pub fn remove(&mut self, now: Time, is_one: impl Fn(&T) -> bool) -> Vec<T> {
        let handled = core::mem::take(&mut self.handled);
        let mut removed = Vec::new();
        for (end, item) in handled {
            if is_one(&item.content) {
                removed.push(item);
            } else {
                self.handled.push_back((end, item));
            }
        }
        removed.sort_by_key(|item| (item.since, item.begin));
        for item in core::mem::take(&mut self.waiting) {
            if is_one(&item.content) {
                removed.push(item);
            } else {
                self.waiting.push_back(item);
            }
        }
        self.go_on(now);
        removed.into_iter().map(|item| item.content).collect()
    }

    /// Takes out everything, and is not busy any more.
    pub fn restart(&mut self, now: Time) -> Vec<T> {
        self.after.clear();
        self.remove(now, |_| true)
    }

    /// Begins with the next ones, as many as it can.
    fn go_on(&mut self, now: Time) {
        self.rest(now);
        while !self.has_no_room()
            && let Some(mut item) = self.waiting.pop_front()
        {
            item.begin = now;
            let end = now.after(item.takes);
            let place = self.handled.partition_point(|&(other, _)| other <= end);
            self.handled.insert(place, (end, item));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{iter, vec::Vec};

    use rusty_core_types::collections::BTreeMap;

    use super::*;

    const TWO: NonZeroU32 = NonZeroU32::new(2).unwrap();

    const fn millis(number: u64) -> Duration {
        Duration::from_millis(number)
    }

    fn at(number: u64) -> Time {
        Time::ZERO.after(millis(number))
    }

    /// What is done, when, and how long it waited, in milliseconds.
    fn run(server: &mut Server<char, char>) -> Vec<(u64, char, u128)> {
        let mut all = Vec::new();
        while let Some(time) = server.next_time() {
            let done = server.pop(time, char::clone).unwrap();
            let millis = time.as_nanos() / 1_000_000;
            all.push((millis, done.item, done.waited.as_millis()));
        }
        all
    }

    #[test]
    fn is_full_later_if_few_are_there() {
        let time = Duration::from_millis(100);
        assert_eq!(Busy::ONCE.full_after(time), time);
        let of = |parts| Busy::new(NonZeroU32::new(parts).unwrap()).full_after(time);
        assert_eq!(of(1_000), Duration::from_secs(1));
        assert_eq!(of(5_000).as_millis(), 447);
    }

    #[test]
    fn some_are_handled_at_the_same_time_and_the_others_wait() {
        let mut server = Server::new(TWO);
        for (item, takes) in [('a', 5), ('b', 2), ('c', 4), ('d', 0)] {
            server.push(at(1), (millis(takes), Busy::ONCE), item);
        }
        assert_eq!((server.waiting(), server.count()), (2, 4));
        assert_eq!(server.waits_since(), Some(at(1)));
        assert_eq!(server.pop(at(2), char::clone), None);
        let expected = [(3, 'b', 0), (6, 'a', 0), (6, 'd', 5), (7, 'c', 2)];
        let mut all = run(&mut server);
        all.sort_unstable();
        assert_eq!(all, expected);
        assert_eq!((server.waits_since(), server.count()), (None, 0));
    }

    #[test]
    fn a_change_is_for_those_that_wait() {
        let mut server = Server::new(TWO);
        for item in ['a', 'b', 'c', 'd', 'e'] {
            server.push(at(0), (millis(10), Busy::ONCE), item);
        }
        server.change(at(5), NonZeroU32::new(3).unwrap(), char::clone, |_| {
            millis(1)
        });
        let expected = [
            (6, 'c', 5),
            (7, 'd', 6),
            (8, 'e', 7),
            (10, 'a', 0),
            (10, 'b', 0),
        ];
        assert_eq!(run(&mut server), expected);

        // With fewer at a time, it ends what it has begun.
        for item in ['a', 'b', 'c'] {
            server.push(at(20), (millis(10), Busy::ONCE), item);
        }
        server.push(at(20), (millis(1), Busy::ONCE), 'd');
        server.change(at(21), NonZeroU32::MIN, char::clone, |_| millis(1));
        assert_eq!(
            run(&mut server),
            [(30, 'a', 0), (30, 'b', 0), (30, 'c', 0), (31, 'd', 10)]
        );
    }

    #[test]
    fn what_is_taken_out_makes_room() {
        let mut server = Server::new(TWO);
        for item in ['a', 'b', 'c', 'd'] {
            server.push(at(0), (millis(10), Busy::ONCE), item);
        }
        let removed = server.remove(at(3), |item| ['a', 'd'].contains(item));
        assert_eq!(removed, ['a', 'd']);
        assert_eq!(run(&mut server), [(10, 'b', 0), (13, 'c', 3)]);
    }

    /// Each stands for ten that come at the same moment. Nine of them are not there.
    #[test]
    fn it_is_as_busy_as_if_the_others_were_there() {
        let part = Busy::new(NonZeroU32::new(10_000).unwrap());
        for at_once in 1..=8 {
            let at_once = NonZeroU32::new(at_once).unwrap();
            let mut servers = [Server::new(at_once), Server::new(at_once)];
            let [few, all] = [(1, part), (10, Busy::ONCE)].map(|(each, busy)| {
                let server = &mut servers[usize::from(each > 1)];
                let phones = ('a'..='z').flat_map(|phone| iter::repeat_n(phone, each));
                phones.for_each(|phone| server.push(at(0), (millis(3), busy), phone));
                let mut first = BTreeMap::new();
                while first.len() < 26 {
                    let time = server.next_time().unwrap();
                    if let Some(done) = server.pop(time, char::clone) {
                        assert_eq!(time, at(3).after(done.waited));
                        first.entry(done.item).or_insert(done.waited);
                    }
                }
                first
            });
            assert_eq!(few.len(), 26);
            for (phone, waited) in &few {
                // When several are handled at a time, one can begin while the others would still wait.
                let real = all[phone];
                assert!(*waited <= real && real < *waited + millis(30), "{phone}");
            }
            // It stays busy with the last one.
            assert!(!servers[0].is_idle(at(3).after(few[&'z'])));
            assert!(servers[0].is_idle(at(30).after(few[&'z'])));
        }
    }

    /// Each stands for ten, which take 10 ms until a change, and 1 ms or 2 ms after it.
    #[test]
    fn a_change_is_also_for_the_others_that_are_not_there() {
        let part = Busy::new(NonZeroU32::new(10_000).unwrap());
        let mut server = Server::new(TWO);
        for item in ['a', 'b', 'c'] {
            server.push(at(0), (millis(10), part), item);
        }
        assert_eq!(server.pop(at(10), char::clone).unwrap().item, 'a');
        // One like `a` has begun, and 8 wait. All 9 like `b` do.
        assert_eq!(server.handles(at(15)), 2);
        let takes = |kind: &char| millis(if *kind == 'b' { 2 } else { 1 });
        server.change(at(15), TWO, char::clone, takes);
        assert_eq!(server.pop(at(15), char::clone).unwrap().item, 'b');
        assert_eq!(server.next_time(), Some(at(28)));
        assert_eq!(server.pop(at(28), char::clone), None);
        assert_eq!((server.waiting(), server.handles(at(28))), (0, 1));
        assert_eq!(server.pop(at(29), char::clone).unwrap().item, 'c');
        assert!(!server.is_idle(at(37)));
        assert!(server.is_idle(at(38)));
    }

    /// A place is free as soon as its own others are done, whichever place has been busy for longer.
    #[test]
    fn places_get_free_in_any_order() {
        let [tenth, half] = [10_000, 50_000].map(|it| Busy::new(NonZeroU32::new(it).unwrap()));
        let mut server = Server::new(TWO);
        server.push(at(0), (millis(10), tenth), 'a');
        server.push(at(0), (millis(20), half), 'b');
        assert_eq!(server.pop(at(10), char::clone).unwrap().item, 'a');
        assert_eq!(server.pop(at(20), char::clone).unwrap().item, 'b');
        assert_eq!(server.next_time(), Some(at(40)));
        assert!(server.is_busy(at(39)) && !server.is_busy(at(40)));
        assert_eq!(server.handles(at(40)), 1);
        assert_eq!((server.handles(at(99)), server.handles(at(100))), (1, 0));
    }

    /// Those that had to wait for longer can now be the first that leave a place.
    #[test]
    fn a_change_can_turn_the_order_of_the_others() {
        let tenth = Busy::new(NonZeroU32::new(10_000).unwrap());
        let mut server = Server::new(TWO);
        server.push(at(0), (millis(10), tenth), 'a');
        server.push(at(0), (millis(20), tenth), 'b');
        assert_eq!(server.pop(at(10), char::clone).unwrap().item, 'a');
        assert_eq!(server.pop(at(20), char::clone).unwrap().item, 'b');
        assert_eq!(server.next_time(), Some(at(100)));
        let takes = |kind: &char| millis(if *kind == 'a' { 50 } else { 1 });
        server.change(at(20), TWO, char::clone, takes);
        // 9 like `b` are left, and 8 like `a`.
        assert_eq!(server.next_time(), Some(at(29)));
        assert_eq!((server.handles(at(29)), server.handles(at(419))), (1, 1));
        assert!(server.is_idle(at(420)));
    }

    /// Whatever a step does for a moment, what has begun is not split into pieces that later each take longer.
    #[test]
    fn a_change_for_a_moment_makes_nothing_later() {
        for takes in [0, 1, 10, 50] {
            let mut server = Server::new(NonZeroU32::MIN);
            let half = Busy::new(NonZeroU32::new(50_000).unwrap());
            server.push(at(0), (millis(100), half), 'a');
            server.push(at(0), (millis(100), half), 'b');
            assert_eq!(server.pop(at(100), char::clone).unwrap().item, 'a');
            for (time, takes) in [(110, takes), (111, 100)] {
                let takes = |_: &char| millis(takes);
                server.change(at(time), NonZeroU32::MIN, char::clone, takes);
                assert_eq!(server.next_time(), Some(at(200)));
            }
        }
    }

    /// Each stands for five that take 10 ms. One has begun when those that wait need no time, until they do again.
    #[test]
    fn those_that_wait_are_still_there_after_a_moment() {
        let fifth = Busy::new(NonZeroU32::new(20_000).unwrap());
        let mut server = Server::new(NonZeroU32::MIN);
        server.push(at(0), (millis(10), fifth), 'a');
        assert_eq!(server.pop(at(10), char::clone).unwrap().item, 'a');
        server.change(at(12), NonZeroU32::MIN, char::clone, |_| Duration::ZERO);
        assert_eq!(server.next_time(), Some(at(20)));
        server.change(at(13), NonZeroU32::MIN, char::clone, |_| millis(20));
        assert_eq!(server.next_time(), Some(at(80)));
        // One that began at 20 ms goes on until 40 ms.
        server.change(at(25), NonZeroU32::MIN, char::clone, |_| Duration::ZERO);
        assert!(server.is_busy(at(39)));
        assert!(server.is_idle(at(40)));
    }

    #[test]
    fn after_a_restart_it_is_not_busy() {
        let mut server = Server::new(NonZeroU32::MIN);
        let part = Busy::new(NonZeroU32::MIN);
        server.push(at(0), (millis(1), part), 'a');
        server.push(at(0), (millis(1), part), 'b');
        assert_eq!(server.pop(at(1), char::clone).unwrap().item, 'a');
        assert_eq!(server.next_time(), Some(at(100_000)));
        assert!(server.is_busy(at(2)));
        assert_eq!(server.restart(at(2)), ['b']);
        assert!(server.is_idle(at(2)));
    }
}
