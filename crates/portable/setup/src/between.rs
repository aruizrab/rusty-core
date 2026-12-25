//! What stands between the nodes of a run.

use rusty_core_node::{RunEvent, Time};
use rusty_core_sim::{Action, Hook, Interference, Report, Sending};
use serde::{Deserialize, Serialize};

use crate::{AnyNode, Event, Faults, Message, Timer, measurements::Measurements};

/// Makes faults happen and measures the nodes. It is saved with the run.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Between {
    pub(crate) faults: Faults,
    pub(crate) measurements: Measurements,
}

impl Hook<AnyNode> for Between {
    fn sending(&mut self, sending: &Sending<'_, Message>) -> Vec<Interference<Message>> {
        self.faults.sending(sending)
    }

    fn next_time(&self) -> Option<Time> {
        self.faults.next_time()
    }

    fn act(&mut self, now: Time) -> Option<Action<AnyNode>> {
        self.faults.act(now)
    }

    fn observes(&self) -> bool {
        true
    }

    fn observe(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.measurements.add(event);
    }

    fn next_report(&self) -> Option<Time> {
        self.measurements.next_report()
    }

    fn report(&mut self) -> Vec<Report<Event>> {
        self.measurements.report()
    }
}
