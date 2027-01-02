//! Which steps of the scenario hold for a limit or a rate.

use rusty_core_codec::rate::Way;
use rusty_core_node::{EventId, EventKind, NodeId, RunEvent};
use rusty_core_scenario::{FaultInterface, LimitChange, Name, NamedStep, RateChange};
use rusty_core_setup::{Event, Limit, Message, StepEvent, Timer};
use rusty_core_types::{Snssai, collections::BTreeMap};

/// A limit as rows name it.
#[derive(Clone, Copy)]
pub(super) enum Place<'a> {
    /// How many phones a gNB takes.
    Phones(NodeId),
    /// The limit, its node, and the other end of a link.
    Between(Limit, NodeId, Option<NodeId>),
    /// How much a phone may send or receive in a data session of this slice.
    SessionRate(Way, Option<Snssai>),
    /// The same for all data sessions of a phone together.
    PhoneRate(Way),
    /// The same for those in one slice, which no step changes.
    SliceRate,
    /// How much a flow with this name may carry in a data session of this slice, if both are known.
    FlowRate(Option<&'a str>, Option<Snssai>),
}

/// The steps that change limits or rates and hold now, in the order in which they began.
#[derive(Clone, Default)]
pub(super) struct Held {
    /// The number of each step that changes limits or rates.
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
            .filter(|(step, _)| step.limits.is_some() || step.rates.is_some());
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
            // One that never began does not hold, and the end of the run changes nothing. Such a step has no stages.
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

    /// The numbers of those that hold for this limit, or of the one that sets this rate.
    pub(super) fn at(
        &self,
        place: Place<'_>,
        steps: &[NamedStep],
        names: &BTreeMap<NodeId, String>,
    ) -> Vec<usize> {
        let held = self.holding(place, steps, names);
        held.into_iter().map(|held| held.number).collect()
    }

    /// The label that a row about this limit gets from the newest of them that is a fault.
    pub(super) fn label(
        &self,
        place: Place<'_>,
        steps: &[NamedStep],
        names: &BTreeMap<NodeId, String>,
    ) -> Option<u64> {
        let held = self.holding(place, steps, names).into_iter();
        let mut faults = held.filter(|held| steps.get(held.number).is_some_and(|step| step.fault));
        faults.next_back().map(|held| held.began.as_u64())
    }

    /// For a rate, that is only the newest, because the others have no effect until it is over. For a limit it is
    /// all, because each can change something else about it. The same goes for a flow without a name, because each step
    /// can be the one that made it.
    fn holding(
        &self,
        place: Place<'_>,
        steps: &[NamedStep],
        names: &BTreeMap<NodeId, String>,
    ) -> Vec<&HeldStep> {
        let holds = |held: &&HeldStep| {
            steps.get(held.number).is_some_and(|step| {
                let limits = step.limits.as_ref();
                let rates = step.rates.as_ref();
                limits.is_some_and(|change| is_about(change, place, names))
                    || rates.is_some_and(|change| sets(change, place))
            })
        };
        if matches!(
            place,
            Place::SessionRate(..) | Place::PhoneRate(_) | Place::FlowRate(Some(_), _)
        ) {
            return self.now.iter().rfind(holds).into_iter().collect();
        }
        self.now.iter().filter(holds).collect()
    }
}

fn is_about(change: &LimitChange, place: Place<'_>, names: &BTreeMap<NodeId, String>) -> bool {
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
        (LimitChange::Links { .. } | LimitChange::Function { .. }, Place::Phones(_))
        | (
            _,
            Place::SessionRate(..) | Place::PhoneRate(_) | Place::SliceRate | Place::FlowRate(..),
        ) => false,
    }
}

fn sets(change: &RateChange, place: Place<'_>) -> bool {
    let (way, uplink, downlink) = match (change, place) {
        (RateChange::Sessions(change), Place::SessionRate(way, slice))
            if slice == Some(change.slice) =>
        {
            (way, change.uplink, change.downlink)
        }
        (RateChange::Phones(change), Place::PhoneRate(way)) => {
            (way, change.uplink, change.downlink)
        }
        (RateChange::Flows(change), Place::FlowRate(name, slice)) => {
            let is_there = change.slice.is_none() || slice.is_none() || change.slice == slice;
            // Without a name, any of them can be the one.
            let mut names = change.flows.keys();
            return is_there && names.any(|own| name.is_none_or(|name| own.as_str() == name));
        }
        _ => return false,
    };
    match way {
        Way::Uplink => uplink.is_some(),
        Way::Downlink => downlink.is_some(),
    }
}

const fn on(limit: Limit) -> Option<FaultInterface> {
    Some(match limit {
        Limit::Downlink | Limit::Uplink | Limit::Function | Limit::UserPlane => return None,
        Limit::N2 => FaultInterface::N2,
        Limit::N3 => FaultInterface::N3,
        Limit::N4 => FaultInterface::N4,
        Limit::N6 => FaultInterface::N6,
        Limit::N9 => FaultInterface::N9,
        Limit::Xn => FaultInterface::Xn,
        Limit::Sbi => FaultInterface::Sbi,
    })
}
