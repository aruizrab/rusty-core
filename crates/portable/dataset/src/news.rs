//! What somebody adds to a run while it is recorded.

use std::collections::BTreeMap;

use rusty_core_node::NodeId;
use rusty_core_scenario::NamedStep;
use rusty_core_setup::{Simulation, TIMELINE, TIMELINE_NAME};

/// How much of a run somebody knows who has watched it so far. To ask it after each change of the
/// run gives what is new.
#[derive(Clone, Copy, Debug)]
pub struct Known {
    steps: usize,
    names: usize,
}

/// What came to a run through a change, for whoever has a name for everything in its events.
#[derive(Clone, Debug)]
pub struct News {
    /// The new steps, whose numbers come after those of the others.
    pub steps: Vec<NamedStep>,
    /// The names of all nodes, also of those from before, if there are new ones.
    pub names: Option<BTreeMap<NodeId, String>>,
}

impl Known {
    /// Everything that there is now.
    #[must_use]
    pub fn new(simulation: &Simulation) -> Self {
        Self {
            steps: simulation.steps.len(),
            names: simulation.names.len(),
        }
    }

    /// What has come since the last time, if anything has. This is fast if there is nothing.
    pub fn learn(&mut self, simulation: &Simulation) -> Option<News> {
        let before = std::mem::replace(self, Self::new(simulation));
        let has_names = self.names > before.names;
        (has_names || self.steps > before.steps).then(|| News {
            steps: simulation
                .steps
                .iter()
                .skip(before.steps)
                .cloned()
                .collect(),
            names: has_names.then(|| simulation.names.clone()),
        })
    }
}

/// With the name of the timeline. It can come later than the others, and is the first new node to be
/// in an event.
#[must_use]
pub fn with_timeline(mut names: BTreeMap<NodeId, String>) -> BTreeMap<NodeId, String> {
    names.insert(TIMELINE, TIMELINE_NAME.to_owned());
    names
}
