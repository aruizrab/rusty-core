use alloc::{collections::BTreeMap, vec::Vec};
use core::{fmt, ops::Index};

use crate::Gather as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An ordered map for the few things that each of very many phones has, such as its data
/// sessions.
///
/// It behaves like a [`BTreeMap`], and is saved like one. But that reserves room for eleven
/// entries as soon as it has one, and with 100,000 phones the empty room was more than half
/// of all memory. This one has room for what it holds.
///
/// It stays fast if it grows, because it turns into a [`BTreeMap`] then.
#[derive(Clone)]
pub struct SmallMap<K, V> {
    /// Sorted by key, and at most [`FEW`] entries. Empty once `many` has any.
    few: Vec<(K, V)>,
    many: BTreeMap<K, V>,
}

/// From this size on, a search in a [`BTreeMap`] is worth its memory.
const FEW: usize = 8;

impl<K, V> SmallMap<K, V> {
    /// An empty map, which needs no memory of its own.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            few: Vec::new(),
            many: BTreeMap::new(),
        }
    }

    /// The number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.few.len() + self.many.len()
    }

    /// Whether it has no entry.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.few.is_empty() && self.many.is_empty()
    }

    /// All entries, ordered by key.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        let few = self.few.iter().map(|(key, value)| (key, value));
        few.chain(&self.many)
    }

    /// All keys, in order.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.iter().map(|(key, _)| key)
    }

    /// All values, ordered by key.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, value)| value)
    }

    /// All values, ordered by key.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        let few = self.few.iter_mut().map(|(_, value)| value);
        few.chain(self.many.values_mut())
    }
}

impl<K: Ord, V> SmallMap<K, V> {
    /// Where `few` has the key, or where it belongs.
    fn position(&self, key: &K) -> Result<usize, usize> {
        self.few.binary_search_by(|(other, _)| other.cmp(key))
    }

    /// The value of a key.
    #[must_use]
    pub fn get(&self, key: &K) -> Option<&V> {
        match self.position(key) {
            Ok(position) => self.few.get(position).map(|(_, value)| value),
            Err(_) => self.many.get(key),
        }
    }

    /// The value of a key, to change it.
    #[must_use]
    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        match self.position(key) {
            Ok(position) => self.few.get_mut(position).map(|(_, value)| value),
            Err(_) => self.many.get_mut(key),
        }
    }

    /// Whether it has this key.
    #[must_use]
    pub fn contains_key(&self, key: &K) -> bool {
        self.get(key).is_some()
    }

    /// Adds an entry, and returns the value that the key had before.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        if !self.many.is_empty() {
            return self.many.insert(key, value);
        }
        match self.position(&key) {
            Ok(position) => {
                let (_, old) = self.few.get_mut(position)?;
                Some(core::mem::replace(old, value))
            }
            Err(_) if self.few.len() == FEW => {
                self.many = core::mem::take(&mut self.few).into_iter().gather();
                self.many.insert(key, value)
            }
            Err(position) => {
                // Otherwise a vector reserves room for several.
                self.few.reserve_exact(1);
                self.few.insert(position, (key, value));
                None
            }
        }
    }

    /// Removes an entry, and returns its value.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        match self.position(key) {
            Ok(position) => {
                let (_, value) = self.few.remove(position);
                self.few.shrink_to_fit();
                Some(value)
            }
            Err(_) => self.many.remove(key),
        }
    }

    /// Keeps the entries for which this returns true.
    pub fn retain(&mut self, mut keep: impl FnMut(&K, &mut V) -> bool) {
        self.few.retain_mut(|(key, value)| keep(key, value));
        self.few.shrink_to_fit();
        self.many.retain(|key, value| keep(key, value));
    }
}

impl<K, V> Default for SmallMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

/// Only the entries count, not how they are stored.
impl<K: PartialEq, V: PartialEq> PartialEq for SmallMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl<K: Eq, V: Eq> Eq for SmallMap<K, V> {}

impl<K: fmt::Debug, V: fmt::Debug> fmt::Debug for SmallMap<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// Panics if the map does not have the key.
impl<K: Ord, V> Index<&K> for SmallMap<K, V> {
    type Output = V;

    fn index(&self, key: &K) -> &V {
        self.get(key).expect("no entry found for key")
    }
}

/// If a key comes twice, the last one counts.
impl<K: Ord, V> FromIterator<(K, V)> for SmallMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(entries: I) -> Self {
        let mut map = Self::new();
        for (key, value) in entries {
            map.insert(key, value);
        }
        map
    }
}

impl<K: Ord, V, const N: usize> From<[(K, V); N]> for SmallMap<K, V> {
    fn from(entries: [(K, V); N]) -> Self {
        entries.into_iter().collect()
    }
}

/// Ordered by key.
impl<K, V> IntoIterator for SmallMap<K, V> {
    type Item = (K, V);
    type IntoIter = core::iter::Chain<
        alloc::vec::IntoIter<(K, V)>,
        alloc::collections::btree_map::IntoIter<K, V>,
    >;

    fn into_iter(self) -> Self::IntoIter {
        self.few.into_iter().chain(self.many)
    }
}

impl<K: Serialize, V: Serialize> Serialize for SmallMap<K, V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.iter())
    }
}

impl<'de, K: Deserialize<'de> + Ord, V: Deserialize<'de>> Deserialize<'de> for SmallMap<K, V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let map = BTreeMap::deserialize(deserializer)?;
        Ok(map.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use proptest::{collection::vec, prelude::*};

    use super::*;

    proptest! {
        /// Up to 24 keys, so that it grows past `FEW` and shrinks again.
        #[test]
        fn behaves_like_a_btree_map(steps in vec((any::<bool>(), 0_u8..24, any::<u8>()), 0..200)) {
            let mut map = SmallMap::new();
            let mut model = BTreeMap::new();
            for (insert, key, value) in steps {
                if insert {
                    prop_assert_eq!(map.insert(key, value), model.insert(key, value));
                } else {
                    prop_assert_eq!(map.remove(&key), model.remove(&key));
                }
                prop_assert!(map.few.len() <= 8 && (map.few.is_empty() || map.many.is_empty()));
                prop_assert!(map.iter().eq(&model));
                prop_assert!(map.keys().eq(model.keys()));
                prop_assert!(map.values().eq(model.values()));
                prop_assert!(map.values_mut().eq(model.values_mut()));
                prop_assert_eq!((map.len(), map.is_empty()), (model.len(), model.is_empty()));
                for key in 0..24 {
                    prop_assert_eq!(map.get(&key), model.get(&key));
                    prop_assert_eq!(map.get_mut(&key), model.get_mut(&key));
                }
                prop_assert_eq!(format!("{map:?}"), format!("{model:?}"));
            }
            let mut kept = map.clone();
            kept.retain(|key, _| key % 3 == 0);
            model.retain(|key, _| key % 3 == 0);
            prop_assert!(kept.iter().eq(&model));
            prop_assert_eq!(kept.few.capacity(), kept.few.len());
            let map = kept;
            let saved = serde_json::to_string(&map).unwrap();
            prop_assert_eq!(&saved, &serde_json::to_string(&model).unwrap());
            // It may be stored in another way after that, and is still equal.
            prop_assert_eq!(&serde_json::from_str::<SmallMap<u8, u8>>(&saved).unwrap(), &map);
            prop_assert!(map.into_iter().eq(model));
        }
    }

    #[test]
    fn has_no_room_for_more_than_it_holds() {
        let mut map = SmallMap::new();
        for key in 0..3 {
            map.insert(key, key);
            assert_eq!(map.few.capacity(), map.len());
        }
        map.remove(&1);
        assert_eq!(map.few.capacity(), 2);
    }

    /// Otherwise a peer that adds many entries would make it slow.
    #[test]
    fn turns_into_a_btree_map_when_it_grows() {
        let mut map: SmallMap<_, _> = (0..8).map(|key| (key, key)).collect();
        assert_eq!((map.few.len(), map.many.len()), (8, 0));
        map.insert(8, 8);
        assert_eq!((map.few.len(), map.many.len()), (0, 9));
        assert_eq!(map.few.capacity(), 0);
    }
}
