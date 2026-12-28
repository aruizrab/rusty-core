//! What stands between the nodes of a run.

use rusty_core_node::{EventKind, RunEvent, Time};
use rusty_core_sim::{Action, Hook, Interference, Nodes, Report, Sending};
use serde::{Deserialize, Serialize};

use crate::{
    AnyNode, Event, Expected, Faults, Message, Timer, measurements::Measurements,
    timeline::Timeline,
};

/// Makes the steps of a scenario happen and measures the nodes. It is saved with the run.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Between {
    /// What should come out of what the phones were told so far.
    pub expected: Expected,
    pub(crate) timeline: Timeline,
    pub(crate) faults: Faults,
    pub(crate) measurements: Measurements,
}

impl Hook<AnyNode> for Between {
    fn sending(&mut self, sending: &Sending<'_, Message>) -> Vec<Interference<Message>> {
        self.faults.sending(sending)
    }

    fn next_time(&self) -> Option<Time> {
        self.timeline.next_time()
    }

    fn gives_way(&self) -> bool {
        self.timeline.gives_way()
    }

    fn act(&mut self, now: Time, nodes: &dyn Nodes<AnyNode>) -> Option<Action<AnyNode>> {
        self.timeline
            .act(now, nodes, &mut self.faults, &mut self.expected)
    }

    fn observes(&self) -> bool {
        true
    }

    fn observe(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if matches!(event.kind, EventKind::Reported(Event::Step(_))) {
            self.timeline.said(event.id);
        }
        self.measurements.add(event);
    }

    fn next_report(&self) -> Option<Time> {
        self.measurements.next_report()
    }

    fn report(&mut self) -> Vec<Report<Event>> {
        self.measurements.report()
    }
}
