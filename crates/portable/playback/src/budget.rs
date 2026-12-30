//! What a run may use, and when it has used too much.

use std::time::Duration;

use rusty_core_dataset::ReachedLimit;
use rusty_core_node::{Observer, RunEvent, Time};
use rusty_core_setup::{AnyNode, Event, Message, Network, Timer, memory};
use rusty_core_sim::Hook as _;

/// What a run may use, as whoever starts it says. Without a limit, it may use anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Budget {
    /// How many events it may have.
    pub events: Option<u64>,
    /// How long it may go on, in real time.
    pub time: Option<Duration>,
    /// How many octets of memory it may take, roughly.
    pub memory: Option<u64>,
    /// How many messages and timers may wait for their time.
    pub waiting: Option<usize>,
}

/// Looks whether a run stays within its [`Budget`].
///
/// Except for the time, the answer follows from the run alone. So a run reaches a limit at the same
/// place each time, and in how many slices it is made does not matter.
#[derive(Clone, Debug)]
pub struct Meter {
    budget: Budget,
    /// The events that [`advance_within`] has seen, if there is a limit of them.
    count: u64,
    /// How many steps until it looks at the memory again.
    rest: usize,
    /// How much waited when it looked last.
    waited: usize,
    /// How much memory the run takes besides what follows from its nodes and messages.
    besides: u64,
}

/// To look at the memory takes as long as a few hundred steps at least.
const STEPS: usize = 1_000;
/// It looks earlier if so much more waits, because one step can send thousands of messages.
const MORE: usize = 4_000;

impl Meter {
    /// For a run at its start, or anywhere else.
    #[must_use]
    pub const fn new(budget: Budget) -> Self {
        Self {
            budget,
            count: 0,
            rest: 0,
            waited: 0,
            besides: 0,
        }
    }

    /// Counts these octets of memory from now on, and not those that it was told before. They are
    /// [`memory_besides`](rusty_core_setup::memory_besides).
    pub const fn count_besides(&mut self, octets: u64) {
        self.besides = octets;
        // The next step looks at once.
        self.rest = 0;
    }

    /// Which limit the run is beyond, if it is beyond one. This has to be asked after each step.
    /// `count` is how many events it had so far, and `kept` how many octets of memory somebody keeps besides
    /// the run.
    pub fn after_step(&mut self, run: &Network, count: u64, kept: u64) -> Option<ReachedLimit> {
        let Budget {
            events,
            memory: most_memory,
            waiting,
            ..
        } = self.budget;
        if let Some(most) = events.filter(|most| count > *most) {
            return Some(ReachedLimit::Events(most));
        }
        let now = run.waiting();
        if let Some(most) = waiting
            && now > most
        {
            return Some(ReachedLimit::Waiting(most as u64));
        }
        let most = most_memory?;
        self.rest = self.rest.saturating_sub(1);
        if self.rest > 0 && now < self.waited.saturating_add(MORE) {
            return None;
        }
        // So this takes a small part of the time, however much there is to look at.
        self.rest = now.saturating_add(run.nodes().count()).max(STEPS);
        self.waited = now;
        let sum = memory(run)
            .saturating_add(self.besides)
            .saturating_add(kept);
        (sum > most).then_some(ReachedLimit::MemoryOctets(most))
    }

    /// The same for the time that the run has taken so far.
    #[must_use]
    pub fn after(&self, time: Duration) -> Option<ReachedLimit> {
        let most = self.budget.time?;
        (time >= most).then_some(ReachedLimit::Seconds(most))
    }
}

/// Counts events, if somebody wants to know how many there are. Not every number stands for one.
struct Count<'a>(Option<&'a mut u64>);

impl Observer<AnyNode> for Count<'_> {
    fn wants_events(&self) -> bool {
        self.0.is_some()
    }

    fn event(&mut self, _: &RunEvent<'_, Message, Timer, Event>) {
        if let Some(count) = &mut self.0 {
            **count += 1;
        }
    }
}

/// Runs a simulation up to and including `end`, but makes at most `most` steps. Says whether it is there, or which
/// limit it is beyond. The run is the same as one of [`Sim::run_until`](rusty_core_sim::Sim::run_until).
///
/// # Errors
///
/// The limit. Then the run is where it went beyond it.
pub fn advance_within(
    run: &mut Network,
    end: Time,
    most: u32,
    meter: &mut Meter,
    observer: &mut (impl Observer<AnyNode> + ?Sized),
) -> Result<bool, ReachedLimit> {
    let mut count = meter.count;
    for _ in 0..most {
        let counts = meter.budget.events.is_some().then_some(&mut count);
        let mut observer = (Count(counts), &mut *observer);
        let observer = &mut observer;
        let step = run.next_time().filter(|time| *time <= end);
        let report = run.hook().next_report().filter(|time| *time <= end);
        match (step, report) {
            // Many intervals that are measured can end before anything happens again.
            (step, Some(report)) if step.is_none_or(|step| report < step) => {
                run.run_until(report.max(run.now()), observer);
            }
            (Some(_), _) => _ = run.step(observer),
            (None, _) => run.run_until(end, observer),
        }
        meter.count = count;
        if let Some(limit) = meter.after_step(run, count, 0) {
            return Err(limit);
        }
        if step.is_none() && report.is_none() {
            return Ok(true);
        }
    }
    Ok(false)
}
