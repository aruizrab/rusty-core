//! Makes the steps of a scenario happen.

use std::collections::BTreeMap;

use rusty_core_node::{EventId, NodeId, Time};
use rusty_core_nssf as nssf;
use rusty_core_pcf as pcf;
use rusty_core_scenario::{Name, NamedStep, PolicyChange, Scenario, Step, What, Withdrawal};
use rusty_core_sim::{Action, Incident, Report, Sim};
use serde::{Deserialize, Serialize};

use crate::{
    AnyNode, Between, Event, Message, SetupError,
    core::{AMF, NSSF, PCF},
};

/// The user of all phones and the operator of the network, who do what the scenario says. No node
/// has this number, but messages and events do.
pub(crate) const TIMELINE: NodeId = NodeId::new(0, 0);
pub(crate) const TIMELINE_NAME: &str = "timeline";

/// What there is to say about a step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum StepEvent {
    /// It begins. What those do who do it has this event as its cause.
    Began(StepName),
    /// It is undone. What happens because of that has this event as its cause.
    Undone(StepName),
}

/// Which step it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepName {
    /// Its name in the scenario.
    pub step: String,
    /// Whether it is a fault.
    pub fault: bool,
}

/// Everything that is still to come. It is saved with the run.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Timeline {
    /// The name of each step at the place of its number.
    names: Vec<StepName>,
    /// The next one last.
    moments: Vec<Moment>,
    /// The last event about each step, which is the cause of what happens next because of it.
    events: BTreeMap<u32, EventId>,
    /// The step about which it said something just now, until it knows the number of that event.
    just_said: Option<u32>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Moment {
    at: Time,
    /// The step that makes it happen.
    step: u32,
    /// Whether everything else at the same time comes first.
    gives_way: bool,
    happens: Happens,
}

#[derive(Clone, Serialize, Deserialize)]
enum Happens {
    Begins,
    /// It is undone for this node.
    Ends(NodeId),
    /// Somebody is told what to do.
    Told(NodeId, Message),
    Struck(NodeId, NodeFault),
}

/// Something that a step does to a node.
#[derive(Clone, Serialize, Deserialize)]
enum NodeFault {
    /// It starts again from this state.
    Restart(Box<AnyNode>),
    /// The association between this gNB and the AMF is lost.
    Disconnect {
        /// Whether the AMF learns of it, and not only the gNB. An AMF that restarts at the same
        /// time does not, because its new life never had this association.
        tells_amf: bool,
    },
}

/// Something that a phone, or the network, is told because of a step.
pub(crate) struct Command {
    pub(crate) at: Time,
    pub(crate) step: u32,
    pub(crate) node: NodeId,
    pub(crate) message: Message,
}

/// Collects what happens when.
struct Plan<'a> {
    scenario: &'a Scenario,
    moments: Vec<(Turn, Moment)>,
}

/// What comes first at the same moment. Within a turn, the steps go in the order of their
/// numbers.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Turn {
    /// What comes back, because it can go away again then.
    Undone,
    /// What is wrong with links from the start, which also strikes what nodes send as they start.
    LinksAtStart,
    Begun,
}

impl Timeline {
    /// Prepares the steps for a run in which every node is as it starts. `by_phones` is what the
    /// steps of phones say, in order.
    ///
    /// # Errors
    ///
    /// If a name belongs to no node.
    pub(crate) fn new(
        scenario: &Scenario,
        by_phones: Vec<Command>,
        sim: &Sim<AnyNode, Between>,
        find: impl Fn(&Name) -> Result<NodeId, SetupError>,
    ) -> Result<Self, SetupError> {
        let mut plan = Plan {
            scenario,
            moments: Vec::new(),
        };
        for (step, number) in scenario.timeline.values().zip(0..) {
            plan.add(step, number, sim, &find)?;
        }
        let told = by_phones.into_iter().map(|told| {
            let moment = Moment {
                at: told.at,
                step: told.step,
                gives_way: false,
                happens: Happens::Told(told.node, told.message),
            };
            (Turn::Begun, moment)
        });
        plan.moments.extend(told);
        // Those of one step at the same time keep their order.
        plan.moments
            .sort_by_key(|(turn, moment)| (moment.at, *turn, moment.step));
        // The network starts before anybody uses it, or a gNB would turn phones away.
        let first = plan
            .moments
            .iter_mut()
            .find(|(turn, _)| *turn == Turn::Begun);
        if let Some((_, moment)) = first.filter(|(_, moment)| moment.at == Time::ZERO) {
            moment.gives_way = true;
        }
        let moments = plan.moments.into_iter().rev().map(|(_, moment)| moment);
        let names = scenario.named_steps().into_iter();
        let names = names.map(|NamedStep { name, fault, .. }| StepName { step: name, fault });
        Ok(Self {
            names: names.collect(),
            moments: moments.collect(),
            events: BTreeMap::new(),
            just_said: None,
        })
    }

    /// When something happens next.
    pub(crate) fn next_time(&self) -> Option<Time> {
        self.moments.last().map(|moment| moment.at)
    }

    /// Whether that comes after everything else at the same time.
    pub(crate) fn gives_way(&self) -> bool {
        self.moments.last().is_some_and(|moment| moment.gives_way)
    }

    pub(crate) fn act(&mut self) -> Option<Action<AnyNode>> {
        let Moment { step, happens, .. } = self.moments.pop()?;
        let cause = self.events.get(&step).copied();
        Some(match happens {
            Happens::Begins => self.say(step, TIMELINE, StepEvent::Began)?,
            Happens::Ends(node) => self.say(step, node, StepEvent::Undone)?,
            Happens::Told(to, message) => Action::Send {
                cause,
                from: TIMELINE,
                to,
                message,
            },
            Happens::Struck(node, fault) => Action::Strike {
                fault: step,
                cause,
                node,
                event: match fault {
                    NodeFault::Restart(state) => Incident::Restart(*state),
                    NodeFault::Disconnect { tells_amf } => Incident::Disconnect {
                        from: AMF,
                        tells_other: tells_amf,
                        notice: Message::N2Lost,
                    },
                },
            },
        })
    }

    fn say(
        &mut self,
        step: u32,
        node: NodeId,
        event: impl FnOnce(StepName) -> StepEvent,
    ) -> Option<Action<AnyNode>> {
        let name = self.names.get(usize::try_from(step).ok()?)?.clone();
        self.just_said = Some(step);
        // Without a cause, or what waits for a fault would count as a part of it.
        Some(Action::Report(Report {
            node,
            cause: None,
            event: Event::Step(event(name)),
        }))
    }

    /// Something was said about a step, in the event with this number.
    pub(crate) fn said(&mut self, id: EventId) {
        if let Some(step) = self.just_said.take() {
            self.events.insert(step, id);
        }
    }
}

impl Plan<'_> {
    fn add(
        &mut self,
        step: &Step,
        number: u32,
        sim: &Sim<AnyNode, Between>,
        find: impl Fn(&Name) -> Result<NodeId, SetupError>,
    ) -> Result<(), SetupError> {
        let at = Time::ZERO.after(step.at);
        let turn = match step.what {
            What::Messages(_) if at == Time::ZERO => Turn::LinksAtStart,
            _ => Turn::Begun,
        };
        let mut happens = |happens| {
            let moment = Moment {
                at,
                step: number,
                gives_way: false,
                happens,
            };
            self.moments.push((turn, moment));
        };
        happens(Happens::Begins);
        // Also for associations that other steps cut at the same time.
        let cut = |gnb, happens: &mut dyn FnMut(Happens)| {
            let restarts = |other: &Step| {
                other.at == step.at
                    && matches!(&other.what, What::Restart(node) if find(node) == Ok(AMF))
            };
            let tells_amf = !self.scenario.timeline.values().any(restarts);
            happens(Happens::Struck(gnb, NodeFault::Disconnect { tells_amf }));
        };
        let undo = match &step.what {
            // What phones are told comes from elsewhere, and what happens to messages too.
            What::Phones { .. } => None,
            What::Messages(_) => Some((TIMELINE, None)),
            What::Restart(node) => {
                let node = find(node)?;
                let state = sim.node(node).ok_or(SetupError::UnknownName)?.clone();
                if node == AMF {
                    // Nothing is left of its associations.
                    for (gnb, _) in sim.nodes().filter(|(_, node)| is_gnb(node)) {
                        cut(gnb, &mut happens);
                    }
                }
                let restart = NodeFault::Restart(Box::new(state));
                happens(Happens::Struck(node, restart));
                None
            }
            What::Disconnect(gnb) => {
                cut(find(gnb)?, &mut happens);
                None
            }
            What::WithdrawSlice(Withdrawal {
                slice,
                tracking_areas: areas,
                ..
            }) => {
                let (slice, areas) = (*slice, areas.clone());
                let restore = nssf::Command::Restore {
                    slice,
                    areas: areas.clone(),
                };
                let withdraw = nssf::Command::Withdraw { slice, areas };
                happens(Happens::Told(NSSF, withdraw.into()));
                Some((NSSF, Some(restore.into())))
            }
            What::ChangePolicy(change) => {
                let slice = change.slice;
                let new = pcf::Command::Change {
                    slice,
                    change: pcf::Change {
                        uplink: change.uplink,
                        downlink: change.downlink,
                        five_qi: change.five_qi,
                    },
                };
                happens(Happens::Told(PCF, new.into()));
                // A change that starts at the same moment replaces this one.
                let is_replaced = step.end().is_some_and(|end| self.changes_at(end, change));
                let revert = (!is_replaced).then(|| pcf::Command::Revert { slice }.into());
                Some((PCF, revert))
            }
            What::ChangePhoneRate(rate) => {
                let limit = pcf::Limit {
                    uplink: rate.uplink,
                    downlink: rate.downlink,
                };
                happens(Happens::Told(PCF, pcf::Command::LimitPhones(limit).into()));
                // A rate that starts at the same moment replaces this one.
                let is_replaced = step.end().is_some_and(|end| self.limits_phones_at(end));
                let revert = (!is_replaced).then(|| pcf::Command::EndLimit.into());
                Some((PCF, revert))
            }
        };
        if let (Some(end), Some((node, command))) = (step.end(), undo)
            && end < self.scenario.stop.at
        {
            let told = command.map(|command| Happens::Told(node, command));
            for happens in [Some(Happens::Ends(node)), told].into_iter().flatten() {
                let moment = Moment {
                    at: Time::ZERO.after(end),
                    step: number,
                    gives_way: false,
                    happens,
                };
                self.moments.push((Turn::Undone, moment));
            }
        }
        Ok(())
    }

    /// Whether a change of policy for the same slice starts then.
    fn changes_at(&self, at: std::time::Duration, change: &PolicyChange) -> bool {
        let mut steps = self.scenario.timeline.values();
        steps.any(|step| {
            step.at == at
                && matches!(&step.what, What::ChangePolicy(other) if other.slice == change.slice)
        })
    }

    /// Whether phones get another rate then.
    fn limits_phones_at(&self, at: std::time::Duration) -> bool {
        let mut steps = self.scenario.timeline.values();
        steps.any(|step| step.at == at && matches!(step.what, What::ChangePhoneRate(_)))
    }
}

const fn is_gnb(node: &AnyNode) -> bool {
    matches!(node, AnyNode::Gnb(_))
}
