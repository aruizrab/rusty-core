//! Which fault or misbehavior each event goes back to.

use std::collections::BTreeMap;

use rusty_core_node::{EventId, EventKind, FaultEffect, RunEvent};
use rusty_core_setup::{Event, Message, Timer};
use rusty_core_ue as ue;

/// Follows the causes of a run while it goes on.
///
/// The label of an event is the number of the last event behind it that was injected: a fault, or
/// the report of a phone that it misbehaves. That one can have a label too. It only comes from
/// causes, and never from what an event looks like.
#[derive(Default)]
pub(super) struct Labels {
    /// The input that a node handles now, and the label of what the node does next.
    current: Option<(u64, Option<u64>)>,
    /// The labels of events that can still cause others. Those without a label are left out, so
    /// a run without faults needs no memory for this.
    pending: BTreeMap<u64, u64>,
}

impl Labels {
    /// The label of the next event. Has to see every event of a run, in their order.
    pub(super) fn next(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> Option<u64> {
        let id = event.id.as_u64();
        // Without a cause, an event has no label. But what it causes can have one.
        let cause = event.cause.map(EventId::as_u64);
        let label = match self.current {
            Some((input, label)) if Some(input) == cause => label,
            _ => cause.and_then(|cause| self.pending.get(&cause).copied()),
        };
        match &event.kind {
            EventKind::Input(_) => {
                // Each message arrives once, and each timer expires once.
                self.forget(cause);
                self.current = Some((id, label));
            }
            EventKind::Lost(_) => self.forget(cause),
            EventKind::Sent { .. } | EventKind::TimerSet { .. } => {
                self.pending.extend(label.map(|label| (id, label)));
            }
            EventKind::TimerCancelled { set } => self.forget(Some(set.as_u64())),
            EventKind::Reported(Event::Phone(ue::Event::Misbehaves(_))) => {
                self.current = cause.map(|cause| (cause, Some(id)));
            }
            EventKind::Reported(_) => {}
            EventKind::Fault { effect, .. } => self.injected(id, effect),
        }
        label
    }

    /// The event causes nothing more.
    fn forget(&mut self, id: Option<u64>) {
        if let Some(id) = id {
            self.pending.remove(&id);
        }
    }

    fn injected(&mut self, id: u64, effect: &FaultEffect<'_, Message>) {
        match effect {
            // Nothing follows from these.
            FaultEffect::Dropped => {}
            FaultEffect::LostUnderWay { request, .. } => self.forget(Some(request.as_u64())),
            FaultEffect::Delayed { .. }
            | FaultEffect::Changed(_)
            | FaultEffect::Duplicated { .. }
            | FaultEffect::Restarted
            | FaultEffect::Disconnected { .. } => {
                self.pending.insert(id, id);
            }
        }
    }
}
