//! What a phone may use in one slice, in the whole network (TS 23.501 §5.15.13).

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use rusty_core_ue as ue;

/// Two data sessions with 3.2 Mbit/s each for the phone, of which it may use 4 in the slice. After 10 s, it goes to the
/// other gNB.
const NETWORK: &str = r#"format: 2
seed: 1
network: {plmn: 999-70, slices: ["1", "2"], pcf: {}}
radio: {environment: urban_macro, handover: {offset: 15}}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 300, y: 0}}
contracts:
  capped: {slice_rate: {"1": {downlink: 4Mbps}}}
phones: {}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000101
    gnbs: [west, east]
    area: {from: {x: 150, y: 0}, to: {x: 150, y: 0}}
    contract: capped
    open_session_after: 100ms
    traffic:
      a: {every: 100ms, downlink: {packets: 40, octets: 1000}}
      b: {session: 2, every: 100ms, downlink: {packets: 40, octets: 1000}}
timeline:
  start: {at: 1s, who: g, do: register}
  second: {at: 2s, who: g, do: open_session, session: 2}
  go: {at: 10s, who: g, do: hand_over, to: west}
capture: {interfaces: []}
stop: {at: 30s}
"#;

#[derive(Default)]
struct Log {
    /// The octets that the phone got in the seconds 6 to 9, and 15 to 28.
    got: BTreeMap<bool, u64>,
    /// Which gNBs dropped something.
    dropped: BTreeSet<NodeId>,
    paths: Vec<gnb::HandoverPath>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let second = event.time.as_nanos() / 1_000_000_000;
        match &event.kind {
            EventKind::Reported(Event::Phone(ue::Event::TrafficReceived { amount, .. }))
                if (6..10).contains(&second) || (15..29).contains(&second) =>
            {
                *self.got.entry(second > 10).or_default() += amount.octets;
            }
            EventKind::Reported(Event::Gnb(gnb::Event::AboveRate { rate, slice, .. })) => {
                assert_eq!(slice.unwrap().sst(), 1);
                assert_eq!(*rate, gnb::Rate::Slice);
                self.dropped.insert(event.node);
            }
            EventKind::Reported(Event::Gnb(gnb::Event::HandoverRequested { path, .. })) => {
                self.paths.push(*path);
            }
            _ => {}
        }
    }
}

fn run(yaml: &str) -> Log {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log::default();
    let end = Time::from_nanos(30_000_000_000);
    simulation.sim.run_until(end, &mut log);
    log
}

#[test]
fn both_gnbs_keep_a_phone_to_the_rate_of_its_slice() {
    let without_xn = NETWORK.replace("position: {x: 0, y: 0}", "position: {x: 0, y: 0}, xn: []");
    for (yaml, path) in [
        (NETWORK, gnb::HandoverPath::Xn),
        (&without_xn, gnb::HandoverPath::N2),
    ] {
        let log = run(yaml);
        assert_eq!(log.paths, [path]);
        assert_eq!(log.dropped.len(), 2);
        for (after, seconds) in [(false, 4), (true, 14)] {
            // Four megabits are 500,000 octets. What was not used before is used up by then.
            let each_second = log.got[&after] / seconds;
            assert!((490_000..=510_000).contains(&each_second), "{each_second}");
        }
    }
}

#[test]
fn without_a_rate_of_the_slice_everything_arrives() {
    let log = run(&NETWORK.replace("{slice_rate: {\"1\": {downlink: 4Mbps}}}", "{}"));
    assert_eq!(log.dropped, BTreeSet::new());
    assert_eq!(log.got[&true], 14 * 800_000);
}
