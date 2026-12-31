use std::fmt;
use std::io::{self, Write};

use rusty_core_dataset::{Moment, Parent, ReachedLimit, Recorder};
use rusty_core_node::{EventId, EventKind, Input, Observer, RunEvent, Time};
use rusty_core_scenario::{OpenScenario, Problem, Scenario};
use rusty_core_setup::{AnyNode, Event, Message, SetupError, Simulation, Timer};
use rusty_core_sim::Hook as _;
use serde::{Deserialize, Serialize};

use crate::SaveError;

/// One simulated run, which stands still unless somebody advances it.
#[derive(Clone)]
pub struct Playback {
    yaml: String,
    /// The scenario as it was at the start.
    scenario: Scenario,
    /// The same with what was added.
    open: OpenScenario,
    simulation: Simulation,
    steps: u64,
    settled: bool,
    parent: Option<Parent>,
    actions: Vec<Recorded>,
}

/// Something that somebody did to a run. The same scenario with the same actions is always the
/// same run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recorded {
    /// Where the run was.
    pub place: Place,
    /// What was added, as it was written.
    pub added: String,
}

/// Where a run is. The same scenario is always in the same state there.
///
/// The time alone does not say it, because many things can happen at the same moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    /// How many steps the run has made. In each, one node handles one input, or a fault acts.
    pub steps: u64,
    /// The virtual time, in nanoseconds.
    pub time: Time,
    /// Whether everything that belongs to this time has happened, measurements included.
    pub settled: bool,
}

/// How far to go. A run never goes past the end of its scenario.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Until {
    /// This many steps from here.
    Steps(u64),
    /// The next message that arrives. What the timeline tells nodes to do counts too.
    Message,
    /// The event with this number, or the next one if the number is missing. The rest of the
    /// step in which it happens belongs to it. If it is a measurement, all of the same interval
    /// belong to it, but not the next step.
    Event(u64),
    /// Everything up to and including this time.
    Time(Time),
}

/// What becomes of the rest of a run whose recording ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rest {
    /// It never happens, because the run stops too.
    Never,
    /// It never happens, because the run has reached this limit.
    Beyond(ReachedLimit),
    /// It can happen, but this recording does not have it.
    Unrecorded,
}

/// How [`Playback::advance`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// The run is where it should go, or was already past it.
    Reached,
    /// It did as much as it was allowed to, and is not there yet.
    Limited,
    /// The scenario has ended.
    Ended,
}

/// Why a run cannot start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    /// The text is not a valid scenario.
    Scenario(Vec<Problem>),
    /// The scenario is valid, but cannot run.
    Setup(SetupError),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scenario(problems) => show(problems, f),
            Self::Setup(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for StartError {}

/// Why something cannot be added to a run. The run is as before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeError {
    /// The scenario has ended.
    Ended,
    /// The text is not a valid piece of a scenario, or does not fit to this one.
    Scenario(Vec<Problem>),
    /// It is valid, but cannot run.
    Setup(SetupError),
}

impl fmt::Display for ChangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended => f.write_str("the run has ended"),
            Self::Scenario(problems) => show(problems, f),
            Self::Setup(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ChangeError {}

/// One in each line.
fn show(problems: &[Problem], f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let lines: Vec<_> = problems.iter().map(ToString::to_string).collect();
    f.write_str(&lines.join("\n"))
}

impl Playback {
    /// Sets up the run of a scenario. Nothing has happened yet.
    ///
    /// # Errors
    ///
    /// If the text is not a scenario that can run.
    pub fn new(yaml: &str) -> Result<Self, StartError> {
        let open = OpenScenario::parse(yaml).map_err(StartError::Scenario)?;
        let scenario = open.scenario();
        let mut simulation = Simulation::new(&scenario).map_err(StartError::Setup)?;
        // Nobody knows yet which phones somebody will tell to misbehave.
        simulation.remember();
        Ok(Self {
            yaml: yaml.to_owned(),
            scenario,
            open,
            simulation,
            steps: 0,
            settled: false,
            parent: None,
            actions: Vec::new(),
        })
    }

    /// The same run once more, which goes its own way from here on. Its dataset should
    /// [name this one](rusty_core_dataset::Recorder::forked_from).
    ///
    /// # Errors
    ///
    /// Those of [`Playback::snapshot`], which identifies this run.
    pub fn fork(&self) -> Result<Self, SaveError> {
        let mut fork = self.clone();
        fork.parent = Some(Parent {
            snapshot: self.snapshot()?.sha256(),
            until: self.moment(),
        });
        Ok(fork)
    }

    /// The run that this one is a fork of.
    #[must_use]
    pub const fn parent(&self) -> Option<&Parent> {
        self.parent.as_ref()
    }

    pub(crate) fn set_parent(&mut self, parent: Option<Parent>) {
        self.parent = parent;
    }

    /// Where the run is, as events and datasets say it.
    #[must_use]
    pub fn moment(&self) -> Moment {
        Moment::of(&self.simulation)
    }

    /// Tells the recorder of this run, right before [`Recorder::finish`], where the run comes from,
    /// what was added to it and where the recording ends. `rest` only matters if the scenario has not
    /// ended.
    ///
    /// # Errors
    ///
    /// If this cannot be written, or those of [`Playback::snapshot`].
    pub fn describe<W: Write + Send, F: FnMut(&str) -> io::Result<W>>(
        &self,
        recorder: &mut Recorder<W, F>,
        rest: Rest,
    ) -> io::Result<()> {
        if let Some(parent) = &self.parent {
            recorder.forked_from(parent.clone());
        }
        let is_part = recorder.has_joined() || (rest == Rest::Unrecorded && !self.has_ended());
        // The scenario alone gives another dataset.
        if is_part || !self.actions.is_empty() {
            let snapshot = self.snapshot().map_err(io::Error::other)?;
            let (times, snapshot) = (self.actions.len(), snapshot.to_json());
            recorder.changed(times, &snapshot, &self.scenario, &self.open.scenario())?;
        }
        match rest {
            // Also if it was the last step that went beyond the limit.
            Rest::Beyond(limit) => {
                recorder.stopped_at(self.moment());
                recorder.reached(limit);
            }
            _ if self.has_ended() => {}
            Rest::Never => recorder.stopped_at(self.moment()),
            Rest::Unrecorded => recorder.ended_at(self.moment()),
        }
        Ok(())
    }

    /// Adds a piece of a scenario to the run, with some of the sections `phones`, `groups`,
    /// `copies` and `timeline`. Its times count from now. This is an event, which the answer names
    /// and which causes all that follows from it.
    ///
    /// It is recorded, so that a [`Snapshot`](crate::Snapshot) can repeat it.
    ///
    /// # Errors
    ///
    /// If the text does not fit. Then nothing has changed.
    pub fn change(
        &mut self,
        yaml: &str,
        observer: &mut (impl Observer<AnyNode> + ?Sized),
    ) -> Result<EventId, ChangeError> {
        if self.has_ended() {
            return Err(ChangeError::Ended);
        }
        let place = self.place();
        let now = place.time.since(Time::ZERO);
        let added = (self.open.add(yaml, now)).map_err(ChangeError::Scenario)?;
        let event = (self.simulation.change(&added, observer)).map_err(ChangeError::Setup)?;
        self.open = added.grown;
        self.settled = false;
        self.actions.push(Recorded {
            place,
            added: yaml.to_owned(),
        });
        Ok(event)
    }

    /// Everything that was added, in order.
    #[must_use]
    pub fn actions(&self) -> &[Recorded] {
        &self.actions
    }

    /// The text of the scenario.
    #[must_use]
    pub fn yaml(&self) -> &str {
        &self.yaml
    }

    /// The scenario as it was at the start.
    #[must_use]
    pub const fn scenario(&self) -> &Scenario {
        &self.scenario
    }

    /// The nodes, and what the scenario expects of them.
    #[must_use]
    pub const fn simulation(&self) -> &Simulation {
        &self.simulation
    }

    /// Where the run is.
    #[must_use]
    pub fn place(&self) -> Place {
        Place {
            steps: self.steps,
            time: self.simulation.sim.now(),
            settled: self.settled,
        }
    }

    /// When the scenario ends.
    #[must_use]
    pub fn end(&self) -> Time {
        Time::ZERO.after(self.scenario.stop.at)
    }

    /// Whether the scenario has ended.
    #[must_use]
    pub fn has_ended(&self) -> bool {
        self.settled && self.simulation.sim.now() >= self.end()
    }

    /// When the next step happens, unless the scenario ends before.
    #[must_use]
    pub fn next_step(&self) -> Option<Time> {
        let next = self.simulation.sim.next_time();
        next.filter(|time| *time <= self.end())
    }

    /// When something happens next: a step, or the end of an interval that is measured. A run in
    /// which nothing is left to do still measures, until the scenario ends.
    #[must_use]
    pub fn next_time(&self) -> Option<Time> {
        let report = self.simulation.sim.hook().next_report();
        let report = report.filter(|time| *time <= self.end());
        self.next_step().into_iter().chain(report).min()
    }

    /// Goes on until the run is where it should be, but makes at most `most` steps. Each interval
    /// that is measured counts as one too, because a long time in which nothing happens can have
    /// millions of them.
    ///
    /// How often it stops in between changes nothing about the run.
    pub fn advance(
        &mut self,
        until: Until,
        most: u64,
        observer: &mut (impl Observer<AnyNode> + ?Sized),
    ) -> Progress {
        let end = self.end();
        let first = self.steps;
        let mut arrived = false;
        let mut done = 0;
        loop {
            if self.has_ended() {
                return Progress::Ended;
            }
            let made = self.steps - first;
            let next = self.next_step();
            let is_there = match until {
                Until::Steps(steps) => made >= steps,
                Until::Message => arrived,
                Until::Event(event) => self.simulation.sim.next_event().as_u64() > event,
                // It may be past that already, and time never goes back.
                Until::Time(time) => {
                    let now = self.simulation.sim.now();
                    now > time || (now == time && self.settled)
                }
            };
            if is_there {
                return Progress::Reached;
            }
            if done >= most {
                return Progress::Limited;
            }
            done += 1;
            // Nothing may be left to do, but the run still measures until its end.
            let quiet = match until {
                Until::Time(time) => time.min(end),
                Until::Steps(_) | Until::Message | Until::Event(_) => end,
            };
            if next.is_none_or(|next| next > quiet) {
                self.settle_towards(quiet, observer);
                arrived = false;
            } else {
                let mut watcher = Arrival(false);
                self.step(&mut (&mut *observer, &mut watcher));
                arrived = watcher.0;
            }
        }
    }

    /// Makes the next step, or ends an interval that is measured before it. There has to be a
    /// step.
    pub(crate) fn step(&mut self, observer: &mut (impl Observer<AnyNode> + ?Sized)) {
        let sim = &mut self.simulation.sim;
        if let Some(next) = sim.next_time()
            && let Some(report) = sim.hook().next_report().filter(|report| *report < next)
        {
            self.settle_towards(report, observer);
            return;
        }
        sim.step(observer);
        self.steps += 1;
        self.settled = false;
    }

    /// Moves the time to `time`, before which no step may be left, or only to the end of the next
    /// interval that is measured.
    pub(crate) fn settle_towards(
        &mut self,
        time: Time,
        observer: &mut (impl Observer<AnyNode> + ?Sized),
    ) {
        let sim = &mut self.simulation.sim;
        let report = sim.hook().next_report().map(|report| report.max(sim.now()));
        sim.run_until(report.map_or(time, |report| report.min(time)), observer);
        self.settled = true;
    }
}

/// Notices whether a message arrives.
struct Arrival(bool);

impl Observer<AnyNode> for Arrival {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.0 |= matches!(event.kind, EventKind::Input(Input::Message { .. }));
    }
}
