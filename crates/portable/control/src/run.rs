//! One simulation, which somebody plays and pauses.

use std::time::Duration;

use rusty_core_node::Time;
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Simulation};

use crate::events::Events;
use crate::{Code, Error, Limits, v1alpha1 as api};

pub(crate) struct Run {
    simulation: Simulation,
    events: Events,
    /// Hash of the scenario.
    scenario: String,
    seed: u64,
    end: Time,
    /// Whether everything up to the end has happened. The time alone does not say it, because a
    /// lot can happen at one moment.
    has_ended: bool,
    /// Only while it plays.
    play: Option<Play>,
}

struct Play {
    /// Virtual seconds in each second. As many as possible if absent.
    speed: Option<f64>,
    /// When it pauses.
    until: Time,
    /// Where it was when it started, in both times.
    start: Option<(Duration, Time)>,
}

impl Run {
    pub(crate) fn new(yaml: &str, limits: &Limits) -> Result<Self, Error> {
        let most = limits.scenario_octets;
        if yaml.len() > most {
            let message = format!("the scenario has more than {most} octets");
            return Err(Error::new(Code::ResourceExhausted, message));
        }
        let scenario = Scenario::parse(yaml).map_err(|problems| {
            let lines: Vec<_> = problems.iter().map(ToString::to_string).collect();
            Error::invalid(format!("not a valid scenario:\n{}", lines.join("\n")))
        })?;
        let in_groups = scenario.groups.values().map(|group| u64::from(group.count));
        let phones = scenario.phones.len() as u64 + in_groups.sum::<u64>();
        if phones > limits.phones.into() {
            let most = limits.phones;
            let message = format!("the scenario has {phones} phones, and the limit is {most}");
            return Err(Error::new(Code::ResourceExhausted, message));
        }
        let simulation = Simulation::new(&scenario)
            .map_err(|error| Error::invalid(format!("the scenario cannot run: {error}")))?;
        Ok(Self {
            events: Events::new(simulation.faults.clone(), limits.event_octets),
            simulation,
            scenario: scenario.hash(),
            seed: scenario.seed,
            end: Time::ZERO.after(scenario.stop.at),
            has_ended: false,
            play: None,
        })
    }

    pub(crate) const fn simulation(&self) -> &Simulation {
        &self.simulation
    }

    pub(crate) const fn events(&self) -> &Events {
        &self.events
    }

    pub(crate) const fn has_ended(&self) -> bool {
        self.has_ended
    }

    /// Starts to play, or changes how it does.
    pub(crate) fn play(&mut self, speed: Option<f64>, until: Option<u64>) -> Result<(), Error> {
        if self.has_ended {
            let message = "the run has ended".to_owned();
            return Err(Error::new(Code::FailedPrecondition, message));
        }
        if let Some(speed) = speed
            && !(0.001..=1000.0).contains(&speed)
        {
            let message = format!("a speed of {speed} is not from 0.001 to 1000");
            return Err(Error::invalid(message));
        }
        let (now, until) = (self.simulation.sim.now(), until.map(Time::from_nanos));
        if let Some(until) = until
            && !(now..=self.end).contains(&until)
        {
            let message = format!(
                "{} is not between the time of the run, {}, and its end, {}",
                until.as_nanos(),
                now.as_nanos(),
                self.end.as_nanos()
            );
            return Err(Error::new(Code::OutOfRange, message));
        }
        self.play = Some(Play {
            speed,
            until: until.unwrap_or(self.end),
            start: None,
        });
        Ok(())
    }

    pub(crate) fn pause(&mut self) {
        self.play = None;
    }

    /// Plays on, by at most `inputs` events that nodes handle. Returns how long nothing has to
    /// be done, or nothing if it does not play any more.
    pub(crate) fn advance(&mut self, now: Duration, inputs: u32) -> Option<Duration> {
        let play = self.play.as_mut()?;
        let sim = &mut self.simulation.sim;
        let (since, from) = *play.start.get_or_insert((now, sim.now()));
        let allowed = play.speed.map_or(play.until, |speed| {
            let passed = now.saturating_sub(since).as_secs_f64() * speed;
            let passed = Duration::try_from_secs_f64(passed).unwrap_or(Duration::MAX);
            from.after(passed).min(play.until)
        });
        let mut events = self.events.watch(&self.simulation.names);
        // Whether everything up to that moment has happened, the measurements included.
        let mut is_settled = false;
        for _ in 0..inputs {
            if sim.next_time().is_none_or(|time| time > allowed) {
                // Also moves the time to that moment, and measures up to it.
                sim.run_until(allowed, &mut events);
                is_settled = true;
                break;
            }
            sim.step(&mut events);
        }
        if !is_settled {
            return Some(Duration::ZERO);
        }
        if allowed == play.until {
            self.has_ended = allowed == self.end;
            self.play = None;
            return None;
        }
        let next = sim
            .next_time()
            .map_or(play.until, |time| time.min(play.until));
        let due = next.since(allowed).as_secs_f64() / play.speed.unwrap_or(1.0);
        Some(Duration::try_from_secs_f64(due).unwrap_or(Duration::MAX))
    }

    pub(crate) fn describe(&self, name: String) -> api::Run {
        let sim = &self.simulation.sim;
        let state = match (&self.play, self.has_ended) {
            (_, true) => api::RunState::Ended,
            (Some(_), false) => api::RunState::Playing,
            (None, false) => api::RunState::Paused,
        };
        let mut run = api::Run {
            run: name,
            state: state.into(),
            time_ns: sim.now().as_nanos(),
            end_ns: self.end.as_nanos(),
            events: self.events.count(),
            scenario_sha256: self.scenario.clone(),
            seed: self.seed,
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
