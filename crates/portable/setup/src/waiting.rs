//! When the steps of a scenario begin.

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_node::{EventId, EventKind, Input, NodeId, Observed, RunEvent, Time};
use rusty_core_scenario::{
    Anchor, EventInterface, EventPattern, Name, Scenario, SeenKind, Span, Step, When,
};
use serde::{Deserialize, Serialize};

use crate::{Event, Message, SetupError, Timer, timeline::Row};

/// The steps that have not begun yet, and what they wait for. It is saved with the run.
///
/// It only sees what happens in the run, and never a clock. Whoever has it keeps the list of what
/// comes at which moment.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Waiting {
    /// Each step at the place of its number.
    steps: Vec<Waiter>,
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
    optional: bool,
    /// The step that has to begin first.
    named: Option<u32>,
    from: From,
    /// When it can begin, or start to wait, if it names no step.
    at: Time,
    watch: Option<Watch>,
    /// How much later it begins.
    wait: Duration,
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

impl Waiting {
    /// Prepares the steps. `nodes` says which nodes have a name.
    ///
    /// # Errors
    ///
    /// If a name belongs to nothing.
    pub(crate) fn new(
        scenario: &Scenario,
        nodes: impl Fn(&Name) -> Result<Row, SetupError>,
    ) -> Result<Self, SetupError> {
        let numbers: BTreeMap<_, _> = scenario.timeline.keys().zip(0..).collect();
        let steps = scenario.timeline.iter().map(|(name, step)| {
            let named = step.start.from.step().map(|named| {
                let number = numbers.get(named).copied();
                number.ok_or(SetupError::UnknownName)
            });
            Waiter::new(name, step, named.transpose()?, scenario.seed, &nodes)
        });
        Ok(Self {
            steps: steps.collect::<Result<_, _>>()?,
            watching: Vec::new(),
        })
    }

    /// Starts the run. The answer is what comes at a moment that is known now.
    pub(crate) fn start(&mut self) -> Vec<Due> {
        let alone = self.numbers(|step| step.named.is_none());
        let due = alone.into_iter().filter_map(|number| {
            let at = self.step(number)?.at;
            self.counts_from(number, at, Time::ZERO)
        });
        due.collect()
    }

    /// The moment from which this step counts is known. The answer is what comes next.
    fn counts_from(&mut self, number: u32, at: Time, now: Time) -> Option<Due> {
        let step = self.step(number)?;
        if step.watch.is_none() {
            step.state = State::Comes(None);
            return Some(Due {
                at: at.after(step.wait),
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
        }
        let behind =
            self.numbers(|step| step.named == Some(number) && step.from != From::EndOfEach);
        let due = behind.into_iter().filter_map(|behind| {
            let at = if self.step(behind)?.from == From::End {
                over
            } else {
                now
            };
            self.counts_from(behind, at, now)
        });
        due.collect()
    }

    /// The steps that each member of this one goes on with, and how much later. They come now.
    pub(crate) fn each_after(&mut self, number: u32) -> Vec<(u32, Duration)> {
        let steps = (0..).zip(&mut self.steps);
        let behind =
            steps.filter(|(_, step)| step.named == Some(number) && step.from == From::EndOfEach);
        let behind = behind.map(|(number, step)| {
            step.state = State::Comes(None);
            (number, step.wait)
        });
        behind.collect()
    }

    /// Whether every step is sure to begin, because the file says when.
    pub(crate) fn is_certain(&self) -> bool {
        self.steps
            .iter()
            .all(|step| step.named.is_none() && step.watch.is_none())
    }

    /// How long this step waited, if that was drawn from a range.
    pub(crate) fn drawn_wait(&self, number: u32) -> Option<Duration> {
        let step = self.steps.get(usize::try_from(number).ok()?)?;
        step.is_drawn.then_some(step.wait)
    }

    /// Whether nobody minds if the step does not happen, because it is optional, or one before it.
    pub(crate) fn is_optional(&self, number: u32) -> bool {
        let mut next = Some(number);
        while let Some(step) = next.and_then(|number| self.steps.get(usize::try_from(number).ok()?))
        {
            if step.optional {
                return true;
            }
            next = step.named;
        }
        false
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
            self.never(number, &mut never);
        }
        never
    }

    /// The run ends. The answer is every step that has not begun, and why.
    pub(crate) fn end(&mut self) -> Vec<Never> {
        self.watching.clear();
        let mut never = Vec::new();
        for number in self.numbers(|step| step.named.is_none()) {
            self.unfinished(number, &mut never);
        }
        never
    }

    /// Adds this step and those behind it, as far as they have not begun.
    fn unfinished(&mut self, number: u32, never: &mut Vec<Never>) {
        match self.step(number).map(|step| step.state) {
            Some(State::Began(_)) => {
                for behind in self.numbers(|step| step.named == Some(number)) {
                    self.unfinished(behind, never);
                }
            }
            Some(State::Waits | State::Watches | State::Comes(_)) => self.never(number, never),
            Some(State::Never) | None => {}
        }
    }

    /// The step never begins, and neither do those behind it.
    fn never(&mut self, number: u32, never: &mut Vec<Never>) {
        let Some(step) = self.step(number) else {
            return;
        };
        let missing = match &step.watch {
            Some(watch) if step.state == State::Watches => Missing::Event {
                event: watch.event.clone(),
                nth: watch.nth,
                seen: watch.seen,
            },
            _ => Missing::Time,
        };
        let mut found = vec![Never {
            step: number,
            optional: step.optional,
            missing,
        }];
        while let Some(next) = found.pop() {
            let Some(step) = self.step(next.step) else {
                continue;
            };
            step.state = State::Never;
            let name = step.name.clone();
            // The last one is taken first.
            for behind in self
                .numbers(|step| step.named == Some(next.step))
                .into_iter()
                .rev()
            {
                let is_optional = self.step(behind).is_some_and(|step| step.optional);
                found.push(Never {
                    step: behind,
                    optional: next.optional || is_optional,
                    missing: Missing::Step(name.clone()),
                });
            }
            never.push(next);
        }
    }

    fn numbers(&self, fits: impl Fn(&Waiter) -> bool) -> Vec<u32> {
        let steps = (0..).zip(&self.steps).filter(|(_, step)| fits(step));
        steps.map(|(number, _)| number).collect()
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
            && (self.event.name.is_none() || self.event.name.as_deref() == seen.name())
    }
}

/// An event, in the words of the event tables.
struct Seen<'a> {
    kind: SeenKind,
    node: NodeId,
    peer: Option<NodeId>,
    interface: Option<EventInterface>,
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
            EventKind::Reported(report) => {
                return Some(Self {
                    kind: SeenKind::Reported,
                    node: event.node,
                    peer: None,
                    interface: None,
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
