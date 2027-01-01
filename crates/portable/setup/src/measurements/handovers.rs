//! The handovers of each gNB to and from others, over Xn or through the AMF.

use rusty_core_codec::ngap::{Cause, CauseRadioNetwork};
use rusty_core_gnb::{self as gnb, HandoverCause, ReleaseReason};
use rusty_core_node::{EventId, NodeId};
use rusty_core_sim::pairs;
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde::{Deserialize, Serialize};

use super::{
    Measurement, Part,
    count::{Counter, Now, Times},
};

/// Takes the value of a measurement of a node, and what caused it.
type Add<'a> = &'a mut dyn FnMut(NodeId, Measurement, Part, (u64, Option<EventId>));

/// Each gNB that had to do with a handover since the start.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Handovers {
    #[serde(with = "pairs")]
    gnbs: BTreeMap<NodeId, OfGnb>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct OfGnb {
    /// It wants to send a phone away.
    preparation_requests: Counter,
    preparations: Counter,
    #[serde(with = "pairs")]
    preparation_failures: BTreeMap<Option<HandoverCause>, Counter>,
    /// The connection of the phone ended before the other gNB agreed.
    #[serde(with = "pairs")]
    preparations_ended: BTreeMap<ReleaseReason, Counter>,
    /// Another one wants to send a phone here.
    allocation_requests: Counter,
    allocations: Counter,
    #[serde(with = "pairs")]
    allocation_failures: BTreeMap<HandoverCause, Counter>,
    /// The phone was told to go.
    execution_requests: Counter,
    executions: Counter,
    #[serde(with = "pairs")]
    execution_failures: BTreeMap<ReleaseReason, Counter>,
    times: Times,
    /// The phones that it wants to send away.
    preparing: BTreeSet<NodeId>,
    /// When it told the phones to go of which it does not know yet whether they arrived.
    #[serde(with = "pairs")]
    away: BTreeMap<NodeId, u64>,
}

impl Handovers {
    pub(super) fn reported(&mut self, gnb: NodeId, report: &gnb::Event, now: Now) {
        match report {
            gnb::Event::HandoverRequested { phone, .. } => {
                let of = self.of(gnb);
                of.preparation_requests.add(1, now);
                of.preparing.insert(*phone);
            }
            gnb::Event::HandoverFailed { phone, cause } => {
                let of = self.of(gnb);
                let failures = of.preparation_failures.entry(*cause);
                failures.or_default().add(1, now);
                of.preparing.remove(phone);
            }
            gnb::Event::PhoneSentAway { phone, .. } => {
                let of = self.of(gnb);
                of.preparations.add(1, now);
                of.execution_requests.add(1, now);
                of.preparing.remove(phone);
                of.away.insert(*phone, now.time);
            }
            gnb::Event::PhoneExpected { .. } => {
                let of = self.of(gnb);
                of.allocation_requests.add(1, now);
                of.allocations.add(1, now);
            }
            gnb::Event::PhoneNotTaken { cause } => {
                let of = self.of(gnb);
                of.allocation_requests.add(1, now);
                of.allocation_failures
                    .entry(*cause)
                    .or_default()
                    .add(1, now);
            }
            gnb::Event::PhoneReleased { phone, reason, .. } => {
                // Most phones do not leave because of a handover, and most gNBs may have none.
                let Some(of) = self.gnbs.get_mut(&gnb) else {
                    return;
                };
                if of.preparing.remove(phone) {
                    let failures = of.preparations_ended.entry(*reason);
                    failures.or_default().add(1, now);
                }
                if let Some(since) = of.away.remove(phone) {
                    of.ended(*reason, since, now);
                }
            }
            _ => {}
        }
    }

    fn of(&mut self, gnb: NodeId) -> &mut OfGnb {
        self.gnbs.entry(gnb).or_default()
    }

    pub(super) fn restarted(&mut self, gnb: NodeId) {
        if let Some(of) = self.gnbs.get_mut(&gnb) {
            of.preparing.clear();
            of.away.clear();
        }
    }

    pub(super) fn close(&mut self, add: Add<'_>) {
        for (gnb, of) in &mut self.gnbs {
            of.close(&mut |what, part, value| add(*gnb, what, part, value));
        }
    }
}

impl OfGnb {
    /// The gNB let go a phone that it had told to go to another one.
    fn ended(&mut self, reason: ReleaseReason, since: u64, now: Now) {
        const ARRIVED: Cause = Cause::RadioNetwork(CauseRadioNetwork::SuccessfulHandover);
        if [
            ReleaseReason::HandedOver,
            ReleaseReason::Command(Some(ARRIVED)),
        ]
        .contains(&reason)
        {
            self.executions.add(1, now);
            self.times.add(now.time - since, now);
        } else {
            let failures = self.execution_failures.entry(reason);
            failures.or_default().add(1, now);
        }
    }

    fn close(&mut self, add: super::Add<'_>) {
        for (counter, what) in [
            (
                &mut self.preparation_requests,
                Measurement::PreparationRequests,
            ),
            (&mut self.preparations, Measurement::Preparations),
            (
                &mut self.allocation_requests,
                Measurement::AllocationRequests,
            ),
            (&mut self.allocations, Measurement::Allocations),
            (&mut self.execution_requests, Measurement::ExecutionRequests),
            (&mut self.executions, Measurement::Executions),
        ] {
            add(what, Part::Whole, counter.close());
        }
        for (cause, failures) in &mut self.preparation_failures {
            let part = Part::NotPrepared(*cause);
            add(Measurement::PreparationFailures, part, failures.close());
        }
        for (reason, failures) in &mut self.preparations_ended {
            let part = Part::Ended(*reason);
            add(Measurement::PreparationFailures, part, failures.close());
        }
        for (cause, failures) in &mut self.allocation_failures {
            let part = Part::NotPrepared(Some(*cause));
            add(Measurement::AllocationFailures, part, failures.close());
        }
        for (reason, failures) in &mut self.execution_failures {
            let part = Part::Ended(*reason);
            add(Measurement::ExecutionFailures, part, failures.close());
        }
        if let Some((mean, max)) = self.times.close() {
            add(Measurement::ExecutionTimeMean, Part::Whole, mean);
            add(Measurement::ExecutionTimeMax, Part::Whole, max);
        }
    }
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::{ngap::RanUeNgapId, xnap};
    use rusty_core_gnb::HandoverPath;

    use super::*;

    const GNB: NodeId = NodeId::new(100, 1);
    const OTHER: NodeId = NodeId::new(100, 2);
    const PHONE: NodeId = NodeId::new(200, 1);
    const RAN_UE_ID: RanUeNgapId = RanUeNgapId(1);
    const REFUSED: HandoverCause = HandoverCause::Xn(xnap::Cause::RadioNetwork(
        xnap::CauseRadioNetwork::CellNotAvailable,
    ));
    const LEFT: gnb::Event = gnb::Event::PhoneSentAway {
        phone: PHONE,
        to: OTHER,
    };

    fn released(reason: ReleaseReason) -> gnb::Event {
        gnb::Event::PhoneReleased {
            phone: PHONE,
            ran_ue_id: RAN_UE_ID,
            reason,
        }
    }

    fn report(handovers: &mut Handovers, events: &[(u64, NodeId, gnb::Event)]) {
        for (milliseconds, gnb, event) in events {
            let now = Now {
                time: milliseconds * 1_000_000,
                event: serde_json::from_value((*milliseconds).into()).unwrap(),
            };
            handovers.reported(*gnb, event, now);
        }
    }

    /// What is not 0.
    fn closed(handovers: &mut Handovers) -> Vec<(NodeId, Measurement, Part, u64)> {
        let mut values = Vec::new();
        handovers.close(&mut |gnb, what, part, (value, cause)| {
            assert_eq!(value == 0, cause.is_none(), "{what:?}");
            if value > 0 {
                values.push((gnb, what, part, value));
            }
        });
        values
    }

    #[test]
    fn a_handover_counts_at_both_gnbs() {
        let mut handovers = Handovers::default();
        assert_eq!(closed(&mut handovers), []);
        let path = HandoverPath::Xn;
        let (phone, to) = (PHONE, OTHER);
        let ran_ue_id = RAN_UE_ID;
        let events = [
            (1, GNB, gnb::Event::HandoverRequested { phone, to, path }),
            (2, OTHER, gnb::Event::PhoneExpected { ran_ue_id }),
            (3, GNB, LEFT),
        ];
        report(&mut handovers, &events);
        let whole = |gnb, what| (gnb, what, Part::Whole, 1);
        assert_eq!(
            closed(&mut handovers),
            [
                whole(GNB, Measurement::PreparationRequests),
                whole(GNB, Measurement::Preparations),
                whole(GNB, Measurement::ExecutionRequests),
                whole(OTHER, Measurement::AllocationRequests),
                whole(OTHER, Measurement::Allocations),
            ]
        );
        // The end can be in a later interval, and only counts once.
        let end = released(ReleaseReason::HandedOver);
        report(&mut handovers, &[(10, GNB, end.clone()), (11, GNB, end)]);
        let time = |what| (GNB, what, Part::Whole, 7);
        assert_eq!(
            closed(&mut handovers),
            [
                whole(GNB, Measurement::Executions),
                time(Measurement::ExecutionTimeMean),
                time(Measurement::ExecutionTimeMax),
            ]
        );
    }

    #[test]
    fn each_failure_has_its_cause() {
        let mut handovers = Handovers::default();
        let failed = |cause| gnb::Event::HandoverFailed {
            phone: PHONE,
            cause,
        };
        let events = [
            (1, OTHER, gnb::Event::PhoneNotTaken { cause: REFUSED }),
            (2, GNB, failed(Some(REFUSED))),
            (3, GNB, failed(None)),
        ];
        report(&mut handovers, &events);
        let failures = Measurement::PreparationFailures;
        let refused = Part::NotPrepared(Some(REFUSED));
        assert_eq!(
            closed(&mut handovers),
            [
                (GNB, failures, Part::NotPrepared(None), 1),
                (GNB, failures, refused.clone(), 1),
                (OTHER, Measurement::AllocationRequests, Part::Whole, 1),
                (OTHER, Measurement::AllocationFailures, refused, 1),
            ]
        );
    }

    #[test]
    fn the_end_of_the_connection_says_whether_the_phone_arrived() {
        let command = |cause| ReleaseReason::Command(Some(Cause::RadioNetwork(cause)));
        let arrived = command(CauseRadioNetwork::SuccessfulHandover);
        let lost = command(CauseRadioNetwork::RadioConnectionWithUeLost);
        for (reason, has_arrived) in [
            (ReleaseReason::HandedOver, true),
            (arrived, true),
            (lost, false),
            (ReleaseReason::HandoverExpired, false),
            (ReleaseReason::Command(None), false),
        ] {
            let mut handovers = Handovers::default();
            // A phone that was not told to go does not count.
            report(&mut handovers, &[(1, GNB, released(reason))]);
            assert_eq!(closed(&mut handovers), []);
            report(
                &mut handovers,
                &[(1, GNB, LEFT), (2, GNB, released(reason))],
            );
            let ends = closed(&mut handovers).split_off(2);
            let expected = if has_arrived {
                vec![
                    (GNB, Measurement::Executions, Part::Whole, 1),
                    (GNB, Measurement::ExecutionTimeMean, Part::Whole, 1),
                    (GNB, Measurement::ExecutionTimeMax, Part::Whole, 1),
                ]
            } else {
                let part = Part::Ended(reason);
                vec![(GNB, Measurement::ExecutionFailures, part, 1)]
            };
            assert_eq!(ends, expected, "{reason:?}");
        }
    }

    /// A preparation has one end, whatever comes later.
    #[test]
    fn a_connection_that_ends_during_the_preparation_is_a_failure() {
        let (phone, to, path) = (PHONE, OTHER, HandoverPath::Xn);
        let asked = gnb::Event::HandoverRequested { phone, to, path };
        let failed = gnb::Event::HandoverFailed { phone, cause: None };
        let end = released(ReleaseReason::AmfLost);
        for (between, expected) in [(None, 1), (Some(failed), 0), (Some(LEFT), 0)] {
            let mut handovers = Handovers::default();
            let mut events = vec![(1, GNB, asked.clone())];
            events.extend(between.map(|event| (2, GNB, event)));
            events.extend([(3, GNB, end.clone()), (4, GNB, end.clone())]);
            report(&mut handovers, &events);
            let ended = Part::Ended(ReleaseReason::AmfLost);
            let found = closed(&mut handovers)
                .into_iter()
                .filter(|(_, what, part, _)| {
                    (*what, part) == (Measurement::PreparationFailures, &ended)
                })
                .count();
            assert_eq!(found, expected, "{events:?}");
        }
        let mut handovers = Handovers::default();
        report(&mut handovers, &[(1, GNB, asked)]);
        handovers.restarted(GNB);
        report(&mut handovers, &[(2, GNB, end)]);
        let requested = (GNB, Measurement::PreparationRequests, Part::Whole, 1);
        assert_eq!(closed(&mut handovers), [requested]);
    }

    #[test]
    fn a_gnb_that_restarts_has_sent_nobody_away() {
        let mut handovers = Handovers::default();
        report(&mut handovers, &[(1, GNB, LEFT), (1, OTHER, LEFT)]);
        handovers.restarted(GNB);
        let end = released(ReleaseReason::HandedOver);
        report(&mut handovers, &[(2, GNB, end.clone()), (2, OTHER, end)]);
        let arrived = closed(&mut handovers);
        let arrived = arrived
            .iter()
            .filter(|(_, what, ..)| *what == Measurement::Executions);
        assert_eq!(arrived.map(|(gnb, ..)| *gnb).collect::<Vec<_>>(), [OTHER]);
    }
}
