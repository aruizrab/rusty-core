//! One simulation, which somebody plays and pauses.

use std::time::Duration;

use rusty_core_node::Time;
use rusty_core_playback::{Pace, Playback, Progress, Speed, StartError, Until};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Simulation};

use crate::events::Events;
use crate::{Code, Error, Limits, v1alpha1 as api};

pub(crate) struct Run {
    playback: Playback,
    events: Events,
    /// Hash of the scenario.
    scenario: String,
    /// Only while it plays.
    play: Option<Play>,
    /// The most messages and timers that may wait.
    max_waiting: usize,
    /// Why it cannot go on.
    problem: Option<String>,
}

struct Play {
    /// When it pauses.
    until: Time,
    /// Virtual seconds in each second. As many as possible if absent.
    speed: Option<Speed>,
    /// When it started, and how fast it goes since then.
    pace: Option<(Duration, Pace)>,
}

/// How many events take as long as one input. It usually leads to two or three.
const EVENTS_PER_INPUT: u64 = 10;
/// How often a phone may turn in a whole run. If nobody has asked for long where it is, it makes
/// up for all of its turns at once, which takes some milliseconds then.
const MAX_TURNS: u64 = 1_000_000;
/// Nobody reads more of them at once.
const MAX_PROBLEMS: usize = 100;

impl Run {
    pub(crate) fn new(yaml: &str, limits: &Limits) -> Result<Self, Error> {
        let scenario = check(yaml, limits)?.hash();
        let playback = Playback::new(yaml).map_err(|error| cannot_start(&error))?;
        let simulation = playback.simulation();
        let (faults, names) = (simulation.faults.clone(), simulation.names.clone());
        Ok(Self {
            events: Events::new(faults, names, limits.event_octets),
            playback,
            scenario,
            play: None,
            max_waiting: limits.waiting as usize,
            problem: None,
        })
    }

    pub(crate) const fn simulation(&self) -> &Simulation {
        self.playback.simulation()
    }

    pub(crate) const fn events(&self) -> &Events {
        &self.events
    }

    /// Whether nothing can happen in it any more.
    pub(crate) fn has_ended(&self) -> bool {
        self.playback.has_ended() || self.problem.is_some()
    }

    /// Starts to play, or changes how it does.
    pub(crate) fn play(&mut self, speed: Option<f64>, until: Option<u64>) -> Result<(), Error> {
        if self.has_ended() {
            let failed = self.problem.as_ref();
            let message = failed.map_or_else(
                || "the run has ended".to_owned(),
                |problem| format!("the run has failed: {problem}"),
            );
            return Err(Error::new(Code::FailedPrecondition, message));
        }
        let speed = speed.map(|speed| {
            let allowed = Speed::new(speed).filter(|_| (0.001..=1000.0).contains(&speed));
            allowed.ok_or_else(|| {
                Error::invalid(format!("a speed of {speed} is not from 0.001 to 1000"))
            })
        });
        let speed = speed.transpose()?;
        let (now, end) = (self.playback.place().time, self.playback.end());
        let until = until.map_or(end, Time::from_nanos);
        if !(now..=end).contains(&until) {
            let message = format!(
                "{} is not between the time of the run, {}, and its end, {}",
                until.as_nanos(),
                now.as_nanos(),
                end.as_nanos()
            );
            return Err(Error::new(Code::OutOfRange, message));
        }
        let pace = None;
        self.play = Some(Play { until, speed, pace });
        Ok(())
    }

    pub(crate) fn pause(&mut self) {
        self.play = None;
    }

    /// Plays on, by at most `inputs` steps, or fewer if they lead to many events. Returns how long
    /// nothing has to be done, or nothing if it does not play any more.
    pub(crate) fn advance(&mut self, now: Duration, inputs: u32) -> Option<Duration> {
        let play = self.play.as_mut()?;
        let run = &mut self.playback;
        let from = run.place().time;
        let pace = play.speed.map(|speed| {
            let new = || (now, Pace::new(from, speed));
            *play.pace.get_or_insert_with(new)
        });
        let allowed = pace.map_or(play.until, |(since, pace)| {
            pace.due(now.saturating_sub(since)).min(play.until)
        });
        let enough = self.events.count() + u64::from(inputs) * EVENTS_PER_INPUT;
        let mut left = inputs;
        // One at a time, because a single one can lead to thousands of messages.
        while run.advance(Until::Time(allowed), 1, &mut self.events.watch()) == Progress::Limited {
            let waiting = run.simulation().sim.waiting();
            if waiting > self.max_waiting {
                self.problem = Some(format!(
                    "{waiting} messages and timers wait, and the limit is {}",
                    self.max_waiting
                ));
                self.play = None;
                return None;
            }
            left = left.saturating_sub(1);
            if left == 0 || self.events.count() >= enough {
                return Some(Duration::ZERO);
            }
        }
        let Some((since, pace)) = pace.filter(|_| allowed < play.until) else {
            self.play = None;
            return None;
        };
        let next = run.next_time();
        let next = next.map_or(play.until, |next| next.min(play.until));
        Some(pace.until(next).saturating_sub(now.saturating_sub(since)))
    }

    pub(crate) fn describe(&self, name: String) -> api::Run {
        let sim = &self.simulation().sim;
        let state = if self.problem.is_some() {
            api::RunState::Failed
        } else if self.playback.has_ended() {
            api::RunState::Ended
        } else if self.play.is_some() {
            api::RunState::Playing
        } else {
            api::RunState::Paused
        };
        let mut run = api::Run {
            run: name,
            state: state.into(),
            time_ns: sim.now().as_nanos(),
            end_ns: self.playback.end().as_nanos(),
            events: self.events.count(),
            scenario_sha256: self.scenario.clone(),
            seed: self.playback.scenario().seed,
            problem: self.problem.clone().unwrap_or_default(),
            ..api::Run::default()
        };
        for (_, node) in sim.nodes() {
            match node {
                AnyNode::Gnb(gnb) => {
                    run.gnbs += 1;
                    run.ready_gnbs += u32::from(gnb.is_ready());
                }
                AnyNode::Phone(phone) => {
                    run.phones += 1;
                    run.registered_phones += u32::from(phone.is_registered());
                    run.data_sessions += crate::nodes::number(phone.data_sessions().count());
                }
                _ => {}
            }
        }
        run
    }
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
        ("points on a path", count(size.points), limits.points),
    ] {
        if found > most.into() {
            return too_much(format!(
                "the scenario has {found} {what}, and the limit is {most}"
            ));
        }
    }
    let scenario = Scenario::parse(yaml).map_err(invalid)?;
    for (name, group) in &scenario.groups {
        let mobility = group.mobility.as_ref();
        if mobility.is_some_and(|mobility| mobility.turns(scenario.stop.at) > MAX_TURNS) {
            return too_much(format!(
                "each phone of {name} turns more than {MAX_TURNS} times, which is the limit"
            ));
        }
    }
    Ok(scenario)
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
