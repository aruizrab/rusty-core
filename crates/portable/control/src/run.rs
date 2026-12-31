//! One simulation, which somebody plays, steps, pauses and saves.

use std::fmt;
use std::time::Duration;

use rusty_core_dataset::ReachedLimit;
use rusty_core_node::{EventId, Observer, Time};
use rusty_core_playback::{
    Budget, ChangeError, Meter, Pace, Playback, Progress, Rest, RestoreError, Restoring, Snapshot,
    Speed, StartError, Until,
};
use rusty_core_scenario::{self as scenario, Growth, Scenario, Size};
use rusty_core_setup::{AnyNode, Simulation, describe_size, memory_besides, memory_of};

use crate::events::Events;
use crate::recording::{Recordings, Tape};
use crate::{Code, Error, Limits, v1alpha1 as api};

pub(crate) struct Run {
    playback: Playback,
    stage: Stage,
    events: Events,
    /// Hash of the scenario.
    scenario: String,
    /// How much there is in it, with all that was added.
    size: Growth,
    limits: RunLimits,
    meter: Meter,
    /// How long it has played or been restored, and when that was last known, unless it is paused.
    time: Duration,
    since: Option<Duration>,
    /// Why it cannot go on.
    problem: Option<Problem>,
    /// The name of the run that it was forked from, or nothing.
    parent: String,
    tape: Tape,
}

/// What a run may use.
#[derive(Clone, Copy)]
pub(crate) struct RunLimits {
    pub(crate) all: Limits,
    /// For each of its recordings, if somebody can record.
    pub(crate) recording_octets: Option<u64>,
}

impl RunLimits {
    fn meter(&self, size: &Size, text: usize) -> Meter {
        let Limits {
            events,
            time,
            memory_octets,
            waiting,
            ..
        } = self.all;
        // The highest numbers stand for no limit, and nobody has to look for what cannot be.
        let mut meter = Meter::new(Budget {
            events: (events < u64::MAX).then_some(events),
            time: (time < Duration::MAX).then_some(time),
            memory: (memory_octets < u64::MAX).then_some(memory_octets),
            waiting: (waiting < u32::MAX).then_some(waiting as usize),
        });
        meter.count_besides(memory_besides(size, text));
        meter
    }

    fn describe(&self) -> api::RunLimits {
        api::RunLimits {
            phones: Some(self.all.phones),
            events: Some(self.all.events),
            seconds: Some(self.all.time.as_secs()),
            memory_octets: Some(self.all.memory_octets),
            recording_octets: self.recording_octets,
        }
    }
}

/// Why a run cannot go on.
#[derive(Clone)]
enum Problem {
    Reached(ReachedLimit),
    Other(String),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reached(limit) => write!(f, "the run has reached the limit of {limit}"),
            Self::Other(problem) => f.write_str(problem),
        }
    }
}

enum Stage {
    /// It goes to the place where it was saved.
    Restoring(Restoring),
    /// It is where somebody wants it.
    Paused,
    Playing(Play),
}

struct Play {
    goal: Goal,
    /// Virtual seconds in each second. As many as possible if absent.
    speed: Option<Speed>,
    /// When it started, and how fast it goes since then.
    pace: Option<(Duration, Pace)>,
}

/// When it pauses.
#[derive(Clone, Copy)]
enum Goal {
    Time(Time),
    /// Once it has made this many steps in total.
    Steps(u64),
    /// Once this many more messages have arrived.
    Messages(u64),
    /// The event with this number.
    Event(u64),
}

/// How many events take as long as one input. It usually leads to two or three.
const EVENTS_PER_INPUT: u64 = 10;
/// How long a run waits for its recording before it looks again.
const BEHIND: Duration = Duration::from_millis(1);
/// Nobody reads more of them at once.
const MAX_PROBLEMS: usize = 50;

impl Run {
    pub(crate) fn new(yaml: &str, limits: RunLimits) -> Result<Self, Error> {
        let (scenario, size) = check(yaml, &limits.all)?;
        let playback = Playback::new(yaml).map_err(|error| cannot_start(&error))?;
        Ok(Self {
            events: events(&playback, &limits.all),
            playback,
            stage: Stage::Paused,
            scenario: scenario.hash(),
            meter: limits.meter(&size.size(), yaml.len()),
            size,
            limits,
            time: Duration::ZERO,
            since: None,
            problem: None,
            parent: String::new(),
            tape: Tape::default(),
        })
    }

    /// Goes to the place of a snapshot, which takes as long as playing up to it.
    pub(crate) fn restore(snapshot: &str, limits: RunLimits) -> Result<Self, Error> {
        let snapshot = Snapshot::from_json(snapshot.as_bytes())
            .map_err(|error| Error::invalid(error.to_string()))?;
        let (scenario, mut size) = check(snapshot.scenario(), &limits.all)?;
        let actions = snapshot.actions();
        let octets: usize = actions.iter().map(|action| action.added.len()).sum();
        check_changes(
            actions.len(),
            snapshot.scenario().len(),
            octets,
            &limits.all,
        )?;
        let text = snapshot.scenario().len() + octets;
        for (number, action) in (1_usize..).zip(actions) {
            size = grown(&size, &action.added, text, &limits.all).map_err(|error| {
                let message = format!("change {number} in the snapshot: {}", error.message);
                Error::new(error.code, message)
            })?;
        }
        let (playback, restoring) = Restoring::start(snapshot).map_err(|error| match error {
            RestoreError::Start(error) => cannot_start(&error),
            error => Error::invalid(error.to_string()),
        })?;
        Ok(Self {
            events: events(&playback, &limits.all),
            playback,
            stage: Stage::Restoring(restoring),
            scenario: scenario.hash(),
            meter: limits.meter(&size.size(), text),
            size,
            limits,
            time: Duration::ZERO,
            since: None,
            problem: None,
            parent: String::new(),
            tape: Tape::default(),
        })
    }

    /// Another run that is in the same place and has the same past. It is paused. This one has the
    /// name.
    pub(crate) fn fork(&self, name: &str) -> Result<Self, Error> {
        let playback = self.ready()?.fork();
        let playback = playback.map_err(|error| Error::new(Code::Internal, error.to_string()))?;
        Ok(Self {
            playback,
            stage: Stage::Paused,
            events: self.events.clone(),
            scenario: self.scenario.clone(),
            size: self.size.clone(),
            meter: self.meter.clone(),
            limits: self.limits,
            time: Duration::ZERO,
            since: None,
            problem: None,
            parent: name.to_owned(),
            tape: Tape::default(),
        })
    }

    /// Adds something to the run, and returns the event that stands for it.
    pub(crate) fn change(
        &mut self,
        change: &str,
        observer: &mut impl Observer<AnyNode>,
    ) -> Result<EventId, Error> {
        let run = self.ready()?;
        let actions = run.actions();
        let octets: usize = actions.iter().map(|action| action.added.len()).sum();
        let octets = octets.saturating_add(change.len());
        check_changes(
            actions.len() + 1,
            run.yaml().len(),
            octets,
            &self.limits.all,
        )?;
        let text = run.yaml().len() + octets;
        let size = grown(&self.size, change, text, &self.limits.all)?;
        let event = self.playback.change(
            change,
            &mut ((self.events.watch(), &mut self.tape), observer),
        );
        let event = event.map_err(|error| match error {
            ChangeError::Ended => Error::new(Code::FailedPrecondition, error.to_string()),
            ChangeError::Scenario(problems) => cannot_change(&problems),
            ChangeError::Setup(_) => {
                Error::invalid(format!("this cannot be added to the run: {error}"))
            }
        })?;
        self.learn();
        self.meter.count_besides(memory_besides(&size.size(), text));
        self.size = size;
        self.check_tape();
        Ok(event)
    }

    /// Learns what was added to the run.
    fn learn(&mut self) {
        let news = self.events.learn(self.playback.simulation());
        if let Some(news) = news {
            self.tape.learn(news);
        }
    }

    /// Records it from now on.
    pub(crate) fn start_recording(&mut self, recordings: &mut dyn Recordings) -> Result<(), Error> {
        if let Some(name) = self.tape.name() {
            let message = format!("the run is recorded already, as {name}");
            return Err(Error::new(Code::FailedPrecondition, message));
        }
        if self.ready()?.has_ended() {
            return Err(has_ended());
        }
        self.record(recordings)
    }

    /// The same for a run of which nothing has happened yet, also if it goes to where it was saved.
    pub(crate) fn record(&mut self, recordings: &mut dyn Recordings) -> Result<(), Error> {
        let most = self.limits.recording_octets;
        let recording = recordings.start(&self.playback, self.events.history(), most)?;
        self.tape = Tape::new(recording, self.playback.place().time);
        Ok(())
    }

    /// Ends the recording, if there is one. The run can go on.
    pub(crate) fn stop_recording(&mut self) {
        self.tape.finish(&self.playback, Rest::Unrecorded);
    }

    /// Ends the recording, if there is one, because the run never goes on.
    pub(crate) fn close(&mut self) {
        let rest = self.reached().map_or(Rest::Never, Rest::Beyond);
        self.tape.finish(&self.playback, rest);
    }

    /// Ends the recording if it has to.
    fn check_tape(&mut self) {
        if self.has_ended() {
            self.close();
        } else {
            self.tape.check(&self.playback);
        }
    }

    pub(crate) fn save(&self) -> Result<String, Error> {
        let snapshot = self.ready()?.snapshot();
        let snapshot = snapshot.map_err(|error| Error::new(Code::Internal, error.to_string()))?;
        Ok(snapshot.to_json())
    }

    /// The run, if it is where somebody wants it and can go on.
    fn ready(&self) -> Result<&Playback, Error> {
        let message = match (&self.problem, &self.stage) {
            (None, Stage::Paused | Stage::Playing(_)) => return Ok(&self.playback),
            (None, Stage::Restoring(_)) => {
                "the run is still on its way to where it was saved".to_owned()
            }
            (Some(problem), _) => format!("the run has failed: {problem}"),
        };
        Err(Error::new(Code::FailedPrecondition, message))
    }

    /// The limit that it has reached.
    pub(crate) const fn reached(&self) -> Option<ReachedLimit> {
        match self.problem {
            Some(Problem::Reached(limit)) => Some(limit),
            _ => None,
        }
    }

    pub(crate) fn simulation(&self) -> &Simulation {
        self.playback.simulation()
    }

    pub(crate) const fn playback(&self) -> &Playback {
        &self.playback
    }

    pub(crate) const fn events(&self) -> &Events {
        &self.events
    }

    /// Whether nothing can happen in it any more.
    pub(crate) fn has_ended(&self) -> bool {
        let is_restored = !matches!(self.stage, Stage::Restoring(_));
        (is_restored && self.playback.has_ended()) || self.problem.is_some()
    }

    /// Starts to play, or changes how it does.
    pub(crate) fn play(&mut self, speed: Option<f64>, until: Option<u64>) -> Result<(), Error> {
        let run = self.ready()?;
        let speed = speed.map(|speed| {
            let allowed = Speed::new(speed).filter(|_| (0.001..=1000.0).contains(&speed));
            allowed.ok_or_else(|| {
                Error::invalid(format!("a speed of {speed:?} is not from 0.001 to 1000"))
            })
        });
        let speed = speed.transpose()?;
        let (now, end) = (run.place().time, run.end());
        let until = until.map_or(end, Time::from_nanos);
        if !run.has_ended() && !(now..=end).contains(&until) {
            let message = format!(
                "{} is not between the time of the run, {}, and its end, {}",
                until.as_nanos(),
                now.as_nanos(),
                end.as_nanos()
            );
            return Err(Error::new(Code::OutOfRange, message));
        }
        self.start(Goal::Time(until), speed)
    }

    /// Goes on to something, as fast as possible.
    pub(crate) fn step(&mut self, to: Option<api::step_request::To>) -> Result<(), Error> {
        let run = self.ready()?;
        let steps = |count| Goal::Steps(run.place().steps.saturating_add(count));
        let goal = match to {
            None => steps(1),
            Some(api::step_request::To::Steps(0)) => {
                return Err(Error::invalid("0 steps go nowhere".to_owned()));
            }
            Some(api::step_request::To::Steps(count)) => steps(count),
            Some(api::step_request::To::Messages(0)) => {
                return Err(Error::invalid("0 messages go nowhere".to_owned()));
            }
            Some(api::step_request::To::Messages(count)) => Goal::Messages(count),
            Some(api::step_request::To::NextMessage(true)) => Goal::Messages(1),
            Some(api::step_request::To::NextMessage(false)) => {
                let message = "`next_message` can only be true or absent".to_owned();
                return Err(Error::invalid(message));
            }
            Some(api::step_request::To::Event(event)) => {
                let next = run.moment().next_event.as_u64();
                if next > event {
                    let message = format!("event {event} does not come: the next is {next}");
                    return Err(Error::new(Code::OutOfRange, message));
                }
                Goal::Event(event)
            }
        };
        self.start(goal, None)
    }

    fn start(&mut self, goal: Goal, speed: Option<Speed>) -> Result<(), Error> {
        if self.ready()?.has_ended() {
            return Err(has_ended());
        }
        let pace = None;
        self.stage = Stage::Playing(Play { goal, speed, pace });
        Ok(())
    }

    pub(crate) fn pause(&mut self) -> Result<(), Error> {
        self.ready()?;
        self.stage = Stage::Paused;
        self.since = None;
        Ok(())
    }

    pub(crate) fn describe(&self, name: String) -> api::Run {
        let run = &self.playback;
        let state = match &self.stage {
            _ if self.problem.is_some() => api::RunState::Failed,
            Stage::Restoring(_) => api::RunState::Restoring,
            _ if run.has_ended() => api::RunState::Ended,
            Stage::Playing(_) => api::RunState::Playing,
            Stage::Paused => api::RunState::Paused,
        };
        let mut described = api::Run {
            run: name,
            state: state.into(),
            time_ns: run.place().time.as_nanos(),
            end_ns: run.end().as_nanos(),
            steps: run.place().steps,
            events: self.events.count(),
            scenario_sha256: self.scenario.clone(),
            seed: run.scenario().seed,
            problem: self
                .problem
                .as_ref()
                .map_or_else(String::new, ToString::to_string),
            limits: Some(self.limits.describe()),
            parent: self.parent.clone(),
            changes: crate::nodes::number(run.actions().len()),
            recording: self.tape.describe(),
            ..api::Run::default()
        };
        let sim = &run.simulation().sim;
        for (id, node) in sim.nodes() {
            match node {
                AnyNode::Gnb(gnb) => {
                    described.gnbs += 1;
                    described.ready_gnbs += u32::from(gnb.is_ready() && !sim.is_off(id));
                }
                AnyNode::Phone(phone) => {
                    described.phones += 1;
                    if run.simulation().is_registered(phone) {
                        described.registered_phones += 1;
                        let sessions = phone.data_sessions().count();
                        described.data_sessions += crate::nodes::number(sessions);
                    }
                }
                _ => {}
            }
        }
        described
    }

    /// Whether it plays as fast as somebody wants, and not as fast as it can.
    pub(crate) const fn has_speed(&self) -> bool {
        matches!(&self.stage, Stage::Playing(play) if play.speed.is_some())
    }

    /// Goes on by at most `inputs` steps, or fewer if they lead to many events, if it plays or is
    /// restored. Returns how long nothing has to be done, or nothing if it stands still.
    pub(crate) fn advance(
        &mut self,
        now: Duration,
        inputs: u32,
        observer: &mut impl Observer<AnyNode>,
    ) -> Option<Duration> {
        if self.problem.is_some() || matches!(self.stage, Stage::Paused) {
            self.since = None;
            return None;
        }
        let since = self.since.replace(now).unwrap_or(now);
        self.time += now.saturating_sub(since);
        if let Some(limit) = self.meter.after(self.time) {
            self.problem = Some(Problem::Reached(limit));
            self.check_tape();
            return None;
        }
        let Some(pause) = self.proceed(now, inputs, observer) else {
            self.since = None;
            return None;
        };
        // A slow run has nothing to do for long, but its time goes on.
        let left = self.limits.all.time.saturating_sub(self.time);
        Some(pause.min(left))
    }

    /// Does the same without looking at the time that it takes. A run without a speed needs no `now`.
    pub(crate) fn proceed(
        &mut self,
        now: Duration,
        inputs: u32,
        observer: &mut impl Observer<AnyNode>,
    ) -> Option<Duration> {
        if self.problem.is_some() || matches!(self.stage, Stage::Paused) {
            return None;
        }
        // Everybody would wait for the disk if the run did.
        if self.tape.is_behind() {
            return Some(BEHIND);
        }
        let pause = self.go_on(now, inputs, observer);
        self.check_tape();
        pause
    }

    fn go_on(
        &mut self,
        now: Duration,
        inputs: u32,
        observer: &mut impl Observer<AnyNode>,
    ) -> Option<Duration> {
        let enough = self.events.count() + u64::from(inputs) * EVENTS_PER_INPUT;
        let changes = self.playback.actions().len();
        // One at a time, because a single one can lead to thousands of messages.
        for _ in 0..inputs.max(1) {
            let pause = match self.make_step(now, observer) {
                Ok(pause) => pause?,
                Err(problem) => {
                    self.problem = Some(problem);
                    return None;
                }
            };
            // To repeat a change can take as long as hundreds of steps.
            let has_changed = self.playback.actions().len() > changes;
            if has_changed {
                self.learn();
            }
            if pause > Duration::ZERO || has_changed || self.events.count() >= enough {
                return Some(pause);
            }
        }
        Some(Duration::ZERO)
    }

    /// Makes one step at most. The answer is that of [`Run::advance`], or why the run fails.
    fn make_step(
        &mut self,
        now: Duration,
        observer: &mut impl Observer<AnyNode>,
    ) -> Result<Option<Duration>, Problem> {
        let mut events = ((self.events.watch(), &mut self.tape), observer);
        let pause = match &mut self.stage {
            Stage::Paused => return Ok(None),
            Stage::Playing(play) => play.make_step(&mut self.playback, now, &mut events),
            Stage::Restoring(restoring) => {
                let is_there = restoring.advance(&mut self.playback, 1, &mut events);
                let is_there = is_there.map_err(|error| Problem::Other(error.to_string()))?;
                (!is_there).then_some(Duration::ZERO)
            }
        };
        if pause.is_none() {
            self.stage = Stage::Paused;
        }
        // Also when it pauses, or many single steps would lead to any number of them.
        let kept = self.events.memory();
        let run = &self.playback.simulation().sim;
        let reached = self.meter.after_step(run, self.events.count(), kept);
        if let Some(limit) = reached {
            return Err(Problem::Reached(limit));
        }
        Ok(pause)
    }
}

impl Play {
    fn make_step(
        &mut self,
        run: &mut Playback,
        now: Duration,
        events: &mut impl Observer<AnyNode>,
    ) -> Option<Duration> {
        let from = run.place();
        let until = match (self.goal, self.speed) {
            (Goal::Time(until), None) => Until::Time(until),
            (Goal::Time(until), Some(speed)) => {
                let new = || (now, Pace::new(from.time, speed));
                let (since, pace) = self.pace.get_or_insert_with(new);
                Until::Time(pace.due(now.saturating_sub(*since)).min(until))
            }
            (Goal::Steps(steps), _) => Until::Steps(steps.saturating_sub(from.steps)),
            (Goal::Messages(_), _) => Until::Message,
            (Goal::Event(event), _) => Until::Event(event),
        };
        match run.advance(until, 1, events) {
            Progress::Limited => return Some(Duration::ZERO),
            Progress::Ended => return None,
            Progress::Reached => {}
        }
        if let Goal::Messages(count @ 2..) = self.goal {
            self.goal = Goal::Messages(count - 1);
            return Some(Duration::ZERO);
        }
        let (Goal::Time(end), Some((since, pace))) = (self.goal, self.pace) else {
            return None;
        };
        if until == Until::Time(end) {
            return None;
        }
        let next = run.next_time().map_or(end, |next| next.min(end));
        Some(pace.until(next).saturating_sub(now.saturating_sub(since)))
    }
}

fn has_ended() -> Error {
    Error::new(Code::FailedPrecondition, "the run has ended".to_owned())
}

fn events(run: &Playback, limits: &Limits) -> Events {
    Events::new(run, limits.event_octets)
}

/// Refuses more changes than a run can have. `octets` is the length of all of them.
fn check_changes(
    changes: usize,
    scenario: usize,
    octets: usize,
    limits: &Limits,
) -> Result<(), Error> {
    let too_much = |message| Err(Error::new(Code::ResourceExhausted, message));
    let most = limits.changes;
    if changes > most as usize {
        return too_much(format!(
            "more than {most} changes of one run are not possible"
        ));
    }
    let most = limits.scenario_octets;
    if scenario.saturating_add(octets) > most {
        return too_much(format!(
            "the scenario and its changes have more than {most} octets"
        ));
    }
    Ok(())
}

/// How much a run has once something was added to it, and its texts have so many octets. Refuses what is
/// beyond the limits.
fn grown(size: &Growth, change: &str, text: usize, limits: &Limits) -> Result<Growth, Error> {
    check_memory(&size.size(), text, "the run would have", limits)?;
    let grown = size.with(change);
    let grown = grown.map_err(|problems| cannot_change(&problems))?;
    check_size(&grown.size(), "the run would have", limits)?;
    check_memory(&grown.size(), text, "the run would have", limits)?;
    Ok(grown)
}

fn check_size(size: &Size, what_has: &str, limits: &Limits) -> Result<(), Error> {
    let count = |count: usize| u64::try_from(count).unwrap_or(u64::MAX);
    for (what, found, most) in [
        ("phones", size.phones, limits.phones.into()),
        ("gNBs", count(size.gnbs), limits.gnbs.into()),
        ("faults", count(size.faults), limits.faults.into()),
        (
            "things to do in steps",
            size.phone_steps,
            limits.phone_steps.into(),
        ),
        (
            "entries in the lists of gNBs, groups and UPFs",
            count(size.listed_gnbs),
            limits.listed_gnbs.into(),
        ),
        ("points on a path", count(size.points), limits.points.into()),
        (
            "turns on the way of a phone",
            size.turns,
            limits.turns.into(),
        ),
    ] {
        if found > most {
            let message = format!("{what_has} {found} {what}, and the limit is {most}");
            return Err(Error::new(Code::ResourceExhausted, message));
        }
    }
    Ok(())
}

/// Refuses what needs more memory from its start than the run may use. What waits in it comes on top.
/// `text` is how many octets the scenario has with its changes.
fn check_memory(size: &Size, text: usize, what_has: &str, limits: &Limits) -> Result<(), Error> {
    let needs = memory_of(size, text);
    if needs > limits.memory_octets {
        let message = format!(
            "{what_has} {}, which need about {needs} octets of memory, and the limit is {}",
            describe_size(size, text),
            limits.memory_octets
        );
        return Err(Error::new(Code::ResourceExhausted, message));
    }
    Ok(())
}

/// Refuses a scenario that is beyond the limits, before it takes any memory.
fn check(yaml: &str, limits: &Limits) -> Result<(Scenario, Growth), Error> {
    let most = limits.scenario_octets;
    if yaml.len() > most {
        let message = format!("the scenario has more than {most} octets");
        return Err(Error::new(Code::ResourceExhausted, message));
    }
    // Reading it takes most of what the text needs.
    check_memory(&Size::default(), yaml.len(), "the scenario has", limits)?;
    let invalid = |problems| cannot_start(&StartError::Scenario(problems));
    let size = Growth::start(yaml).map_err(invalid)?;
    check_size(&size.size(), "the scenario has", limits)?;
    check_memory(&size.size(), yaml.len(), "the scenario has", limits)?;
    Ok((Scenario::parse(yaml).map_err(invalid)?, size))
}

fn cannot_start(error: &StartError) -> Error {
    match error {
        StartError::Scenario(problems) => list("not a valid scenario:", problems),
        StartError::Setup(error) => Error::invalid(format!("the scenario cannot run: {error}")),
    }
}

fn cannot_change(problems: &[scenario::Problem]) -> Error {
    list("this cannot be added to the run:", problems)
}

fn list(title: &str, problems: &[scenario::Problem]) -> Error {
    let mut lines = vec![title.to_owned()];
    let shown = problems.iter().take(MAX_PROBLEMS);
    lines.extend(shown.map(ToString::to_string));
    let more = problems.len().saturating_sub(MAX_PROBLEMS);
    if more > 0 {
        lines.push(format!("and {more} more"));
    }
    Error::invalid(lines.join("\n"))
}
