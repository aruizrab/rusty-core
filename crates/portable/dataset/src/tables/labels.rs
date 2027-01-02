//! Which fault or misbehavior each event goes back to.

use rusty_core_gnb as gnb;
use rusty_core_node::{EventId, EventKind, Input, NodeId, RunEvent};
use rusty_core_scenario::NamedStep;
use rusty_core_setup::{Event, Limit, LimitEvent, Message, Repeated, StepEvent, Timer};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use rusty_core_ue as ue;

use super::open::Open;

/// What an event passes on to those that it causes.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Trail {
    label: Option<u64>,
    /// What was said about the step that gives the phone behind this its traffic now, if that is a fault. A host that
    /// gets an order of the phone goes on by it, whatever happened to the order on its way.
    traffic: Option<u64>,
}

impl Trail {
    fn known(self) -> Option<Self> {
        (self != Self::default()).then_some(self)
    }
}

/// Follows the causes of a run while it goes on.
///
/// The label of an event is the number of the last event behind it that was injected: a fault, the
/// report of a phone that it misbehaves, or what the timeline said about a step that is a fault
/// in another way. That one can have a label too. It only comes from
/// causes, and never from what an event looks like.
///
/// What goes on by the clock ends the trail. Otherwise, everything that a node does would have the label of a message that
/// came late once, until the end of the run.
#[derive(Clone, Default)]
pub(super) struct Labels {
    /// The names of the steps that do something that says so itself.
    show_themselves: BTreeSet<String>,
    /// The input that a node handles now, and the label of what the node does next.
    current: Option<(u64, Trail)>,
    /// The labels of events that can still cause others. Those without a label are left out, so
    /// a run without faults and misbehavior needs no memory for this.
    pending: Open<Trail>,
    /// The last row of each function that says that it has too much to do, or no more. The function hears of it, unless
    /// a newer one comes first.
    told: BTreeMap<NodeId, u64>,
    /// What was said about steps that are faults, but do nothing that says so itself.
    steps: BTreeSet<u64>,
    /// The names of the steps that give phones other traffic.
    change_traffic: BTreeSet<String>,
    /// Those of [`Self::steps`] with which such a step begins or goes on. The traffic is the fault then.
    traffic: BTreeSet<u64>,
    /// The changes of its traffic that hold for each phone that ever got some by a fault, the newest last, as the phone
    /// keeps them. Those that are faults have what was said about them.
    changes: BTreeMap<NodeId, Vec<(u32, Option<u64>)>>,
    /// What tells a phone to misbehave although that is no fault: the beginning of such a step, and
    /// the messages because of it that are under way.
    harmless: BTreeSet<u64>,
    /// Whether the input that a node handles now is one of these messages.
    is_harmless: bool,
}

impl Labels {
    /// Learns the steps of a run, before anything happens because of them.
    pub(super) fn learn(&mut self, steps: &[NamedStep]) {
        let shown = steps.iter().filter(|step| step.shows_itself);
        self.show_themselves
            .extend(shown.map(|step| step.name.clone()));
        let change_traffic = steps.iter().filter(|step| step.changes_traffic);
        self.change_traffic
            .extend(change_traffic.map(|step| step.name.clone()));
    }

    /// The label of the next event. Has to see every event of a run, in their order. `from_limit` is that of the step
    /// that holds for the limit of the event, if there is one (ADR 22).
    pub(super) fn next(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
        steps: &[NamedStep],
        from_limit: Option<u64>,
    ) -> Option<u64> {
        let id = event.id.as_u64();
        // Without a cause, an event has no label. But what it causes can have one.
        let cause = event.cause.map(EventId::as_u64);
        let mut trail = match self.current {
            Some((input, trail)) if Some(input) == cause => trail,
            _ => cause.map_or_else(Trail::default, |cause| {
                if self.steps.contains(&cause) {
                    Trail {
                        label: Some(cause),
                        traffic: None,
                    }
                } else {
                    self.pending.get(cause).unwrap_or_default()
                }
            }),
        };
        trail.label = from_limit.or(trail.label);
        let is_phone = match &event.kind {
            EventKind::TimerSet { timer, .. } => matches!(timer, Timer::Phone(_)),
            EventKind::Sent { message, .. } => matches!(message.with_keys(), Message::Uplink(_)),
            _ => false,
        };
        // A phone knows that itself. Otherwise, it could have that of another one, by way of the core.
        let changes = self.changes.get(&event.node);
        if is_phone || changes.is_some() {
            let newest = changes.and_then(|changes| changes.last());
            trail.traffic = newest.and_then(|(_, step)| *step);
        }
        if let EventKind::TimerSet { at, timer } = &event.kind {
            // What is due at once still belongs to what came late.
            let is_late = *at <= event.time;
            trail.label = match timer.repeats() {
                Some(Repeated::Traffic) => trail.label.filter(|_| is_late).or(trail.traffic),
                Some(Repeated::Upkeep) => trail.label.filter(|_| is_late),
                None => trail.label,
            };
        }
        let label = trail.label;
        match &event.kind {
            // It is about a whole interval, and not only about its cause.
            EventKind::Reported(Event::Measured(_)) => return None,
            EventKind::Input(input) => {
                self.pending.arrived(cause);
                if let Input::Message { message, .. } = input
                    && let Message::Command(command) = message.with_keys()
                {
                    self.told_phone(event.node, command, label);
                }
                self.current = Some((id, trail));
                self.is_harmless = cause.is_some_and(|cause| self.harmless.remove(&cause));
            }
            EventKind::Lost(_) => self.pending.ended(cause),
            EventKind::Sent { .. } => {
                self.pending.sent(id, trail.known());
                if cause.is_some_and(|cause| self.harmless.contains(&cause)) {
                    self.harmless.insert(id);
                }
            }
            EventKind::TimerSet { .. } => self.pending.timer_set(id, trail.known(), event.node),
            EventKind::TimerCancelled { set } => self.pending.forget(Some(set.as_u64())),
            EventKind::Reported(Event::Phone(ue::Event::Misbehaves(_))) if !self.is_harmless => {
                let label = Some(id);
                self.current = cause.map(|cause| (cause, Trail { label, ..trail }));
            }
            EventKind::Reported(Event::Limit(
                LimitEvent::Full { limit, .. } | LimitEvent::Free { limit, .. },
            )) if *limit == Limit::Function => {
                let last = self.told.insert(event.node, id);
                self.pending.forget(last);
                self.pending.sent(id, trail.known());
            }
            EventKind::Reported(Event::Limit(said)) => {
                self.pending.limited((id, trail.known()), cause, said);
            }
            // What the gNB does then is because of the limit too.
            EventKind::Reported(Event::Gnb(gnb::Event::Refused)) if from_limit.is_some() => {
                let label = from_limit;
                self.current = cause.map(|cause| (cause, Trail { label, ..trail }));
            }
            EventKind::Reported(Event::Step(said)) => self.said(id, said),
            EventKind::Reported(_) => {}
            EventKind::Fault { fault, effect } => {
                let number = usize::try_from(*fault).ok();
                let step = number.and_then(|number| steps.get(number));
                let own = if step.is_none_or(|step| step.fault) {
                    Some(id)
                } else {
                    label
                };
                let own = Trail {
                    label: own,
                    ..trail
                };
                self.pending
                    .struck((id, own.known()), cause, event.node, effect);
            }
        }
        label
    }

    /// A step tells a phone something.
    fn told_phone(&mut self, phone: NodeId, command: &ue::Command, label: Option<u64>) {
        match command {
            ue::Command::ChangeTraffic { change, .. } => {
                let fault = label.filter(|label| self.traffic.contains(label));
                // What a fault hides needs no memory: it is as harmless as what the phone does by itself.
                if fault.is_some() || self.changes.contains_key(&phone) {
                    let changes = self.changes.entry(phone).or_default();
                    changes.retain(|(other, _)| other != change);
                    changes.push((*change, fault));
                }
            }
            ue::Command::EndTraffic { change } => {
                if let Some(changes) = self.changes.get_mut(&phone) {
                    changes.retain(|(other, _)| change.is_some_and(|change| change != *other));
                }
            }
            _ => {}
        }
    }

    /// The timeline says something about a step.
    fn said(&mut self, id: u64, said: &StepEvent) {
        let name = said.step();
        let shows_itself = self.show_themselves.contains(&name.step);
        match (said, name.fault) {
            (StepEvent::Undone(_), true) => _ = self.steps.insert(id),
            (StepEvent::Undone(_), false) => {}
            // It begins, or goes on.
            (_, true) if !shows_itself => {
                self.steps.insert(id);
                if self.change_traffic.contains(&name.step) {
                    self.traffic.insert(id);
                }
            }
            (_, false) if shows_itself => _ = self.harmless.insert(id),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU64, time::Duration};

    use rusty_core_node::{FaultEffect, NodeId, Observer, Time};
    use rusty_core_scenario::Scenario;
    use rusty_core_setup::{
        AnyNode, CellLimits, LimitEvent, LinkKind, LinkLimits, NetworkLimits, Simulation,
    };
    use rusty_core_types::{Random, collections::BTreeMap};

    use super::super::apparent::{Apparent, Appearance};
    use super::*;

    /// Follows a run, and knows which events nothing has followed yet.
    #[derive(Default)]
    struct Open {
        labels: Labels,
        apparent: Apparent,
        /// The events that show what the scenario does.
        hidden: BTreeSet<u64>,
        steps: Vec<NamedStep>,
        /// What causes a message to arrive, and how often.
        inputs: BTreeMap<u64, usize>,
        /// Also starts, which are gone too if the node restarts.
        timers: BTreeMap<u64, NodeId>,
        most: usize,
    }

    impl Open {
        /// Whether something was still to arrive because of this.
        fn arrived(&mut self, cause: u64) -> bool {
            let Some(count) = self.inputs.get_mut(&cause) else {
                return false;
            };
            *count -= 1;
            if *count == 0 {
                self.inputs.remove(&cause);
            }
            true
        }
    }

    impl Observer<AnyNode> for Open {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            self.labels.next(event, &self.steps, None);
            let id = event.id.as_u64();
            match self.apparent.next(event) {
                Appearance::Hidden => _ = self.hidden.insert(id),
                Appearance::Visible { cause } => {
                    let cause = cause.filter(|cause| self.hidden.contains(cause));
                    assert_eq!(cause, None, "event {id} names what is hidden");
                }
            }
            let cause = event.cause.map(EventId::as_u64);
            match &event.kind {
                EventKind::Input(_) => {
                    if let Some(cause) = cause {
                        assert!(self.arrived(cause) || self.timers.remove(&cause).is_some());
                    }
                    let open = |id| self.inputs.contains_key(id) || self.timers.contains_key(id);
                    let pending = self.labels.pending.ids();
                    let pending = pending.chain(self.apparent.hidden.ids());
                    assert_eq!(pending.filter(|id| !open(id)).count(), 0);
                    self.most = self.most.max(self.labels.pending.ids().len());
                }
                EventKind::Sent { .. } => {
                    self.inputs.insert(id, 1);
                }
                EventKind::TimerSet { .. } => {
                    self.timers.insert(id, event.node);
                }
                EventKind::TimerCancelled { set } => {
                    self.timers.remove(&set.as_u64());
                }
                EventKind::Fault { effect, .. } => match effect {
                    FaultEffect::Dropped => {
                        self.arrived(cause.unwrap());
                    }
                    FaultEffect::Delayed { .. } | FaultEffect::Changed(_) => {
                        self.arrived(cause.unwrap());
                        self.inputs.insert(id, 1);
                    }
                    FaultEffect::Duplicated { .. } => {
                        self.inputs.insert(id, 1);
                    }
                    FaultEffect::LostUnderWay { request, .. } => {
                        self.arrived(request.as_u64());
                    }
                    FaultEffect::Restarted => {
                        self.timers.retain(|_, node| *node != event.node);
                        self.timers.insert(id, event.node);
                    }
                    FaultEffect::Failed => {
                        self.timers.retain(|_, node| *node != event.node);
                    }
                    FaultEffect::Started => {
                        self.timers.insert(id, event.node);
                    }
                    FaultEffect::Disconnected { .. } | FaultEffect::Weakened { .. } => {}
                },
                EventKind::Reported(Event::Limit(LimitEvent::Dropped { rest, .. })) => {
                    self.arrived(cause.unwrap());
                    self.inputs.extend(rest.map(|_| (id, 1)));
                }
                EventKind::Reported(Event::Limit(
                    LimitEvent::Returned { .. } | LimitEvent::SentAgain { .. },
                )) => {
                    self.arrived(cause.unwrap());
                    self.inputs.insert(id, 1);
                }
                EventKind::Reported(Event::Limit(LimitEvent::Waited { more: true, .. })) => {
                    *self.inputs.get_mut(&cause.unwrap()).unwrap() += 1;
                }
                EventKind::Reported(_) | EventKind::Lost(_) => {}
            }
        }
    }

    #[test]
    fn only_what_can_still_cause_something_is_remembered() {
        let yaml = include_str!("../../../../../scenarios/misbehaving-phones.yaml");
        let faults = "timeline:
  a-double: {at: 5s, do: duplicate, by: 10ms, who: {interface: radio}, chance: \"20%\"}
  b-drop: {at: 5s, do: drop, who: {interface: radio}, chance: \"20%\"}
  c-late: {at: 5s, do: delay, by: 5ms, who: {interface: radio}, chance: \"20%\"}
  d-late: {at: 5s, do: delay, by: 5ms, who: {interface: n2}, chance: \"20%\"}
  crash: {at: 12s, do: restart, who: amf}
  crash-again: {at: 12s, do: restart, who: amf}
  cut: {at: 14s, do: disconnect, who: gnb-1}
  cut-off: {at: 15s, for: 2s, do: disconnect, who: gnb-1}
  gone: {at: 18s, for: 3s, do: fail, who: gnb-1}";
        let scenario = Scenario::parse(&yaml.replace("timeline:", faults)).unwrap();
        let simulation = Simulation::new(&scenario).unwrap();
        let mut in_small_cells = simulation.clone();
        let nodes = simulation.sim.nodes();
        let gnbs = nodes.filter(|(_, node)| matches!(node, AnyNode::Gnb(_)));
        let limits = CellLimits {
            downlink: NonZeroU64::new(20_000),
            uplink: NonZeroU64::new(20_000),
            delay: Random::Fixed(1_000_000),
            queue: Some(100),
            phones: Some(8),
        };
        let cells = gnbs.map(|(id, _)| (id, limits)).collect();
        let link = |rate, queue| LinkLimits {
            rate: NonZeroU64::new(rate),
            delay: Random::Fixed(1_000_000),
            queue: Some(queue),
        };
        let links = BTreeMap::from([
            (LinkKind::N2, link(20_000, 300)),
            (LinkKind::N3, link(100_000, 1500)),
            (LinkKind::N4, link(100_000, 500)),
            (LinkKind::N6, link(100_000, 1500)),
        ]);
        let limits = NetworkLimits {
            cells,
            links,
            ..NetworkLimits::default()
        };
        in_small_cells.limit(&limits, Duration::from_millis(100));
        for mut simulation in [simulation, in_small_cells] {
            let mut open = Open {
                steps: scenario.named_steps(),
                ..Open::default()
            };
            open.labels.learn(&open.steps);
            let end = Time::ZERO.after(scenario.stop.at);
            simulation.sim.run_until(end, &mut open);
            assert!(open.most > 10, "{}", open.most);
        }
    }
}
