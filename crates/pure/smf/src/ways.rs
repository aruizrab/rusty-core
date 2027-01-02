//! The ways of a session from a gNB to the UPFs, directly or through other UPFs (TS 23.501 §4.2.7,
//! N9).

use alloc::vec::Vec;

use rusty_core_node::NodeId;
use rusty_core_types::{GnbId, Snssai, collections::BTreeSet};
use serde::{Deserialize, Serialize};

use crate::Anchor;

/// A UPF that passes packets on to others.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waypoint {
    /// The UPF, one of those of the configuration.
    pub upf: NodeId,
    /// The gNBs that it reaches. All if absent.
    pub gnbs: Option<BTreeSet<GnbId>>,
    /// The slices whose sessions it takes. All if absent.
    pub slices: Option<Vec<Snssai>>,
    /// The UPFs that it reaches.
    pub upfs: BTreeSet<NodeId>,
}

/// The shortest way from one gNB to each UPF that has one, the shortest first.
///
/// There are few UPFs, so lists are as fast as maps, and make the program smaller.
#[derive(Debug)]
pub(crate) struct Ways(Vec<Step>);

#[derive(Clone, Copy, Debug)]
struct Step {
    upf: NodeId,
    /// The number of UPFs before this one.
    hops: usize,
    /// The place of the one right before it. `None` if the gNB reaches this one itself.
    from: Option<usize>,
}

/// The ways of a session, by which UPFs can be on them.
#[derive(Debug)]
pub(crate) struct Choices {
    /// Through any UPF. `None` if the SMF can use all of them.
    pub(crate) all: Option<Ways>,
    /// Through those that the SMF can use.
    pub(crate) working: Ways,
    /// Through those of them that do not have too much to do. `None` if that is true for all.
    pub(crate) with_room: Option<Ways>,
}

impl Choices {
    /// Those that a new session can take.
    pub(crate) fn open(&self) -> &Ways {
        self.with_room.as_ref().unwrap_or(&self.working)
    }
}

/// How many gNBs a UPF reaches. The fewer, the nearer it is.
pub(crate) fn reach(gnbs: Option<&BTreeSet<GnbId>>) -> usize {
    gnbs.map_or(usize::MAX, BTreeSet::len)
}

impl Ways {
    /// Of equally short ways, one through the UPF that is nearest to the gNB.
    pub(crate) fn new(
        anchors: &[Anchor],
        waypoints: &[Waypoint],
        (slice, gnb): (Snssai, Option<GnbId>),
        is_usable: impl Fn(NodeId) -> bool,
    ) -> Self {
        let reaches = |gnbs: &Option<BTreeSet<GnbId>>| match gnbs {
            None => true,
            Some(gnbs) => gnb.is_some_and(|gnb| gnbs.contains(&gnb)),
        };
        let serves = |waypoint: &&Waypoint| {
            let slices = waypoint.slices.as_ref();
            slices.is_none_or(|slices| slices.contains(&slice))
        };
        let anchors = anchors.iter().map(|anchor| (anchor.upf, &anchor.gnbs));
        let serving = waypoints.iter().filter(serves);
        let first = anchors.chain(serving.map(|waypoint| (waypoint.upf, &waypoint.gnbs)));
        // Sorted, and each one only once.
        let mut nearest = Vec::new();
        for (upf, gnbs) in first.filter(|(upf, gnbs)| reaches(gnbs) && is_usable(*upf)) {
            let upf = (reach(gnbs.as_ref()), upf);
            if let Err(place) = nearest.binary_search(&upf) {
                nearest.insert(place, upf);
            }
        }
        let first = nearest.iter().map(|&(_, upf)| Step {
            upf,
            hops: 0,
            from: None,
        });
        let mut steps: Vec<_> = first.collect();

        let mut others: Vec<_> = waypoints.iter().filter(serves).collect();
        others.retain(|it| is_usable(it.upf) && steps.iter().all(|step| step.upf != it.upf));
        let mut place = 0;
        while let Some(&Step { upf, hops, .. }) = steps.get(place) {
            if let Some(here) = waypoints.iter().find(|it| it.upf == upf) {
                others.retain(|other| {
                    let is_next = here.upfs.contains(&other.upf);
                    if is_next {
                        steps.push(Step {
                            upf: other.upf,
                            hops: hops + 1,
                            from: Some(place),
                        });
                    }
                    !is_next
                });
            }
            place += 1;
        }
        Self(steps)
    }

    fn step(&self, upf: NodeId) -> Option<&Step> {
        self.0.iter().find(|step| step.upf == upf)
    }

    /// How many UPFs are between the gNB and this one. `None` if there is no way.
    pub(crate) fn hops(&self, upf: NodeId) -> Option<usize> {
        self.step(upf).map(|step| step.hops)
    }

    /// The UPFs between the gNB and this one, beginning at this one.
    pub(crate) fn before(&self, upf: NodeId) -> Vec<NodeId> {
        let from = |step: &&Step| self.0.get(step.from?);
        let steps = core::iter::successors(self.step(upf), from);
        steps.skip(1).map(|step| step.upf).collect()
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
    fn waypoint(number: u32, gnbs: &[u32], upfs: &[u32]) -> Waypoint {
        Waypoint {
            upf: upf(number),
            gnbs: Some(gnbs.iter().copied().map(gnb).collect()),
            slices: None,
            upfs: upfs.iter().copied().map(upf).collect(),
        }
    }

    fn before(waypoints: &[Waypoint], down: &[u32], to: u32) -> Option<Vec<u32>> {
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
        let mut waypoints = [
            waypoint(1, &[1], &[3]),
            waypoint(2, &[1, 2], &[5]),
            waypoint(3, &[], &[1, 5]),
            waypoint(5, &[], &[2, 3, 6]),
            waypoint(6, &[2], &[5]),
        ];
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
        waypoints[1].slices = Some(Vec::from([slice(2)]));
        assert_eq!(before(&waypoints, &[], 6), Some(Vec::from([5, 3, 1])));
        waypoints[2].slices = Some(Vec::from([slice(1)]));
        assert_eq!(before(&waypoints, &[], 6), Some(Vec::from([5, 3, 1])));
    }

    #[test]
    fn of_equal_ways_the_one_through_the_nearest_upf_counts() {
        let waypoints = [
            waypoint(1, &[1, 2], &[3]),
            waypoint(2, &[1], &[3]),
            waypoint(3, &[], &[1, 2]),
        ];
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
            let ways = Ways::new(&anchors, &[], (slice(1), at), |_| true);
            assert_eq!([1, 2, 3].map(|it| ways.hops(upf(it)).is_some()), expected);
        }
    }
}
