//! A run that has limits is the same run, up to where it goes beyond one of them.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_dataset::ReachedLimit;
use rusty_core_node::{Observer, RunEvent, Time};
use rusty_core_playback::{Budget, Meter, Playback, Until, advance_within};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer, memory};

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

/// It ends with the very step in which there is too much, also if an interval that is measured ends at the
/// same moment.
#[test]
fn a_run_is_beyond_a_limit_by_one_step_at_most() {
    let yaml = TRAFFIC.replace("  export_keys: true\n", "  measure_every: 100ms\n");
    assert_ne!(yaml, TRAFFIC);
    let (mut events, mut waiting) = (vec![0], vec![0]);
    let mut run = Playback::new(&yaml).unwrap();
    let mut log = Log::default();
    while !run.has_ended() {
        run.advance(Until::Steps(1), 1, &mut log);
        events.push(log.0.len() as u64);
        waiting.push(run.simulation().sim.waiting());
    }
    let all = *events.last().unwrap();
    // Also if only what comes last is too much.
    for most in (1..all).step_by(701).chain([all - 1]) {
        let budget = Budget {
            events: Some(most),
            ..Budget::default()
        };
        let (cut, _, ended) = within(&yaml, budget, 1000);
        assert_eq!(ended, Err(ReachedLimit::Events(most)));
        let expected = events.iter().find(|count| **count > most);
        assert_eq!(Some(&(cut.0.len() as u64)), expected, "at most {most}");
    }

    let highest = *waiting.iter().max().unwrap();
    for (most, expected) in [
        (highest, Ok(())),
        (highest - 1, Err(ReachedLimit::Waiting(highest as u64 - 1))),
    ] {
        let budget = Budget {
            waiting: Some(most),
            ..Budget::default()
        };
        assert_eq!(within(&yaml, budget, 1000).2, expected);
    }
}

/// The phone asks for so much that counting it would take forever, and nothing can end the run meanwhile.
#[test]
fn an_order_for_years_of_traffic_does_not_take_forever() {
    let yaml = "
format: 2
seed: 5
network: {plmn: 999-70, slices: ['1']}
gnbs: {gnb: {id: 000001/24, tracking_area: '000001'}}
phones: {}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb]
    open_session_after: 1s
    traffic: {a: {every: {each_time: {from: 1ms, to: 2ms}}, downlink: {size: 1kB}}}
timeline: {start: {at: 1s, who: g, do: register}}
capture: {interfaces: []}
stop: {at: 5000000h}";
    let budget = Budget {
        events: Some(10_000),
        ..Budget::default()
    };
    let (_, now, ended) = within(yaml, budget, 1000);
    assert_eq!(ended, Err(ReachedLimit::Events(10_000)));
    let seconds = now.since(Time::ZERO).as_secs();
    assert!((3..60).contains(&seconds), "{seconds}");
}

#[test]
fn memory_is_looked_at_now_and_then() {
    let (run, _) = start(PING);
    let own = memory(&run.sim);
    let budget = Budget {
        memory: Some(own + 5),
        ..Budget::default()
    };
    let beyond = Some(ReachedLimit::MemoryOctets(own + 5));
    // What somebody keeps besides the run counts too, and as much as the limit is fine.
    assert_eq!(Meter::new(budget).after_step(&run.sim, 0, 6), beyond);
    let mut meter = Meter::new(budget);
    let mut looks = (0..3000).filter(|step| {
        let kept = if *step == 0 { 5 } else { 6 };
        meter.after_step(&run.sim, 0, kept) == beyond
    });
    assert_eq!(looks.next(), Some(1000));
    assert_eq!(looks.next(), Some(2000));
}

/// It looks at the memory only now and then, but not later than when much more waits.
#[test]
fn other_memory_counts_at_once_and_only_as_told_last() {
    let (run, _) = start(PING);
    let most = memory(&run.sim) + 5;
    let mut meter = Meter::new(Budget {
        memory: Some(most),
        ..Budget::default()
    });
    assert_eq!(meter.after_step(&run.sim, 0, 0), None);
    meter.count_besides(6);
    let beyond = Some(ReachedLimit::MemoryOctets(most));
    assert_eq!(meter.after_step(&run.sim, 0, 0), beyond);
    meter.count_besides(5);
    assert_eq!(meter.after_step(&run.sim, 0, 0), None);
}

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
