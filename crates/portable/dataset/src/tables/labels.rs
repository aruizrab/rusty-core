//! Which fault or misbehavior each event goes back to.

use std::collections::BTreeMap;

use rusty_core_node::{EventId, EventKind, FaultEffect, NodeId, RunEvent};
use rusty_core_setup::{Event, Message, Timer};
use rusty_core_ue as ue;

/// Follows the causes of a run while it goes on.
///
/// The label of an event is the number of the last event behind it that was injected: a fault, or
/// the report of a phone that it misbehaves. That one can have a label too. It only comes from
/// causes, and never from what an event looks like.
#[derive(Clone, Default)]
pub(super) struct Labels {
    /// The input that a node handles now, and the label of what the node does next.
    current: Option<(u64, Option<u64>)>,
    /// The labels of events that can still cause others. Those without a label are left out, so
    /// a run without faults and misbehavior needs no memory for this.
    pending: BTreeMap<u64, Pending>,
    /// Events that cause no more once the next input is handled. A copy of a message can still
    /// name them until then, although a later fault struck the original.
    ending: Vec<u64>,
}

#[derive(Clone)]
struct Pending {
    label: u64,
    /// For a timer and the start of a node, whose it is. It is gone if that node restarts.
    only_for: Option<NodeId>,
}

impl Labels {
    pub(super) const fn new() -> Self {
        Self {
            current: None,
            pending: BTreeMap::new(),
            ending: Vec::new(),
        }
    }

    /// The label of the next event. Has to see every event of a run, in their order.
    pub(super) fn next(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> Option<u64> {
        let id = event.id.as_u64();
        // Without a cause, an event has no label. But what it causes can have one.
        let cause = event.cause.map(EventId::as_u64);
        let label = match self.current {
            Some((input, label)) if Some(input) == cause => label,
            _ => cause.and_then(|cause| Some(self.pending.get(&cause)?.label)),
        };
        match &event.kind {
            // It is about a whole interval, and not only about its cause.
            EventKind::Reported(Event::Measured(_)) => return None,
            EventKind::Input(_) => {
                // Each message arrives once, and each timer expires once.
                self.forget(cause);
                for id in std::mem::take(&mut self.ending) {
                    self.forget(Some(id));
                }
                self.current = Some((id, label));
            }
            EventKind::Lost(_) => self.forget(cause),
            EventKind::Sent { .. } => self.remember(id, label, None),
            EventKind::TimerSet { .. } => self.remember(id, label, Some(event.node)),
            EventKind::TimerCancelled { set } => self.forget(Some(set.as_u64())),
            EventKind::Reported(Event::Phone(ue::Event::Misbehaves(_))) => {
                self.current = cause.map(|cause| (cause, Some(id)));
            }
            EventKind::Reported(_) => {}
            EventKind::Fault { effect, .. } => self.injected(id, cause, event.node, effect),
        }
        label
    }

    /// The event causes nothing more.
    fn forget(&mut self, id: Option<u64>) {
        if let Some(id) = id {
            self.pending.remove(&id);
        }
    }

    fn remember(&mut self, id: u64, label: Option<u64>, only_for: Option<NodeId>) {
        if let Some(label) = label {
            self.pending.insert(id, Pending { label, only_for });
        }
    }

    fn injected(
        &mut self,
        id: u64,
        cause: Option<u64>,
        node: NodeId,
        effect: &FaultEffect<'_, Message>,
    ) {
        match effect {
            FaultEffect::Dropped => self.ending.extend(cause),
            FaultEffect::Delayed { .. } | FaultEffect::Changed(_) => {
                self.remember(id, Some(id), None);
                self.ending.extend(cause);
            }
            // The original still arrives with the same cause.
            FaultEffect::Duplicated { .. } => self.remember(id, Some(id), None),
            FaultEffect::LostUnderWay { request, .. } => self.forget(Some(request.as_u64())),
            FaultEffect::Disconnected { .. } => {
                self.remember(id, Some(id), None);
                self.ending.push(id);
            }
            FaultEffect::Restarted => {
                // Its timers are gone without a word, and a start that is still to come.
                self.pending
                    .retain(|_, pending| pending.only_for != Some(node));
                self.remember(id, Some(id), Some(node));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use rusty_core_node::{Observer, Time};
    use rusty_core_scenario::Scenario;
    use rusty_core_setup::{AnyNode, Simulation};

    use super::*;

    /// Follows a run, and knows which events nothing has followed yet.
    #[derive(Default)]
    struct Open {
        labels: Labels,
        /// What causes a message to arrive.
        inputs: BTreeSet<u64>,
        /// Also starts, which are gone too if the node restarts.
        timers: BTreeMap<u64, NodeId>,
        most: usize,
    }

    impl Observer<AnyNode> for Open {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            self.labels.next(event);
            let id = event.id.as_u64();
            let cause = event.cause.map(EventId::as_u64);
            match &event.kind {
                EventKind::Input(_) => {
                    if let Some(cause) = cause {
                        assert!(self.inputs.remove(&cause) || self.timers.remove(&cause).is_some());
                    }
                    let open = |id| self.inputs.contains(id) || self.timers.contains_key(id);
                    let pending = self.labels.pending.keys();
                    assert_eq!(pending.filter(|id| !open(id)).count(), 0);
                    self.most = self.most.max(self.labels.pending.len());
                }
                EventKind::Sent { .. } => {
                    self.inputs.insert(id);
                }
                EventKind::TimerSet { .. } => {
                    self.timers.insert(id, event.node);
                }
                EventKind::TimerCancelled { set } => {
                    self.timers.remove(&set.as_u64());
                }
                EventKind::Fault { effect, .. } => match effect {
                    FaultEffect::Dropped => {
                        self.inputs.remove(&cause.unwrap());
                    }
                    FaultEffect::Delayed { .. } | FaultEffect::Changed(_) => {
                        self.inputs.remove(&cause.unwrap());
                        self.inputs.insert(id);
                    }
                    FaultEffect::Duplicated { .. } => {
                        self.inputs.insert(id);
                    }
                    FaultEffect::LostUnderWay { request, .. } => {
                        self.inputs.remove(&request.as_u64());
                    }
                    FaultEffect::Restarted => {
                        self.timers.retain(|_, node| *node != event.node);
                        self.timers.insert(id, event.node);
                    }
                    FaultEffect::Disconnected { .. } => {}
                },
                EventKind::Reported(_) | EventKind::Lost(_) => {}
            }
        }
    }

    #[test]
    fn only_what_can_still_cause_something_is_remembered() {
        let yaml = include_str!("../../../../../scenarios/misbehaving-phones.yaml");
        let faults = "faults:
  a-double: {at: 5s, do: duplicate, by: 10ms, interface: radio, chance: \"20%\"}
  b-drop: {at: 5s, do: drop, interface: radio, chance: \"20%\"}
  c-late: {at: 5s, do: delay, by: 5ms, interface: radio, chance: \"20%\"}
  d-late: {at: 5s, do: delay, by: 5ms, interface: n2, chance: \"20%\"}
  crash: {at: 12s, do: restart, node: amf}
  crash-again: {at: 12s, do: restart, node: amf}
  cut: {at: 14s, do: disconnect, node: gnb-1}

capture:";
        let scenario = Scenario::parse(&yaml.replace("capture:", faults)).unwrap();
        let mut simulation = Simulation::new(&scenario).unwrap();
        let mut open = Open::default();
        let end = Time::ZERO.after(scenario.stop.at);
        simulation.sim.run_until(end, &mut open);
        assert!(open.most > 10, "{}", open.most);
    }
}
