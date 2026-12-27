//! Makes the steps of a scenario happen.

use std::time::Duration;

use rusty_core_node::{Ctx, Input, Node, NodeId, Time};
use serde::{Deserialize, Serialize};

use crate::Message;

/// The user of all phones and the operator of the AMF, who do what the timeline of the
/// scenario says.
///
/// It is a node, so that a saved run contains the steps that are still to come.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Timeline {
    steps: Vec<Step>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Step {
    /// Time since the start of the run.
    pub(crate) at: Duration,
    /// Who has to do something.
    pub(crate) node: NodeId,
    pub(crate) command: Message,
}

/// A step is due: the one with this number, from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepDue(usize);

/// A timeline reports nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoEvent {}

impl Timeline {
    /// The node has to start at time zero.
    pub(crate) const fn new(steps: Vec<Step>) -> Self {
        Self { steps }
    }

    pub(crate) fn steps(&self) -> impl Iterator<Item = (Time, NodeId, &Message)> {
        let steps = self.steps.iter();
        steps.map(|step| (Time::ZERO.after(step.at), step.node, &step.command))
    }
}

impl Node for Timeline {
    type Message = Message;
    type Timer = StepDue;
    type Event = NoEvent;

    fn handle(&mut self, input: Input<Message, StepDue>, ctx: &mut Ctx<'_, Self>) {
        match input {
            // Timers for the same instant expire in the order in which they were
            // set, so steps at the same time keep their order.
            Input::Start => {
                for (number, step) in self.steps.iter().enumerate() {
                    ctx.set_timer(step.at, StepDue(number));
                }
            }
            Input::Timer(StepDue(number)) => {
                if let Some(step) = self.steps.get(number) {
                    ctx.send(step.node, step.command.clone());
                }
            }
            // Nobody has a reason to send it anything.
            Input::Message { .. } => {}
        }
    }
}
