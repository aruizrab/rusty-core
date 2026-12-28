//! Makes the steps of a scenario happen.
//!
//! A step is worked out when it begins: who does it, and when each of them does. Only the next
//! round or stage of a step waits here, so a step that repeats for a week takes no more memory
//! than one that does not.

mod people;
mod steps;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use rusty_core_node::{EventId, NodeId, Time};
use rusty_core_scenario::{Name, Scenario};
use rusty_core_sim::{Action, Incident, Nodes, Report, Sim};
use rusty_core_types::Supi;
use rusty_core_udm::Subscriber;
use rusty_core_ue::Command;
use serde::{Deserialize, Serialize};

pub(crate) use people::{ByPhone, Directory, Row};
pub(crate) use steps::Order;
use steps::{Does, Habit, Pace, Planned};

use crate::{
    AnyNode, Between, Event, Expected, Faults, Message, SetupError, core::AMF, limits::Limits,
};

/// The user of all phones and the operator of the network, who do what the scenario says. No node
/// has this number, but messages and events do.
pub const TIMELINE: NodeId = NodeId::new(0, 0);
/// Its name.
pub const TIMELINE_NAME: &str = "timeline";

/// What there is to say about a step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum StepEvent {
    /// It begins. What those do who do it has this event as its cause.
    Began {
        /// Which step.
        #[serde(flatten)]
        step: StepName,
        /// How many phones or nodes do it, or how many in the first stage. Absent if it is about
        /// something else.
        #[serde(skip_serializing_if = "Option::is_none")]
        members: Option<usize>,
    },
    /// It repeats, and those who do it do so again because of this event.
    NextRound {
        /// Which step.
        #[serde(flatten)]
        step: StepName,
        /// The number of the round. The first one, which has number 1, is when the step began.
        round: u32,
        /// See [`StepEvent::Began`].
        #[serde(skip_serializing_if = "Option::is_none")]
        members: Option<usize>,
    },
    /// More phones or nodes do it because of this event.
    NextStage {
        /// Which step.
        #[serde(flatten)]
        step: StepName,
        /// The number of the stage. The first one, which has number 1, is when the step began.
        stage: u32,
        /// How many do it in this stage, without those before.
        members: usize,
    },
    /// It is undone. What happens because of that has this event as its cause.
    Undone(StepName),
}

impl StepEvent {
    /// The step that it is about.
    #[must_use]
    pub const fn step(&self) -> &StepName {
        let (Self::Began { step, .. }
        | Self::NextRound { step, .. }
        | Self::NextStage { step, .. }
        | Self::Undone(step)) = self;
        step
    }
}

/// Which step it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepName {
    /// Its name in the scenario.
    pub step: String,
    /// Whether it is a fault.
    pub fault: bool,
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

/// What a scenario, or a piece of one, brings to the timeline.
pub(crate) struct Addition {
    /// Each with the time at which it begins, in the order of their numbers.
    steps: Vec<(Time, Planned)>,
    habits: ByPhone<Habit>,
    /// How the nodes start that one of the steps can restart.
    fresh: BTreeMap<NodeId, AnyNode>,
}

impl Addition {
    /// `number` knows the numbers of all steps. In `sim`, every core function and gNB is as it
    /// starts, if a step can restart it.
    ///
    /// # Errors
    ///
    /// If a name belongs to no node.
    pub(crate) fn new(
        scenario: &Scenario,
        directory: &Directory,
        number: impl Fn(&Name) -> Option<u32>,
        sim: &Sim<AnyNode, Between>,
    ) -> Result<Self, SetupError> {
        let steps = scenario.timeline.iter().map(|(name, step)| {
            let planned = Planned::new((name, step), directory, &number)?;
            Ok((Time::ZERO.after(step.at), planned))
        });
        let steps: Vec<_> = steps.collect::<Result<_, SetupError>>()?;
        let mut habits = ByPhone::default();
        for (name, group) in &scenario.groups {
            if let Some(wait) = group.open_session_after {
                let traffic = group.traffic.as_ref();
                let to = directory.host(traffic.and_then(|traffic| traffic.server.as_ref()))?;
                let habit = Habit::new(wait, traffic, to, scenario.traffic_end());
                habits.insert(directory.find(name)?, habit);
            }
        }
        let restarts = |step: &&(Time, Planned)| matches!(step.1.does, Does::Restart);
        let restarting: Vec<_> = steps.iter().filter(restarts).collect();
        let fresh = sim.nodes().filter(|(id, node)| {
            !matches!(node, AnyNode::Phone(_))
                && restarting.iter().any(|(_, step)| step.who.can_have(*id))
        });
        let fresh = fresh.map(|(id, node)| (id, node.clone())).collect();
        Ok(Self {
            steps,
            habits,
            fresh,
        })
    }
}

/// What strikes or slows messages on their way.
pub(crate) struct Links<'a> {
    pub(crate) faults: &'a mut Faults,
    pub(crate) limits: &'a mut Limits,
}

/// Everything that is still to come. It is saved with the run.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Timeline {
    seed: u64,
    stop: Time,
    /// Each at the place of its number.
    steps: Vec<Planned>,
    habits: ByPhone<Habit>,
    gnbs: Vec<NodeId>,
    /// How the nodes start that a step can restart.
    fresh: BTreeMap<NodeId, AnyNode>,
    #[serde(with = "crate::pairs")]
    queue: BTreeMap<Place, Happens>,
    /// Those who still have to do something because of one event.
    lines: BTreeMap<u64, Line>,
    /// What happens before anything in the queue.
    due: VecDeque<Due>,
    /// The number of the next line, or of something else in the queue.
    next_number: u64,
    /// The line that waits for the event that was just announced.
    announced: Option<u64>,
    now: Time,
    /// The moment at which nodes start, until the first step that waits for them begins.
    starting: Option<Time>,
    /// When the AMF restarted last.
    amf_restarted: Option<Time>,
    /// What added each step, if somebody did while the run went on.
    added_by: BTreeMap<u32, EventId>,
    /// The steps of which others ask who has begun them.
    asked_about: BTreeSet<u32>,
    /// Whether that can be any step, because more can be added.
    remembers: bool,
    /// Who has begun those steps.
    begun: BTreeMap<u32, BTreeSet<NodeId>>,
    /// The phones that will open a data session by themselves, with the number of that in the
    /// queue, and when they were told to register.
    opening: BTreeMap<NodeId, (u64, Time)>,
}

/// When something happens, and in which order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Place {
    at: Time,
    turn: Turn,
    /// Steps at the same time are in this order.
    rank: u32,
    number: u64,
}

/// What comes first at the same moment.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Turn {
    /// What comes back, because it can go away again then.
    Undone,
    /// What is wrong with links from the start, which also strikes what nodes send as they start.
    /// The same for what is added to a run and strikes from then on.
    LinksAtStart,
    Begun,
    /// What phones do by themselves, because a step can keep them from it.
    Habits,
}

#[derive(Clone, Serialize, Deserialize)]
enum Happens {
    /// The step with this number begins.
    Begins(u32),
    /// These do the step again. The round is the first number.
    NextRound(u32, u32, Vec<NodeId>),
    /// The next of these parts does the step. The stage is the first number.
    NextStage(u32, u32, VecDeque<Vec<NodeId>>),
    /// It is the turn of the next one in the line with this number.
    Next(u64),
    /// The step is undone.
    Ends(u32),
    /// This phone opens its data session by itself, because of this event.
    Opens(NodeId, Option<EventId>),
}

/// Those who still have to do a step, or have it undone.
#[derive(Clone, Serialize, Deserialize)]
struct Line {
    step: u32,
    undoes: bool,
    /// The event that says so, once it has a number.
    cause: Option<EventId>,
    /// The next one last.
    left: Vec<(Time, NodeId)>,
}

/// Something that happens at once.
#[derive(Clone, Serialize, Deserialize)]
enum Due {
    Told {
        cause: Option<EventId>,
        to: NodeId,
        message: Message,
    },
    Restarted {
        step: u32,
        cause: Option<EventId>,
        node: NodeId,
    },
    Disconnected {
        step: u32,
        cause: Option<EventId>,
        gnb: NodeId,
        /// Whether the AMF learns of it, and not only the gNB. An AMF that restarts at the same
        /// time does not, because its new life never had this association.
        tells_amf: bool,
    },
}

impl Timeline {
    /// Prepares a run that has not started.
    pub(crate) fn new(scenario: &Scenario, sim: &Sim<AnyNode, Between>, steps: Addition) -> Self {
        let gnbs = sim.nodes().filter(|(_, node)| is_gnb(node));
        let mut timeline = Self {
            seed: scenario.seed,
            stop: Time::ZERO.after(scenario.stop.at),
            gnbs: gnbs.map(|(id, _)| id).collect(),
            ..Self::default()
        };
        timeline.add(steps, Time::ZERO, None);
        timeline
    }

    /// Remembers who begins each step, because a step that is added later can ask for that.
    pub(crate) fn remember(&mut self) {
        self.remembers = true;
    }

    /// Adds steps, and what new phones do by themselves. The run is at `now`. What comes from the
    /// steps that it has already is first at the same moment. `cause` is the event that adds them.
    pub(crate) fn add(&mut self, new: Addition, now: Time, cause: Option<EventId>) {
        let Addition {
            steps,
            habits,
            fresh,
        } = new;
        self.habits.extend(habits);
        self.fresh.extend(fresh);
        for (at, step) in steps {
            let number = u32::try_from(self.steps.len()).unwrap_or(u32::MAX);
            let turn = if step.does.is_between_nodes() && at == now {
                Turn::LinksAtStart
            } else {
                Turn::Begun
            };
            if at == now {
                self.starting = Some(now);
            }
            self.asked_about.extend(step.who.step);
            self.asked_about.extend(step.who.except);
            self.added_by.extend(cause.map(|cause| (number, cause)));
            self.steps.push(step);
            self.enqueue(at, turn, number, Happens::Begins(number));
        }
    }

    /// Lets a UDM that is still to restart know them.
    pub(crate) fn add_subscribers(&mut self, subscribers: &BTreeMap<Supi, Subscriber>) {
        for node in self.fresh.values_mut() {
            if let AnyNode::Udm(udm) = node {
                udm.add_subscribers(subscribers.clone());
            }
        }
    }

    /// The phones that some step may tell to misbehave.
    pub(crate) fn may_misbehave(&self) -> BTreeSet<NodeId> {
        let steps = self.steps.iter();
        let steps = steps.filter(|step| matches!(step.does, Does::Tell(Order::Misbehave { .. })));
        steps
            .flat_map(|step| step.who.all_possible(step.dice(self.seed)))
            .collect()
    }

    /// When something happens next.
    pub(crate) fn next_time(&self) -> Option<Time> {
        if self.due.is_empty() {
            self.queue.first_key_value().map(|(place, _)| place.at)
        } else {
            Some(self.now)
        }
    }

    /// What has not happened yet of the steps, as
    /// [`Simulation::steps_to_come`](crate::Simulation::steps_to_come) says.
    pub(crate) fn to_come(&self) -> impl Iterator<Item = (Time, u32, Option<NodeId>)> {
        self.queue.iter().flat_map(|(place, happens)| {
            let (step, whom) = match happens {
                Happens::Begins(step)
                | Happens::NextRound(_, step, _)
                | Happens::NextStage(_, step, _) => (*step, vec![(place.at, None)]),
                Happens::Next(line) => match self.lines.get(line) {
                    Some(line) if !line.undoes => {
                        // The end of the run may cut short a round of a step that repeats.
                        let repeats = self.step(line.step).is_some_and(|it| it.repeat.is_some());
                        let left = line.left.iter().rev();
                        let left = left.filter(|(at, _)| !(repeats && *at > self.stop));
                        (
                            line.step,
                            left.map(|&(at, node)| (at, Some(node))).collect(),
                        )
                    }
                    _ => (0, Vec::new()),
                },
                // What phones do by themselves is no step, and what is undone was done.
                Happens::Ends(_) | Happens::Opens(..) => (0, Vec::new()),
            };
            whom.into_iter().map(move |(at, node)| (at, step, node))
        })
    }

    /// Whether that comes after everything else at the same time. New nodes start before
    /// anybody uses them, or a gNB would turn phones away.
    pub(crate) fn gives_way(&self) -> bool {
        let first = self.queue.first_key_value();
        first.is_some_and(|(place, _)| self.starting == Some(place.at) && place.turn >= Turn::Begun)
    }

    pub(crate) fn act(
        &mut self,
        now: Time,
        nodes: &dyn Nodes<AnyNode>,
        links: &mut Links<'_>,
        expected: &mut Expected,
    ) -> Option<Action<AnyNode>> {
        self.now = now;
        if self.due.is_empty()
            && let Some((place, happens)) = self.queue.pop_first()
        {
            if place.turn >= Turn::Begun {
                self.starting = None;
            }
            match happens {
                Happens::Begins(step) => return self.begin(step, nodes, links),
                Happens::NextRound(round, step, members) => {
                    return self.start_round(round, step, members, links);
                }
                Happens::NextStage(stage, step, parts) => {
                    return self.start_stage(stage, step, parts);
                }
                Happens::Ends(step) => return self.end(step, links),
                Happens::Next(line) => self.go_on(place, line, nodes, expected),
                Happens::Opens(phone, cause) => {
                    // Unless something ended this registration.
                    let own = self.opening.get(&phone).map(|(number, _)| *number);
                    if own == Some(place.number) {
                        self.opening.remove(&phone);
                        self.open(phone, cause, expected);
                    }
                }
            }
        }
        let due = self.due.pop_front()?;
        self.act_on(due)
    }

    fn act_on(&self, due: Due) -> Option<Action<AnyNode>> {
        Some(match due {
            Due::Told { cause, to, message } => Action::Send {
                cause,
                from: TIMELINE,
                to,
                message,
            },
            Due::Restarted { step, cause, node } => Action::Strike {
                fault: step,
                cause,
                node,
                event: Incident::Restart(self.fresh.get(&node)?.clone()),
            },
            Due::Disconnected {
                step,
                cause,
                gnb,
                tells_amf,
            } => Action::Strike {
                fault: step,
                cause,
                node: gnb,
                event: Incident::Disconnect {
                    from: AMF,
                    tells_other: tells_amf,
                    notice: Message::N2Lost,
                },
            },
        })
    }

    /// Something was said about a step, in the event with this number.
    pub(crate) fn said(&mut self, id: EventId) {
        let line = self.announced.take();
        if let Some(line) = line.and_then(|line| self.lines.get_mut(&line)) {
            line.cause = Some(id);
        }
    }

    fn enqueue(&mut self, at: Time, turn: Turn, rank: u32, happens: Happens) -> u64 {
        let number = self.next_number;
        self.next_number += 1;
        let place = Place {
            at,
            turn,
            rank,
            number,
        };
        self.queue.insert(place, happens);
        number
    }

    fn step(&self, number: u32) -> Option<&Planned> {
        self.steps.get(usize::try_from(number).ok()?)
    }

    /// The step begins now.
    fn begin(
        &mut self,
        number: u32,
        nodes: &dyn Nodes<AnyNode>,
        links: &mut Links<'_>,
    ) -> Option<Action<AnyNode>> {
        let step = self.step(number)?;
        let members = self.members(step, nodes);
        if step.stages.is_empty() {
            return self.start_round(1, number, members, links);
        }
        let parts = self.parts(step, &members);
        self.start_stage(1, number, parts.into())
    }

    /// Those who do this step if it begins now.
    fn members(&self, step: &Planned, nodes: &dyn Nodes<AnyNode>) -> Vec<NodeId> {
        step.who.choose(step.dice(self.seed), &self.begun, nodes)
    }

    /// Those of them who do each stage.
    fn parts(&self, step: &Planned, members: &[NodeId]) -> Vec<Vec<NodeId>> {
        let until: Vec<_> = step.stages.iter().map(|stage| stage.until).collect();
        people::divide(members, &until, step.dice(self.seed))
    }

    /// The round with this number, from 1, begins now.
    fn start_round(
        &mut self,
        round: u32,
        number: u32,
        nodes: Vec<NodeId>,
        links: &mut Links<'_>,
    ) -> Option<Action<AnyNode>> {
        let now = self.now;
        let step = self.step(number)?;
        let times = step.pace.times(&nodes, now, round, step.dice(self.seed));
        let members = step.does.is_for_many().then_some(nodes.len());
        let name = step.name.clone();
        let end = step.lasts.map(|lasts| now.after(lasts));
        let next = step.repeat.and_then(|(every, rounds)| {
            let is_last = rounds.is_some_and(|rounds| round >= rounds);
            (!is_last).then(|| now.after(every))
        });
        match step.does {
            Does::Strike => links.faults.start(number),
            Does::ChangeLimits(_) => links.limits.step(now, number, true),
            _ => {}
        }
        if let Some(end) = end.filter(|end| *end < self.stop) {
            self.enqueue(end, Turn::Undone, number, Happens::Ends(number));
        }
        if let Some(next) = next.filter(|next| *next < self.stop) {
            let next_round = Happens::NextRound(round.saturating_add(1), number, nodes);
            self.enqueue(next, Turn::Begun, number, next_round);
        }
        self.announce(number, false, times);
        Some(self.say(
            number,
            TIMELINE,
            if round == 1 {
                StepEvent::Began {
                    step: name,
                    members,
                }
            } else {
                StepEvent::NextRound {
                    step: name,
                    round,
                    members,
                }
            },
        ))
    }

    /// The stage with this number, from 1, begins now. `parts` has its members and those of all
    /// later ones.
    fn start_stage(
        &mut self,
        stage: u32,
        number: u32,
        mut parts: VecDeque<Vec<NodeId>>,
    ) -> Option<Action<AnyNode>> {
        let now = self.now;
        let nodes = parts.pop_front()?;
        let step = self.step(number)?;
        let own = step.stage(stage)?;
        let times = own.pace.times(&nodes, now, 1, step.dice(self.seed));
        let name = step.name.clone();
        let next = step.stage(stage.saturating_add(1));
        let next = next.map(|next| now.after(next.wait));
        if let Some(next) = next.filter(|next| *next < self.stop) {
            let next_stage = Happens::NextStage(stage.saturating_add(1), number, parts);
            self.enqueue(next, Turn::Begun, number, next_stage);
        }
        self.announce(number, false, times);
        let members = nodes.len();
        Some(self.say(
            number,
            TIMELINE,
            if stage == 1 {
                StepEvent::Began {
                    step: name,
                    members: Some(members),
                }
            } else {
                StepEvent::NextStage {
                    step: name,
                    stage,
                    members,
                }
            },
        ))
    }

    /// What the step did is undone now.
    fn end(&mut self, number: u32, links: &mut Links<'_>) -> Option<Action<AnyNode>> {
        let step = self.step(number)?;
        let name = step.name.clone();
        let (node, times) = match step.does {
            Does::Withdraw(..) | Does::ChangePolicy(..) => {
                let node = step.who.first()?;
                // A change that starts at the same moment replaces this one.
                let is_replaced = self.changes_policy_now(number);
                (node, (!is_replaced).then_some((self.now, node)))
            }
            Does::Strike => {
                links.faults.stop(number);
                (TIMELINE, None)
            }
            Does::ChangeLimits(_) => {
                links.limits.step(self.now, number, false);
                let node = step.who.first();
                (node.unwrap_or(TIMELINE), node.map(|node| (self.now, node)))
            }
            Does::Tell(_) | Does::Restart | Does::Disconnect => (TIMELINE, None),
        };
        self.announce(number, true, times.into_iter().collect());
        Some(self.say(number, node, StepEvent::Undone(name)))
    }

    /// The only cause is what added the step. It never names what it waited for, or what waits for
    /// a fault would count as a part of it.
    fn say(&self, step: u32, node: NodeId, event: StepEvent) -> Action<AnyNode> {
        Action::Report(Report {
            node,
            cause: self.added_by.get(&step).copied(),
            event: Event::Step(event),
        })
    }

    /// Lets these do something because of an event that is about to be published.
    fn announce(&mut self, step: u32, undoes: bool, left: Vec<(Time, NodeId)>) {
        let Some((first, _)) = left.last() else {
            return;
        };
        let turn = if undoes { Turn::Undone } else { Turn::Begun };
        let line = self.next_number;
        self.enqueue(*first, turn, step, Happens::Next(line));
        self.announced = Some(line);
        let line_of_step = Line {
            step,
            undoes,
            cause: None,
            left,
        };
        self.lines.insert(line, line_of_step);
    }

    /// The next one in this line does something. That was at `place` in the queue.
    fn go_on(
        &mut self,
        place: Place,
        number: u64,
        nodes: &dyn Nodes<AnyNode>,
        expected: &mut Expected,
    ) {
        let Some(line) = self.lines.get_mut(&number) else {
            return;
        };
        let (step, undoes, cause) = (line.step, line.undoes, line.cause);
        let next = line.left.pop();
        if let Some((at, _)) = line.left.last() {
            let place = Place { at: *at, ..place };
            self.queue.insert(place, Happens::Next(number));
        } else {
            self.lines.remove(&number);
        }
        let Some((_, node)) = next else {
            return;
        };
        if undoes {
            self.undo(step, node, cause);
        } else {
            self.apply(step, node, cause, nodes, expected);
        }
    }

    /// Takes back what the step did to this node.
    fn undo(&mut self, step: u32, node: NodeId, cause: Option<EventId>) {
        let message = match self.step(step).map(|step| &step.does) {
            Some(Does::Withdraw(_, restore)) => restore.clone().into(),
            Some(Does::ChangePolicy(_, revert)) => (*revert).into(),
            Some(Does::ChangeLimits(Some((_, revert)))) => (*revert).into(),
            _ => return,
        };
        let to = node;
        self.due.push_back(Due::Told { cause, to, message });
    }

    /// Does to this node what the step says.
    fn apply(
        &mut self,
        number: u32,
        node: NodeId,
        cause: Option<EventId>,
        nodes: &dyn Nodes<AnyNode>,
        expected: &mut Expected,
    ) {
        let Some(step) = self.step(number) else {
            return;
        };
        let does = step.does.clone();
        if self.remembers || self.asked_about.contains(&number) {
            self.begun.entry(number).or_default().insert(node);
        }
        let step = number;
        let told = |message| {
            let to = node;
            Due::Told { cause, to, message }
        };
        match does {
            Does::Tell(order) => self.tell(node, &order, cause, expected),
            Does::Withdraw(withdraw, _) => self.due.push_back(told(withdraw.into())),
            Does::ChangePolicy(change, _) => self.due.push_back(told(change.into())),
            Does::Restart => {
                if node == AMF {
                    // Nothing is left of its associations.
                    self.amf_restarted = Some(self.now);
                    let gnbs = self.gnbs.iter().map(|&gnb| Due::Disconnected {
                        step,
                        cause,
                        gnb,
                        tells_amf: false,
                    });
                    self.due.extend(gnbs);
                }
                self.due.push_back(Due::Restarted { step, cause, node });
            }
            Does::Disconnect => {
                let tells_amf = !self.restarts_amf_now(nodes);
                self.due.push_back(Due::Disconnected {
                    step,
                    cause,
                    gnb: node,
                    tells_amf,
                });
            }
            Does::ChangeLimits(Some((change, _))) => self.due.push_back(told(change.into())),
            Does::ChangeLimits(None) | Does::Strike => {}
        }
    }

    /// Tells this phone what to do, or the network about it.
    fn tell(
        &mut self,
        phone: NodeId,
        order: &Order,
        cause: Option<EventId>,
        expected: &mut Expected,
    ) {
        if order.ends_registration() {
            // A registration wins over a removal by the network at the same moment.
            let is_new = self
                .opening
                .get(&phone)
                .is_some_and(|(_, at)| *at == self.now);
            if *order != Order::NetworkDeregister || !is_new {
                self.opening.remove(&phone);
            }
        }
        if *order == Order::Phone(Command::Register)
            && let Some(habit) = self.habits.get(phone)
        {
            let at = self.now.after(habit.wait);
            let number = self.enqueue(at, Turn::Habits, 0, Happens::Opens(phone, cause));
            self.opening.insert(phone, (number, self.now));
        }
        expected.told(self.now, phone, order);
        let (to, message) = order.message(phone, self.now, self.stop);
        self.due.push_back(Due::Told { cause, to, message });
    }

    /// A phone opens its data session by itself, and sends what it always sends.
    fn open(&mut self, phone: NodeId, cause: Option<EventId>, expected: &mut Expected) {
        let habit = self.habits.get(phone);
        let orders = habit.map(|habit| habit.orders(self.seed, phone, self.now));
        let orders: Vec<_> = orders.into_iter().flatten().collect();
        for order in orders {
            self.tell(phone, &order, cause, expected);
        }
    }

    /// What else is in the queue for this moment.
    fn rest_of_now(&self) -> impl Iterator<Item = &Happens> {
        let queue = self.queue.iter();
        let rest = queue.take_while(|(place, _)| place.at <= self.now);
        rest.map(|(_, happens)| happens)
    }

    /// Whether another step changes the policy of the same slice at this moment.
    fn changes_policy_now(&self, number: u32) -> bool {
        let slice = |number| match self.step(number).map(|step| &step.does) {
            Some(Does::ChangePolicy(_, revert)) => Some(revert),
            _ => None,
        };
        let own = slice(number);
        self.rest_of_now().any(|happens| match happens {
            Happens::Begins(other) | Happens::NextRound(_, other, _) => {
                own.is_some() && slice(*other) == own
            }
            _ => false,
        })
    }

    /// Whether the AMF restarts at this moment, no matter whether that comes first.
    fn restarts_amf_now(&self, nodes: &dyn Nodes<AnyNode>) -> bool {
        let restarts = |number: &u32| {
            let step = self.step(*number);
            step.filter(|step| matches!(step.does, Does::Restart))
        };
        self.amf_restarted == Some(self.now)
            || self.rest_of_now().any(|happens| match happens {
                Happens::Begins(step) => restarts(step).is_some_and(|step| {
                    let members = self.members(step, nodes);
                    if step.stages.is_empty() {
                        return self.has_amf_now(step, step.pace, 1, &members);
                    }
                    let parts = self.parts(step, &members);
                    let first = step.stages.first().zip(parts.first());
                    first.is_some_and(|(stage, part)| self.has_amf_now(step, stage.pace, 1, part))
                }),
                Happens::NextRound(round, step, members) => restarts(step)
                    .is_some_and(|step| self.has_amf_now(step, step.pace, *round, members)),
                Happens::NextStage(stage, step, parts) => restarts(step).is_some_and(|step| {
                    let own = step.stage(*stage).zip(parts.front());
                    own.is_some_and(|(stage, part)| self.has_amf_now(step, stage.pace, 1, part))
                }),
                Happens::Next(line) => self.lines.get(line).is_some_and(|line| {
                    restarts(&line.step).is_some() && self.is_amf_among(&line.left)
                }),
                Happens::Ends(_) | Happens::Opens(..) => false,
            })
    }

    /// Whether the turn of the AMF is now if these members begin the step now.
    fn has_amf_now(&self, step: &Planned, pace: Pace, round: u32, members: &[NodeId]) -> bool {
        let times = pace.times(members, self.now, round, step.dice(self.seed));
        self.is_amf_among(&times)
    }

    /// Whether one of these turns is that of the AMF, and now.
    fn is_amf_among(&self, turns: &[(Time, NodeId)]) -> bool {
        let mut turns = turns.iter();
        turns.any(|(at, node)| *at <= self.now && *node == AMF)
    }
}

const fn is_gnb(node: &AnyNode) -> bool {
    matches!(node, AnyNode::Gnb(_))
}
