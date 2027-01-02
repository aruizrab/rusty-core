//! Makes the steps of a scenario happen.
//!
//! A step is worked out when it begins: who does it, and when each of them does. Only the next
//! round or stage of a step waits here, so a step that repeats for a week takes no more memory
//! than one that does not.

mod people;
mod steps;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::time::Duration;

use rusty_core_amf as amf;
use rusty_core_gnb::{self as gnb, Downlink};
use rusty_core_node::{EventId, EventKind, FaultEffect, NodeId, RunEvent, Time};
use rusty_core_pcf::FlowsOfKind;
use rusty_core_scenario::{Name, Scenario};
use rusty_core_sim::{Action, Incident, Nodes, Report, Sim};
use rusty_core_types::{
    Gather as _, Snssai, Supi,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
};
use rusty_core_udm::Subscriber;
use rusty_core_ue::Command;
use serde::{Deserialize, Serialize};

pub(crate) use people::{ByPhone, Directory, Kinds, Row};
use steps::{Does, Members, Pace, Planned, habit};
pub(crate) use steps::{Order, way_to_misbehave};

use crate::{
    AnyNode, Between, Event, Expected, Faults, Message, SetupError, Timer,
    changes::{Changes, Setting},
    core::AMF,
    expected::{Contact, Reach},
    flows::PhoneKinds,
    limits::Limits,
    simulation::gnb_node,
    waiting::{self, Missing, Never, Next, Waiters, Waiting},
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
        /// The step that it comes after or with, if it names one.
        #[serde(skip_serializing_if = "Option::is_none")]
        follows: Option<Box<Name>>,
        /// The event for which it waited, if it did.
        #[serde(skip_serializing_if = "Option::is_none")]
        event: Option<EventId>,
        /// How long it waited in the end, in nanoseconds, if the seed decided that.
        #[serde(skip_serializing_if = "Option::is_none")]
        wait_ns: Option<u64>,
        /// After how long this round is undone, in nanoseconds, if the seed decided that.
        #[serde(skip_serializing_if = "Option::is_none")]
        for_ns: Option<u64>,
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
        /// See [`StepEvent::Began`].
        #[serde(skip_serializing_if = "Option::is_none")]
        for_ns: Option<u64>,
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
        /// How long after the stage before it began, in nanoseconds, if the seed drew it.
        #[serde(skip_serializing_if = "Option::is_none")]
        wait_ns: Option<u64>,
    },
    /// It is undone. What happens because of that has this event as its cause.
    Undone(StepName),
    /// It does not begin any more.
    NeverBegan {
        /// Which step.
        #[serde(flatten)]
        step: StepName,
        /// Whether that is fine, because it is optional, or what it waited for is.
        optional: bool,
        /// Why not.
        missing: Box<Missing>,
    },
    /// It began, but the run ends before everybody has done it.
    CutShort {
        /// Which step.
        #[serde(flatten)]
        step: StepName,
        /// Whether that is fine, because it is optional, or what it waited for is.
        optional: bool,
        /// How many times somebody would still do it. In rounds without an end, only the first
        /// one counts.
        left: u64,
    },
}

impl StepEvent {
    /// The step that it is about.
    #[must_use]
    pub const fn step(&self) -> &StepName {
        let (Self::Began { step, .. }
        | Self::NextRound { step, .. }
        | Self::NextStage { step, .. }
        | Self::NeverBegan { step, .. }
        | Self::CutShort { step, .. }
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
    /// In the order of their numbers.
    steps: Vec<Planned>,
    /// See [`Scenario::ranks`]. They come after those that a run has already.
    ranks: Vec<u32>,
    waiters: Waiters,
    /// After how long phones open a data session by themselves once they register.
    habits: ByPhone<Duration>,
    kinds: Kinds,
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
        let steps = scenario.timeline.iter();
        let steps = steps.map(|step| Planned::new(step, scenario.seed, directory, &number));
        let steps: Vec<_> = steps.collect::<Result<_, SetupError>>()?;
        let mut habits = ByPhone::default();
        let mut kinds = Kinds::default();
        for (name, group) in &scenario.groups {
            let row = directory.find(name)?;
            let mix = group.mix(scenario.seed);
            let portions = group.portions.iter();
            let names = portions.map(|portion| portion.name.clone()).collect();
            kinds.profiles.insert_mixed(row, mix.clone(), names);
            let portions = group.portions.iter();
            let waits = portions.map(|portion| portion.profile.open_session_after);
            habits.insert_mixed(row, mix, waits.collect());
        }
        let contracts = scenario.group_contracts();
        for (name, mix) in contracts.mixes() {
            let row = directory.find(name)?;
            let names = contracts.names().to_vec();
            kinds.contracts.insert_mixed(row, mix.clone(), names);
        }
        let find = |name: &Name| {
            if name.as_str() == TIMELINE_NAME {
                return Ok(Row::one(TIMELINE));
            }
            directory.find(name)
        };
        let restarts = |step: &&Planned| matches!(step.does, Does::Restart) || step.does.switches();
        let restarting: Vec<_> = steps.iter().filter(restarts).collect();
        let fresh = sim.nodes().filter(|(id, node)| {
            !matches!(node, AnyNode::Phone(_))
                && restarting.iter().any(|step| step.who.can_have(*id))
        });
        let fresh = fresh.map(|(id, node)| (id, node.clone())).gather();
        Ok(Self {
            waiters: Waiters::new(scenario, find, &number)?,
            ranks: scenario.ranks(),
            steps,
            habits,
            kinds,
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
    /// The place of each among those that do something at the same moment.
    ranks: Vec<u32>,
    waiting: Waiting,
    changes: Changes,
    /// After how long phones open a data session by themselves once they register.
    habits: ByPhone<Duration>,
    kinds: Kinds,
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
    /// When a step last began at the moment of the event for which it waited. Nodes have done
    /// something since the steps before it at that moment.
    reacted: Option<Time>,
    /// How many times somebody would do a step after the end of the run.
    cut_short: BTreeMap<u32, u64>,
    /// Whether the end of the run says what did not happen.
    judges_at_end: bool,
    /// When the AMF restarted last.
    amf_restarted: Option<Time>,
    /// What added each step, if somebody did while the run went on.
    added_by: BTreeMap<u32, EventId>,
    /// The steps of which others ask who has begun them.
    asked_about: BTreeSet<u32>,
    /// Whether that can be any step, because more can be added.
    remembers: bool,
    /// How each step began, if one that is added can follow its members.
    beginnings: BTreeMap<u32, Beginning>,
    /// Who has begun the steps that others ask about.
    begun: BTreeMap<u32, BTreeSet<NodeId>>,
    /// The phones that will open a data session by themselves, with the number of that in the
    /// queue, and when they were told to register.
    opening: BTreeMap<NodeId, (u64, Time)>,
    /// The phones that vanished and will come back, with the number of that in the queue.
    returning: BTreeMap<NodeId, u64>,
    /// The gNBs that are off.
    #[serde(default)]
    off: BTreeSet<NodeId>,
    /// The gNBs that are off until a step switches them on.
    #[serde(default)]
    off_at_start: BTreeSet<NodeId>,
    /// What steps want each gNB to be, the newest last. Each word is there once at most.
    #[serde(default)]
    wishes: BTreeMap<NodeId, Vec<Wish>>,
    /// The gNBs that will be off once their phones are gone.
    #[serde(default)]
    leaving: BTreeMap<NodeId, Leaving>,
    /// The gNBs that went off and have not reached the AMF since, also if they are on again.
    #[serde(default)]
    unheard: BTreeMap<NodeId, Unheard>,
    /// What the AMF handles now goes back to this event, such as the sending of a message. Only known while
    /// a gNB is unheard. Nobody saves a run in the middle of that.
    #[serde(skip)]
    amf_handles: Option<EventId>,
    /// The gNBs without a link to the AMF, and the step that took it.
    #[serde(default)]
    cut: BTreeMap<NodeId, u32>,
    /// When they get it back, as the number of that in the queue.
    #[serde(default)]
    relinking: BTreeMap<NodeId, u64>,
    /// The gNBs whose signal some step changed.
    #[serde(default)]
    weaker: BTreeMap<NodeId, Weaker>,
    /// When it is as strong as before again, as the number of that in the queue.
    #[serde(default)]
    recovering: BTreeMap<NodeId, u64>,
    /// The gNBs that started after they were off and have yet to connect to the core, with the event.
    #[serde(default)]
    starting_gnbs: BTreeMap<NodeId, EventId>,
    /// When a gNB last started that was off.
    #[serde(default)]
    started_at: BTreeMap<NodeId, Time>,
    /// The gNBs that phones do not hear any more from this moment on, or hear again, or that begin to let them go, with the
    /// event.
    #[serde(default)]
    news: BTreeMap<NodeId, EventId>,
}

/// What a gNB is to be.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Wanted {
    On,
    /// Somebody wants it to be off, so that it cannot fail.
    Off,
    Failed,
}

/// What a step wants a gNB to be.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Wish {
    wanted: Wanted,
    /// Whether the step has no end. One that ends after the run has one too.
    is_for_good: bool,
    /// The end of the step, as the number of that in the queue, if the run gets that far.
    end: Option<u64>,
}

/// How a gNB went off that has not reached the AMF since.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Unheard {
    step: u32,
    event: EventId,
    /// When it last went off or on. What it sent before that says nothing about it now.
    latest: EventId,
    /// Since when the AMF hears nothing, until it notices.
    since: Option<Time>,
}

/// How the signal of a gNB changes, in hundredths of a dB below what is usual.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Weaker {
    before: u16,
    then: u16,
    /// When it began to change, and how long it does.
    since: Time,
    ramp: Duration,
}

impl Weaker {
    fn at(&self, now: Time) -> u16 {
        let passed = now.since(self.since).as_nanos();
        let ramp = self.ramp.as_nanos();
        if passed >= ramp {
            return self.then;
        }
        // Never more than the change itself, because less than all of the time has passed.
        let part = u128::from(self.before.abs_diff(self.then)) * passed / ramp;
        let part = u16::try_from(part).unwrap_or(u16::MAX);
        if self.then > self.before {
            self.before.saturating_add(part)
        } else {
            self.before.saturating_sub(part)
        }
    }
}

/// Whether this gNB takes itself for accepted by the AMF.
fn is_ready(nodes: &dyn Nodes<AnyNode>, gnb: NodeId) -> bool {
    matches!(nodes.node(gnb), Some(AnyNode::Gnb(gnb)) if gnb.is_ready())
}

/// A gNB that lets its phones go before it is off.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Leaving {
    /// The step that switches it off.
    step: u32,
    /// The step that wants it on again, with the event that says so.
    start: Option<(u32, Option<EventId>)>,
}

/// After how long the AMF notices that a gNB is gone without a word. `run`
/// takes 15 to 20 seconds for it with the SCTP of the kernel, or while a message waits for its confirmation.
const AMF_NOTICES_AFTER: Duration = Duration::from_secs(20);

/// After how long a gNB that starts is connected to its neighbors. It lets those with a lower identity
/// ask first, for a second.
const GNBS_MEET_AFTER: Duration = Duration::from_secs(2);

/// How a step began.
#[derive(Clone, Serialize, Deserialize)]
struct Beginning {
    at: Time,
    members: Members,
    /// Those of each stage, if it has some.
    parts: Vec<Vec<NodeId>>,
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
    /// Whether steps still wait for something, so that they see everything of this moment, or
    /// nothing any more.
    Watches,
    /// What comes back, because it can go away again then.
    Undone,
    /// What is wrong with links from the start, which also strikes what nodes send as they start.
    /// The same for what is added to a run and strikes from then on.
    LinksAtStart,
    Begun,
    /// What phones do by themselves, because a step can keep them from it.
    Habits,
    /// Phones notice what happened to gNBs.
    Notices,
    /// The run is over.
    Stops,
}

/// What a step can change at the PCF. The newest step says all that counts for the same.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Policy {
    /// What data sessions of a slice may do.
    Slice(Snssai),
    /// What phones may use.
    Phones,
    /// Which streams have flows of their own.
    Flows,
}

#[derive(Clone, Serialize, Deserialize)]
enum Happens {
    /// The step with this number starts to wait for its event.
    Watches(u32),
    /// The step has waited for its event for as long as it can.
    GivesUp(u32),
    /// The step begins.
    Begins(u32),
    /// The second step is new, and begins for each member of the first one, which began before.
    Joins(u32, u32),
    /// The step begins, and these do it, each from a moment of its own.
    BeginsForEach(u32, Members),
    /// These do the step again. The round is the first number.
    NextRound(u32, u32, Members),
    /// The next of these parts does the step. The stage is the first number.
    NextStage(u32, u32, VecDeque<Vec<NodeId>>),
    /// It is the turn of the next one in the line with this number.
    Next(u64),
    /// The step is undone.
    Ends(u32),
    /// This phone opens its data session by itself, because of this event.
    Opens(NodeId, Option<EventId>),
    /// This phone or gNB comes back, or a link to the AMF, which the step with this number took away.
    Returns(NodeId, u32),
    /// This phone has the traffic again that it had before the step with this number.
    TrafficReturns(NodeId, u32),
    /// Phones notice which gNBs went off or on.
    Noticed,
    /// This gNB can be switched off, as it says in this event.
    IsReady(NodeId, EventId),
    /// The AMF notices that this gNB is silent, which failed or was switched off at that time.
    N2Silent(NodeId, Time),
    /// The run is over.
    Stops,
}

/// Those who still have to do a step, or have it undone.
#[derive(Clone, Serialize, Deserialize)]
struct Line {
    step: u32,
    /// Which round of the step this is, from 1. `None` if the step is undone.
    round: Option<u32>,
    /// The event that says so, once it has a number.
    cause: Option<EventId>,
    /// The next one last.
    left: Vec<(Time, NodeId)>,
    /// What to tell each of them, if that was clear before.
    messages: Vec<Message>,
    /// After how long it is undone for each one, if everybody has a moment of their own for that.
    lasts: Option<Duration>,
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
    /// The AMF gives up its association with a gNB that is on again and knows nothing of it.
    GivenUp {
        step: u32,
        cause: Option<EventId>,
        gnb: NodeId,
    },
    Failed {
        step: u32,
        cause: Option<EventId>,
        gnb: NodeId,
    },
    SwitchedOff {
        step: u32,
        cause: EventId,
        gnb: NodeId,
    },
    Started {
        step: u32,
        cause: Option<EventId>,
        gnb: NodeId,
    },
    Weakened {
        step: u32,
        cause: Option<EventId>,
        gnb: NodeId,
        by: u16,
        over: Duration,
    },
    /// The phone hears nothing from the gNB any more, or hears it again.
    Hears {
        cause: EventId,
        gnb: NodeId,
        phone: NodeId,
        signal: Downlink,
    },
    NeverBegan(Never),
    /// So many times is something left to do.
    CutShort(u32, u64),
}

impl Timeline {
    /// Prepares a run that has not started.
    pub(crate) fn new(scenario: &Scenario, sim: &Sim<AnyNode, Between>, steps: Addition) -> Self {
        let gnbs = sim.nodes().filter(|(_, node)| is_gnb(node));
        let gnbs: Vec<_> = gnbs.map(|(id, _)| id).collect();
        let off = gnbs.iter().filter(|gnb| sim.is_off(**gnb));
        let off: BTreeSet<_> = off.copied().gather();
        let mut timeline = Self {
            seed: scenario.seed,
            stop: Time::ZERO.after(scenario.stop.at),
            off: off.clone(),
            off_at_start: off,
            gnbs,
            ..Self::default()
        };
        // Nothing has begun yet, so nothing can be missing.
        let _never = timeline.add(steps, Time::ZERO, None);
        timeline.know_phones(PhoneKinds::new(scenario).0);
        timeline
    }

    /// Takes the kinds of all phones of the run. Returns the flows that they have now.
    pub(crate) fn know_phones(&mut self, kinds: PhoneKinds) -> BTreeMap<u32, FlowsOfKind> {
        self.changes.know_phones(kinds)
    }

    /// Remembers who begins each step, because a step that is added later can ask for that.
    pub(crate) fn remember(&mut self) {
        self.remembers = true;
    }

    /// Adds steps, and what new phones do by themselves. The run is at `now`. What comes from the
    /// steps that it has already is first at the same moment. `cause` is the event that adds them.
    ///
    /// The answer has the steps that never begin, because the one that they name does not. See
    /// [`never_begin`](Self::never_begin).
    #[must_use]
    pub(crate) fn add(&mut self, new: Addition, now: Time, cause: Option<EventId>) -> Vec<Never> {
        let Addition {
            steps,
            ranks,
            waiters,
            habits,
            kinds,
            fresh,
        } = new;
        self.habits.extend(habits);
        self.kinds.extend(kinds);
        self.fresh.extend(fresh);
        self.now = now;
        self.starting = Some(now);
        let first = u32::try_from(self.steps.len()).unwrap_or(u32::MAX);
        let ranks = ranks.into_iter().map(|rank| rank.saturating_add(first));
        self.ranks.extend(ranks);
        for (number, step) in (first..).zip(&steps) {
            self.asked_about.extend(step.who.step);
            self.asked_about.extend(step.who.except);
            self.added_by.extend(cause.map(|cause| (number, cause)));
        }
        self.steps.extend(steps);
        let added = self.waiting.add(waiters, now);
        self.expect(added.due);
        for (before, number) in added.each_after {
            let joins = Happens::Joins(before, number);
            self.enqueue(now, Turn::Watches, self.rank(number), joins);
        }
        if !self.waiting.is_certain() {
            self.judge_at_end();
        }
        added.never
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
            .flat_map(|step| step.who.all_possible(step.dice(self.seed), &self.kinds))
            .gather()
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
    pub(crate) fn to_come(&self) -> Vec<(Option<Time>, u32, Option<NodeId>)> {
        let mut found = Vec::new();
        let is_last = |happens| matches!(happens, &Happens::Stops);
        if self.judges_at_end && !self.queue.values().any(is_last) {
            // The steps know that the run is over, and have said what did not happen.
            return found;
        }
        let mut coming = BTreeSet::new();
        for (place, happens) in &self.queue {
            match happens {
                Happens::Begins(step)
                | Happens::BeginsForEach(step, _)
                | Happens::NextRound(_, step, _)
                | Happens::NextStage(_, step, _) => {
                    coming.insert(*step);
                    found.push((Some(place.at), *step, None));
                }
                Happens::Next(line) => {
                    let line = self.lines.get(line).filter(|line| line.round.is_some());
                    let Some(line) = line else { continue };
                    // `cut_short` has everything after the end.
                    let left = line.left.iter().rev();
                    let left = left.filter(|(at, _)| *at <= self.stop);
                    found.extend(left.map(|&(at, node)| (Some(at), line.step, Some(node))));
                }
                // The steps that still wait come below. What phones do by themselves is no step,
                // and what is undone was done.
                Happens::Watches(_)
                | Happens::GivesUp(_)
                | Happens::Joins(..)
                | Happens::Ends(_)
                | Happens::Opens(..)
                | Happens::Returns(..)
                | Happens::TrafficReturns(..)
                | Happens::Noticed
                | Happens::IsReady(..)
                | Happens::N2Silent(..)
                | Happens::Stops => {}
            }
        }
        let waiting = self.waiting.to_begin();
        let waiting = waiting.filter(|step| !coming.contains(step));
        found.extend(waiting.map(|step| (None, step, None)));
        found.retain(|(_, step, _)| !self.waiting.is_optional(*step));
        found
    }

    /// The numbers of the steps that can still begin, or begin again.
    pub(crate) fn can_begin(&self) -> impl Iterator<Item = u32> {
        let coming = self.queue.values().filter_map(|happens| match happens {
            Happens::Begins(step)
            | Happens::BeginsForEach(step, _)
            | Happens::NextRound(_, step, _)
            | Happens::NextStage(_, step, _) => Some(*step),
            Happens::Next(line) => self.lines.get(line).map(|line| line.step),
            Happens::Watches(_)
            | Happens::GivesUp(_)
            | Happens::Joins(..)
            | Happens::Ends(_)
            | Happens::Opens(..)
            | Happens::Returns(..)
            | Happens::TrafficReturns(..)
            | Happens::Noticed
            | Happens::IsReady(..)
            | Happens::N2Silent(..)
            | Happens::Stops => None,
        });
        coming.chain(self.waiting.to_begin())
    }

    /// The steps that go on so long that the end of the run cuts them short, although they are not
    /// optional, and how many times somebody would still have done them. Once the run is over,
    /// [`Expected`] has them.
    pub(crate) fn cut_short(&self) -> impl Iterator<Item = (&str, u64)> {
        let steps = self
            .cut_short
            .iter()
            .filter(|(number, _)| !self.waiting.is_optional(**number));
        steps.filter_map(|(number, left)| Some((self.step(*number)?.name.step.as_str(), *left)))
    }

    pub(crate) fn is_optional(&self, step: u32) -> bool {
        self.waiting.is_optional(step)
    }

    /// Whether that comes after everything else at the same time. New nodes start before
    /// anybody uses them, or a gNB would turn phones away.
    pub(crate) fn gives_way(&self) -> bool {
        if !self.due.is_empty() {
            // The rest of what goes on, such as a restart, is one thing with what came before.
            return false;
        }
        let first = self.queue.first_key_value().map(|(place, _)| *place);
        first.is_some_and(|place| {
            let is_start = self.starting == Some(place.at) && place.turn >= Turn::Begun;
            place.turn == Turn::Stops || is_start
        })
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
                Happens::Watches(step) => {
                    let next = self.waiting.watch(step, now);
                    self.expect(next);
                }
                Happens::GivesUp(step) => {
                    let never = self.waiting.give_up(step);
                    self.never_begin(never, expected);
                }
                Happens::Stops => {
                    let never = self.waiting.end();
                    self.never_begin(never, expected);
                    self.stop_short(expected);
                }
                Happens::Begins(step) => return self.begin(step, nodes, links),
                Happens::Joins(before, step) => self.join(before, step, nodes),
                Happens::BeginsForEach(step, members) => {
                    self.go_on_after(step, &members, &[], nodes);
                    return self.start_round(1, step, members, links);
                }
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
                        self.tell(phone, &habit(), cause, (nodes, expected));
                    }
                }
                Happens::TrafficReturns(phone, step) => {
                    return self.end_traffic(phone, step, nodes);
                }
                Happens::Returns(gnb, step) if self.switches(step) => {
                    // Unless a step with the same word came meanwhile.
                    if self.forget_wish(gnb, place.number) {
                        return self.bring_back(gnb, step, nodes);
                    }
                }
                Happens::Returns(node, step) => {
                    // Unless another step said meanwhile what the phone does, or changed the same.
                    let returning = self.returning(step);
                    if returning.get(&node) == Some(&place.number) {
                        returning.remove(&node);
                        return self.bring_back(node, step, nodes);
                    }
                }
                Happens::Noticed => self.tell_phones(nodes, expected),
                Happens::IsReady(gnb, event) => self.switch_off(gnb, event),
                Happens::N2Silent(gnb, since) => self.tell_amf(gnb, since, nodes),
            }
        }
        let due = self.due.pop_front()?;
        if let Due::Started { cause, gnb, .. } = due {
            // It heard nothing of a change while it was off.
            for message in links.limits.told_at_start(gnb).rev() {
                self.due.push_front(Due::Told {
                    cause,
                    to: gnb,
                    message,
                });
            }
        }
        self.act_on(due)
    }

    /// Something happens in the run, for which steps may wait.
    pub(crate) fn observe(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Step(_)) = event.kind {
            self.said(event.id);
        } else {
            self.follow_gnbs(event);
            let begin = self.waiting.observe(event);
            if begin.iter().any(|begin| begin.at <= event.time) {
                self.reacted = Some(event.time);
            }
            self.expect(begin);
        }
    }

    /// Puts what comes next for steps that wait into the queue. What comes after the end of the
    /// run never does.
    fn expect(&mut self, due: impl IntoIterator<Item = waiting::Due>) {
        for waiting::Due { at, step, next } in due {
            if at >= self.stop {
                continue;
            }
            let (turn, happens) = match next {
                Next::Watches => (Turn::Watches, Happens::Watches(step)),
                Next::GivesUp => (Turn::Watches, Happens::GivesUp(step)),
                Next::Begins => (self.turn_to_begin(step, at), Happens::Begins(step)),
            };
            self.enqueue(at, turn, self.rank(step), happens);
        }
    }

    fn turn_to_begin(&self, step: u32, at: Time) -> Turn {
        let step = self.step(step);
        let is_link = step.is_some_and(|step| step.does.is_between_nodes());
        if is_link && self.starting == Some(at) {
            Turn::LinksAtStart
        } else {
            Turn::Begun
        }
    }

    /// These steps never begin.
    pub(crate) fn never_begin(&mut self, never: Vec<Never>, expected: &mut Expected) {
        for never in never {
            if let Some(step) = self.step(never.step).filter(|_| !never.optional) {
                let name = step.name.step.clone();
                expected.missed.insert(name, never.missing.clone());
            }
            self.due.push_back(Due::NeverBegan(never));
        }
    }

    /// Says which steps have begun but still go on when the run ends.
    fn stop_short(&mut self, expected: &mut Expected) {
        for (number, left) in std::mem::take(&mut self.cut_short) {
            if !self.waiting.is_optional(number)
                && let Some(step) = self.step(number)
            {
                expected.cut_short.insert(step.name.step.clone(), left);
            }
            self.due.push_back(Due::CutShort(number, left));
        }
    }

    /// These do the step at these times, and so many more after the end of the run. Whose turn is
    /// exactly at the end still does it.
    fn count_cut_short(&mut self, number: u32, times: &[(Time, NodeId)], more: u64) {
        let late = times.iter().filter(|(at, _)| *at > self.stop).count();
        let left = more.saturating_add(count(late));
        if left > 0 {
            let all = self.cut_short.entry(number).or_default();
            *all = all.saturating_add(left);
            self.judge_at_end();
        }
    }

    /// The end of the run says what did not happen. A run in which nothing can be missing needs no
    /// such moment.
    fn judge_at_end(&mut self) {
        if !self.judges_at_end {
            self.judges_at_end = true;
            self.enqueue(self.stop, Turn::Stops, 0, Happens::Stops);
        }
    }

    /// The step begins with these, or in these parts. Those that count from it learn when.
    fn go_on_after(
        &mut self,
        number: u32,
        members: &Members,
        parts: &[Vec<NodeId>],
        nodes: &dyn Nodes<AnyNode>,
    ) {
        let Some(step) = self.step(number) else {
            return;
        };
        let over = step.over(self.now, members, parts, self.seed);
        let next = self
            .waiting
            .began(number, self.now, over.unwrap_or(self.stop));
        self.expect(next);
        let behind = self.waiting.each_after(number);
        if behind.is_empty() && !self.remembers {
            return;
        }
        let beginning = Beginning {
            at: self.now,
            members: members.clone(),
            parts: parts.to_vec(),
        };
        self.follow(number, &beginning, behind, nodes);
        if self.remembers {
            self.beginnings.insert(number, beginning);
        }
    }

    /// The new step `number` begins for each one who did the step `before`, which began earlier.
    fn join(&mut self, before: u32, number: u32, nodes: &dyn Nodes<AnyNode>) {
        if let Some(beginning) = self.beginnings.remove(&before) {
            let wait = self.waiting.wait(number);
            self.follow(before, &beginning, vec![(number, wait)], nodes);
            self.beginnings.insert(before, beginning);
        }
    }

    /// The steps `behind` begin for each one who does the step `number`, so much later than their
    /// part of it is over.
    fn follow(
        &mut self,
        number: u32,
        Beginning { at, members, parts }: &Beginning,
        behind: Vec<(u32, Duration)>,
        nodes: &dyn Nodes<AnyNode>,
    ) {
        let Some(step) = self.step(number).filter(|_| !behind.is_empty()) else {
            return;
        };
        let Some(over) = step.over(*at, members, parts, self.seed) else {
            return;
        };
        let times = step.over_for_each(*at, members, parts, self.seed);
        for (number, wait) in behind {
            let Some(step) = self.step(number) else {
                continue;
            };
            let dice = step.dice(self.seed);
            let members = step
                .who
                .choose(dice, Some(&times), &self.begun, &self.kinds, nodes);
            let members = members.into_iter().filter_map(|node| {
                // That can be long ago for a step that was added later.
                let at = times.get(&node)?.after(wait).max(self.now);
                Some((at, node))
            });
            let members: Vec<_> = members.collect();
            // For steps that name it, only the plan counts, and not when its members do it.
            let [first, last] = [*at, over].map(|time| time.after(wait).max(self.now));
            if first < self.stop {
                let members = Members::Each { own: members, last };
                let begins = Happens::BeginsForEach(number, members);
                self.enqueue(first, Turn::Begun, self.rank(number), begins);
            }
        }
    }

    fn act_on(&self, due: Due) -> Option<Action<AnyNode>> {
        Some(match due {
            Due::NeverBegan(Never {
                step,
                optional,
                missing,
            }) => {
                let event = StepEvent::NeverBegan {
                    step: self.step(step)?.name.clone(),
                    optional,
                    missing: Box::new(missing),
                };
                self.say(step, TIMELINE, event)
            }
            Due::CutShort(step, left) => {
                let event = StepEvent::CutShort {
                    optional: self.waiting.is_optional(step),
                    step: self.step(step)?.name.clone(),
                    left,
                };
                self.say(step, TIMELINE, event)
            }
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
            Due::GivenUp { step, cause, gnb } => Action::Strike {
                fault: step,
                cause,
                node: AMF,
                event: Incident::Disconnect {
                    from: gnb,
                    tells_other: false,
                    notice: Message::N2Lost,
                },
            },
            Due::Failed { step, cause, gnb } => Action::Strike {
                fault: step,
                cause,
                node: gnb,
                event: Incident::Fail,
            },
            Due::SwitchedOff { step, cause, gnb } => Action::Strike {
                fault: step,
                cause: Some(cause),
                node: gnb,
                event: Incident::SwitchOff,
            },
            Due::Started { step, cause, gnb } => Action::Strike {
                fault: step,
                cause,
                node: gnb,
                event: Incident::Start(self.fresh.get(&gnb)?.clone()),
            },
            Due::Weakened {
                step,
                cause,
                gnb,
                by,
                over,
            } => Action::Strike {
                fault: step,
                cause,
                node: gnb,
                event: Incident::Weaken { by, over },
            },
            Due::Hears {
                cause,
                gnb,
                phone,
                signal,
            } => Action::Send {
                cause: Some(cause),
                from: gnb,
                to: phone,
                message: Message::Downlink(signal),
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
    fn said(&mut self, id: EventId) {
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

    fn rank(&self, step: u32) -> u32 {
        let place = usize::try_from(step).ok();
        let rank = place.and_then(|place| self.ranks.get(place));
        rank.copied().unwrap_or(step)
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
            let members = Members::Together(members);
            self.go_on_after(number, &members, &[], nodes);
            return self.start_round(1, number, members, links);
        }
        let parts = self.parts(step, &members);
        self.go_on_after(number, &Members::Together(members), &parts, nodes);
        self.start_stage(1, number, parts.into())
    }

    /// Those who do this step if it begins now.
    fn members(&self, step: &Planned, nodes: &dyn Nodes<AnyNode>) -> Vec<NodeId> {
        step.who
            .choose(step.dice(self.seed), None, &self.begun, &self.kinds, nodes)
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
        nodes: Members,
        links: &mut Links<'_>,
    ) -> Option<Action<AnyNode>> {
        let now = self.now;
        let step = self.step(number)?;
        let times = nodes.times(step.pace, now, round, step.dice(self.seed));
        let is_link = step.does.is_between_nodes();
        let members = (!is_link && !step.does.is_of_function()).then_some(nodes.len());
        let name = step.name.clone();
        let lasts = step.lasts(round, self.seed);
        let is_for_each = step.does.switches()
            || matches!(
                step.does,
                Does::Tell(_) | Does::Disconnect | Does::Weaken(..)
            );
        let of_each = lasts.map(|(lasts, _)| lasts).filter(|_| is_for_each);
        let end = lasts
            .filter(|_| !is_for_each)
            .map(|(lasts, _)| now.after(lasts));
        let for_ns = lasts.and_then(|(lasts, is_drawn)| is_drawn.then(|| nanoseconds(lasts)));
        let rounds = step.repeat.and_then(|(_, rounds)| rounds);
        let next = step.repeat.and_then(|(every, rounds)| {
            let is_last = rounds.is_some_and(|rounds| round >= rounds);
            (!is_last).then_some(every)
        });
        let messages = match step.does {
            Does::Strike => {
                links.faults.start(number);
                Vec::new()
            }
            Does::ChangeLimits => {
                let told = links.limits.step(now, number, true);
                told.map_or_default(|(_, messages)| messages)
            }
            _ => Vec::new(),
        };
        if let Some(end) = end.filter(|end| *end < self.stop) {
            self.enqueue(end, Turn::Undone, self.rank(number), Happens::Ends(number));
        }
        if round == 1 || rounds.is_some() {
            // Otherwise, the next round counts its own.
            let is_cut = next.is_some_and(|every| now.after(every) >= self.stop);
            let rounds = rounds.filter(|_| is_cut).unwrap_or(round) - round;
            // A fault of links is one thing, whomever it strikes.
            let each = if is_link { 1 } else { count(nodes.len()) };
            let more = each.saturating_mul(rounds.into());
            self.count_cut_short(number, &times, more);
        }
        if let Some(every) = next.filter(|every| now.after(*every) < self.stop) {
            let nodes = nodes.later(every);
            let next_round = Happens::NextRound(round.saturating_add(1), number, nodes);
            self.enqueue(now.after(every), Turn::Begun, self.rank(number), next_round);
        }
        self.announce(number, Some(round), times, messages, of_each);
        Some(self.say(
            number,
            TIMELINE,
            if round == 1 {
                StepEvent::Began {
                    step: name,
                    members,
                    follows: self.waiting.follows(number).map(Box::new),
                    event: self.waiting.event(number),
                    wait_ns: self.waiting.drawn_wait(number).map(nanoseconds),
                    for_ns,
                }
            } else {
                StepEvent::NextRound {
                    step: name,
                    round,
                    members,
                    for_ns,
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
        let wait_ns = own.is_drawn.then(|| nanoseconds(own.wait));
        let lasts = step.lasts(1, self.seed);
        let for_ns = lasts.and_then(|(lasts, is_drawn)| is_drawn.then(|| nanoseconds(lasts)));
        let next = step.stage(stage.saturating_add(1));
        let next = next.map(|next| now.after(next.wait));
        let is_cut = next.is_some_and(|next| next >= self.stop);
        let more: usize = parts.iter().map(Vec::len).sum();
        self.count_cut_short(number, &times, if is_cut { count(more) } else { 0 });
        if let Some(next) = next.filter(|next| *next < self.stop) {
            let next_stage = Happens::NextStage(stage.saturating_add(1), number, parts);
            self.enqueue(next, Turn::Begun, self.rank(number), next_stage);
        }
        // Nobody is in two stages.
        let lasts = lasts.map(|(lasts, _)| lasts);
        self.announce(number, Some(1), times, Vec::new(), lasts);
        let members = nodes.len();
        Some(self.say(
            number,
            TIMELINE,
            if stage == 1 {
                StepEvent::Began {
                    step: name,
                    members: Some(members),
                    follows: self.waiting.follows(number).map(Box::new),
                    event: self.waiting.event(number),
                    wait_ns: self.waiting.drawn_wait(number).map(nanoseconds),
                    for_ns,
                }
            } else {
                StepEvent::NextStage {
                    step: name,
                    stage,
                    members,
                    wait_ns,
                }
            },
        ))
    }

    /// What the step did is undone now.
    fn end(&mut self, number: u32, links: &mut Links<'_>) -> Option<Action<AnyNode>> {
        let step = self.step(number)?;
        let name = step.name.clone();
        let node = match step.does {
            Does::Set(_) => {
                let node = step.who.first()?;
                // A change that starts at the same moment says what counts then.
                let is_replaced = self.changes_policy_now(number);
                // If newer ones count, nothing goes back.
                let message = self.changes.end(number)?;
                if !is_replaced {
                    self.announce(number, None, vec![(self.now, node)], vec![message], None);
                }
                node
            }
            Does::Strike => {
                links.faults.stop(number);
                TIMELINE
            }
            Does::ChangeLimits => {
                let node = step.who.first();
                if let Some((gnb, messages)) = links.limits.step(self.now, number, false) {
                    self.announce(number, None, vec![(self.now, gnb)], messages, None);
                }
                node.unwrap_or(TIMELINE)
            }
            Does::Tell(_)
            | Does::HandOver(_)
            | Does::AddSecond(_)
            | Does::ReleaseSecond
            | Does::Restart
            | Does::Disconnect
            | Does::Fail
            | Does::Weaken(..)
            | Does::SwitchOn
            | Does::SwitchOff => TIMELINE,
        };
        Some(self.say(number, node, StepEvent::Undone(name)))
    }

    /// What the step did to this phone or gNB is undone now. A phone registers again if it was
    /// registered before, or about to be. Otherwise it stays away, and nothing is undone.
    fn bring_back(
        &mut self,
        node: NodeId,
        number: u32,
        nodes: &dyn Nodes<AnyNode>,
    ) -> Option<Action<AnyNode>> {
        let step = self.step(number)?;
        let name = step.name.clone();
        let is_due = match step.does {
            Does::Disconnect => {
                // The gNB asks for it again and again.
                self.cut.remove(&node);
                return Some(self.say(number, node, StepEvent::Undone(name)));
            }
            Does::Fail | Does::SwitchOn | Does::SwitchOff | Does::Weaken(..) => true,
            _ => {
                matches!(nodes.node(node), Some(AnyNode::Phone(own)) if own.has_vanished_from_network())
            }
        };
        if !is_due {
            return None;
        }
        self.announce(number, None, vec![(self.now, node)], Vec::new(), None);
        Some(self.say(number, node, StepEvent::Undone(name)))
    }

    /// Those who come back after what this step did to them, with the number of that in the queue.
    fn returning(&mut self, step: u32) -> &mut BTreeMap<NodeId, u64> {
        match self.step(step).map(|step| &step.does) {
            Some(Does::Disconnect) => &mut self.relinking,
            Some(Does::Weaken(..)) => &mut self.recovering,
            _ => &mut self.returning,
        }
    }

    /// The step does not change the traffic of this phone any more. Nothing is undone if another step has
    /// already ended that.
    fn end_traffic(
        &mut self,
        phone: NodeId,
        number: u32,
        nodes: &dyn Nodes<AnyNode>,
    ) -> Option<Action<AnyNode>> {
        let name = self.step(number)?.name.clone();
        let holds = matches!(nodes.node(phone), Some(AnyNode::Phone(own)) if own.has_changed_traffic(number));
        if !holds {
            return None;
        }
        let command = Command::EndTraffic {
            change: Some(number),
        };
        let times = vec![(self.now, phone)];
        self.announce(number, None, times, vec![command.into()], None);
        Some(self.say(number, phone, StepEvent::Undone(name)))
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
    fn announce(
        &mut self,
        step: u32,
        round: Option<u32>,
        left: Vec<(Time, NodeId)>,
        messages: Vec<Message>,
        lasts: Option<Duration>,
    ) {
        let Some((first, _)) = left.last() else {
            return;
        };
        let turn = if round.is_some() {
            Turn::Begun
        } else {
            Turn::Undone
        };
        let line = self.next_number;
        self.enqueue(*first, turn, self.rank(step), Happens::Next(line));
        self.announced = Some(line);
        let line_of_step = Line {
            step,
            round,
            cause: None,
            left,
            messages,
            lasts,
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
        let (step, round, cause) = (line.step, line.round, line.cause);
        let (messages, lasts) = (line.messages.clone(), line.lasts);
        let next = line.left.pop();
        if let Some((at, _)) = line.left.last() {
            let place = Place { at: *at, ..place };
            self.queue.insert(place, Happens::Next(number));
        } else {
            self.lines.remove(&number);
        }
        match next {
            Some((_, to)) if !messages.is_empty() => {
                if let Some(round) = round {
                    self.apply((step, round, lasts), to, cause, nodes, expected);
                }
                let told = messages.into_iter();
                (self.due).extend(told.map(|message| Due::Told { cause, to, message }));
            }
            Some((_, node)) => {
                let Some(round) = round else {
                    match self.step(step).map(|step| &step.does) {
                        Some(Does::Fail | Does::SwitchOn | Does::SwitchOff) => {
                            self.follow_wishes(node, step, cause);
                        }
                        Some(Does::Weaken(_, ramp)) => {
                            self.weaken((node, 0, *ramp), step, cause);
                        }
                        _ => {
                            let order = Order::Phone(Command::Register);
                            self.tell(node, &order, cause, (nodes, expected));
                        }
                    }
                    return;
                };
                let has_effect = self.apply((step, round, lasts), node, cause, nodes, expected);
                if has_effect
                    && let Some(end) = lasts.map(|lasts| self.now.after(lasts))
                    && end < self.stop
                {
                    let does = self.step(step).map(|step| &step.does);
                    if let Some(Does::Tell(
                        Order::ChangeTraffic { .. } | Order::Phone(Command::ChangeTraffic { .. }),
                    )) = does
                    {
                        // Rounds never overlap, so this is the end of this one.
                        let returns = Happens::TrafficReturns(node, step);
                        self.enqueue(end, Turn::Undone, self.rank(step), returns);
                        return;
                    }
                    let returns = Happens::Returns(node, step);
                    let number = self.enqueue(end, Turn::Undone, self.rank(step), returns);
                    if self.switches(step) {
                        self.end_wish(node, number);
                    } else {
                        self.returning(step).insert(node, number);
                    }
                }
            }
            None => {}
        }
    }

    /// Does to this node what the step says in this round. Returns whether there is something to undo.
    fn apply(
        &mut self,
        (number, round, lasts): (u32, u32, Option<Duration>),
        node: NodeId,
        cause: Option<EventId>,
        nodes: &dyn Nodes<AnyNode>,
        expected: &mut Expected,
    ) -> bool {
        let Some(step) = self.step(number) else {
            return false;
        };
        let does = step.does.clone();
        if self.remembers || self.asked_about.contains(&number) {
            self.begun.entry(number).or_default().insert(node);
        }
        let step = number;
        match does {
            Does::Tell(order) => {
                self.tell(node, &order.in_round(round), cause, (nodes, expected));
            }
            Does::HandOver(_) | Does::AddSecond(_) | Does::ReleaseSecond => {
                if let Some(AnyNode::Phone(phone)) = nodes.node(node) {
                    let message = match does {
                        Does::HandOver(to) => gnb::Command::HandOver {
                            phone: node,
                            to,
                            hears: phone.can_hear(to, self.now, self.weaker_by(self.now, to)),
                        },
                        Does::AddSecond(gnb) => gnb::Command::AddSecond {
                            phone: node,
                            gnb,
                            sessions: Vec::new(),
                            hears: phone.can_hear(gnb, self.now, self.weaker_by(self.now, gnb)),
                        },
                        _ => gnb::Command::ReleaseSecond { phone: node },
                    };
                    self.due.push_back(Due::Told {
                        cause,
                        to: phone.gnb(),
                        message: Message::GnbCommand(message),
                    });
                }
            }
            Does::Set(setting) => {
                let (to, message) = (node, self.changes.begin(step, &setting));
                self.due.push_back(Due::Told { cause, to, message });
            }
            // It has nothing to lose.
            Does::Restart if self.off.contains(&node) => {}
            Does::Restart if self.leaving.contains_key(&node) => {
                self.cut_goodbye(node, step, cause);
            }
            Does::Restart => {
                if node == AMF {
                    // Nothing is left of its associations.
                    self.amf_restarted = Some(self.now);
                    let gnbs = self.gnbs.iter();
                    let gnbs = gnbs.filter(|gnb| {
                        let has_link = !self.cut.contains_key(gnb) || is_ready(nodes, **gnb);
                        !self.off.contains(gnb) && has_link
                    });
                    let gnbs = gnbs.map(|&gnb| Due::Disconnected {
                        step,
                        cause,
                        gnb,
                        tells_amf: false,
                    });
                    self.due.extend(gnbs);
                }
                self.due.push_back(Due::Restarted { step, cause, node });
            }
            Does::Fail => return self.fail(node, (step, lasts.is_none()), cause),
            Does::SwitchOn => return self.switch_on(node, (step, lasts.is_none()), cause),
            Does::SwitchOff => {
                self.wish(node, Wanted::Off, lasts.is_none());
                self.say_goodbye(node, step, cause);
            }
            Does::Disconnect => {
                let had_link = !self.off.contains(&node) && !self.cut.contains_key(&node);
                if lasts.is_some() {
                    self.relinking.remove(&node);
                    self.cut.insert(node, step);
                }
                if !had_link {
                    return true;
                }
                let tells_amf = !self.restarts_amf_now(nodes);
                self.due.push_back(Due::Disconnected {
                    step,
                    cause,
                    gnb: node,
                    tells_amf,
                });
            }
            Does::Weaken(by, ramp) => {
                // The newest step counts.
                self.recovering.remove(&node);
                let Some(planned) = self.step(step) else {
                    return false;
                };
                let by = planned.weaker_by(by, round, self.seed);
                self.weaken((node, by, ramp), step, cause);
            }
            Does::ChangeLimits | Does::Strike => {}
        }
        true
    }

    /// The signal of this gNB gets so much weaker than usual from now on.
    fn weaken(
        &mut self,
        (gnb, by, over): (NodeId, u16, Duration),
        step: u32,
        cause: Option<EventId>,
    ) {
        let before = self.weaker_by(self.now, gnb);
        let is_change = before != by;
        let over = if is_change { over } else { Duration::ZERO };
        let changed = Weaker {
            before,
            then: by,
            since: self.now,
            ramp: over,
        };
        self.weaker.insert(gnb, changed);
        self.due.push_back(Due::Weakened {
            step,
            cause,
            gnb,
            by,
            over,
        });
    }

    /// How much weaker than usual this gNB sends, in hundredths of a dB.
    pub(crate) fn weaker_by(&self, now: Time, gnb: NodeId) -> u16 {
        self.weaker.get(&gnb).map_or(0, |weaker| weaker.at(now))
    }

    /// The same now, then what it goes to, and how much longer it takes to get there. Nothing if it is as usual.
    pub(crate) fn weakness(&self, now: Time, gnb: NodeId) -> Option<(u16, u16, Duration)> {
        let weaker = self.weaker.get(&gnb)?;
        let left = weaker.ramp.saturating_sub(now.since(weaker.since));
        let all = (weaker.at(now), weaker.then, left);
        ((all.0, all.1) != (0, 0)).then_some(all)
    }

    /// The step that lets no message pass between these two.
    pub(crate) fn cut_by(&self, from: NodeId, to: NodeId) -> Option<u32> {
        if self.cut.is_empty() {
            return None;
        }
        let ((AMF, gnb) | (gnb, AMF)) = (from, to) else {
            return None;
        };
        self.cut.get(&gnb).copied()
    }

    /// Whether this gNB has no link to the AMF now, because a step says so.
    pub(crate) fn is_cut_off(&self, gnb: NodeId) -> bool {
        self.is_going_off(gnb) || self.cut.contains_key(&gnb)
    }

    /// Whether this gNB started so late that it may not be connected to the others yet at `now`.
    pub(crate) fn has_just_started(&self, gnb: NodeId, now: Time) -> bool {
        let started = self.started_at.get(&gnb);
        started.is_some_and(|&started| now < started.after(GNBS_MEET_AFTER))
    }

    /// Whether this gNB is off, or will be as soon as its phones are gone.
    fn is_going_off(&self, gnb: NodeId) -> bool {
        let is_leaving = |leaving: &Leaving| leaving.start.is_none();
        self.off.contains(&gnb) || self.leaving.get(&gnb).is_some_and(is_leaving)
    }

    /// Whether this gNB lets its phones go now.
    pub(crate) fn is_leaving(&self, gnb: NodeId) -> bool {
        self.leaving.contains_key(&gnb)
    }

    /// Whether this step switches gNBs on or off, or lets them fail.
    fn switches(&self, step: u32) -> bool {
        self.step(step).is_some_and(|step| step.does.switches())
    }

    /// A step wants this gNB to be so from now on. It takes the place of an earlier one with the same word.
    fn wish(&mut self, gnb: NodeId, wanted: Wanted, is_for_good: bool) {
        let wishes = self.wishes.entry(gnb).or_default();
        wishes.retain(|wish| wish.wanted != wanted);
        wishes.push(Wish {
            wanted,
            is_for_good,
            end: None,
        });
    }

    /// The newest wish for this gNB ends then.
    fn end_wish(&mut self, gnb: NodeId, number: u64) {
        let wishes = self.wishes.get_mut(&gnb);
        if let Some(wish) = wishes.and_then(|wishes| wishes.last_mut()) {
            wish.end = Some(number);
        }
    }

    /// A step ends. Returns whether it still wanted something of this gNB.
    fn forget_wish(&mut self, gnb: NodeId, number: u64) -> bool {
        let Some(wishes) = self.wishes.get_mut(&gnb) else {
            return false;
        };
        let before = wishes.len();
        wishes.retain(|wish| wish.end != Some(number));
        wishes.len() < before
    }

    fn newest_wish(&self, gnb: NodeId) -> Option<Wish> {
        self.wishes.get(&gnb)?.last().copied()
    }

    /// What this gNB is to be, as the newest step says that still lasts.
    fn wanted(&self, gnb: NodeId) -> Wanted {
        let at_start = if self.off_at_start.contains(&gnb) {
            Wanted::Off
        } else {
            Wanted::On
        };
        self.newest_wish(gnb).map_or(at_start, |wish| wish.wanted)
    }

    /// This step has ended, so what others still want counts.
    fn follow_wishes(&mut self, gnb: NodeId, step: u32, cause: Option<EventId>) {
        if self.wanted(gnb) == Wanted::On {
            self.start_gnb(gnb, step, cause);
        } else {
            // Also if it failed before and was on in between.
            self.say_goodbye(gnb, step, cause);
        }
    }

    /// A step wants this gNB to be on. Returns whether that changes something, now or later.
    fn switch_on(
        &mut self,
        gnb: NodeId,
        (step, is_for_good): (u32, bool),
        cause: Option<EventId>,
    ) -> bool {
        let newest = self.newest_wish(gnb);
        let stays_on = newest.is_none_or(|it| it.wanted == Wanted::On && it.is_for_good);
        if stays_on && !self.is_going_off(gnb) {
            return false;
        }
        self.wish(gnb, Wanted::On, is_for_good);
        self.start_gnb(gnb, step, cause);
        true
    }

    /// A gNB fails. Returns whether this step says when it is back.
    fn fail(
        &mut self,
        gnb: NodeId,
        (step, is_for_good): (u32, bool),
        cause: Option<EventId>,
    ) -> bool {
        if self.is_going_off(gnb) && self.wanted(gnb) == Wanted::Off {
            // Nobody counts on it, and it stays off as planned.
            self.cut_goodbye(gnb, step, cause);
            return false;
        }
        self.wish(gnb, Wanted::Failed, is_for_good);
        self.leaving.remove(&gnb);
        if self.off.insert(gnb) {
            self.due.push_back(Due::Failed { step, cause, gnb });
        }
        true
    }

    /// A gNB fails or restarts that lets its phones go, so it has no time for that any more. If it is wanted again, it
    /// starts at once.
    fn cut_goodbye(&mut self, gnb: NodeId, step: u32, cause: Option<EventId>) {
        let Some(leaving) = self.leaving.remove(&gnb) else {
            return;
        };
        self.due.push_back(Due::Failed { step, cause, gnb });
        if let Some((step, cause)) = leaving.start {
            self.due.push_back(Due::Started { step, cause, gnb });
        } else {
            self.off.insert(gnb);
        }
    }

    /// Starts a gNB that is off, or that will be.
    fn start_gnb(&mut self, gnb: NodeId, step: u32, cause: Option<EventId>) {
        if let Some(leaving) = self.leaving.get_mut(&gnb) {
            leaving.start.get_or_insert((step, cause));
        } else if self.off.remove(&gnb) {
            self.due.push_back(Due::Started { step, cause, gnb });
        }
    }

    /// Lets a gNB prepare to be switched off, if it is on.
    fn say_goodbye(&mut self, gnb: NodeId, step: u32, cause: Option<EventId>) {
        if self.off.contains(&gnb) {
            return;
        }
        if let Some(leaving) = self.leaving.get_mut(&gnb) {
            leaving.start = None;
        } else {
            self.leaving.insert(gnb, Leaving { step, start: None });
            let message = Message::GnbCommand(gnb::Command::SwitchOff);
            let to = gnb;
            self.due.push_back(Due::Told { cause, to, message });
        }
    }

    /// The gNB has let its phones go.
    fn switch_off(&mut self, gnb: NodeId, cause: EventId) {
        let Some(Leaving { step, start }) = self.leaving.remove(&gnb) else {
            // It failed at the same moment.
            return;
        };
        self.due.push_back(Due::SwitchedOff { step, cause, gnb });
        if let Some((step, cause)) = start {
            self.due.push_back(Due::Started { step, cause, gnb });
        } else {
            self.off.insert(gnb);
        }
    }

    /// Whether this gNB started after it was off, and the core has yet to accept it.
    pub(crate) fn is_starting(&self, gnb: NodeId) -> bool {
        self.starting_gnbs.contains_key(&gnb)
    }

    /// Remembers which gNBs phones do not hear any more, or hear again. One that starts sends nothing
    /// before it is connected to the core.
    fn follow_gnbs(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let (gnb, now) = (event.node, event.time);
        let cause = match &event.kind {
            EventKind::Input(_) => {
                if gnb == AMF && !self.unheard.is_empty() {
                    self.amf_handles = event.cause;
                }
                return;
            }
            EventKind::Reported(Event::Gnb(gnb::Event::ReadyToSwitchOff)) => {
                self.enqueue(now, Turn::Notices, 0, Happens::IsReady(gnb, event.id));
                return;
            }
            EventKind::Fault {
                fault,
                effect: effect @ (FaultEffect::Failed | FaultEffect::SwitchedOff),
            } => {
                self.starting_gnbs.remove(&gnb);
                let is_planned = *effect == FaultEffect::SwitchedOff;
                match self.unheard.entry(gnb) {
                    // It is silent since the first time.
                    Entry::Occupied(mut entry) if !is_planned => entry.get_mut().latest = event.id,
                    // One that is switched off closes its association.
                    entry => {
                        entry.insert_entry(Unheard {
                            step: *fault,
                            event: event.id,
                            latest: event.id,
                            since: None,
                        });
                        let notices_after = if is_planned {
                            Duration::ZERO
                        } else {
                            AMF_NOTICES_AFTER
                        };
                        self.hears_nothing_from(gnb, now, notices_after);
                    }
                }
                event.id
            }
            EventKind::Reported(Event::Amf(amf::Event::GnbAccepted(accepted))) => {
                let gnb = gnb_node(accepted.gnb);
                if let Some(unheard) = self.unheard.get(&gnb) {
                    if self.amf_handles.is_some_and(|sent| sent > unheard.latest) {
                        self.unheard.remove(&gnb);
                    } else if unheard.since.is_none() {
                        // The request was so late that the AMF had noticed the failure already.
                        self.hears_nothing_from(gnb, now, AMF_NOTICES_AFTER);
                    }
                }
                return;
            }
            EventKind::Fault {
                effect: FaultEffect::Restarted,
                ..
            } => {
                if let Some(unheard) = self.unheard.get_mut(&gnb) {
                    unheard.latest = event.id;
                }
                return;
            }
            EventKind::Fault {
                effect: FaultEffect::Started,
                ..
            } => {
                self.starting_gnbs.insert(gnb, event.id);
                if let Some(unheard) = self.unheard.get_mut(&gnb) {
                    unheard.latest = event.id;
                }
                self.started_at.insert(gnb, now);
                return;
            }
            EventKind::Reported(Event::Gnb(gnb::Event::SwitchingOff)) => event.id,
            EventKind::Reported(Event::Gnb(gnb::Event::SetupComplete { .. })) => {
                let Some(started) = self.starting_gnbs.remove(&gnb) else {
                    return;
                };
                started
            }
            _ => return,
        };
        if self.news.is_empty() {
            self.enqueue(now, Turn::Notices, 0, Happens::Noticed);
        }
        self.news.insert(gnb, cause);
    }

    /// The AMF notices after this time that this gNB does not answer.
    fn hears_nothing_from(&mut self, gnb: NodeId, now: Time, after: Duration) {
        if let Some(unheard) = self.unheard.get_mut(&gnb) {
            unheard.since = Some(now);
        }
        let at = now.after(after);
        if at < self.stop {
            let happens = Happens::N2Silent(gnb, now);
            self.enqueue(at, Turn::Notices, 0, happens);
        }
    }

    /// Tells the phones what they hear now of the gNBs that went off or on.
    fn tell_phones(&mut self, nodes: &dyn Nodes<AnyNode>, expected: &mut Expected) {
        let news = std::mem::take(&mut self.news);
        for (id, node) in nodes.all() {
            let AnyNode::Phone(phone) = node else {
                continue;
            };
            for gnb in phone.noticed_gnbs() {
                // One that is back already is heard once it is connected to the core.
                if let Some(&cause) = news.get(&gnb)
                    && !self.starting_gnbs.contains_key(&gnb)
                {
                    if self.is_leaving(gnb) {
                        // It is still there, and tells the phones itself.
                        expected.loses_gnb(id, self.now);
                        continue;
                    }
                    let signal = if self.off.contains(&gnb) {
                        Downlink::Silence
                    } else {
                        Downlink::Signal
                    };
                    expected.gnb_comes_or_goes(id, self.now);
                    self.due.push_back(Due::Hears {
                        cause,
                        gnb,
                        phone: id,
                        signal,
                    });
                }
            }
        }
    }

    /// The AMF gives up its association with a gNB that failed then, unless it has heard from it since. It can
    /// have none, because it restarted or a step took the link.
    ///
    /// The gNB can be on again without the AMF having handled anything of its new life. Usually it still asks to be
    /// accepted then, and only the AMF has something to give up. But if the AMF answered late what it asked in its former
    /// life, it takes itself for accepted and does not ask any more, so it has to learn of the loss too.
    fn tell_amf(&mut self, gnb: NodeId, since: Time, nodes: &dyn Nodes<AnyNode>) {
        let of_then = (self.unheard.get_mut(&gnb)).filter(|it| it.since == Some(since));
        let Some(unheard) = of_then else {
            return;
        };
        unheard.since = None;
        let Unheard { step, event, .. } = *unheard;
        let is_known = matches!(nodes.node(AMF), Some(AnyNode::Amf(amf)) if amf.gnb(gnb).is_some());
        if is_known && !self.restarts_amf_now(nodes) {
            let cause = Some(event);
            self.due
                .push_back(if self.off.contains(&gnb) || is_ready(nodes, gnb) {
                    Due::Disconnected {
                        step,
                        cause,
                        gnb,
                        tells_amf: true,
                    }
                } else {
                    Due::GivenUp { step, cause, gnb }
                });
        }
    }

    /// Tells this phone what to do, or the network about it.
    fn tell(
        &mut self,
        phone: NodeId,
        order: &Order,
        cause: Option<EventId>,
        (nodes, expected): (&dyn Nodes<AnyNode>, &mut Expected),
    ) {
        if order.decides_over_vanished() {
            self.returning.remove(&phone);
        }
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
            && let Some(&wait) = self.habits.get(phone)
        {
            let at = self.now.after(wait);
            let number = self.enqueue(at, Turn::Habits, 0, Happens::Opens(phone, cause));
            self.opening.insert(phone, (number, self.now));
        }
        let is_reaction = self.reacted == Some(self.now);
        let state = match nodes.node(phone) {
            Some(AnyNode::Phone(state)) => Some(state),
            _ => None,
        };
        let reach = match state {
            Some(state) if !state.is_in_reach() => Reach::Away,
            Some(state) if !state.is_registered() => Reach::Near,
            _ => Reach::Registered,
        };
        let contact = Contact {
            asks_at_once: state.is_some_and(|state| state.asks_at_once()),
            has_to_be_called: state.is_none_or(|state| state.is_resting() || !state.asks_at_once()),
            is_busy: state.is_some_and(|state| state.is_busy()),
            reach,
        };
        if let Order::Phone(Command::Vanish { .. }) = order {
            let waiting = state.map_or(0, |state| state.waiting_pings());
            expected.absences.forgets_pings(phone, waiting, self.now);
        }
        expected.told((self.now, is_reaction), (phone, contact), order);
        if let Some(command) = order.for_phone() {
            self.due.push_back(Due::Told {
                cause,
                to: phone,
                message: command.into(),
            });
        }
        let (to, message) = order.message(phone, self.now, self.stop);
        self.due.push_back(Due::Told { cause, to, message });
        if let Order::Phone(Command::OpenSession { session, .. }) = order
            && expected.just_ended((phone, *session))
            && state.is_some_and(|state| state.data_sessions().any(|(open, _)| open == *session))
        {
            // It still has the session, so it does not open it. It must not take that as a wish for later. A
            // phone that does not have it, although it should, asks for it now, and again if that fails.
            self.due.push_back(Due::Told {
                cause,
                to: phone,
                message: Command::StopWanting(Some(*session)).into(),
            });
        }
    }

    /// What else is in the queue for this moment.
    fn rest_of_now(&self) -> impl Iterator<Item = &Happens> {
        let queue = self.queue.iter();
        let rest = queue.take_while(|(place, _)| place.at <= self.now);
        rest.map(|(_, happens)| happens)
    }

    /// Whether another step changes the same policy at this moment.
    fn changes_policy_now(&self, number: u32) -> bool {
        let policy = |number| match self.step(number).map(|step| &step.does) {
            Some(Does::Set(Setting::Policy(slice, _))) => Some(Policy::Slice(*slice)),
            Some(Does::Set(Setting::PhoneRate(_))) => Some(Policy::Phones),
            Some(Does::Set(Setting::Flows(_))) => Some(Policy::Flows),
            _ => None,
        };
        let own = policy(number);
        self.rest_of_now().any(|happens| match happens {
            Happens::Begins(other) | Happens::NextRound(_, other, _) => {
                own.is_some() && policy(*other) == own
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
                        return self.has_amf_now(step, step.pace, 1, &Members::Together(members));
                    }
                    let parts = self.parts(step, &members);
                    let first = step.stages.first().zip(parts.into_iter().next());
                    first.is_some_and(|(stage, part)| {
                        self.has_amf_now(step, stage.pace, 1, &Members::Together(part))
                    })
                }),
                Happens::BeginsForEach(step, members) => {
                    restarts(step).is_some_and(|step| self.has_amf_now(step, step.pace, 1, members))
                }
                Happens::NextRound(round, step, members) => restarts(step)
                    .is_some_and(|step| self.has_amf_now(step, step.pace, *round, members)),
                Happens::NextStage(stage, step, parts) => restarts(step).is_some_and(|step| {
                    let own = step.stage(*stage).zip(parts.front());
                    own.is_some_and(|(stage, part)| {
                        self.has_amf_now(step, stage.pace, 1, &Members::Together(part.clone()))
                    })
                }),
                Happens::Next(line) => self.lines.get(line).is_some_and(|line| {
                    restarts(&line.step).is_some() && self.is_amf_among(&line.left)
                }),
                Happens::Watches(_)
                | Happens::GivesUp(_)
                | Happens::Joins(..)
                | Happens::Ends(_)
                | Happens::Opens(..)
                | Happens::Returns(..)
                | Happens::TrafficReturns(..)
                | Happens::Noticed
                | Happens::IsReady(..)
                | Happens::N2Silent(..)
                | Happens::Stops => false,
            })
    }

    /// Whether the turn of the AMF is now if these members begin the step now.
    fn has_amf_now(&self, step: &Planned, pace: Pace, round: u32, members: &Members) -> bool {
        let times = members.times(pace, self.now, round, step.dice(self.seed));
        self.is_amf_among(&times)
    }

    /// Whether one of these turns is that of the AMF, and now.
    fn is_amf_among(&self, turns: &[(Time, NodeId)]) -> bool {
        let mut turns = turns.iter();
        turns.any(|(at, node)| *at <= self.now && *node == AMF)
    }
}

fn count(things: usize) -> u64 {
    u64::try_from(things).unwrap_or(u64::MAX)
}

fn nanoseconds(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

const fn is_gnb(node: &AnyNode) -> bool {
    matches!(node, AnyNode::Gnb(_))
}
