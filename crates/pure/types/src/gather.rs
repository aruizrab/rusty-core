//! Collecting into sets and maps with little code.

/// Collects into a [`BTreeSet`](alloc::collections::BTreeSet) or a
/// [`BTreeMap`](alloc::collections::BTreeMap) by inserting one after the other.
///
/// `collect` sorts everything first. That brings a copy of the sort of the standard library for
/// each type and each place that collects, and everybody who opens the core in a browser downloads
/// all of them. What comes out is the same. Only of keys that are equal but not the same, such as a
/// [`Dnn`](crate::Dnn) in capitals, does this keep the first, and `collect` the last.
pub trait Gather: Iterator + Sized {
    /// Collects everything. If a key comes twice, the last value counts.
    fn gather<C: Default + Extend<Self::Item>>(self) -> C {
        let mut all = C::default();
        all.extend(self);
        all
    }
}

impl<I: Iterator> Gather for I {}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::Gather as _;

    #[test]
    fn gather_gives_what_collect_gives() {
        let pairs = [(3, 'a'), (1, 'b'), (3, 'c'), (2, 'd'), (1, 'e')];
        let map: BTreeMap<_, _> = pairs.into_iter().gather();
        assert_eq!(map, pairs.into_iter().collect());
        assert_eq!(map[&3], 'c');
        let set: BTreeSet<_> = pairs.iter().map(|(key, _)| key).gather();
        assert_eq!(set, pairs.iter().map(|(key, _)| key).collect());
    }
}
