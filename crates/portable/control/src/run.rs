//! One simulation, which somebody plays, steps, pauses and saves.

use std::time::Duration;

use rusty_core_node::Time;
use rusty_core_playback::{
    Pace, Playback, Progress, RestoreError, Restoring, Snapshot, Speed, StartError, Until,
};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Simulation};

use crate::events::{Events, Watch};
use crate::{Code, Error, Limits, v1alpha1 as api};

pub(crate) struct Run {
    stage: Stage,
    events: Events,
    /// Hash of the scenario.
    scenario: String,
    /// The most messages and timers that may wait.
    max_waiting: usize,
    /// Why it cannot go on.
    problem: Option<String>,
    /// The name of the run that it was forked from, or nothing.
    parent: String,
}

enum Stage {
    /// It goes to the place where it was saved.
    Restoring(Box<Restoring>),
    Ready {
        run: Box<Playback>,
        /// Only while it plays.
        play: Option<Play>,
    },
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
    Message,
    /// The event with this number.
    Event(u64),
}

/// How many events take as long as one input. It usually leads to two or three.
const EVENTS_PER_INPUT: u64 = 10;
/// Nobody reads more of them at once.
const MAX_PROBLEMS: usize = 50;

impl Run {
    pub(crate) fn new(yaml: &str, limits: &Limits) -> Result<Self, Error> {
        let scenario = check(yaml, limits)?.hash();
        let run = Box::new(Playback::new(yaml).map_err(|error| cannot_start(&error))?);
        Ok(Self {
            events: events(&run, limits),
            stage: Stage::Ready { run, play: None },
            scenario,
            max_waiting: limits.waiting as usize,
            problem: None,
            parent: String::new(),
        })
    }

    /// Goes to the place of a snapshot, which takes as long as playing up to it.
    pub(crate) fn restore(snapshot: &str, limits: &Limits) -> Result<Self, Error> {
        let snapshot = Snapshot::from_json(snapshot.as_bytes())
            .map_err(|error| Error::invalid(error.to_string()))?;
        let scenario = check(snapshot.scenario(), limits)?.hash();
        let restoring = Restoring::new(&snapshot).map_err(|error| match error {
            RestoreError::Start(error) => cannot_start(&error),
            error => Error::invalid(error.to_string()),
        })?;
        Ok(Self {
            events: events(restoring.playback(), limits),
            stage: Stage::Restoring(Box::new(restoring)),
            scenario,
            max_waiting: limits.waiting as usize,
            problem: None,
            parent: String::new(),
        })
    }

    /// Another run that is in the same place and has the same past. It is paused. This one has the
    /// name.
    pub(crate) fn fork(&self, name: &str) -> Result<Self, Error> {
        let run = self.ready()?.fork();
        let run = Box::new(run.map_err(|error| Error::new(Code::Internal, error.to_string()))?);
        Ok(Self {
            stage: Stage::Ready { run, play: None },
            events: self.events.clone(),
            scenario: self.scenario.clone(),
            max_waiting: self.max_waiting,
            problem: None,
            parent: name.to_owned(),
        })
    }

    pub(crate) fn save(&self) -> Result<String, Error> {
        let snapshot = self.ready()?.snapshot();
        let snapshot = snapshot.map_err(|error| Error::new(Code::Internal, error.to_string()))?;
        Ok(snapshot.to_json())
    }

    fn playback(&self) -> &Playback {
        match &self.stage {
            Stage::Restoring(restoring) => restoring.playback(),
            Stage::Ready { run, .. } => run,
        }
    }

    /// The run, if it is where somebody wants it and can go on.
    fn ready(&self) -> Result<&Playback, Error> {
        let message = match (&self.problem, &self.stage) {
            (None, Stage::Ready { run, .. }) => return Ok(run),
            (None, Stage::Restoring(_)) => {
                "the run is still on its way to where it was saved".to_owned()
            }
            (Some(problem), _) => format!("the run has failed: {problem}"),
        };
        Err(Error::new(Code::FailedPrecondition, message))
    }

    pub(crate) fn simulation(&self) -> &Simulation {
        self.playback().simulation()
    }

    pub(crate) const fn events(&self) -> &Events {
        &self.events
    }

    /// Whether nothing can happen in it any more.
    pub(crate) fn has_ended(&self) -> bool {
        let is_at_end = match &self.stage {
            Stage::Ready { run, .. } => run.has_ended(),
            Stage::Restoring(_) => false,
        };
        is_at_end || self.problem.is_some()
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
            Some(api::step_request::To::NextMessage(true)) => Goal::Message,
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
            let message = "the run has ended".to_owned();
            return Err(Error::new(Code::FailedPrecondition, message));
        }
        if let Stage::Ready { play, .. } = &mut self.stage {
            let pace = None;
            *play = Some(Play { goal, speed, pace });
        }
        Ok(())
    }

    pub(crate) fn pause(&mut self) -> Result<(), Error> {
        self.ready()?;
        if let Stage::Ready { play, .. } = &mut self.stage {
            *play = None;
        }
        Ok(())
    }

    pub(crate) fn describe(&self, name: String) -> api::Run {
        let run = self.playback();
        let state = match &self.stage {
            _ if self.problem.is_some() => api::RunState::Failed,
            Stage::Restoring(_) => api::RunState::Restoring,
            Stage::Ready { run, .. } if run.has_ended() => api::RunState::Ended,
            Stage::Ready { play: Some(_), .. } => api::RunState::Playing,
            Stage::Ready { play: None, .. } => api::RunState::Paused,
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
            problem: self.problem.clone().unwrap_or_default(),
            parent: self.parent.clone(),
            ..api::Run::default()
        };
        for (_, node) in run.simulation().sim.nodes() {
            match node {
                AnyNode::Gnb(gnb) => {
                    described.gnbs += 1;
                    described.ready_gnbs += u32::from(gnb.is_ready());
                }
                AnyNode::Phone(phone) => {
                    described.phones += 1;
                    described.registered_phones += u32::from(phone.is_registered());
                    described.data_sessions += crate::nodes::number(phone.data_sessions().count());
                }
                _ => {}
            }
        }
        described
    }

    /// Goes on by at most `inputs` steps, or fewer if they lead to many events, if it plays or is
    /// restored. Returns how long nothing has to be done, or nothing if it stands still.
    pub(crate) fn advance(&mut self, now: Duration, inputs: u32) -> Option<Duration> {
        if self.problem.is_some() {
            return None;
        }
        let enough = self.events.count() + u64::from(inputs) * EVENTS_PER_INPUT;
        // One at a time, because a single one can lead to thousands of messages.
        for _ in 0..inputs.max(1) {
            let pause = match self.make_step(now) {
                Ok(pause) => pause?,
                Err(problem) => {
                    self.problem = Some(problem);
                    return None;
                }
            };
            if pause > Duration::ZERO || self.events.count() >= enough {
                return Some(pause);
            }
        }
        Some(Duration::ZERO)
    }

    /// Makes one step at most. The answer is that of [`Run::advance`], or why the run fails.
    fn make_step(&mut self, now: Duration) -> Result<Option<Duration>, String> {
        let mut events = self.events.watch();
        let pause = match &mut self.stage {
            Stage::Ready { run, play } => {
                let pause = (play.as_mut()).and_then(|it| it.make_step(run, now, &mut events));
                if pause.is_none() {
                    *play = None;
                }
                pause
            }
            Stage::Restoring(restoring) => {
                if restoring
                    .advance(1, &mut events)
                    .map_err(|error| error.to_string())?
                {
                    let run = Box::new(restoring.playback().clone());
                    self.stage = Stage::Ready { run, play: None };
                    None
                } else {
                    Some(Duration::ZERO)
                }
            }
        };
        let waiting = self.simulation().sim.waiting();
        if pause.is_some() && waiting > self.max_waiting {
            return Err(format!(
                "{waiting} messages and timers wait, and the limit is {}",
                self.max_waiting
            ));
        }
        Ok(pause)
    }
}

impl Play {
    fn make_step(
        &mut self,
        run: &mut Playback,
        now: Duration,
        events: &mut Watch<'_>,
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
            (Goal::Message, _) => Until::Message,
            (Goal::Event(event), _) => Until::Event(event),
        };
        match run.advance(until, 1, events) {
            Progress::Limited => return Some(Duration::ZERO),
            Progress::Ended => return None,
            Progress::Reached => {}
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

fn events(run: &Playback, limits: &Limits) -> Events {
    let simulation = run.simulation();
    let (faults, names) = (simulation.faults.clone(), simulation.names.clone());
    Events::new(faults, names, limits.event_octets)
}

/// Refuses a scenario that is beyond the limits, before it takes any memory.
fn check(yaml: &str, limits: &Limits) -> Result<Scenario, Error> {
    let too_much = |message| Err(Error::new(Code::ResourceExhausted, message));
    let most = limits.scenario_octets;
    if yaml.len() > most {
        return too_much(format!("the scenario has more than {most} octets"));
    }
    let invalid = |problems| cannot_start(&StartError::Scenario(problems));
    let size = Scenario::size(yaml).map_err(|problem| invalid(vec![problem]))?;
    let count = |count: usize| u64::try_from(count).unwrap_or(u64::MAX);
    for (what, found, most) in [
        ("phones", size.phones, limits.phones),
        ("gNBs", count(size.gnbs), limits.gnbs),
        ("faults", count(size.faults), limits.faults),
        ("gNBs in lists", count(size.listed_gnbs), limits.listed_gnbs),
        ("points on a path", count(size.points), limits.points),
        ("turns on the way of a phone", size.turns, limits.turns),
    ] {
        if found > most.into() {
            return too_much(format!(
                "the scenario has {found} {what}, and the limit is {most}"
            ));
        }
    }
    Scenario::parse(yaml).map_err(invalid)
}

fn cannot_start(error: &StartError) -> Error {
    match error {
        StartError::Scenario(problems) => {
            let mut lines = vec!["not a valid scenario:".to_owned()];
            let shown = problems.iter().take(MAX_PROBLEMS);
            lines.extend(shown.map(ToString::to_string));
            let more = problems.len().saturating_sub(MAX_PROBLEMS);
            if more > 0 {
                lines.push(format!("and {more} more"));
            }
            Error::invalid(lines.join("\n"))
        }
        StartError::Setup(error) => Error::invalid(format!("the scenario cannot run: {error}")),
    }
}
