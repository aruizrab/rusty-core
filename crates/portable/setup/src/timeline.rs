//! Makes the steps of a scenario happen.

use std::time::Duration;

use rusty_core_gnb as gnb;
use rusty_core_node::{Ctx, Input, Node, NodeId, Time};
use serde::{Deserialize, Serialize};

use crate::Message;

/// The user of all phones and the operator of the AMF, who do what the timeline of the
/// scenario says, and what is added to it.
///
/// It is a node, so that a saved run contains the steps that are still to come.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Timeline {
    steps: Vec<Step>,
}

/// What somebody adds to a run while it goes on. The timeline sends it to itself, so that
/// everything that follows from it has a cause.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// The names of the new phones that are listed one by one.
    pub phones: Vec<String>,
    /// The names of the new groups of phones.
    pub groups: Vec<String>,
    /// The names of the new faults.
    pub faults: Vec<String>,
    /// What the gNBs learn right away.
    pub(crate) neighbors: Vec<(NodeId, gnb::Command)>,
    /// What the phones and the operators do.
    pub(crate) steps: Vec<Step>,
}

impl Change {
    /// How many steps the timeline gets, with those of the new groups.
    #[must_use]
    pub const fn step_count(&self) -> usize {
        self.steps.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
            Input::Message {
                message: Message::Change(change),
                ..
            } => {
                let now = ctx.now().since(Time::ZERO);
                let numbers = self.steps.len()..;
                for (step, number) in change.steps.iter().zip(numbers) {
                    ctx.set_timer(step.at.saturating_sub(now), StepDue(number));
                }
                self.steps.extend(change.steps);
                for (gnb, command) in change.neighbors {
                    ctx.send(gnb, Message::GnbCommand(command));
                }
            }
            // Nobody has a reason to send it anything else.
            Input::Message { .. } => {}
        }
    }
}
