//! What waits for its time.

use alloc::{boxed::Box, collections::VecDeque, vec::Vec};

use rusty_core_node::{EventId, Time};
use rusty_core_types::collections::BTreeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// By time, then by the event that requested it.
type Key = (Time, EventId);

/// What waits, in order. Most of what a run adds is due at once and comes after everything else
/// that is, so that goes to the end of a list, and only the rest needs a map. Everything is boxed,
/// because both move their entries, and a message is large.
#[derive(Clone)]
pub(crate) struct Queue<P> {
    /// Due at the time when it was added. In order.
    soon: VecDeque<(Key, Box<P>)>,
    /// Never has a key that is in `soon`, but can have one that comes before.
    later: BTreeMap<Key, Box<P>>,
}

impl<P> Queue<P> {
    pub(crate) const fn new() -> Self {
        Self {
            soon: VecDeque::new(),
            later: BTreeMap::new(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.soon.len() + self.later.len()
    }

    /// When the first is due.
    pub(crate) fn next_time(&self) -> Option<Time> {
        let soon = self.soon.front().map(|&(key, _)| key);
        let later = self.later.first_key_value().map(|(&key, _)| key);
        soon.into_iter().chain(later).min().map(|(time, _)| time)
    }

    /// In no particular order.
    pub(crate) fn values(&self) -> impl Iterator<Item = &P> {
        let soon = self.soon.iter().map(|(_, value)| &**value);
        soon.chain(self.later.values().map(|value| &**value))
    }

    /// Adds something, or replaces what has the same key.
    pub(crate) fn insert(&mut self, now: Time, key: Key, value: P) {
        let value = Box::new(value);
        match self.find(&key) {
            Ok(index) => self.soon[index].1 = value,
            Err(index) if key.0 == now && index == self.soon.len() && !self.is_later(&key) => {
                self.soon.push_back((key, value));
            }
            Err(_) => {
                self.later.insert(key, value);
            }
        }
    }

    pub(crate) fn contains(&self, key: &Key) -> bool {
        self.find(key).is_ok() || self.is_later(key)
    }

    pub(crate) fn pop_first(&mut self) -> Option<(Key, P)> {
        let later = self.later.first_key_value().map(|(&key, _)| key);
        let is_soon = |(soon, _): &(Key, _)| later.is_none_or(|later| *soon < later);
        let (key, value) = if self.soon.front().is_some_and(is_soon) {
            self.soon.pop_front()
        } else {
            self.later.pop_first()
        }?;
        Some((key, *value))
    }

    /// Takes out what has this key, if `is_it` agrees.
    pub(crate) fn remove_if(&mut self, key: &Key, is_it: impl FnOnce(&P) -> bool) -> Option<P> {
        let removed = if let Ok(index) = self.find(key) {
            if is_it(&self.soon[index].1) {
                self.soon.remove(index).map(|(_, value)| value)
            } else {
                None
            }
        } else if self.later.get(key).is_some_and(|value| is_it(value)) {
            self.later.remove(key)
        } else {
            None
        };
        removed.map(|value| *value)
    }

    /// Takes out everything of this kind, in order.
    pub(crate) fn extract_if(&mut self, mut is_it: impl FnMut(&P) -> bool) -> Vec<(Key, P)> {
        let later = self.later.extract_if(.., |_, value| is_it(value));
        let mut extracted: Vec<_> = later.collect();
        for entry in core::mem::take(&mut self.soon) {
            if is_it(&entry.1) {
                extracted.push(entry);
            } else {
                self.soon.push_back(entry);
            }
        }
        extracted.sort_unstable_by_key(|&(key, _)| key);
        extracted
            .into_iter()
            .map(|(key, value)| (key, *value))
            .collect()
    }

    /// Where it is in `soon`, or where it would be.
    fn find(&self, key: &Key) -> Result<usize, usize> {
        match self.soon.back() {
            Some((last, _)) if key <= last => self.soon.binary_search_by_key(key, |&(key, _)| key),
            _ => Err(self.soon.len()),
        }
    }

    /// Whether it is in `later`. Mostly, nothing there comes before it, which is quick to see.
    fn is_later(&self, key: &Key) -> bool {
        let first = self.later.first_key_value();
        first.is_some_and(|(first, _)| first <= key) && self.later.contains_key(key)
    }
}

/// As a list of pairs in order, so where each is makes no difference.
impl<P: Serialize> Serialize for Queue<P> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let soon = self.soon.iter().map(|(key, value)| (key, value));
        let mut all: Vec<_> = soon.chain(&self.later).collect();
        all.sort_unstable_by_key(|&(key, _)| key);
        serializer.collect_seq(all)
    }
}

impl<'de, P: Deserialize<'de>> Deserialize<'de> for Queue<P> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let later = Vec::deserialize(deserializer)?.into_iter().collect();
        let soon = VecDeque::new();
        Ok(Self { soon, later })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Does the same with the queue and with a plain map, in a run of random steps.
    #[test]
    fn does_what_a_map_does() {
        let mut queue = Queue::new();
        let mut map = BTreeMap::new();
        let mut ids = EventId::default();
        let ids: Vec<_> = (0..40).map(|_| ids.take_next()).collect();
        let mut random = 1_u32;
        let mut below = |bound: u32| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (random >> 8) % bound
        };
        let (mut now, mut popped, mut soon) = (0, 0, 0);
        for step in 0..100_000_u32 {
            let time = Time::from_nanos(now + u64::from(below(3).saturating_sub(1)));
            let key = (time, ids[below(40) as usize]);
            match below(12) {
                0..5 => {
                    assert_eq!(queue.contains(&key), map.contains_key(&key));
                    queue.insert(Time::from_nanos(now), key, step);
                    map.insert(key, step);
                }
                5..10 => {
                    let first = map.pop_first();
                    assert_eq!(queue.pop_first(), first);
                    if let Some(((time, _), _)) = first {
                        now = time.as_nanos();
                        popped += 1;
                    }
                }
                10 => {
                    let is_even = |value: &u32| value.is_multiple_of(2);
                    let removed = map.get(&key).copied().filter(is_even);
                    if removed.is_some() {
                        map.remove(&key);
                    }
                    assert_eq!(queue.remove_if(&key, is_even), removed);
                }
                _ if step.is_multiple_of(5) => {
                    let is_it = |value: &u32| value.is_multiple_of(3);
                    let taken: Vec<_> = map.extract_if(.., |_, value| is_it(value)).collect();
                    assert_eq!(queue.extract_if(is_it), taken);
                }
                _ => {}
            }
            soon += queue.soon.len();
            assert_eq!(queue.len(), map.len());
            assert_eq!(queue.next_time(), map.keys().next().map(|&(time, _)| time));
            let mut values: Vec<_> = queue.values().copied().collect();
            values.sort_unstable();
            let mut expected: Vec<_> = map.values().copied().collect();
            expected.sort_unstable();
            assert_eq!(values, expected);
        }
        assert!(popped > 10_000 && soon > 10_000, "{popped} {soon}");
    }

    #[test]
    fn is_saved_in_order() {
        let mut ids = EventId::default();
        let ids: Vec<_> = (0..4).map(|_| ids.take_next()).collect();
        let [now, then] = [5, 6].map(Time::from_nanos);
        let mut queue = Queue::new();
        for (value, key) in [(now, ids[2]), (now, ids[1]), (then, ids[0]), (now, ids[3])]
            .into_iter()
            .enumerate()
        {
            queue.insert(now, key, value);
        }
        // What is due later would only keep others out of the list.
        assert!(queue.soon.iter().all(|((time, _), _)| *time == now));
        let saved = serde_json::to_string(&queue).unwrap();
        let read: Queue<usize> = serde_json::from_str(&saved).unwrap();
        assert_eq!(serde_json::to_string(&read).unwrap(), saved);
        let mut read = read;
        let order = core::iter::from_fn(|| read.pop_first().map(|(_, value)| value));
        assert_eq!(order.collect::<Vec<_>>(), [1, 0, 3, 2]);
    }
}
