//! The ways of a session from a gNB to the UPFs, directly or through other UPFs (TS 23.501 §4.2.7,
//! N9).

use alloc::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    vec::Vec,
};

use rusty_core_node::NodeId;
use rusty_core_types::{GnbId, Snssai};
use serde::{Deserialize, Serialize};

use crate::Anchor;

/// A UPF that passes packets on to others.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waypoint {
    /// The gNBs that it reaches. All if absent.
    pub gnbs: Option<BTreeSet<GnbId>>,
    /// The slices whose sessions it takes. All if absent.
    pub slices: Option<BTreeSet<Snssai>>,
    /// The UPFs that it reaches.
    pub upfs: BTreeSet<NodeId>,
}

/// The shortest way from one gNB to each UPF that has one.
#[derive(Debug)]
pub(crate) struct Ways {
    steps: BTreeMap<NodeId, Step>,
}

#[derive(Clone, Copy, Debug)]
struct Step {
    /// The number of UPFs before this one.
    hops: usize,
    /// The one right before it. `None` if the gNB reaches this one itself.
    from: Option<NodeId>,
}

/// How many gNBs a UPF reaches. The fewer, the nearer it is.
pub(crate) fn reach(gnbs: Option<&BTreeSet<GnbId>>) -> usize {
    gnbs.map_or(usize::MAX, BTreeSet::len)
}

impl Ways {
    /// Of equally short ways, one through the UPF that is nearest to the gNB.
    pub(crate) fn new(
        anchors: &[Anchor],
        waypoints: &BTreeMap<NodeId, Waypoint>,
        (slice, gnb): (Snssai, Option<GnbId>),
        is_usable: impl Fn(NodeId) -> bool,
    ) -> Self {
        let reaches = |gnbs: &Option<BTreeSet<GnbId>>| match gnbs {
            None => true,
            Some(gnbs) => gnb.is_some_and(|gnb| gnbs.contains(&gnb)),
        };
        let serves = |waypoint: &Waypoint| {
            let slices = waypoint.slices.as_ref();
            slices.is_none_or(|slices| slices.contains(&slice))
        };
        let anchors = anchors.iter().map(|anchor| (anchor.upf, &anchor.gnbs));
        let serving = waypoints.iter().filter(|(_, waypoint)| serves(waypoint));
        let first = anchors.chain(serving.map(|(&upf, waypoint)| (upf, &waypoint.gnbs)));
        let first = first.filter(|(upf, gnbs)| reaches(gnbs) && is_usable(*upf));
        let first: BTreeSet<_> = first
            .map(|(upf, gnbs)| (reach(gnbs.as_ref()), upf))
            .collect();

        let mut waiting: VecDeque<_> = first.into_iter().map(|(_, upf)| upf).collect();
        let step = Step {
            hops: 0,
            from: None,
        };
        let mut steps: BTreeMap<_, _> = waiting.iter().map(|&upf| (upf, step)).collect();
        while let Some(upf) = waiting.pop_front() {
            let hops = steps.get(&upf).map_or(0, |step| step.hops) + 1;
            let onward = waypoints.get(&upf).into_iter().flat_map(|it| &it.upfs);
            for &next in onward {
                let is_open = waypoints.get(&next).is_some_and(serves) && is_usable(next);
                if is_open && !steps.contains_key(&next) {
                    let from = Some(upf);
                    steps.insert(next, Step { hops, from });
                    waiting.push_back(next);
                }
            }
        }
        Self { steps }
    }

    /// How many UPFs are between the gNB and this one. `None` if there is no way.
    pub(crate) fn hops(&self, upf: NodeId) -> Option<usize> {
        self.steps.get(&upf).map(|step| step.hops)
    }

    /// The UPFs between the gNB and this one, beginning at this one.
    pub(crate) fn before(&self, upf: NodeId) -> Vec<NodeId> {
        let from = |upf: &NodeId| self.steps.get(upf)?.from;
        core::iter::successors(from(&upf), from).collect()
    }
}

#[cfg(test)]
mod tests {
    use core::net::Ipv4Addr;

    use super::*;
    use crate::AddressRange;

    fn slice(sst: u8) -> Snssai {
        Snssai::new(sst, None)
    }

    fn upf(number: u32) -> NodeId {
        NodeId::new(5, number)
    }

    fn gnb(number: u32) -> GnbId {
        GnbId::new(number, 24).unwrap()
    }

    /// A UPF with this number that reaches these gNBs and UPFs.
    fn waypoint(number: u32, gnbs: &[u32], upfs: &[u32]) -> (NodeId, Waypoint) {
        let waypoint = Waypoint {
            gnbs: Some(gnbs.iter().copied().map(gnb).collect()),
            slices: None,
            upfs: upfs.iter().copied().map(upf).collect(),
        };
        (upf(number), waypoint)
    }

    fn before(waypoints: &BTreeMap<NodeId, Waypoint>, down: &[u32], to: u32) -> Option<Vec<u32>> {
        let is_usable = |upf: NodeId| !down.contains(&upf.index());
        let ways = Ways::new(&[], waypoints, (slice(1), Some(gnb(1))), is_usable);
        let hops = ways.hops(upf(to))?;
        let before: Vec<_> = ways.before(upf(to)).iter().map(|it| it.index()).collect();
        assert_eq!(before.len(), hops);
        Some(before)
    }

    #[test]
    fn a_way_is_as_short_as_possible_and_goes_around_what_does_not_work() {
        // 1 is at the gNB, as is 2, which reaches another one too. 5 is behind both, 6 behind 5.
        let mut waypoints = BTreeMap::from([
            waypoint(1, &[1], &[3]),
            waypoint(2, &[1, 2], &[5]),
            waypoint(3, &[], &[1, 5]),
            waypoint(5, &[], &[2, 3, 6]),
            waypoint(6, &[2], &[5]),
        ]);
        for (down, to, expected) in [
            (&[][..], 1, Some(&[][..])),
            (&[], 5, Some(&[2])),
            (&[], 6, Some(&[5, 2])),
            (&[2], 6, Some(&[5, 3, 1])),
            (&[2, 3], 6, None),
            (&[6], 6, None),
            (&[], 7, None),
        ] {
            let found = before(&waypoints, down, to);
            assert_eq!(found.as_deref(), expected, "to {to} without {down:?}");
        }

        // One that does not take the slice is no way either.
        let other = Some(BTreeSet::from([slice(2)]));
        waypoints.get_mut(&upf(2)).unwrap().slices = other;
        assert_eq!(before(&waypoints, &[], 6), Some(Vec::from([5, 3, 1])));
        waypoints.get_mut(&upf(3)).unwrap().slices = Some(BTreeSet::from([slice(1)]));
        assert_eq!(before(&waypoints, &[], 6), Some(Vec::from([5, 3, 1])));
    }

    #[test]
    fn of_equal_ways_the_one_through_the_nearest_upf_counts() {
        let waypoints = BTreeMap::from([
            waypoint(1, &[1, 2], &[3]),
            waypoint(2, &[1], &[3]),
            waypoint(3, &[], &[1, 2]),
        ]);
        assert_eq!(before(&waypoints, &[], 3), Some(Vec::from([2])));
        assert_eq!(before(&waypoints, &[2], 3), Some(Vec::from([1])));
    }

    #[test]
    fn an_anchor_without_links_is_reached_only_directly() {
        let address = Ipv4Addr::LOCALHOST;
        let anchor = |number, gnbs| Anchor {
            upf: upf(number),
            gnbs,
            weight: 1,
            addresses: AddressRange::new(address, address).unwrap(),
        };
        let anchors = [
            anchor(1, None),
            anchor(2, Some([gnb(1)].into())),
            anchor(3, Some([gnb(2)].into())),
        ];
        for (at, expected) in [
            (Some(gnb(1)), [true, true, false]),
            (None, [true, false, false]),
        ] {
            let ways = Ways::new(&anchors, &BTreeMap::new(), (slice(1), at), |_| true);
            assert_eq!([1, 2, 3].map(|it| ways.hops(upf(it)).is_some()), expected);
        }
    }
}
