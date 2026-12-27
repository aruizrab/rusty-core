//! Which slices a phone may use.

use alloc::{collections::BTreeSet, vec::Vec};

use rusty_core_codec::{
    nas::{RefusedSlice, SliceRefusal},
    sbi::nudm::SubscribedSlices,
};
use rusty_core_types::Snssai;

/// The most slices that a phone can be allowed (TS 24.501 §9.11.3.37).
const MAX_ALLOWED: usize = 8;

/// The slices that a phone may use (TS 23.501 §5.15.5.2.1): those that it asked for,
/// or its default ones if it asked for none that it may use. `available` are those
/// that both the AMF and the gNB support where the phone is.
///
/// The result is empty if there are none.
pub(crate) fn allowed(
    requested: &[Snssai],
    subscribed: &SubscribedSlices,
    available: &BTreeSet<Snssai>,
) -> Vec<Snssai> {
    let select = |slices: &mut dyn Iterator<Item = Snssai>| {
        let slices: BTreeSet<_> = slices.filter(|slice| available.contains(slice)).collect();
        slices.into_iter().take(MAX_ALLOWED).collect::<Vec<_>>()
    };
    let permitted: BTreeSet<_> = subscribed.iter().collect();
    let asked_for = select(
        &mut requested
            .iter()
            .copied()
            .filter(|slice| permitted.contains(slice)),
    );
    if asked_for.is_empty() {
        select(&mut subscribed.default().iter().copied())
    } else {
        asked_for
    }
}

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
    let requested: BTreeSet<_> = requested.iter().copied().collect();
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
    fn selects_the_slices_of_a_phone() {
        let subscribed = SubscribedSlices::new(slices([1, 2]), slices(3..13)).unwrap();
        for (requested, available, expected) in [
            // Asks for nothing, or for nothing that it may use.
            (vec![], 1..20, vec![1, 2]),
            (vec![15], 1..20, vec![1, 2]),
            // Asks for one that it may use, among others and twice.
            (vec![4, 15, 4], 1..20, vec![4]),
            // What it asks for or gets by default is not supported there.
            (vec![4], 1..4, vec![1, 2]),
            (vec![], 2..4, vec![2]),
            (vec![], 3..20, vec![]),
            // At most 8.
            ((1..13).collect(), 1..20, (1..9).collect()),
        ] {
            let available = slices(available).into_iter().collect();
            let result = allowed(&slices(requested), &subscribed, &available);
            assert_eq!(result, slices(expected));
        }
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
