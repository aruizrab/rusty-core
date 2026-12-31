//! Which slices a phone may use.

use alloc::{collections::BTreeSet, vec::Vec};

use rusty_core_codec::{
    nas::{RefusedSlice, SliceRefusal},
    sbi::nudm::SubscribedSlices,
};
use rusty_core_types::{Gather as _, Snssai};

use crate::NsacfChoice;

/// The slices that a phone asked for and may not use (TS 24.501 §4.6.2.2). `in_network` are
/// those that it may use somewhere in the network, and `available` those that there are where
/// it is.
///
/// There are at most 8, because it cannot ask for more.
pub(crate) fn refused(
    requested: &[Snssai],
    in_network: &BTreeSet<Snssai>,
    available: &BTreeSet<Snssai>,
) -> Vec<RefusedSlice> {
    let requested: BTreeSet<_> = requested.iter().copied().gather();
    let refused = requested.into_iter().filter_map(|slice| {
        let reason = if !in_network.contains(&slice) {
            SliceRefusal::NotInNetwork
        } else if !available.contains(&slice) {
            SliceRefusal::NotInArea
        } else {
            return None;
        };
        Some(RefusedSlice { slice, reason })
    });
    refused.collect()
}

/// The slices that a phone gets: those of `requested` that are `available`, or its default ones if there are none.
///
/// A slice where phones are counted is only for those that ask for it, also if it is a default one (TS 24.501
/// §5.5.1.2.4, §5.5.1.3.4). We take that to be about slices with a limit for phones, not about those that only have
/// one for sessions.
pub(crate) fn choose(
    subscribed: &SubscribedSlices,
    requested: &[Snssai],
    available: &BTreeSet<Snssai>,
    counted: Option<&NsacfChoice>,
) -> Vec<Snssai> {
    let allowed = subscribed.select(requested, available);
    without_counted(allowed, requested, counted)
}

/// These slices, if the phone asked for one of them, or else only those where no phones are counted.
pub(crate) fn without_counted(
    mut allowed: Vec<Snssai>,
    requested: &[Snssai],
    counted: Option<&NsacfChoice>,
) -> Vec<Snssai> {
    if let Some(counted) = counted
        && !allowed.iter().any(|slice| requested.contains(slice))
    {
        allowed.retain(|slice| !counted.slices.contains(slice));
    }
    allowed
}

/// The slices that a phone may use somewhere in the network.
pub(crate) fn in_network(subscribed: &SubscribedSlices, of_network: &[Snssai]) -> BTreeSet<Snssai> {
    let slices = subscribed.iter();
    slices.filter(|slice| of_network.contains(slice)).gather()
}

/// The slice of a data session for which the phone names none (TS 24.501 §5.4.5.2.3 a).
/// If several come into question, the first one is our choice.
///
/// There is none only if `allowed` is empty.
pub(crate) fn for_sessions(allowed: &[Snssai], subscribed: &SubscribedSlices) -> Option<Snssai> {
    let is_default = |slice: &&Snssai| subscribed.default().contains(slice);
    let default = allowed.iter().find(is_default);
    default.or_else(|| allowed.first()).copied()
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn slices(types: impl IntoIterator<Item = u8>) -> Vec<Snssai> {
        types
            .into_iter()
            .map(|sst| Snssai::new(sst, None))
            .collect()
    }

    #[test]
    fn says_why_a_slice_is_refused() {
        let set = |types| slices(types).into_iter().collect();
        let refused = refused(&slices([4, 2, 3, 1, 4]), &set([1, 2, 5]), &set([1, 3, 5]));
        let expected = [
            (2, SliceRefusal::NotInArea),
            (3, SliceRefusal::NotInNetwork),
            (4, SliceRefusal::NotInNetwork),
        ];
        let expected = expected.map(|(sst, reason)| RefusedSlice {
            slice: Snssai::new(sst, None),
            reason,
        });
        assert_eq!(refused, expected);
    }

    #[test]
    fn selects_the_slice_of_a_session() {
        let subscribed = SubscribedSlices::new(slices([5, 6]), slices(1..5)).unwrap();
        for (allowed, expected) in [
            (vec![3], Some(3)),
            (vec![1, 5], Some(5)),
            // The choice is ours.
            (vec![1, 5, 6], Some(5)),
            (vec![3, 4], Some(3)),
            (vec![], None),
        ] {
            let expected = expected.map(|sst| Snssai::new(sst, None));
            assert_eq!(for_sessions(&slices(allowed), &subscribed), expected);
        }
    }
}
