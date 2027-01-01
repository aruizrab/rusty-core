//! See [`BTreeMap`]. Has the same names as `alloc::collections::btree_map`.

use alloc::{
    boxed::Box,
    vec::{self, Vec},
};
use core::{
    borrow::Borrow,
    fmt,
    hash::{Hash, Hasher},
    marker::PhantomData,
    mem,
    ops::{Bound, Index, RangeBounds},
    slice,
};

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{MapAccess, Visitor},
};

/// An ordered map, for the whole project instead of the one in `alloc`.
///
/// It does what that does, with the same names, and is a B-tree of only two levels: an index, and parts with the
/// entries. The compiler writes the code of a map once for each pair of types, and there are about 150. The code of
/// `alloc` took a quarter of the core that everybody downloads who opens it in a browser. This is a third as long. It
/// also needs less memory: a map with up to four entries has room only for them, and one whose keys come in order gets
/// full parts. When entries leave, at least a quarter of the room stays in use. Only up to three free places may stay,
/// also in an empty map.
///
/// To add an entry may move the index too, which has a step for each 16 to 64 entries. That
/// is little up to some million entries, because the computer moves them all at once.
#[derive(Clone)]
pub struct BTreeMap<K, V> {
    /// The first entries, sorted, and at most [`Self::MOST`]. Only an empty map has none here, so
    /// that a small one needs a single piece of memory.
    first: Vec<(K, V)>,
    /// What comes after them. In a box, because many small maps are moved around.
    more: Option<Box<More<K, V>>>,
}

/// The entries of a [`BTreeMap`] after the first ones.
#[derive(Clone)]
struct More<K, V> {
    /// For each part a key that is not larger than its keys, but larger than all before. Next to
    /// each other they are found much faster than in their parts, which are all over the memory.
    heads: Vec<K>,
    /// Sorted, none empty but for those that are gone, and each with at most [`BTreeMap::MOST`] entries.
    parts: Vec<Vec<(K, V)>>,
    /// How many of the first parts are empty, because somebody took all that was in them. Their
    /// heads stay sorted, but keys that came later can be smaller.
    gone: usize,
    /// How many entries they have.
    len: usize,
}

type Place = (usize, usize);

/// Gives most of the free room back once much is free. Otherwise a map that was large keeps its memory.
fn shrink<T>(entries: &mut Vec<T>) {
    if entries.len() < entries.capacity() / 4 {
        entries.shrink_to(entries.len() * 2);
    }
}

impl<K, V> More<K, V> {
    /// The parts that are still there.
    fn parts(&self) -> &[Vec<(K, V)>] {
        &self.parts[self.gone..]
    }

    /// The parts that are still there, to change them.
    fn parts_mut(&mut self) -> &mut [Vec<(K, V)>] {
        &mut self.parts[self.gone..]
    }

    /// Takes out a part.
    fn remove(&mut self, part: usize) -> Vec<(K, V)> {
        if part > 0 {
            self.heads.remove(self.gone + part);
            let removed = self.parts.remove(self.gone + part);
            shrink(&mut self.heads);
            shrink(&mut self.parts);
            return removed;
        }
        // Otherwise a long queue, from which somebody takes one entry after the other, moves all of its index
        // again and again.
        let first = mem::take(&mut self.parts[self.gone]);
        self.gone += 1;
        if self.gone > self.parts.len() / 2 {
            self.forget_gone();
        }
        first
    }

    /// Makes the index as short as it can be.
    fn forget_gone(&mut self) {
        self.heads.drain(..self.gone);
        self.parts.drain(..self.gone);
        shrink(&mut self.heads);
        shrink(&mut self.parts);
        self.gone = 0;
    }
}

impl<K, V> BTreeMap<K, V> {
    /// How many entries a part has at most.
    const MOST: usize = {
        let size = mem::size_of::<(K, V)>();
        if size <= 32 {
            64
        } else if size <= 128 {
            32
        } else {
            16
        }
    };

    /// Two parts next to each other never both have fewer than this.
    const FEW: usize = Self::MOST / 4;

    /// An empty map.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            first: Vec::new(),
            more: None,
        }
    }

    /// The number of entries.
    #[must_use]
    pub const fn len(&self) -> usize {
        match &self.more {
            None => self.first.len(),
            Some(more) => self.first.len() + more.len,
        }
    }

    /// Whether it has no entry.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.first.is_empty()
    }

    /// Removes everything.
    pub fn clear(&mut self) {
        *self = Self::new();
    }

    /// All entries, in order.
    #[must_use]
    pub fn iter(&self) -> Iter<'_, K, V> {
        Iter(Walk {
            front: self.first.iter(),
            rest: self.rest().iter(),
            back: [].iter(),
            len: self.len(),
        })
    }

    /// All entries, in order, to change the values.
    pub fn iter_mut(&mut self) -> IterMut<'_, K, V> {
        let len = self.len();
        let rest = self
            .more
            .as_mut()
            .map_or(&mut [][..], |more| more.parts_mut());
        IterMut(Walk {
            front: self.first.iter_mut(),
            rest: rest.iter_mut(),
            back: [].iter_mut(),
            len,
        })
    }

    /// All keys, in order.
    #[must_use]
    pub fn keys(&self) -> Keys<'_, K, V> {
        Keys(self.iter())
    }

    /// All values, in the order of their keys.
    #[must_use]
    pub fn values(&self) -> Values<'_, K, V> {
        Values(self.iter())
    }

    /// All values, in the order of their keys, to change them.
    pub fn values_mut(&mut self) -> ValuesMut<'_, K, V> {
        ValuesMut(self.iter_mut())
    }

    /// All keys, in order.
    pub fn into_keys(self) -> impl DoubleEndedIterator<Item = K> + ExactSizeIterator {
        self.into_iter().map(|(key, _)| key)
    }

    /// All values, in the order of their keys.
    pub fn into_values(self) -> impl DoubleEndedIterator<Item = V> + ExactSizeIterator {
        self.into_iter().map(|(_, value)| value)
    }

    /// The first entry.
    #[must_use]
    pub fn first_key_value(&self) -> Option<(&K, &V)> {
        self.iter().next()
    }

    /// The last entry.
    #[must_use]
    pub fn last_key_value(&self) -> Option<(&K, &V)> {
        self.iter().next_back()
    }

    /// Removes the first entry.
    pub fn pop_first(&mut self) -> Option<(K, V)> {
        (!self.is_empty()).then(|| self.take((0, 0)).0)
    }

    /// Keeps the entries for which this returns true.
    pub fn retain(&mut self, mut keep: impl FnMut(&K, &mut V) -> bool) {
        self.first.retain_mut(|(key, value)| keep(key, value));
        shrink(&mut self.first);
        if let Some(more) = &mut self.more {
            let heads = mem::take(&mut more.heads).into_iter().skip(more.gone);
            let parts = mem::take(&mut more.parts).into_iter().skip(more.gone);
            (more.gone, more.len) = (0, 0);
            for (head, mut part) in heads.zip(parts) {
                part.retain_mut(|(key, value)| keep(key, value));
                more.len += part.len();
                match more.parts.last_mut() {
                    _ if part.is_empty() => {}
                    Some(last) if last.len().max(part.len()) < Self::FEW => last.append(&mut part),
                    _ => {
                        shrink(&mut part);
                        more.heads.push(head);
                        more.parts.push(part);
                    }
                }
            }
            self.fill_first();
            self.join(0);
        }
    }

    /// The parts after the first.
    #[inline]
    fn rest(&self) -> &[Vec<(K, V)>] {
        self.more.as_ref().map_or(&[], |more| more.parts())
    }

    /// One of the parts. 0 is the first.
    #[inline]
    fn part(&self, part: usize) -> &Vec<(K, V)> {
        match (part.checked_sub(1), &self.more) {
            (Some(part), Some(more)) => &more.parts[more.gone + part],
            _ => &self.first,
        }
    }

    /// One of the parts, to change it.
    #[inline]
    fn part_mut(&mut self, part: usize) -> &mut Vec<(K, V)> {
        match (part.checked_sub(1), &mut self.more) {
            (Some(part), Some(more)) => &mut more.parts[more.gone + part],
            _ => &mut self.first,
        }
    }

    /// The next part becomes the first if that is empty.
    fn fill_first(&mut self) {
        if let Some(more) = &mut self.more
            && self.first.is_empty()
            && !more.parts().is_empty()
        {
            self.first = more.remove(0);
            more.len -= self.first.len();
        }
    }

    /// Takes out an entry that exists. Also returns the place of the next one, which is after the
    /// end of its part if that has no other.
    fn take(&mut self, (part, at): Place) -> ((K, V), Place) {
        let entries = self.part_mut(part);
        let entry = entries.remove(at);
        let left = entries.len();
        shrink(entries);
        if part > 0
            && let Some(more) = &mut self.more
        {
            more.len -= 1;
            if left == 0 {
                more.remove(part - 1);
            }
        }
        self.fill_first();
        let mut place = (part, at);
        if left < Self::FEW {
            self.join(part);
            if part > 0 {
                let before = self.part(part - 1).len();
                if self.join(part - 1) {
                    place = (part - 1, before + at);
                }
            }
        }
        (entry, place)
    }

    /// Joins a part with the next one if both have few entries. Returns whether it did.
    ///
    /// Otherwise a map that shrinks keeps many parts with few entries.
    fn join(&mut self, part: usize) -> bool {
        let Some(more) = &mut self.more else {
            return false;
        };
        let few = |part: Option<&Vec<_>>| part.is_some_and(|part| part.len() < Self::FEW);
        let first = part.checked_sub(1);
        let one = first.map_or(Some(&self.first), |first| more.parts().get(first));
        if !few(one) || !few(more.parts().get(part)) {
            return false;
        }
        let mut next = more.remove(part);
        if let Some(first) = first {
            more.parts_mut()[first].append(&mut next);
        } else {
            more.len -= next.len();
            self.first.append(&mut next);
        }
        true
    }

    /// Puts an entry where it belongs.
    fn put(&mut self, (mut part, mut at): Place, entry: (K, V)) -> Place
    where
        K: Clone,
    {
        let is_last = part == self.rest().len();
        let mut entries = self.part_mut(part);
        if entries.len() >= Self::MOST {
            // Whoever adds one key after the other gets full parts.
            let is_end = is_last && at == entries.len();
            let half = if is_end { at } else { entries.len() / 2 };
            let mut other = entries.split_off(half);
            let head = other.first().map_or(&entry.0, |(key, _)| key).clone();
            if is_end {
                // It gets more soon. With room for one at a time, a queue of a million entries takes 40% longer.
                other.reserve_exact(4);
            }
            let moved = other.len();
            let more = self.more.get_or_insert_with(|| {
                Box::new(More {
                    heads: Vec::new(),
                    parts: Vec::new(),
                    gone: 0,
                    len: 0,
                })
            });
            if part == 0 {
                more.len += moved;
                // The new head can be smaller than those of parts that are gone.
                more.forget_gone();
            }
            more.heads.insert(more.gone + part, head);
            more.parts.insert(more.gone + part, other);
            if at > half || is_end {
                (part, at) = (part + 1, at - half);
            }
        }
        if part > 0
            && let Some(more) = &mut self.more
        {
            more.len += 1;
        }
        entries = self.part_mut(part);
        if entries.len() < 4 {
            // Otherwise a vector reserves room for four at once.
            entries.reserve_exact(1);
        }
        entries.insert(at, entry);
        (part, at)
    }
}

impl<K: Ord, V> BTreeMap<K, V> {
    /// The part to which a key belongs, its number, and where in it the key is or belongs.
    #[inline]
    fn search<Q: Ord + ?Sized>(&self, key: &Q) -> (&[(K, V)], usize, Result<usize, usize>)
    where
        K: Borrow<Q>,
    {
        let (mut part, mut entries) = (0, &self.first);
        if let Some(more) = &self.more {
            // Parts that are gone still have their place in the index, before all others.
            let found = more.heads.partition_point(|head| head.borrow() <= key);
            if found > more.gone {
                (part, entries) = (found - more.gone, &more.parts[found - 1]);
            }
        }
        let at = entries.binary_search_by(|(other, _)| other.borrow().cmp(key));
        (entries, part, at)
    }

    /// Where a key is, or where it belongs.
    fn find<Q: Ord + ?Sized>(&self, key: &Q) -> Result<Place, Place>
    where
        K: Borrow<Q>,
    {
        match self.search(key) {
            (_, part, Ok(at)) => Ok((part, at)),
            (_, part, Err(at)) => Err((part, at)),
        }
    }

    /// The value of a key.
    #[must_use]
    pub fn get<Q: Ord + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        self.get_key_value(key).map(|(_, value)| value)
    }

    /// The entry of a key.
    #[must_use]
    pub fn get_key_value<Q: Ord + ?Sized>(&self, key: &Q) -> Option<(&K, &V)>
    where
        K: Borrow<Q>,
    {
        let (entries, _, at) = self.search(key);
        entries.get(at.ok()?).map(|(key, value)| (key, value))
    }

    /// The value of a key, to change it.
    #[inline]
    #[must_use]
    pub fn get_mut<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
    {
        let (part, at) = self.find(key).ok()?;
        Some(&mut self.part_mut(part)[at].1)
    }

    /// Whether it has this key.
    #[inline]
    #[must_use]
    pub fn contains_key<Q: Ord + ?Sized>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        self.get_key_value(key).is_some()
    }

    /// Adds an entry, and returns the value that the key had before.
    pub fn insert(&mut self, key: K, value: V) -> Option<V>
    where
        K: Clone,
    {
        match self.find(&key) {
            Ok((part, at)) => Some(mem::replace(&mut self.part_mut(part)[at].1, value)),
            Err(place) => {
                self.put(place, (key, value));
                None
            }
        }
    }

    /// Removes an entry, and returns its value.
    pub fn remove<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
    {
        self.remove_entry(key).map(|(_, value)| value)
    }

    /// Removes an entry, and returns it.
    pub fn remove_entry<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<(K, V)>
    where
        K: Borrow<Q>,
    {
        let place = self.find(key).ok()?;
        Some(self.take(place).0)
    }

    /// The place of a key, to look at it and to change it.
    pub fn entry(&mut self, key: K) -> Entry<'_, K, V> {
        match self.find(&key) {
            Ok(place) => Entry::Occupied(OccupiedEntry { map: self, place }),
            Err(place) => Entry::Vacant(VacantEntry {
                map: self,
                place,
                key,
            }),
        }
    }

    /// The first entry, to look at it and to change it.
    pub fn first_entry(&mut self) -> Option<OccupiedEntry<'_, K, V>> {
        (!self.is_empty()).then_some(OccupiedEntry {
            map: self,
            place: (0, 0),
        })
    }

    /// Where a range begins and ends.
    fn bounds<Q: Ord + ?Sized>(&self, range: &impl RangeBounds<Q>) -> (Place, Place)
    where
        K: Borrow<Q>,
    {
        let before = |key: &Q| self.find(key).unwrap_or_else(|place| place);
        let after = |key: &Q| match self.find(key) {
            Ok((part, at)) => (part, at + 1),
            Err(place) => place,
        };
        let start = match range.start_bound() {
            Bound::Included(key) => before(key),
            Bound::Excluded(key) => after(key),
            Bound::Unbounded => (0, 0),
        };
        let end = match range.end_bound() {
            Bound::Included(key) => after(key),
            Bound::Excluded(key) => before(key),
            Bound::Unbounded => (self.rest().len(), usize::MAX),
        };
        (start, end.max(start))
    }

    /// The entries of a range of keys, in order.
    pub fn range<Q: Ord + ?Sized>(&self, range: impl RangeBounds<Q>) -> Range<'_, K, V>
    where
        K: Borrow<Q>,
    {
        let (start, end) = self.bounds(&range);
        let slice = |part: usize, from: usize, to: usize| {
            let part = self.part(part);
            part[from..to.min(part.len())].iter()
        };
        let (front, rest, back) = if start.0 == end.0 {
            (slice(start.0, start.1, end.1), &[][..], [].iter())
        } else {
            let rest = &self.rest()[start.0..end.0 - 1];
            (
                slice(start.0, start.1, usize::MAX),
                rest,
                slice(end.0, 0, end.1),
            )
        };
        Range(Iter(Walk {
            front,
            rest: rest.iter(),
            back,
            len: usize::MAX,
        }))
    }

    /// The entries of a range of keys, in order, to change the values.
    pub fn range_mut<Q: Ord + ?Sized>(
        &mut self,
        range: impl RangeBounds<Q>,
    ) -> impl Iterator<Item = (&K, &mut V)>
    where
        K: Borrow<Q>,
    {
        let (start, end) = self.bounds(&range);
        let rest = self
            .more
            .as_mut()
            .map_or(&mut [][..], |more| more.parts_mut());
        let parts = core::iter::once(&mut self.first).chain(rest);
        let parts = parts.enumerate().take(end.0 + 1).skip(start.0);
        parts.flat_map(move |(part, entries)| {
            let from = if part == start.0 { start.1 } else { 0 };
            let to = if part == end.0 { end.1 } else { usize::MAX };
            let to = to.min(entries.len());
            entries[from..to]
                .iter_mut()
                .map(|(key, value)| (&*key, value))
        })
    }

    /// Takes out the entries of a range for which this returns true.
    pub fn extract_if<'a>(
        &'a mut self,
        range: impl RangeBounds<K>,
        mut is_it: impl FnMut(&K, &mut V) -> bool + 'a,
    ) -> impl Iterator<Item = (K, V)> + 'a {
        let (mut place, _) = self.bounds(&range);
        let mut left = self.range(range).count();
        core::iter::from_fn(move || {
            while left > 0 {
                left -= 1;
                while place.1 >= self.part(place.0).len() {
                    place = (place.0 + 1, 0);
                }
                let (key, value) = &mut self.part_mut(place.0)[place.1];
                if is_it(key, value) {
                    let entry;
                    (entry, place) = self.take(place);
                    return Some(entry);
                }
                place.1 += 1;
            }
            None
        })
    }

    /// Takes out all entries from this key on.
    #[must_use]
    pub fn split_off<Q: Ord + ?Sized>(&mut self, key: &Q) -> Self
    where
        K: Borrow<Q>,
    {
        let (part, at) = self.find(key).unwrap_or_else(|place| place);
        let entries = self.part_mut(part);
        let mut other = Self {
            first: entries.split_off(at),
            more: None,
        };
        shrink(entries);
        if let Some(more) = &mut self.more {
            more.forget_gone();
            let heads = more.heads.split_off(part);
            let parts = more.parts.split_off(part);
            if at == 0 && part > 0 {
                more.heads.pop();
                more.parts.pop();
            }
            let count = |parts: &[Vec<_>]| parts.iter().map(Vec::len).sum();
            more.len = count(&more.parts);
            let len = count(&parts);
            other.more = Some(Box::new(More {
                heads,
                parts,
                gone: 0,
                len,
            }));
            other.fill_first();
            other.join(0);
            shrink(&mut more.heads);
            shrink(&mut more.parts);
            if let Some(before) = part.checked_sub(1) {
                self.join(before);
            }
        }
        other
    }
}

/// The place of a key in a [`BTreeMap`].
pub enum Entry<'a, K, V> {
    /// It has the key.
    Occupied(OccupiedEntry<'a, K, V>),
    /// It does not.
    Vacant(VacantEntry<'a, K, V>),
}

/// The place of a key that the [`BTreeMap`] has.
pub struct OccupiedEntry<'a, K, V> {
    map: &'a mut BTreeMap<K, V>,
    place: Place,
}

/// The place of a key that the [`BTreeMap`] does not have.
pub struct VacantEntry<'a, K, V> {
    map: &'a mut BTreeMap<K, V>,
    place: Place,
    key: K,
}

impl<'a, K: Clone, V> Entry<'a, K, V> {
    /// The value, or this one if there is none.
    pub fn or_insert(self, value: V) -> &'a mut V {
        self.or_insert_with(|| value)
    }

    /// The value, or what this returns if there is none.
    pub fn or_insert_with(self, value: impl FnOnce() -> V) -> &'a mut V {
        match self {
            Self::Occupied(entry) => entry.into_mut(),
            Self::Vacant(entry) => entry.insert(value()),
        }
    }

    /// The value, or what this returns for the key if there is none.
    pub fn or_insert_with_key(self, value: impl FnOnce(&K) -> V) -> &'a mut V {
        match self {
            Self::Occupied(entry) => entry.into_mut(),
            Self::Vacant(entry) => {
                let value = value(&entry.key);
                entry.insert(value)
            }
        }
    }

    /// The value, or the default one if there is none.
    pub fn or_default(self) -> &'a mut V
    where
        V: Default,
    {
        self.or_insert_with(V::default)
    }

    /// Sets the value, and returns its place.
    pub fn insert_entry(self, value: V) -> OccupiedEntry<'a, K, V> {
        match self {
            Self::Occupied(mut entry) => {
                entry.insert(value);
                entry
            }
            Self::Vacant(entry) => entry.insert_entry(value),
        }
    }

    /// The key.
    #[must_use]
    pub fn key(&self) -> &K {
        match self {
            Self::Occupied(entry) => entry.key(),
            Self::Vacant(entry) => &entry.key,
        }
    }
}

impl<'a, K, V> OccupiedEntry<'a, K, V> {
    /// The key.
    #[must_use]
    pub fn key(&self) -> &K {
        &self.map.part(self.place.0)[self.place.1].0
    }

    /// The value.
    #[must_use]
    pub fn get(&self) -> &V {
        &self.map.part(self.place.0)[self.place.1].1
    }

    /// The value, to change it.
    pub fn get_mut(&mut self) -> &mut V {
        &mut self.map.part_mut(self.place.0)[self.place.1].1
    }

    /// The value, to change it.
    #[must_use]
    pub fn into_mut(self) -> &'a mut V {
        &mut self.map.part_mut(self.place.0)[self.place.1].1
    }

    /// Replaces the value, and returns the old one.
    pub fn insert(&mut self, value: V) -> V {
        mem::replace(self.get_mut(), value)
    }

    /// Removes the entry, and returns its value.
    #[expect(clippy::must_use_candidate, reason = "often nobody needs the value")]
    pub fn remove(self) -> V {
        self.remove_entry().1
    }

    /// Removes the entry, and returns it.
    #[expect(clippy::must_use_candidate, reason = "often nobody needs the entry")]
    pub fn remove_entry(self) -> (K, V) {
        self.map.take(self.place).0
    }
}

impl<'a, K: Clone, V> VacantEntry<'a, K, V> {
    /// The key.
    #[must_use]
    pub const fn key(&self) -> &K {
        &self.key
    }

    /// Adds the entry.
    pub fn insert(self, value: V) -> &'a mut V {
        self.insert_entry(value).into_mut()
    }

    /// Adds the entry, and returns its place.
    pub fn insert_entry(self, value: V) -> OccupiedEntry<'a, K, V> {
        let place = self.map.put(self.place, (self.key, value));
        OccupiedEntry {
            map: self.map,
            place,
        }
    }
}

/// Goes through parts of a map from both ends.
#[derive(Clone)]
struct Walk<P, I> {
    front: I,
    rest: P,
    back: I,
    len: usize,
}

impl<P, I> Iterator for Walk<P, I>
where
    P: Iterator<Item: IntoIterator<IntoIter = I, Item = I::Item>>,
    I: Iterator,
{
    type Item = I::Item;

    #[inline]
    fn next(&mut self) -> Option<I::Item> {
        loop {
            if let Some(entry) = self.front.next() {
                self.len -= 1;
                return Some(entry);
            }
            let Some(part) = self.rest.next() else {
                self.len = self.len.saturating_sub(1);
                return self.back.next();
            };
            self.front = part.into_iter();
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.len, Some(self.len))
    }
}

impl<P, I> DoubleEndedIterator for Walk<P, I>
where
    P: DoubleEndedIterator<Item: IntoIterator<IntoIter = I, Item = I::Item>>,
    I: DoubleEndedIterator,
{
    #[inline]
    fn next_back(&mut self) -> Option<I::Item> {
        loop {
            if let Some(entry) = self.back.next_back() {
                self.len -= 1;
                return Some(entry);
            }
            let Some(part) = self.rest.next_back() else {
                self.len = self.len.saturating_sub(1);
                return self.front.next_back();
            };
            self.back = part.into_iter();
        }
    }
}

macro_rules! iterator {
    ($(#[$doc:meta])* $name:ident<$($life:lifetime)?>($inner:ty), $item:ty, $entry:pat => $out:expr $(, $more:item)*) => {
        $(#[$doc])*
        pub struct $name<$($life,)? K, V>($inner);

        impl<$($life,)? K, V> Iterator for $name<$($life,)? K, V> {
            type Item = $item;

            #[inline]
            fn next(&mut self) -> Option<$item> {
                self.0.next().map(|$entry| $out)
            }

            fn size_hint(&self) -> (usize, Option<usize>) {
                self.0.size_hint()
            }

            fn last(mut self) -> Option<$item> {
                self.next_back()
            }
            $($more)*
        }

        impl<$($life,)? K, V> DoubleEndedIterator for $name<$($life,)? K, V> {
            #[inline]
            fn next_back(&mut self) -> Option<$item> {
                self.0.next_back().map(|$entry| $out)
            }
        }
    };
}

type Part<K, V> = Vec<(K, V)>;

iterator!(
    /// The entries of a [`BTreeMap`].
    Iter<'a>(Walk<slice::Iter<'a, Part<K, V>>, slice::Iter<'a, (K, V)>>),
    (&'a K, &'a V), (key, value) => (key, value)
);
iterator!(
    /// The entries of a [`BTreeMap`], to change the values.
    IterMut<'a>(Walk<slice::IterMut<'a, Part<K, V>>, slice::IterMut<'a, (K, V)>>),
    (&'a K, &'a mut V), (key, value) => (&*key, value)
);
iterator!(
    /// The entries of a [`BTreeMap`] that is taken apart.
    IntoIter<>(Walk<vec::IntoIter<Part<K, V>>, vec::IntoIter<(K, V)>>),
    (K, V), entry => entry
);
iterator!(
    /// The keys of a [`BTreeMap`].
    Keys<'a>(Iter<'a, K, V>), &'a K, (key, _) => key,
    fn min(mut self) -> Option<&'a K>
    where
        &'a K: Ord,
    {
        self.next()
    },
    fn max(mut self) -> Option<&'a K>
    where
        &'a K: Ord,
    {
        self.next_back()
    }
);
iterator!(
    /// The values of a [`BTreeMap`].
    Values<'a>(Iter<'a, K, V>), &'a V, (_, value) => value
);
iterator!(
    /// The values of a [`BTreeMap`], to change them.
    ValuesMut<'a>(IterMut<'a, K, V>), &'a mut V, (_, value) => value
);

/// The entries of a range of keys of a [`BTreeMap`].
pub struct Range<'a, K, V>(Iter<'a, K, V>);

impl<'a, K, V> Iterator for Range<'a, K, V> {
    type Item = (&'a K, &'a V);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next()
    }
}

impl<K, V> DoubleEndedIterator for Range<'_, K, V> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back()
    }
}

impl<K, V> ExactSizeIterator for Iter<'_, K, V> {}
impl<K, V> ExactSizeIterator for IterMut<'_, K, V> {}
impl<K, V> ExactSizeIterator for IntoIter<K, V> {}
impl<K, V> ExactSizeIterator for Keys<'_, K, V> {}
impl<K, V> ExactSizeIterator for Values<'_, K, V> {}
impl<K, V> ExactSizeIterator for ValuesMut<'_, K, V> {}

impl<K, V> Clone for Iter<'_, K, V> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<K, V> Clone for Range<'_, K, V> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<K, V> Clone for Keys<'_, K, V> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<K: fmt::Debug, V> fmt::Debug for Keys<'_, K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.clone()).finish()
    }
}

impl<K, V> Clone for Values<'_, K, V> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<K, V> IntoIterator for BTreeMap<K, V> {
    type Item = (K, V);
    type IntoIter = IntoIter<K, V>;

    fn into_iter(self) -> IntoIter<K, V> {
        let len = self.len();
        IntoIter(Walk {
            front: self.first.into_iter(),
            rest: self.more.map_or(Vec::new(), |more| more.parts).into_iter(),
            back: Vec::new().into_iter(),
            len,
        })
    }
}

impl<'a, K, V> IntoIterator for &'a BTreeMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = Iter<'a, K, V>;

    fn into_iter(self) -> Iter<'a, K, V> {
        self.iter()
    }
}

impl<'a, K, V> IntoIterator for &'a mut BTreeMap<K, V> {
    type Item = (&'a K, &'a mut V);
    type IntoIter = IterMut<'a, K, V>;

    fn into_iter(self) -> IterMut<'a, K, V> {
        self.iter_mut()
    }
}

impl<K: Ord + Clone, V> Extend<(K, V)> for BTreeMap<K, V> {
    fn extend<I: IntoIterator<Item = (K, V)>>(&mut self, entries: I) {
        for (key, value) in entries {
            self.insert(key, value);
        }
    }
}

impl<'a, K: Ord + Copy, V: Copy> Extend<(&'a K, &'a V)> for BTreeMap<K, V> {
    fn extend<I: IntoIterator<Item = (&'a K, &'a V)>>(&mut self, entries: I) {
        for (key, value) in entries {
            self.insert(*key, *value);
        }
    }
}

/// If a key comes twice, the last value counts. Of keys that are equal but not the same, such as a
/// [`Dnn`](crate::Dnn) in capitals, this keeps the first, and the map of `alloc` the last.
impl<K: Ord + Clone, V> FromIterator<(K, V)> for BTreeMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(entries: I) -> Self {
        let mut map = Self::new();
        map.extend(entries);
        map
    }
}

impl<K: Ord + Clone, V, const N: usize> From<[(K, V); N]> for BTreeMap<K, V> {
    fn from(entries: [(K, V); N]) -> Self {
        entries.into_iter().collect()
    }
}

impl<K, V> Default for BTreeMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: PartialEq, V: PartialEq> PartialEq for BTreeMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().zip(other).all(|(one, two)| one == two)
    }
}

impl<K: Eq, V: Eq> Eq for BTreeMap<K, V> {}

impl<K: PartialOrd, V: PartialOrd> PartialOrd for BTreeMap<K, V> {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        self.iter().partial_cmp(other.iter())
    }
}

impl<K: Ord, V: Ord> Ord for BTreeMap<K, V> {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.iter().cmp(other.iter())
    }
}

impl<K: Hash, V: Hash> Hash for BTreeMap<K, V> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_usize(self.len());
        for entry in self {
            entry.hash(state);
        }
    }
}

impl<K: fmt::Debug, V: fmt::Debug> fmt::Debug for BTreeMap<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// Panics if the map does not have the key.
impl<K: Borrow<Q> + Ord, Q: Ord + ?Sized, V> Index<&Q> for BTreeMap<K, V> {
    type Output = V;

    fn index(&self, key: &Q) -> &V {
        self.get(key).expect("no entry found for key")
    }
}

impl<K: Serialize, V: Serialize> Serialize for BTreeMap<K, V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self)
    }
}

impl<'de, K: Deserialize<'de> + Ord + Clone, V: Deserialize<'de>> Deserialize<'de>
    for BTreeMap<K, V>
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries<K, V>(PhantomData<(K, V)>);

        impl<'de, K: Deserialize<'de> + Ord + Clone, V: Deserialize<'de>> Visitor<'de> for Entries<K, V> {
            type Value = BTreeMap<K, V>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
                let mut map = BTreeMap::new();
                while let Some((key, value)) = entries.next_entry()? {
                    map.insert(key, value);
                }
                Ok(map)
            }
        }

        deserializer.deserialize_map(Entries(PhantomData))
    }
}

#[cfg(test)]
mod tests {
    use alloc::{borrow::ToOwned as _, format, string::String};

    use proptest::{collection::vec, prelude::*};

    use super::*;

    #[expect(clippy::disallowed_types, reason = "ours does the same")]
    type Model<K, V> = std::collections::BTreeMap<K, V>;

    /// So large that a part has few entries.
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Large(u16, [u64; 16]);

    impl Large {
        const fn new(value: u16) -> Self {
            Self(value, [0; 16])
        }
    }

    /// Whether the map is stored as its comments say.
    fn check(map: &BTreeMap<u16, Large>) {
        let most = BTreeMap::<u16, Large>::MOST;
        assert!(!map.first.is_empty() || map.rest().is_empty());
        assert!(map.rest().iter().all(|part| !part.is_empty()));
        let parts = || core::iter::once(&map.first).chain(map.rest());
        assert!(parts().all(|part| part.len() <= most));
        assert_eq!(parts().map(Vec::len).sum::<usize>(), map.len());
        let heads = map
            .more
            .as_ref()
            .map_or(&[][..], |more| &more.heads[more.gone..]);
        assert_eq!(heads.len(), map.rest().len());
        assert!(map.more.as_ref().is_none_or(|more| more.heads.is_sorted()));
        let mut before = &map.first;
        for (head, part) in heads.iter().zip(map.rest()) {
            assert!(*head <= part[0].0 && before.iter().all(|(key, _)| key < head));
            before = part;
        }
        assert!(parts().flatten().map(|(key, _)| key).is_sorted());
        // It keeps no memory for what it does not hold any more.
        let few = |part: &Vec<_>| part.len() < BTreeMap::<u16, Large>::FEW;
        assert!(
            !parts()
                .zip(map.rest())
                .any(|(one, two)| few(one) && few(two))
        );
        assert!(parts().all(|part| part.capacity() < part.len() * 4 + 4));
        if let Some(more) = &map.more {
            assert!(more.heads.capacity() < more.heads.len() * 4 + 4);
            assert!(more.parts.capacity() < more.parts.len() * 4 + 4);
        }
    }

    #[test]
    fn a_small_map_has_room_only_for_what_it_holds() {
        let mut map = BTreeMap::new();
        for count in 1..=4 {
            map.insert(count, Large::new(count));
            assert_eq!(map.first.capacity(), usize::from(count));
        }
        // But a part at the end has room for some more at once.
        for count in 5..=17 {
            map.insert(count, Large::new(count));
        }
        assert_eq!(map.rest()[0].capacity(), 4);
        while map.pop_first().is_some() {
            check(&map);
        }
        assert!(map.first.capacity() < 4);
    }

    /// How many entries there is room for.
    fn room(map: &BTreeMap<u32, u32>) -> usize {
        let parts =
            core::iter::once(&map.first).chain(map.more.iter().flat_map(|more| &more.parts));
        parts.map(Vec::capacity).sum()
    }

    /// Whichever way they leave, and also when more come all the time.
    #[test]
    fn a_map_that_shrinks_gives_its_memory_back() {
        let stays = |key: &u32| key.is_multiple_of(64);
        let all: BTreeMap<_, _> = (0..64_000).map(|key| (key, key)).collect();
        let mut maps = [const { BTreeMap::new() }; 5];
        maps[0] = all.clone();
        (0..64_000).filter(|key| !stays(key)).for_each(|key| {
            maps[0].remove(&key);
        });
        maps[1] = all.clone();
        (0..64_000).rev().filter(|key| !stays(key)).for_each(|key| {
            maps[1].remove(&key);
        });
        maps[2] = all.clone();
        maps[2].retain(|key, _| stays(key));
        maps[3] = all;
        assert_eq!(maps[3].extract_if(.., |key, _| !stays(key)).count(), 63_000);
        for key in 0..64_000_u32 {
            maps[4].insert(key, key);
            if let Some(old) = key.checked_sub(100).filter(|key| !stays(key)) {
                maps[4].remove(&old);
            }
        }
        maps[4].retain(|key, _| stays(key));
        for map in &maps {
            assert_eq!(map.len(), 1000);
            assert!(room(map) <= 8000, "room for {}", room(map));
        }
    }

    /// Also where a part with few entries is next to the one that is split.
    #[test]
    fn both_halves_of_a_map_are_stored_well() {
        for at in 0..=100 {
            let mut map: BTreeMap<_, _> = (0..100).map(|key| (key, Large::new(key))).collect();
            for key in 34..47 {
                map.remove(&key);
            }
            let rest = map.split_off(&at);
            check(&map);
            check(&rest);
            let keys = map.keys().chain(rest.keys()).copied();
            assert!(keys.eq((0..34).chain(47..100)));
            assert!(map.keys().all(|key| *key < at) && rest.keys().all(|key| *key >= at));
        }
    }

    /// What is saved has the form that the map of the standard library gives it.
    #[test]
    fn it_is_saved_and_read_as_a_map() {
        let entries = || [("b", 2), ("a", 1), ("c", 3)].map(|(key, value)| (key.to_owned(), value));
        let (map, model) = (BTreeMap::from(entries()), Model::from(entries()));
        let saved = serde_json::to_string(&map).unwrap();
        assert_eq!(saved, serde_json::to_string(&model).unwrap());
        assert_eq!(
            serde_json::from_str::<BTreeMap<String, i32>>(&saved).unwrap(),
            map
        );
        // In another order, and with a key that comes twice.
        let read: BTreeMap<String, i32> =
            serde_json::from_str(r#"{"c": 3, "b": 0, "a": 1, "b": 2}"#).unwrap();
        assert_eq!(read, map);
        assert!(serde_json::from_str::<BTreeMap<String, i32>>("[1]").is_err());
    }

    /// The parts that are gone began with later keys than those that come now.
    #[test]
    fn a_queue_takes_entries_before_the_ones_that_are_gone() {
        let mut map: BTreeMap<_, _> = (1000..1400).map(|key| (key, Large::new(key))).collect();
        for _ in 0..100 {
            map.pop_first();
        }
        assert!(map.more.as_ref().is_some_and(|more| more.gone > 1));
        for key in (0..100).map(|key| key * 37 % 100) {
            map.insert(key, Large::new(key));
            check(&map);
        }
        for key in (0..100).chain(1100..1400) {
            assert_eq!(map.remove(&key), Some(Large::new(key)));
        }
        assert!(map.is_empty());
    }

    proptest! {
        #[test]
        fn behaves_like_a_btree_map(
            steps in vec((0_u8..16, 0_u16..400, 0_u16..400), 0..900),
            more in 0_u16..400,
        ) {
            // It begins with some entries, so that it has several parts.
            let mut map: BTreeMap<_, _> = (0..more).map(|key| (key * 3 % 401, Large::new(key))).collect();
            let mut model: Model<_, _> =
                (0..more).map(|key| (key * 3 % 401, Large::new(key))).collect();
            for (step, key, other) in steps {
                let value = Large::new(other);
                let (from, to) = (key.min(other), key.max(other));
                let is_it = |key: u16| (key ^ other) % 7 < 3;
                match step {
                    0..=4 => assert_eq!(map.insert(key, value), model.insert(key, value)),
                    5..=8 => assert_eq!(map.remove(&key), model.remove(&key)),
                    9 => {
                        map.entry(key).or_insert(value).0 += 1;
                        model.entry(key).or_insert(value).0 += 1;
                    }
                    10 if key % 2 == 0 => {
                        // Many keys next to each other, often before all others.
                        for key in from / 2..from / 2 + other / 8 {
                            assert_eq!(map.insert(key, value), model.insert(key, value));
                            check(&map);
                        }
                    }
                    10 => {
                        for _ in 0..other / 4 {
                            assert_eq!(map.pop_first(), model.pop_first());
                            check(&map);
                        }
                    }
                    11 if other < 100 => {
                        map.retain(|key, _| !is_it(*key));
                        model.retain(|key, _| !is_it(*key));
                    }
                    12 if other < 100 => {
                        let taken: Vec<_> = map.extract_if(from..to, |key, _| is_it(*key)).collect();
                        assert_eq!(
                            taken,
                            model.extract_if(from..to, |key, _| is_it(*key)).collect::<Vec<_>>()
                        );
                    }
                    13 if other < 100 => {
                        let (rest, mut its) = (map.split_off(&key), model.split_off(&key));
                        check(&rest);
                        assert!(rest.iter().eq(&its));
                        map.extend(rest);
                        model.append(&mut its);
                    }
                    14 => {
                        map.range_mut(from..=to).for_each(|(_, value)| value.0 += 1);
                        model.range_mut(from..=to).for_each(|(_, value)| value.0 += 1);
                        for (one, two) in map.values_mut().zip(model.values_mut()) {
                            (one.0, two.0) = (one.0 + 1, two.0 + 1);
                        }
                    }
                    _ => {
                        assert!(map.range(from..to).eq(model.range(from..to)));
                        assert!(map.range(..=to).rev().eq(model.range(..=to).rev()));
                        let after = (Bound::Excluded(from), Bound::Unbounded);
                        assert!(map.range(after).eq(model.range(after)));
                        assert_eq!(map.get(&key), model.get(&key));
                        assert_eq!(map.first_key_value(), model.first_key_value());
                        assert_eq!(map.last_key_value(), model.last_key_value());
                        assert_eq!(map.iter().last(), model.last_key_value());
                        assert_eq!((map.keys().min(), map.keys().max()), (model.keys().next(), model.keys().next_back()));
                    }
                }
                check(&map);
                assert_eq!(map.len(), model.len());
            }
            assert!(map.iter().eq(&model));
            assert!(map.iter().rev().eq(model.iter().rev()));
            assert!(map.clone().into_iter().eq(model.clone()));
            assert!(map.clone().into_iter().rev().eq(model.clone().into_iter().rev()));
            assert_eq!(format!("{map:?}"), format!("{model:?}"));
        }
    }
}
