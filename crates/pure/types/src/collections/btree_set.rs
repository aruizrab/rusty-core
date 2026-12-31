//! See [`BTreeSet`].

use core::{borrow::Borrow, fmt, marker::PhantomData, ops::RangeBounds};

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{SeqAccess, Visitor},
};

use super::btree_map::{self, BTreeMap};

/// An ordered set.
///
/// It does what a [`BTreeSet`](alloc::collections::BTreeSet) does, with much less code.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BTreeSet<T>(BTreeMap<T, ()>);

/// The members of a [`BTreeSet`].
pub type Iter<'a, T> = btree_map::Keys<'a, T, ()>;

impl<T> BTreeSet<T> {
    /// An empty set.
    #[must_use]
    pub const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// The number of members.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether it has no member.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Removes everything.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// All members, in order.
    #[must_use]
    pub fn iter(&self) -> Iter<'_, T> {
        self.0.keys()
    }

    /// The first member.
    #[must_use]
    pub fn first(&self) -> Option<&T> {
        self.iter().next()
    }

    /// The last member.
    #[must_use]
    pub fn last(&self) -> Option<&T> {
        self.iter().next_back()
    }

    /// Removes the first member.
    pub fn pop_first(&mut self) -> Option<T> {
        self.0.pop_first().map(|(member, ())| member)
    }

    /// Keeps the members for which this returns true.
    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        self.0.retain(|member, ()| keep(member));
    }
}

impl<T: Ord> BTreeSet<T> {
    /// Whether it has this member.
    #[must_use]
    pub fn contains<Q: Ord + ?Sized>(&self, member: &Q) -> bool
    where
        T: Borrow<Q>,
    {
        self.0.contains_key(member)
    }

    /// Adds a member. Returns whether it is new.
    pub fn insert(&mut self, member: T) -> bool
    where
        T: Clone,
    {
        self.0.insert(member, ()).is_none()
    }

    /// Removes a member. Returns whether it was there.
    pub fn remove<Q: Ord + ?Sized>(&mut self, member: &Q) -> bool
    where
        T: Borrow<Q>,
    {
        self.0.remove(member).is_some()
    }

    /// The members of a range, in order.
    pub fn range<Q: Ord + ?Sized>(
        &self,
        range: impl RangeBounds<Q>,
    ) -> impl DoubleEndedIterator<Item = &T> + Clone
    where
        T: Borrow<Q>,
    {
        self.0.range(range).map(|(member, ())| member)
    }

    /// The members that the other set does not have, in order.
    pub fn difference<'a>(
        &'a self,
        other: &'a Self,
    ) -> impl DoubleEndedIterator<Item = &'a T> + Clone {
        self.iter().filter(|member| !other.contains(*member))
    }

    /// The members that the other set has too, in order.
    pub fn intersection<'a>(
        &'a self,
        other: &'a Self,
    ) -> impl DoubleEndedIterator<Item = &'a T> + Clone {
        self.iter().filter(|member| other.contains(*member))
    }

    /// The members of both, in order.
    pub fn union<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = &'a T> {
        let (mut one, mut two) = (self.iter().peekable(), other.iter().peekable());
        core::iter::from_fn(move || match (one.peek(), two.peek()) {
            (Some(first), Some(second)) if first == second => {
                two.next();
                one.next()
            }
            (Some(first), Some(second)) if first > second => two.next(),
            (None, _) => two.next(),
            _ => one.next(),
        })
    }

    /// Whether the other set has all members of this one.
    #[must_use]
    pub fn is_subset(&self, other: &Self) -> bool {
        self.len() <= other.len() && self.iter().all(|member| other.contains(member))
    }

    /// Whether they have no member in common.
    #[must_use]
    pub fn is_disjoint(&self, other: &Self) -> bool {
        self.intersection(other).next().is_none()
    }
}

impl<T> IntoIterator for BTreeSet<T> {
    type Item = T;
    type IntoIter = IntoIter<T>;

    fn into_iter(self) -> IntoIter<T> {
        IntoIter(self.0.into_iter())
    }
}

/// The members of a [`BTreeSet`] that is taken apart.
pub struct IntoIter<T>(btree_map::IntoIter<T, ()>);

impl<T> Iterator for IntoIter<T> {
    type Item = T;

    #[inline]
    fn next(&mut self) -> Option<T> {
        self.0.next().map(|(member, ())| member)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl<T> DoubleEndedIterator for IntoIter<T> {
    #[inline]
    fn next_back(&mut self) -> Option<T> {
        self.0.next_back().map(|(member, ())| member)
    }
}

impl<T> ExactSizeIterator for IntoIter<T> {}

impl<'a, T> IntoIterator for &'a BTreeSet<T> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

impl<T: Ord + Clone> Extend<T> for BTreeSet<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, members: I) {
        for member in members {
            self.insert(member);
        }
    }
}

impl<'a, T: Ord + Copy + 'a> Extend<&'a T> for BTreeSet<T> {
    fn extend<I: IntoIterator<Item = &'a T>>(&mut self, members: I) {
        for member in members {
            self.insert(*member);
        }
    }
}

impl<T: Ord + Clone> FromIterator<T> for BTreeSet<T> {
    fn from_iter<I: IntoIterator<Item = T>>(members: I) -> Self {
        let mut set = Self::new();
        set.extend(members);
        set
    }
}

impl<T: Ord + Clone, const N: usize> From<[T; N]> for BTreeSet<T> {
    fn from(members: [T; N]) -> Self {
        members.into_iter().collect()
    }
}

impl<T> Default for BTreeSet<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: fmt::Debug> fmt::Debug for BTreeSet<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

impl<T: Serialize> Serialize for BTreeSet<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self)
    }
}

impl<'de, T: Deserialize<'de> + Ord + Clone> Deserialize<'de> for BTreeSet<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Members<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de> + Ord + Clone> Visitor<'de> for Members<T> {
            type Value = BTreeSet<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sequence")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut members: A) -> Result<Self::Value, A::Error> {
                let mut set = BTreeSet::new();
                while let Some(member) = members.next_element()? {
                    set.insert(member);
                }
                Ok(set)
            }
        }

        deserializer.deserialize_seq(Members(PhantomData))
    }
}

impl<T: Ord + Clone> core::ops::BitOr for &BTreeSet<T> {
    type Output = BTreeSet<T>;

    fn bitor(self, other: Self) -> BTreeSet<T> {
        self.union(other).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use alloc::{format, vec::Vec};
    use core::ops::Bound;

    use proptest::{collection::vec, prelude::*};

    use super::*;

    #[expect(clippy::disallowed_types, reason = "ours does the same")]
    type Model<T> = std::collections::BTreeSet<T>;

    proptest! {
        #[test]
        fn behaves_like_a_btree_set(
            one in vec(0_u16..300, 0..300),
            two in vec(0_u16..300, 0..300),
            (from, to) in (0_u16..150, 150_u16..300),
        ) {
            let (mut a, b): (BTreeSet<_>, BTreeSet<_>) = (one.iter().copied().collect(), two.iter().copied().collect());
            let (mut x, y): (Model<_>, Model<_>) = (one.iter().copied().collect(), two.iter().copied().collect());
            assert!(a.iter().eq(&x));
            assert_eq!((a.len(), a.is_empty(), a.first(), a.last()), (x.len(), x.is_empty(), x.first(), x.last()));
            assert!(a.union(&b).eq(x.union(&y)));
            assert!((&a | &b).iter().eq(&(&x | &y)));
            assert!(a.difference(&b).eq(x.difference(&y)));
            assert!(a.intersection(&b).rev().eq(x.intersection(&y).collect::<Vec<_>>().into_iter().rev()));
            assert_eq!(a.is_subset(&b), x.is_subset(&y));
            assert!(a.intersection(&b).copied().collect::<BTreeSet<_>>().is_subset(&a));
            assert_eq!(a.is_disjoint(&b), x.is_disjoint(&y));
            assert!(a.difference(&b).copied().collect::<BTreeSet<_>>().is_disjoint(&b));
            assert_eq!((a.cmp(&b), a == b), (x.cmp(&y), x == y));
            assert!(a.range(from..to).eq(x.range(from..to)));
            let after = (Bound::Excluded(from), Bound::Unbounded);
            assert!(a.range(after).rev().eq(x.range(after).rev()));
            assert_eq!(format!("{a:?}"), format!("{x:?}"));

            let saved = serde_json::to_string(&a).unwrap();
            assert_eq!(&saved, &serde_json::to_string(&x).unwrap());
            assert_eq!(&serde_json::from_str::<BTreeSet<u16>>(&saved).unwrap(), &a);
            assert!(serde_json::from_str::<BTreeSet<u16>>("{}").is_err());

            for member in two {
                assert_eq!(a.contains(&member), x.contains(&member));
                assert_eq!(a.insert(member), x.insert(member));
            }
            for member in one {
                assert_eq!(a.remove(&member), x.remove(&member));
            }
            a.retain(|member| member % 3 > 0);
            x.retain(|member| member % 3 > 0);
            assert_eq!(a.pop_first(), x.pop_first());
            assert!(a.clone().into_iter().rev().eq(x.clone().into_iter().rev()));
            assert!(a.into_iter().eq(x));
        }
    }
}
