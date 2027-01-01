//! Collecting into sets and maps with little code.

/// Another name for `collect`, for a [`BTreeSet`](crate::collections::BTreeSet) or a
/// [`BTreeMap`](crate::collections::BTreeMap).
///
/// The `collect` of the maps in `alloc` sorts everything first, which brings a copy of that sort for each
/// type and each place. This was the way around it. The maps here have no such copy, so new code can
/// use `collect`.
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
    use crate::collections::{BTreeMap, BTreeSet};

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
