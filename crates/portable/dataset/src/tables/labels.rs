//! Which fault or misbehavior each event goes back to.

use std::collections::{BTreeMap, BTreeSet};

use rusty_core_node::{EventId, EventKind, FaultEffect, NodeId, RunEvent};
use rusty_core_scenario::NamedStep;
use rusty_core_setup::{Event, LimitEvent, Message, StepEvent, Timer};
use rusty_core_ue as ue;

/// Follows the causes of a run while it goes on.
///
/// The label of an event is the number of the last event behind it that was injected: a fault, the
/// report of a phone that it misbehaves, or what the timeline said about a step that is a fault
/// in another way. That one can have a label too. It only comes from
/// causes, and never from what an event looks like.
#[derive(Clone, Default)]
pub(super) struct Labels {
    /// The names of the steps that do something that says so itself.
    show_themselves: BTreeSet<String>,
    /// The input that a node handles now, and the label of what the node does next.
    current: Option<(u64, Option<u64>)>,
    /// The labels of events that can still cause others. Those without a label are left out, so
    /// a run without faults and misbehavior needs no memory for this.
    pending: BTreeMap<u64, Pending>,
    /// Events that cause no more once the next input is handled. A copy of a message can still
    /// name them until then, although a later fault struck the original.
    ending: Vec<u64>,
    /// What was said about steps that are faults, but do nothing that says so itself.
    steps: BTreeSet<u64>,
    /// What tells a phone to misbehave although that is no fault: the beginning of such a step, and
    /// the messages because of it that are under way.
    harmless: BTreeSet<u64>,
    /// Whether the input that a node handles now is one of these messages.
    is_harmless: bool,
}

#[derive(Clone)]
struct Pending {
    label: u64,
    /// How many parts of the message are under way, besides the one that ends it.
    parts: u32,
    /// For a timer and the start of a node, whose it is. It is gone if that node restarts.
    only_for: Option<NodeId>,
}

impl Labels {
    /// Learns the steps of a run, before anything happens because of them.
    pub(super) fn learn(&mut self, steps: &[NamedStep]) {
        let shown = steps.iter().filter(|step| step.shows_itself);
        self.show_themselves
            .extend(shown.map(|step| step.name.clone()));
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
        let label = match self.current {
            Some((input, label)) if Some(input) == cause => label,
            _ => cause.and_then(|cause| {
                let of_step = self.steps.contains(&cause).then_some(cause);
                of_step.or_else(|| Some(self.pending.get(&cause)?.label))
            }),
        };
        let label = from_limit.or(label);
        match &event.kind {
            // It is about a whole interval, and not only about its cause.
            EventKind::Reported(Event::Measured(_)) => return None,
            EventKind::Input(_) => {
                // Each message arrives once, or in parts, and each timer expires once.
                self.arrived(cause);
                for id in std::mem::take(&mut self.ending) {
                    self.arrived(Some(id));
                }
                self.current = Some((id, label));
                self.is_harmless = cause.is_some_and(|cause| self.harmless.remove(&cause));
            }
            EventKind::Lost(_) => self.arrived(cause),
            EventKind::Sent { .. } => {
                self.remember(id, label, None);
                if cause.is_some_and(|cause| self.harmless.contains(&cause)) {
                    self.harmless.insert(id);
                }
            }
            EventKind::TimerSet { .. } => self.remember(id, label, Some(event.node)),
            EventKind::TimerCancelled { set } => self.forget(Some(set.as_u64())),
            EventKind::Reported(Event::Phone(ue::Event::Misbehaves(_))) if !self.is_harmless => {
                self.current = cause.map(|cause| (cause, Some(id)));
            }
            EventKind::Reported(Event::Limit(LimitEvent::Dropped { rest, .. })) => {
                self.ending.extend(cause);
                if rest.is_some() {
                    self.remember(id, label, None);
                }
            }
            EventKind::Reported(Event::Limit(
                LimitEvent::Returned { .. } | LimitEvent::SentAgain { .. },
            )) => {
                self.ending.extend(cause);
                self.remember(id, label, None);
            }
            EventKind::Reported(Event::Limit(LimitEvent::Waited { more: true, .. })) => {
                let pending = cause.and_then(|cause| self.pending.get_mut(&cause));
                if let Some(pending) = pending {
                    pending.parts += 1;
                }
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
                self.injected((id, own), cause, event.node, effect);
            }
        }
        label
    }

    /// A message is at its end, or a part of it. Nothing else has parts.
    fn arrived(&mut self, id: Option<u64>) {
        match id.and_then(|id| self.pending.get_mut(&id)) {
            Some(pending) if pending.parts > 0 => pending.parts -= 1,
            _ => self.forget(id),
        }
    }

    /// The event causes nothing more.
    fn forget(&mut self, id: Option<u64>) {
        if let Some(id) = id {
            self.pending.remove(&id);
        }
    }

    fn remember(&mut self, id: u64, label: Option<u64>, only_for: Option<NodeId>) {
        if let Some(label) = label {
            let pending = Pending {
                label,
                parts: 0,
                only_for,
            };
            self.pending.insert(id, pending);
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
            (_, true) if !shows_itself => _ = self.steps.insert(id),
            (_, false) if shows_itself => _ = self.harmless.insert(id),
            _ => {}
        }
    }

    /// `own` is the label of what follows from it.
    fn injected(
        &mut self,
        (id, own): (u64, Option<u64>),
        cause: Option<u64>,
        node: NodeId,
        effect: &FaultEffect<'_, Message>,
    ) {
        match effect {
            FaultEffect::Dropped => self.ending.extend(cause),
            FaultEffect::Delayed { .. } | FaultEffect::Changed(_) => {
                self.remember(id, own, None);
                self.ending.extend(cause);
            }
            // The original still arrives with the same cause.
            FaultEffect::Duplicated { .. } => self.remember(id, own, None),
            FaultEffect::LostUnderWay { request, .. } => self.arrived(Some(request.as_u64())),
            FaultEffect::Disconnected { .. } => {
                self.remember(id, own, None);
                self.ending.push(id);
            }
            FaultEffect::Restarted => {
                // Its timers are gone without a word, and a start that is still to come.
                self.pending
                    .retain(|_, pending| pending.only_for != Some(node));
                self.remember(id, own, Some(node));
            }
            // It sends nothing, and what phones do about it comes from what they measure.
            FaultEffect::Weakened { .. } => {}
            FaultEffect::Failed | FaultEffect::Started => {
                self.pending
                    .retain(|_, pending| pending.only_for != Some(node));
                // What phones hear and what is lost on the way to it follows from it, for as long as it is off.
                if own == Some(id) {
                    self.steps.insert(id);
                } else {
                    self.remember(id, own, Some(node));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU64, time::Duration};

    use rusty_core_node::{Observer, Time};
    use rusty_core_scenario::Scenario;
    use rusty_core_setup::{AnyNode, CellLimits, LinkKind, LinkLimits, NetworkLimits, Simulation};

    use super::*;

    /// Follows a run, and knows which events nothing has followed yet.
    #[derive(Default)]
    struct Open {
        labels: Labels,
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
            let cause = event.cause.map(EventId::as_u64);
            match &event.kind {
                EventKind::Input(_) => {
                    if let Some(cause) = cause {
                        assert!(self.arrived(cause) || self.timers.remove(&cause).is_some());
                    }
                    let open = |id| self.inputs.contains_key(id) || self.timers.contains_key(id);
                    let pending = self.labels.pending.keys();
                    assert_eq!(pending.filter(|id| !open(id)).count(), 0);
                    self.most = self.most.max(self.labels.pending.len());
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
            delay: Duration::from_millis(1),
            queue: Some(100),
            phones: Some(8),
        };
        let cells = gnbs.map(|(id, _)| (id, limits)).collect();
        let link = |rate, queue| LinkLimits {
            rate: NonZeroU64::new(rate),
            delay: Duration::from_millis(1),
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
