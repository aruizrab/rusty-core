//! A function that needs time for each message.

use alloc::{collections::VecDeque, vec::Vec};
use core::{num::NonZeroU32, time::Duration};

use rusty_core_node::Time;
use serde::{Deserialize, Serialize};

/// Handles some messages at the same time, each for a time of its own. The others wait, and go on in the order in
/// which they came.
///
/// Whoever holds it calls [`Server::pop`] at each [`Server::next_time`], before anything else that happens at a later
/// time. No call may name an earlier time than the one before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server<T> {
    at_once: NonZeroU32,
    /// What it handles, and when it is done with it, in this order.
    handled: VecDeque<(Time, Item<T>)>,
    waiting: VecDeque<Item<T>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Item<T> {
    since: Time,
    /// When it began to be handled, or `since` if that is still to come.
    begin: Time,
    takes: Duration,
    content: T,
}

/// Something that is handled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done<T> {
    /// For how long it waited before.
    pub waited: Duration,
    /// What it is.
    pub item: T,
}

impl<T> Server<T> {
    /// One that has nothing to do and handles so many at the same time.
    #[must_use]
    pub const fn new(at_once: NonZeroU32) -> Self {
        Self {
            at_once,
            handled: VecDeque::new(),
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

    /// How many it handles at the same time at most.
    #[must_use]
    pub const fn at_once(&self) -> NonZeroU32 {
        self.at_once
    }

    /// Whether the next one has to wait.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.handled.len() >= usize::try_from(self.at_once.get()).unwrap_or(usize::MAX)
    }

    /// Puts something behind all that wait. It takes so long to handle.
    pub fn push(&mut self, now: Time, takes: Duration, item: T) {
        self.waiting.push_back(Item {
            since: now,
            begin: now,
            takes,
            content: item,
        });
        self.go_on(now);
    }

    /// When it is done with the next one.
    #[must_use]
    pub fn next_time(&self) -> Option<Time> {
        self.handled.front().map(|&(end, _)| end)
    }

    /// Takes the next one that is handled by now.
    pub fn pop(&mut self, now: Time) -> Option<Done<T>> {
        let (end, item) = self.handled.pop_front_if(|(end, _)| *end <= now)?;
        self.go_on(end);
        Some(Done {
            waited: item.begin.since(item.since),
            item: item.content,
        })
    }

    /// Changes how many it handles at the same time, and how long those take that still wait. It ends what it has
    /// begun as before.
    pub fn change(&mut self, now: Time, at_once: NonZeroU32, takes: impl Fn(&T) -> Duration) {
        self.at_once = at_once;
        for item in &mut self.waiting {
            item.takes = takes(&item.content);
        }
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

    /// Begins with the next ones, as many as it can.
    fn go_on(&mut self, now: Time) {
        while !self.is_busy()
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
    use std::vec::Vec;

    use super::*;

    const TWO: NonZeroU32 = NonZeroU32::new(2).unwrap();

    const fn millis(number: u64) -> Duration {
        Duration::from_millis(number)
    }

    fn at(number: u64) -> Time {
        Time::ZERO.after(millis(number))
    }

    /// What is done, when, and how long it waited, in milliseconds.
    fn run(server: &mut Server<char>) -> Vec<(u64, char, u128)> {
        let mut all = Vec::new();
        while let Some(time) = server.next_time() {
            let done = server.pop(time).unwrap();
            let millis = time.as_nanos() / 1_000_000;
            all.push((millis, done.item, done.waited.as_millis()));
        }
        all
    }

    #[test]
    fn some_are_handled_at_the_same_time_and_the_others_wait() {
        let mut server = Server::new(TWO);
        for (item, takes) in [('a', 5), ('b', 2), ('c', 4), ('d', 0)] {
            server.push(at(1), millis(takes), item);
        }
        assert_eq!((server.waiting(), server.count()), (2, 4));
        assert_eq!(server.waits_since(), Some(at(1)));
        assert_eq!(server.pop(at(2)), None);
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
            server.push(at(0), millis(10), item);
        }
        server.change(at(5), NonZeroU32::new(3).unwrap(), |_| millis(1));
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
            server.push(at(20), millis(10), item);
        }
        server.push(at(20), millis(1), 'd');
        server.change(at(21), NonZeroU32::MIN, |_| millis(1));
        assert_eq!(
            run(&mut server),
            [(30, 'a', 0), (30, 'b', 0), (30, 'c', 0), (31, 'd', 10)]
        );
    }

    #[test]
    fn what_is_taken_out_makes_room() {
        let mut server = Server::new(TWO);
        for item in ['a', 'b', 'c', 'd'] {
            server.push(at(0), millis(10), item);
        }
        let removed = server.remove(at(3), |item| ['a', 'd'].contains(item));
        assert_eq!(removed, ['a', 'd']);
        assert_eq!(run(&mut server), [(10, 'b', 0), (13, 'c', 3)]);
    }
}
