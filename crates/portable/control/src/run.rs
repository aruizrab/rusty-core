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
}

struct Play {
    /// When it pauses.
    until: Time,
    /// Virtual seconds in each second. As many as possible if absent.
    speed: Option<Speed>,
    /// When it started, and how fast it goes since then.
    pace: Option<(Duration, Pace)>,
}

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
        })
    }

    pub(crate) const fn simulation(&self) -> &Simulation {
        self.playback.simulation()
    }

    pub(crate) const fn events(&self) -> &Events {
        &self.events
    }

    pub(crate) fn has_ended(&self) -> bool {
        self.playback.has_ended()
    }

    /// Starts to play, or changes how it does.
    pub(crate) fn play(&mut self, speed: Option<f64>, until: Option<u64>) -> Result<(), Error> {
        if self.has_ended() {
            let message = "the run has ended".to_owned();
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

    /// Plays on, by at most `inputs` steps. Returns how long nothing has to be done, or nothing
    /// if it does not play any more.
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
        let mut events = self.events.watch();
        let progress = run.advance(Until::Time(allowed), inputs.into(), &mut events);
        if progress == Progress::Limited {
            return Some(Duration::ZERO);
        }
        let Some((since, pace)) = pace.filter(|_| allowed < play.until) else {
            self.play = None;
            return None;
        };
        let next = run.next_step();
        let next = next.map_or(play.until, |next| next.min(play.until));
        Some(pace.until(next).saturating_sub(now.saturating_sub(since)))
    }

    pub(crate) fn describe(&self, name: String) -> api::Run {
        let sim = &self.simulation().sim;
        let state = match (&self.play, self.has_ended()) {
            (_, true) => api::RunState::Ended,
            (Some(_), false) => api::RunState::Playing,
            (None, false) => api::RunState::Paused,
        };
        let mut run = api::Run {
            run: name,
            state: state.into(),
            time_ns: sim.now().as_nanos(),
            end_ns: self.playback.end().as_nanos(),
            events: self.events.count(),
            scenario_sha256: self.scenario.clone(),
            seed: self.playback.scenario().seed,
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
    let scenario =
        Scenario::parse(yaml).map_err(|problems| cannot_start(&StartError::Scenario(problems)))?;
    let in_groups = scenario.groups.values().map(|group| u64::from(group.count));
    let phones = scenario.phones.len() as u64 + in_groups.sum::<u64>();
    let most = limits.phones;
    if phones > most.into() {
        return too_much(format!(
            "the scenario has {phones} phones, and the limit is {most}"
        ));
    }
    Ok(scenario)
}

fn cannot_start(error: &StartError) -> Error {
    let what = match error {
        StartError::Scenario(_) => "not a valid scenario:\n",
        StartError::Setup(_) => "the scenario cannot run: ",
    };
    Error::invalid(format!("{what}{error}"))
}
