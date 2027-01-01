//! Which steps of the scenario hold for a limit.

use rusty_core_node::{EventId, EventKind, NodeId, RunEvent};
use rusty_core_scenario::{FaultInterface, LimitChange, Name, NamedStep};
use rusty_core_setup::{Event, Limit, Message, StepEvent, Timer};
use rusty_core_types::collections::BTreeMap;

/// A limit as rows name it.
#[derive(Clone, Copy)]
pub(super) enum Place {
    /// How many phones a gNB takes.
    Phones(NodeId),
    /// The limit, its node, and the other end of a link.
    Between(Limit, NodeId, Option<NodeId>),
}

/// The steps that change limits and hold now, in the order in which they began.
#[derive(Clone, Default)]
pub(super) struct Held {
    /// The number of each step that changes limits.
    numbers: BTreeMap<String, usize>,
    now: Vec<HeldStep>,
}

#[derive(Clone)]
struct HeldStep {
    /// Its place among the steps of the scenario.
    number: usize,
    /// The event in which it began.
    began: EventId,
}

impl Held {
    /// Learns steps of a run, whose first one has this number, before anything happens because of them.
    pub(super) fn learn(&mut self, steps: &[NamedStep], first: usize) {
        let of_limits = steps
            .iter()
            .zip(first..)
            .filter(|(step, _)| step.limits.is_some());
        self.numbers
            .extend(of_limits.map(|(step, number)| (step.name.clone(), number)));
    }

    /// Has to see every event of a run, in their order.
    pub(super) fn follow(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let EventKind::Reported(Event::Step(said)) = &event.kind else {
            return;
        };
        let Some(&number) = self.numbers.get(&said.step().step) else {
            return;
        };
        let holds = match said {
            StepEvent::Began { .. } | StepEvent::NextRound { .. } => true,
            StepEvent::Undone(_) => false,
            // One that never began does not hold, and the end of the run changes nothing. A limit has no stages.
            StepEvent::NextStage { .. }
            | StepEvent::NeverBegan { .. }
            | StepEvent::CutShort { .. } => return,
        };
        self.now.retain(|held| held.number != number);
        if holds {
            let began = event.id;
            self.now.push(HeldStep { number, began });
        }
    }

    /// The numbers of those that hold for this limit.
    pub(super) fn at(
        &self,
        place: Place,
        steps: &[NamedStep],
        names: &BTreeMap<NodeId, String>,
    ) -> Vec<usize> {
        let held = self.holding(place, steps, names);
        held.map(|held| held.number).collect()
    }

    /// The label that a row about this limit gets from the newest of them that is a fault.
    pub(super) fn label(
        &self,
        place: Place,
        steps: &[NamedStep],
        names: &BTreeMap<NodeId, String>,
    ) -> Option<u64> {
        let held = self.holding(place, steps, names);
        let mut faults = held.filter(|held| steps.get(held.number).is_some_and(|step| step.fault));
        faults.next_back().map(|held| held.began.as_u64())
    }

    fn holding(
        &self,
        place: Place,
        steps: &[NamedStep],
        names: &BTreeMap<NodeId, String>,
    ) -> impl DoubleEndedIterator<Item = &HeldStep> {
        self.now.iter().filter(move |held| {
            let step = steps.get(held.number);
            let change = step.and_then(|step| step.limits.as_ref());
            change.is_some_and(|change| is_about(change, place, names))
        })
    }
}

fn is_about(change: &LimitChange, place: Place, names: &BTreeMap<NodeId, String>) -> bool {
    let is = |name: &Name, node| names.get(&node).is_some_and(|other| other == name.as_str());
    match (change, place) {
        (LimitChange::Cell { gnb, change }, Place::Phones(node)) => {
            change.phones.is_some() && is(gnb, node)
        }
        (LimitChange::Cell { gnb, change }, Place::Between(limit, node, _)) => {
            let rate = match limit {
                Limit::Downlink => change.downlink,
                Limit::Uplink => change.uplink,
                _ => return false,
            };
            (rate.is_some() || change.delay.is_some() || change.queue.is_some()) && is(gnb, node)
        }
        (
            LimitChange::Links {
                interface,
                from,
                to,
                ..
            },
            Place::Between(limit, node, peer),
        ) => {
            on(limit) == Some(*interface)
                && from.as_ref().is_none_or(|from| is(from, node))
                && to
                    .as_ref()
                    .is_none_or(|to| peer.is_some_and(|peer| is(to, peer)))
        }
        (LimitChange::Function { function, change }, Place::Between(limit, node, _)) => {
            let is_meant = match limit {
                Limit::Function => {
                    change.at_once.is_some() || change.time.is_some() || change.queue.is_some()
                }
                Limit::UserPlane => {
                    let packets = change.user_plane;
                    packets.packets.is_some() || packets.rate.is_some() || packets.queue.is_some()
                }
                _ => return false,
            };
            is_meant && is(function, node)
        }
        (LimitChange::Links { .. } | LimitChange::Function { .. }, Place::Phones(_)) => false,
    }
}

const fn on(limit: Limit) -> Option<FaultInterface> {
    Some(match limit {
        Limit::Downlink | Limit::Uplink | Limit::Function | Limit::UserPlane => return None,
        Limit::N2 => FaultInterface::N2,
        Limit::N3 => FaultInterface::N3,
        Limit::N4 => FaultInterface::N4,
        Limit::N6 => FaultInterface::N6,
        Limit::Xn => FaultInterface::Xn,
        Limit::Sbi => FaultInterface::Sbi,
    })
}
