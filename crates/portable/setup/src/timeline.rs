//! Makes the steps of a scenario happen.

use std::collections::{BTreeMap, BTreeSet};

use rusty_core_node::{EventId, NodeId, Time};
use rusty_core_nssf as nssf;
use rusty_core_pcf as pcf;
use rusty_core_scenario::{Name, NamedStep, Scenario, Step, What, Withdrawal};
use rusty_core_sim::{Action, Incident, Report, Sim};
use rusty_core_types::{Snssai, Supi};
use rusty_core_udm::Subscriber;
use serde::{Deserialize, Serialize};

use crate::{
    AnyNode, Between, Event, Message, SetupError,
    core::{AMF, NSSF, PCF},
};

/// The user of all phones and the operator of the network, who do what the scenario says. No node
/// has this number, but messages and events do.
pub const TIMELINE: NodeId = NodeId::new(0, 0);
/// What [`TIMELINE`] is called.
pub const TIMELINE_NAME: &str = "timeline";

/// What there is to say about a step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum StepEvent {
    /// It begins. What those do who do it has this event as its cause.
    Began(StepName),
    /// It is undone. What happens because of that has this event as its cause.
    Undone(StepName),
}

/// What somebody added to a run while it goes on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    /// The names of the new phones that are listed one by one.
    pub phones: Vec<String>,
    /// The names of the new groups of phones.
    pub groups: Vec<String>,
    /// The names of the new steps.
    pub steps: Vec<String>,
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
    /// What added each step, if somebody did while the run went on.
    added_by: BTreeMap<u32, EventId>,
    /// When the AMF last restarted.
    amf_restarted: Option<Time>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Moment {
    at: Time,
    /// The step that makes it happen.
    step: u32,
    turn: Turn,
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
    Told {
        to: NodeId,
        message: Message,
        /// As [`PhoneStep::by_itself`](rusty_core_scenario::PhoneStep::by_itself).
        by_itself: bool,
    },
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
    /// Whether no step says so.
    pub(crate) by_itself: bool,
}

/// Collects what happens when.
struct Plan<'a> {
    scenario: &'a Scenario,
    now: Time,
    moments: Vec<Moment>,
}

/// What comes first at the same moment. Within a turn, the steps go in the order of their
/// numbers.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Turn {
    /// What comes back, because it can go away again then.
    Undone,
    /// What is wrong with links from the start, which also strikes what nodes send as they start.
    /// The same for what is added to a run and strikes from now on.
    LinksAtStart,
    Begun,
}

impl Timeline {
    /// Prepares the steps of a scenario, whose first one has the number `first`. In `sim`, every
    /// core function and gNB is as it starts. The run is at `now`. Only [`Timeline::ready`] puts them in order.
    ///
    /// # Errors
    ///
    /// If a name belongs to no node.
    pub(crate) fn new(
        scenario: &Scenario,
        first: u32,
        sim: &Sim<AnyNode, Between>,
        find: impl Fn(&Name) -> Result<NodeId, SetupError>,
        now: Time,
    ) -> Result<Self, SetupError> {
        let mut plan = Plan {
            scenario,
            now,
            moments: Vec::new(),
        };
        for (step, number) in scenario.timeline.values().zip(first..) {
            plan.add(step, number, sim, &find)?;
        }
        let names = scenario.named_steps().into_iter();
        let names = names.map(|NamedStep { name, fault, .. }| StepName { step: name, fault });
        Ok(Self {
            names: names.collect(),
            moments: plan.moments,
            ..Self::default()
        })
    }

    /// Puts everything in order for a run in which it is `now`, with what the steps tell phones,
    /// which is in order already.
    pub(crate) fn ready(mut self, by_phones: Vec<Command>, now: Time) -> Self {
        let told = by_phones.into_iter().map(|told| Moment {
            at: told.at,
            step: told.step,
            turn: Turn::Begun,
            gives_way: false,
            happens: Happens::Told {
                to: told.node,
                message: told.message,
                by_itself: told.by_itself,
            },
        });
        self.moments.extend(told);
        self.sort();
        // New nodes start before anybody uses them, or a gNB would turn phones away.
        let first = self.moments.iter_mut().rev();
        let first = first.take_while(|moment| moment.at == now);
        let mut first = first.skip_while(|moment| moment.turn != Turn::Begun);
        if let Some(moment) = first.next() {
            moment.gives_way = true;
        }
        self
    }

    /// Adds steps while the run goes on, because of an event. Those that it has already come
    /// first at the same moment.
    pub(crate) fn add(&mut self, new: Self, cause: EventId) {
        let known = self.names.len();
        self.names.extend(new.names);
        let added = (0..).take(self.names.len()).skip(known);
        self.added_by.extend(added.map(|step| (step, cause)));
        self.moments.reverse();
        self.moments.extend(new.moments.into_iter().rev());
        self.sort();
    }

    /// Forgets what these phones were to do by themselves, unless `stays` says for the phone, the
    /// step and the time that it is still so.
    pub(crate) fn cancel(
        &mut self,
        phones: &BTreeSet<NodeId>,
        stays: &BTreeSet<(NodeId, u32, Time)>,
    ) {
        self.moments.retain(|moment| match &moment.happens {
            Happens::Told {
                to,
                by_itself: true,
                ..
            } => !phones.contains(to) || stays.contains(&(*to, moment.step, moment.at)),
            _ => true,
        });
    }

    /// Lets a UDM know them that is still to restart.
    pub(crate) fn add_subscribers(&mut self, subscribers: &BTreeMap<Supi, Subscriber>) {
        for moment in &mut self.moments {
            if let Happens::Struck(_, NodeFault::Restart(state)) = &mut moment.happens
                && let AnyNode::Udm(udm) = &mut **state
            {
                udm.add_subscribers(subscribers.clone());
            }
        }
    }

    /// What has not happened yet: when, the number of the step, and whom it was to tell. Nobody
    /// is named for the beginning of a step.
    pub(crate) fn to_come(&self) -> impl Iterator<Item = (Time, u32, Option<NodeId>)> {
        let moments = self.moments.iter().rev();
        moments.filter_map(|moment| match moment.happens {
            Happens::Begins => Some((moment.at, moment.step, None)),
            Happens::Told { to, .. } => Some((moment.at, moment.step, Some(to))),
            Happens::Ends(_) | Happens::Struck(..) => None,
        })
    }

    /// Puts all moments in order, from the first one to the last one before, and works out what
    /// depends on several steps.
    fn sort(&mut self) {
        self.leave_out_replaced();
        // Those of one step at the same time keep their order.
        self.moments
            .sort_by_key(|moment| (moment.at, moment.turn, moment.step));
        self.moments.reverse();
        // An AMF that restarts does not hear of the associations that are cut at that time, also
        // not of those that other steps cut.
        let restarts = self.moments.iter().filter_map(|moment| {
            let is_amf = matches!(&moment.happens, Happens::Struck(AMF, NodeFault::Restart(_)));
            is_amf.then_some(moment.at)
        });
        let restarts: BTreeSet<_> = restarts.chain(self.amf_restarted).collect();
        for moment in &mut self.moments {
            if let Happens::Struck(_, NodeFault::Disconnect { tells_amf }) = &mut moment.happens {
                *tells_amf = !restarts.contains(&moment.at);
            }
        }
    }

    /// A change of policy that ends when the next one of the same kind starts is replaced by that
    /// one, so nobody goes back in between.
    fn leave_out_replaced(&mut self) {
        let policy = |moment: &Moment| match &moment.happens {
            Happens::Told {
                message: Message::PcfCommand(command),
                ..
            } => Some((moment.at, Policy::of(command))),
            _ => None,
        };
        let starts = self.moments.iter().filter_map(policy);
        let starts = starts.filter_map(|(at, (policy, starts))| starts.then_some((at, policy)));
        let starts: BTreeSet<_> = starts.collect();
        self.moments.retain(|moment| match policy(moment) {
            Some((at, (policy, false))) => !starts.contains(&(at, policy)),
            _ => true,
        });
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
        let Moment {
            at, step, happens, ..
        } = self.moments.pop()?;
        let cause = self.events.get(&step).copied();
        if matches!(happens, Happens::Struck(AMF, NodeFault::Restart(_))) {
            self.amf_restarted = Some(at);
        }
        Some(match happens {
            Happens::Begins => self.say(step, TIMELINE, StepEvent::Began)?,
            Happens::Ends(node) => self.say(step, node, StepEvent::Undone)?,
            Happens::Told { to, message, .. } => Action::Send {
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
        // It never names what it waited for, or what waits for a fault would count as a part of it.
        Some(Action::Report(Report {
            node,
            cause: self.added_by.get(&step).copied(),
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
            What::Messages(_) if at == self.now => Turn::LinksAtStart,
            _ => Turn::Begun,
        };
        let mut happens = |happens| {
            let moment = Moment {
                at,
                step: number,
                turn,
                gives_way: false,
                happens,
            };
            self.moments.push(moment);
        };
        happens(Happens::Begins);
        let cut = |gnb| Happens::Struck(gnb, NodeFault::Disconnect { tells_amf: true });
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
                        happens(cut(gnb));
                    }
                }
                let restart = NodeFault::Restart(Box::new(state));
                happens(Happens::Struck(node, restart));
                None
            }
            What::Disconnect(gnb) => {
                happens(cut(find(gnb)?));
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
                happens(told(NSSF, withdraw.into()));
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
                happens(told(PCF, new.into()));
                Some((PCF, Some(pcf::Command::Revert { slice }.into())))
            }
            What::ChangePhoneRate(rate) => {
                let limit = pcf::Limit {
                    uplink: rate.uplink,
                    downlink: rate.downlink,
                };
                happens(told(PCF, pcf::Command::LimitPhones(limit).into()));
                Some((PCF, Some(pcf::Command::EndLimit.into())))
            }
        };
        if let (Some(end), Some((node, command))) = (step.end(), undo)
            && end < self.scenario.stop.at
        {
            let told = command.map(|command| told(node, command));
            for happens in [Some(Happens::Ends(node)), told].into_iter().flatten() {
                let moment = Moment {
                    at: Time::ZERO.after(end),
                    step: number,
                    turn: Turn::Undone,
                    gives_way: false,
                    happens,
                };
                self.moments.push(moment);
            }
        }
        Ok(())
    }
}

/// What a change of policy is about.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Policy {
    Slice(Snssai),
    WholePhones,
}

impl Policy {
    /// What this command is about, and whether it starts a change or ends it.
    const fn of(command: &pcf::Command) -> (Self, bool) {
        match command {
            pcf::Command::Change { slice, .. } => (Self::Slice(*slice), true),
            pcf::Command::Revert { slice } => (Self::Slice(*slice), false),
            pcf::Command::LimitPhones(_) => (Self::WholePhones, true),
            pcf::Command::EndLimit => (Self::WholePhones, false),
        }
    }
}

/// The operator tells a core function something.
const fn told(to: NodeId, message: Message) -> Happens {
    Happens::Told {
        to,
        message,
        by_itself: false,
    }
}

const fn is_gnb(node: &AnyNode) -> bool {
    matches!(node, AnyNode::Gnb(_))
}
