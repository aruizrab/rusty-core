//! When the steps of a scenario begin.

use std::time::Duration;

use rusty_core_gnb as gnb;
use rusty_core_node::{EventId, EventKind, Input, NodeId, Observed, RunEvent, Time};
use rusty_core_scenario::{
    Anchor, EventInterface, EventLimit, EventPattern, Name, Scenario, SeenKind, Span, Step, When,
};
use rusty_core_types::collections::BTreeMap;
use rusty_core_upf as upf;
use serde::{Deserialize, Serialize};

use crate::{Event, LimitEvent, Message, SetupError, Timer, timeline::Row};

/// The steps that have not begun yet, and what they wait for. It is saved with the run.
///
/// It only sees what happens in the run, and never a clock. Whoever has it keeps the list of what
/// comes at which moment.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Waiting {
    /// Each step at the place of its number.
    steps: Vec<Waiter>,
    /// The steps that name each one, in the order of their numbers. A file can have a chain of many
    /// thousands of them, so nothing looks through all steps to find these.
    behind: BTreeMap<u32, Vec<u32>>,
    /// The numbers of those that wait for an event now. Usually there are none, and then an event
    /// costs nothing.
    watching: Vec<u32>,
}

/// Something that comes at a moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Due {
    pub(crate) at: Time,
    pub(crate) step: u32,
    pub(crate) next: Next,
}

/// What a step does at a moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Next {
    /// It starts to wait for its event.
    Watches,
    /// It begins.
    Begins,
    /// It has waited for its event for as long as it can.
    GivesUp,
}

/// Why a step never began.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Missing {
    /// It did not happen often enough while the step waited for it.
    Event {
        /// What the step waited for.
        #[serde(flatten)]
        event: EventPattern,
        /// How often it had to happen.
        nth: u32,
        /// How often it did.
        seen: u32,
    },
    /// This step had to begin first, and never did.
    Step(Name),
    /// Nothing but time, because the run ended first.
    Time,
}

/// A step that never begins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Never {
    pub(crate) step: u32,
    /// Whether that is fine, because it is optional, or what it waited for is.
    pub(crate) optional: bool,
    pub(crate) missing: Missing,
}

#[derive(Clone, Serialize, Deserialize)]
struct Waiter {
    name: Name,
    /// Whether nobody minds if it does not happen, because it is optional, or one before it.
    optional: bool,
    /// The step that has to begin first.
    named: Option<u32>,
    from: From,
    /// When it can begin, or start to wait, if it names no step.
    at: Time,
    watch: Option<Watch>,
    /// How much later it begins.
    wait: Duration,
    /// When it began, and when it is over since then.
    began: Option<(Time, Time)>,
    /// Whether that comes from a range.
    is_drawn: bool,
    state: State,
}

/// From when a step counts.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum From {
    /// A moment of its own.
    Moment,
    /// The beginning of the step that it names.
    Beginning,
    /// The end of that step.
    End,
    /// For each member on its own, the end of what they do in that step.
    EndOfEach,
}

/// The event that a step waits for.
#[derive(Clone, Serialize, Deserialize)]
struct Watch {
    event: EventPattern,
    /// Who has the name in the pattern.
    node: Option<Row>,
    peer: Option<Row>,
    nth: u32,
    within: Option<Duration>,
    seen: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum State {
    /// The moment from which it counts has not come.
    Waits,
    Watches,
    /// Nothing is missing but time.
    Comes(Option<EventId>),
    /// Because of this event, if it waited for one.
    Began(Option<EventId>),
    Never,
}

/// Steps that are not in a run yet.
pub(crate) struct Waiters(Vec<Waiter>);

/// What comes of new steps at once.
#[derive(Default)]
pub(crate) struct Added {
    /// What comes at a moment that is known now.
    pub(crate) due: Vec<Due>,
    /// Those that never begin, because the step that they name never does.
    pub(crate) never: Vec<Never>,
    /// Those for the members of a step that has begun, with the number of that one.
    pub(crate) each_after: Vec<(u32, u32)>,
}

impl Waiters {
    /// Prepares the steps. `nodes` says which nodes have a name, and `number` which number a step
    /// has.
    ///
    /// # Errors
    ///
    /// If a name belongs to nothing.
    pub(crate) fn new(
        scenario: &Scenario,
        nodes: impl Fn(&Name) -> Result<Row, SetupError>,
        number: impl Fn(&Name) -> Option<u32>,
    ) -> Result<Self, SetupError> {
        let steps = scenario.timeline.iter().map(|(name, step)| {
            let named = step.start.from.step();
            let named = named.map(|named| number(named).ok_or(SetupError::UnknownName));
            Waiter::new(name, step, named.transpose()?, scenario.seed, &nodes)
        });
        steps.collect::<Result<_, _>>().map(Self)
    }
}

impl Waiting {
    /// Adds steps, whose numbers follow those that are here already.
    pub(crate) fn add(&mut self, new: Waiters, now: Time) -> Added {
        let first = u32::try_from(self.steps.len()).unwrap_or(u32::MAX);
        let numbers = (first..).zip(&new.0).map(|(number, _)| number);
        let numbers: Vec<_> = numbers.collect();
        self.steps.extend(new.0);
        self.link(&numbers);
        let mut added = Added::default();
        for number in numbers {
            let Some(step) = self.step(number) else {
                continue;
            };
            if step.state == State::Never {
                // It is behind another new one.
                continue;
            }
            let (named, from, at) = (step.named, step.from, step.at);
            let Some(named) = named else {
                added.due.extend(self.counts_from(number, at, now));
                continue;
            };
            let Some(other) = self.step(named) else {
                continue;
            };
            let missing = Missing::Step(other.name.clone());
            match (other.state, other.began) {
                (State::Never, _) => self.never(number, missing, &mut added.never),
                (_, Some(_)) if from == From::EndOfEach => {
                    if let Some(step) = self.step(number) {
                        step.state = State::Comes(None);
                    }
                    added.each_after.push((named, number));
                }
                (_, Some((begins, ends))) => {
                    let at = if from == From::End { ends } else { begins };
                    added.due.extend(self.counts_from(number, at, now));
                }
                // It learns of that when the other one begins.
                (_, None) => {}
            }
        }
        added
    }

    /// Learns what these new steps name.
    fn link(&mut self, new: &[u32]) {
        let first = new.first().copied();
        let is_new = |number: &u32| first.is_some_and(|first| *number >= first);
        let mut next = Vec::new();
        for number in new {
            let named = self.step(*number).and_then(|step| step.named);
            if let Some(named) = named {
                self.behind.entry(named).or_default().push(*number);
            }
            // Those behind another new one learn from it whether they are optional.
            if named.is_none_or(|named| !is_new(&named)) {
                next.push(*number);
            }
        }
        while let Some(number) = next.pop() {
            let named = self.step(number).and_then(|step| step.named);
            let is_optional = named.is_some_and(|named| self.is_optional(named));
            if let Some(step) = self.step(number) {
                step.optional |= is_optional;
            }
            next.extend(self.behind(number));
        }
    }

    /// The steps that name this one.
    fn behind(&self, number: u32) -> Vec<u32> {
        self.behind.get(&number).cloned().unwrap_or_default()
    }

    /// The moment from which this step counts is known. The answer is what comes next.
    fn counts_from(&mut self, number: u32, at: Time, now: Time) -> Option<Due> {
        let step = self.step(number)?;
        if step.watch.is_none() {
            step.state = State::Comes(None);
            return Some(Due {
                // What was added later can count from something that was long ago.
                at: at.after(step.wait).max(now),
                step: number,
                next: Next::Begins,
            });
        }
        if at <= now {
            // At once, so that it misses nothing of this moment.
            return self.watch(number, now);
        }
        Some(Due {
            at,
            step: number,
            next: Next::Watches,
        })
    }

    /// The step waits for its event from now on. The answer is when it gives up.
    pub(crate) fn watch(&mut self, number: u32, now: Time) -> Option<Due> {
        let step = self.step(number)?;
        step.state = State::Watches;
        let within = step.watch.as_ref()?.within;
        self.watching.push(number);
        self.watching.sort_unstable();
        Some(Due {
            at: now.after(within?),
            step: number,
            next: Next::GivesUp,
        })
    }

    /// The step begins now, and is over at that moment. The answer is what comes at a moment that
    /// is known because of that.
    pub(crate) fn began(&mut self, number: u32, now: Time, over: Time) -> Vec<Due> {
        if let Some(step) = self.step(number) {
            step.state = match step.state {
                State::Comes(event) => State::Began(event),
                _ => State::Began(None),
            };
            step.began = Some((now, over));
        }
        let due = self.behind(number).into_iter().filter_map(|behind| {
            let at = match self.step(behind)?.from {
                From::EndOfEach => return None,
                From::End => over,
                From::Moment | From::Beginning => now,
            };
            self.counts_from(behind, at, now)
        });
        due.collect()
    }

    /// The steps that each member of this one goes on with, and how much later. They come now.
    pub(crate) fn each_after(&mut self, number: u32) -> Vec<(u32, Duration)> {
        let behind = self.behind(number).into_iter().filter_map(|number| {
            let step = self.step(number)?;
            (step.from == From::EndOfEach).then(|| {
                step.state = State::Comes(None);
                (number, step.wait)
            })
        });
        behind.collect()
    }

    /// Whether every step is sure to begin, because the file says when.
    pub(crate) fn is_certain(&self) -> bool {
        self.steps
            .iter()
            .all(|step| step.named.is_none() && step.watch.is_none())
    }

    /// How much later this step begins than what it waits for.
    pub(crate) fn wait(&self, number: u32) -> Duration {
        let step = usize::try_from(number).ok();
        let step = step.and_then(|number| self.steps.get(number));
        step.map_or(Duration::ZERO, |step| step.wait)
    }

    /// How long this step waited, if that was drawn from a range.
    pub(crate) fn drawn_wait(&self, number: u32) -> Option<Duration> {
        let step = self.steps.get(usize::try_from(number).ok()?)?;
        step.is_drawn.then_some(step.wait)
    }

    /// Whether nobody minds if the step does not happen, because it is optional, or one before it.
    pub(crate) fn is_optional(&self, number: u32) -> bool {
        let step = usize::try_from(number).ok();
        step.and_then(|number| self.steps.get(number))
            .is_some_and(|step| step.optional)
    }

    /// The steps that have not begun and still can.
    pub(crate) fn to_begin(&self) -> impl Iterator<Item = u32> {
        let steps = (0..).zip(&self.steps);
        let steps = steps.filter(|(_, it)| !matches!(it.state, State::Began(_) | State::Never));
        steps.map(|(number, _)| number)
    }

    /// The name of the step that this one names.
    pub(crate) fn follows(&self, number: u32) -> Option<Name> {
        let step = |number| self.steps.get(usize::try_from(number).ok()?);
        Some(step(step(number)?.named?)?.name.clone())
    }

    /// The event for which the step waited, once it has happened.
    pub(crate) fn event(&self, number: u32) -> Option<EventId> {
        match self.steps.get(usize::try_from(number).ok()?)?.state {
            State::Comes(event) | State::Began(event) => event,
            _ => None,
        }
    }

    /// Something happens. The answer is which steps begin because of it.
    pub(crate) fn observe(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> Vec<Due> {
        let mut due = Vec::new();
        if self.watching.is_empty() {
            return due;
        }
        let Some(mut seen) = Seen::new(event) else {
            return due;
        };
        let steps = &mut self.steps;
        self.watching.retain(|number| {
            let step = usize::try_from(*number).ok();
            let Some(step) = step.and_then(|place| steps.get_mut(place)) else {
                return false;
            };
            let Some(watch) = &mut step.watch else {
                return false;
            };
            if !watch.fits(&mut seen) {
                return true;
            }
            watch.seen += 1;
            if watch.seen < watch.nth {
                return true;
            }
            step.state = State::Comes(Some(event.id));
            due.push(Due {
                at: event.time.after(step.wait),
                step: *number,
                next: Next::Begins,
            });
            false
        });
        due
    }

    /// The step has waited for as long as it can. The answer is which steps never begin because of
    /// that. There are none if its event has happened.
    pub(crate) fn give_up(&mut self, number: u32) -> Vec<Never> {
        let mut never = Vec::new();
        if self
            .step(number)
            .is_some_and(|step| step.state == State::Watches)
        {
            self.watching.retain(|other| *other != number);
            let missing = self.missing(number);
            self.never(number, missing, &mut never);
        }
        never
    }

    /// The run ends. The answer is every step that has not begun, and why.
    pub(crate) fn end(&mut self) -> Vec<Never> {
        self.watching.clear();
        let mut never = Vec::new();
        let steps = (0..).zip(&self.steps);
        let first = steps.filter(|(_, step)| step.named.is_none());
        let mut next: Vec<_> = first.map(|(number, _)| number).collect();
        // The last one is taken first.
        next.reverse();
        while let Some(number) = next.pop() {
            match self.step(number).map(|step| step.state) {
                Some(State::Began(_)) => next.extend(self.behind(number).into_iter().rev()),
                Some(State::Waits | State::Watches | State::Comes(_)) => {
                    let missing = self.missing(number);
                    self.never(number, missing, &mut never);
                }
                Some(State::Never) | None => {}
            }
        }
        never
    }

    /// What this step still waits for.
    fn missing(&mut self, number: u32) -> Missing {
        match self.step(number) {
            Some(Waiter {
                watch: Some(watch),
                state: State::Watches,
                ..
            }) => Missing::Event {
                event: watch.event.clone(),
                nth: watch.nth,
                seen: watch.seen,
            },
            _ => Missing::Time,
        }
    }

    /// The step never begins, and neither do those behind it.
    fn never(&mut self, number: u32, missing: Missing, never: &mut Vec<Never>) {
        let mut found = vec![Never {
            step: number,
            optional: self.is_optional(number),
            missing,
        }];
        while let Some(next) = found.pop() {
            let Some(step) = self.step(next.step) else {
                continue;
            };
            step.state = State::Never;
            let name = step.name.clone();
            // The last one is taken first.
            for behind in self.behind(next.step).into_iter().rev() {
                found.push(Never {
                    step: behind,
                    optional: self.is_optional(behind),
                    missing: Missing::Step(name.clone()),
                });
            }
            never.push(next);
        }
    }

    fn step(&mut self, number: u32) -> Option<&mut Waiter> {
        self.steps.get_mut(usize::try_from(number).ok()?)
    }
}

impl Waiter {
    fn new(
        name: &Name,
        step: &Step,
        named: Option<u32>,
        seed: u64,
        nodes: impl Fn(&Name) -> Result<Row, SetupError>,
    ) -> Result<Self, SetupError> {
        let draw = |purpose, span: Span| span.draw(purpose, seed, name.as_str());
        let watch = step.start.when.as_ref();
        Ok(Self {
            name: name.clone(),
            optional: step.optional,
            named,
            from: match step.start.from {
                Anchor::At(_) => From::Moment,
                Anchor::With(_) => From::Beginning,
                Anchor::After(_) => From::End,
                Anchor::EachAfter(_) => From::EndOfEach,
            },
            at: match step.start.from {
                Anchor::At(at) => Time::ZERO.after(draw("at", at)),
                _ => Time::ZERO,
            },
            watch: watch.map(|when| Watch::new(when, nodes)).transpose()?,
            wait: draw("wait", step.start.wait),
            began: None,
            is_drawn: !step.start.wait.is_fixed(),
            state: State::Waits,
        })
    }
}

impl Watch {
    fn new(
        when: &When,
        nodes: impl Fn(&Name) -> Result<Row, SetupError>,
    ) -> Result<Self, SetupError> {
        let nodes = |name: &Option<Name>| name.as_ref().map(&nodes).transpose();
        Ok(Self {
            event: when.event.clone(),
            node: nodes(&when.event.node)?,
            peer: nodes(&when.event.peer)?,
            nth: when.nth,
            within: when.within,
            seen: 0,
        })
    }

    /// Whether this is what the step waits for. The name comes last, because it takes the longest.
    fn fits(&self, seen: &mut Seen<'_>) -> bool {
        let is_one = |wanted: Option<Row>, node: Option<NodeId>| {
            wanted.is_none_or(|wanted| node.is_some_and(|node| wanted.has(node)))
        };
        self.event.kind == seen.kind
            && is_one(self.node, Some(seen.node))
            && is_one(self.peer, seen.peer)
            && (self.event.interface.is_none() || self.event.interface == seen.interface)
            && (self.event.limit.is_none() || self.event.limit == seen.limit)
            && (self.event.name.is_none() || self.event.name.as_deref() == seen.name())
    }
}

/// An event, in the words of the event tables.
struct Seen<'a> {
    kind: SeenKind,
    node: NodeId,
    peer: Option<NodeId>,
    interface: Option<EventInterface>,
    limit: Option<EventLimit>,
    what: What<'a>,
}

#[derive(Clone, Copy)]
enum What<'a> {
    Message(Observed<'a, Message>),
    Named(Option<&'static str>),
}

impl<'a> Seen<'a> {
    /// `None` if no step can wait for it.
    fn new(event: &RunEvent<'a, Message, Timer, Event>) -> Option<Self> {
        let (kind, peer, message) = match event.kind {
            EventKind::Sent { to, message } => (SeenKind::Sent, to, message),
            EventKind::Input(Input::Message { from, message }) => {
                (SeenKind::Received, from, message)
            }
            // The arrival says how long a message waited.
            EventKind::Reported(Event::Limit(LimitEvent::Waited { .. })) => return None,
            EventKind::Reported(report) => {
                let (kind, peer, limit) = match report {
                    Event::Limit(event) => {
                        (SeenKind::Limit, event.peer(), event.limit().in_words())
                    }
                    Event::Gnb(gnb::Event::Full | gnb::Event::Refused | gnb::Event::Free) => {
                        (SeenKind::Limit, None, Some(EventLimit::Phones))
                    }
                    // Only a gNB says whose packets they are.
                    Event::Gnb(gnb::Event::AboveRate { phone, rate, .. }) => {
                        let limit = match rate {
                            gnb::Rate::Phone => EventLimit::PhoneRate,
                            gnb::Rate::Sessions => EventLimit::SessionRate,
                            gnb::Rate::Flow(_) => EventLimit::FlowRate,
                            gnb::Rate::Slice => EventLimit::SliceRate,
                        };
                        (SeenKind::Limit, Some(*phone), Some(limit))
                    }
                    Event::Upf(upf::Event::AboveRate { flow: Some(_), .. }) => {
                        (SeenKind::Limit, None, Some(EventLimit::FlowRate))
                    }
                    Event::Upf(upf::Event::Stopped { .. }) => {
                        (SeenKind::Limit, None, Some(EventLimit::IncludedData))
                    }
                    _ if report.is_above_rate() => {
                        (SeenKind::Limit, None, Some(EventLimit::SessionRate))
                    }
                    _ => (SeenKind::Reported, None, None),
                };
                return Some(Self {
                    kind,
                    node: event.node,
                    peer,
                    interface: None,
                    limit,
                    what: What::Named(Some(report.name()?)),
                });
            }
            _ => return None,
        };
        Some(Self {
            kind,
            node: event.node,
            peer: Some(peer),
            interface: Some(message.without_keys().interface()),
            limit: None,
            what: What::Message(message),
        })
    }

    /// It is read only once for all steps that wait.
    fn name(&mut self) -> Option<&'static str> {
        let name = match self.what {
            What::Message(message) => message.without_keys().name(),
            What::Named(name) => name,
        };
        self.what = What::Named(name);
        name
    }
}
