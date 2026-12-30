//! A run that has limits is the same run, up to where it goes beyond one of them.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_dataset::ReachedLimit;
use rusty_core_node::{Observer, RunEvent, Time};
use rusty_core_playback::{Budget, Meter, advance_within};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const TRAFFIC: &str = include_str!("../../../../scenarios/traffic.yaml");
const FAULTS: &str = include_str!("../../../../scenarios/faults.yaml");

/// All that an observer sees of each event.
#[derive(Default, Debug, PartialEq, Eq)]
struct Log(Vec<String>);

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.0.push(format!("{event:?}"));
    }
}

fn start(yaml: &str) -> (Simulation, Time) {
    let scenario = Scenario::parse(yaml).unwrap();
    let end = Time::ZERO.after(scenario.stop.at);
    (Simulation::new(&scenario).unwrap(), end)
}

/// Runs it in slices of so many steps.
fn within(yaml: &str, budget: Budget, slice: u32) -> (Log, Time, Result<(), ReachedLimit>) {
    let (mut run, end) = start(yaml);
    let mut log = Log::default();
    let mut meter = Meter::new(budget);
    let ended = loop {
        match advance_within(&mut run.sim, end, slice, &mut meter, &mut log) {
            Ok(false) => {}
            Ok(true) => break Ok(()),
            Err(limit) => break Err(limit),
        }
    };
    (log, run.sim.now(), ended)
}

#[test]
fn without_limits_it_is_the_same_run() {
    for yaml in [PING, TRAFFIC, FAULTS] {
        let (mut run, end) = start(yaml);
        let mut whole = Log::default();
        run.sim.run_until(end, &mut whole);
        for slice in [1, 7, u32::MAX] {
            let (log, now, ended) = within(yaml, Budget::default(), slice);
            assert_eq!((now, ended), (end, Ok(())));
            assert!(log == whole, "in slices of {slice}");
        }
    }
}

#[test]
fn a_limit_strikes_at_the_same_place_in_whatever_slices() {
    let (whole, ..) = within(TRAFFIC, Budget::default(), 1000);
    let count = whole.0.len() as u64;
    for most in [1, 100, count - 1] {
        let budget = Budget {
            events: Some(most),
            ..Budget::default()
        };
        let results = [1, 7, 1000].map(|slice| within(TRAFFIC, budget, slice));
        let (log, _, ended) = &results[0];
        assert_eq!(*ended, Err(ReachedLimit::Events(most)));
        assert!(log.0.len() as u64 > most);
        assert!(whole.0.starts_with(&log.0));
        assert!(results[1] == results[0] && results[2] == results[0]);
    }
    let enough = Budget {
        events: Some(count),
        ..Budget::default()
    };
    assert_eq!(within(TRAFFIC, enough, 1000).2, Ok(()));

    let waiting = Budget {
        waiting: Some(60),
        ..Budget::default()
    };
    let results = [1, 1000].map(|slice| within(TRAFFIC, waiting, slice));
    assert_eq!(results[0].2, Err(ReachedLimit::Waiting(60)));
    let is_same = results[0] == results[1];
    assert!(is_same, "the slices matter");
}

/// It looks at the memory only now and then, but not later than when much more waits.
#[test]
fn memory_is_looked_at_again_and_in_a_burst_at_once() {
    let burst = "timeline:
  hold: {at: 0s, do: delay, by: 1h, who: {interface: n6}}
  many: {at: 4500ms, who: phone-1, do: ping, every: 1us, times: 100000}";
    let yaml = PING.replace("timeline:", burst);
    let most = 5 << 20;
    let budget = Budget {
        memory: Some(most),
        ..Budget::default()
    };
    let results = [1, 1000].map(|slice| within(&yaml, budget, slice));
    assert_eq!(results[0].2, Err(ReachedLimit::MemoryOctets(most)));
    let is_same = results[0] == results[1];
    assert!(is_same, "the slices matter");
    assert!(results[0].1 < Time::ZERO.after(Duration::from_millis(4600)));
    assert_eq!(within(PING, budget, 1000).2, Ok(()));
}

#[test]
fn time_is_up_when_it_has_passed() {
    let second = Duration::from_secs(1);
    let budget = Budget {
        time: Some(second),
        ..Budget::default()
    };
    let meter = Meter::new(budget);
    assert_eq!(meter.after(Duration::from_nanos(999_999_999)), None);
    assert_eq!(meter.after(second), Some(ReachedLimit::Seconds(second)));
    assert_eq!(Meter::new(Budget::default()).after(Duration::MAX), None);
}
