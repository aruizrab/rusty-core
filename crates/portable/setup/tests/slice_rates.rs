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
    /// In which slices.
    slices: BTreeSet<u8>,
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
                self.slices.insert(slice.unwrap().sst());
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
        assert_eq!(log.slices, BTreeSet::from([1]));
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

/// The slice that the phone wants is away when it registers, and there are as many rates as a gNB takes.
#[test]
fn a_slice_that_comes_later_has_its_rate_too() {
    let slices: Vec<_> = (1..=8).map(|it| format!("\"{it}\"")).collect();
    let rates: Vec<_> = (slices.iter().map(|it| format!("{it}: {{downlink: 1Mbps}}"))).collect();
    let log = run(&format!(
        r#"format: 2
seed: 1
network: {{plmn: 999-70, slices: [{}], nssf: {{}}}}
gnbs: {{west: {{id: 000001/24, tracking_area: "000001"}}}}
contracts:
  c: {{slice_rate: {{{}}}}}
phones: {{}}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west]
    requested_slices: ["8"]
    contract: c
    traffic: {{x: {{every: 100ms, downlink: {{packets: 50, octets: 1000}}}}}}
timeline:
  away: {{at: 0s, for: 10s, who: nssf, do: withdraw_slice, slice: "8"}}
  start: {{at: 1s, who: g, do: register}}
  open: {{at: 11s, who: g, do: open_session}}
capture: {{interfaces: []}}
stop: {{at: 30s}}
"#,
        slices.join(", "),
        rates.join(", ")
    ));
    assert_eq!(log.slices, BTreeSet::from([8]));
    // One megabit is 125,000 octets.
    let each_second = log.got[&true] / 14;
    assert!((122_000..=128_000).contains(&each_second), "{each_second}");
}

/// A phone with two gNBs, and a flow with 2 Mbit/s in each of its two data sessions. It may use 3 in the slice.
const TWO_AT_ONCE: &str = r#"format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"], pcf: {}}
radio: {environment: urban_macro, handover: {offset: 15, hysteresis: 15}, second_gnb: {automatic: false}}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 600, y: 0}, channel: 650000}
contracts:
  c:
    slice_rate: {"1": {uplink: 3Mbps, downlink: 3Mbps}}
    flows:
      low: {streams: [x], five_qi: 2, guaranteed: &two {uplink: 2Mbps, downlink: 2Mbps}, highest: *two, admission_priority: 9}
      high: {streams: [y], five_qi: 2, guaranteed: *two, highest: *two, admission_priority: 2}
phones: {}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    two_gnbs: 100%
    area: {from: {x: 250, y: 20}, to: {x: 250, y: 20}}
    contract: c
    open_session_after: 500ms
    traffic:
      x: {every: 100ms, uplink: {packets: 50, octets: 1000}, downlink: {packets: 50, octets: 1000}}
      y: {every: 100ms, session: 2, uplink: {packets: 50, octets: 1000}, downlink: {packets: 50, octets: 1000}}
timeline:
  start: {at: 1s, who: g, do: register}
  more: {at: 3s, who: g, do: add_second_gnb, to: east}
  second: {at: 6s, who: g, do: open_session, session: 2}
capture: {interfaces: []}
stop: {at: 30s}
"#;

/// What gNBs say about guaranteed rates, and what the phone gets in the seconds 20 to 28 from each data session.
#[derive(Default)]
struct Guarantees {
    lines: Vec<String>,
    got: BTreeMap<u8, u64>,
}

impl Observer<AnyNode> for Guarantees {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let second = event.time.as_nanos() / 1_000_000_000;
        let EventKind::Reported(reported) = &event.kind else {
            return;
        };
        let (what, full, importance) = match reported {
            Event::Phone(ue::Event::TrafficReceived {
                session, amount, ..
            }) => {
                if (20..29).contains(&second) {
                    *self.got.entry(session.get()).or_default() += amount.octets;
                }
                return;
            }
            Event::Gnb(gnb::Event::RateNotKept {
                full, importance, ..
            }) => ("not kept", Some(*full), importance),
            Event::Gnb(gnb::Event::RateKeptAgain { importance, .. }) => ("kept", None, importance),
            Event::Gnb(gnb::Event::FlowRefused {
                full, importance, ..
            }) => ("refused", Some(*full), importance),
            Event::Gnb(gnb::Event::FlowEnded {
                full, importance, ..
            }) => ("ended", Some(*full), importance),
            _ => return,
        };
        let full = full.map_or_default(|full| format!(" {full:?}"));
        let importance = importance.get();
        (self.lines).push(format!("{second} {importance} {what}{full}"));
    }
}

fn guarantees(yaml: &str, steps: &str) -> Guarantees {
    let yaml = yaml.replace("capture:", &format!("{steps}capture:"));
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Guarantees::default();
    let end = Time::from_nanos(30_000_000_000);
    simulation.sim.run_until(end, &mut log);
    log
}

#[test]
fn a_session_that_comes_back_from_the_second_gnb_counts_again() {
    let back = "  less: {at: 11s, who: g, do: release_second_gnb}\n";
    let lost = "  less: {at: 11s, who: east, do: restart}\n";
    let small = "  less: {at: 11s, who: east, do: change_limits, downlink: 100kbps}\n";
    for step in [back, lost, small] {
        let log = guarantees(TWO_AT_ONCE, step);
        let first = log.lines.iter().find(|line| line.contains("SliceRate"));
        assert!(
            first.unwrap().ends_with(" 9 not kept SliceRate"),
            "{step} {:?}",
            log.lines
        );
        // The more important flow has its 2 Mbit/s, which are 250,000 octets, and the other one the rest.
        for (session, wanted) in [(2, 250_000), (1, 125_000)] {
            let each_second = log.got[&session] / 9;
            assert!(
                (wanted * 97 / 100..=wanted * 103 / 100).contains(&each_second),
                "{step} {session}: {each_second}"
            );
        }
    }
    // There, it does not count.
    let again = format!("{back}  again: {{at: 20s, who: g, do: add_second_gnb, to: east}}\n");
    let log = guarantees(TWO_AT_ONCE, &again);
    assert_eq!(log.lines, ["11 9 not kept SliceRate", "20 9 kept"]);
}

/// Nobody asks the first gNB while the session is at the second one.
#[test]
fn a_rate_that_was_raised_at_the_second_gnb_counts_at_the_first_one() {
    let steps = "  up: {at: 7s, who: pcf, do: change_policy, flows: {low: {streams: [x], five_qi: 2, \
                 guaranteed: {uplink: 4Mbps, downlink: 4Mbps}, highest: {uplink: 4Mbps, downlink: 4Mbps}, admission_priority: 9}}}\n  \
                 less: {at: 11s, who: g, do: release_second_gnb}\n";
    let of_second = ["  second: {", "      y: {", "      high: {"];
    let lines = TWO_AT_ONCE.lines();
    let lines = lines.filter(|line| !of_second.iter().any(|start| line.starts_with(start)));
    let alone: Vec<_> = lines.map(|line| format!("{line}\n")).collect();
    let log = guarantees(&alone.concat(), steps);
    assert_eq!(log.lines, ["11 9 not kept SliceRate"]);
    let each_second = log.got[&1] / 9;
    assert!((363_000..=387_000).contains(&each_second), "{each_second}");
}

/// The data session with it comes second.
#[test]
fn the_most_important_flow_gets_in_first_after_a_handover() {
    let go = "  go: {at: 11s, who: g, do: hand_over, to: east}\n";
    let without_xn =
        TWO_AT_ONCE.replace("position: {x: 0, y: 0}", "position: {x: 0, y: 0}, xn: []");
    let without_xn = without_xn.replace("    two_gnbs: 100%\n", "");
    let no_second = |yaml: &str| {
        yaml.replace(
            "  more: {at: 3s, who: g, do: add_second_gnb, to: east}\n",
            "",
        )
    };
    let in_cell = no_second(TWO_AT_ONCE)
        .replace(
            "    slice_rate: {\"1\": {uplink: 3Mbps, downlink: 3Mbps}}\n",
            "",
        )
        .replace(
            "channel: 650000",
            "channel: 650000, limits: {cell: {downlink: 3Mbps}}",
        );
    let in_cell_without_xn = in_cell
        .replace("position: {x: 0, y: 0}", "position: {x: 0, y: 0}, xn: []")
        .replace("    two_gnbs: 100%\n", "");
    for (yaml, full) in [
        (TWO_AT_ONCE, "SliceRate"),
        (&no_second(&without_xn), "SliceRate"),
        (&in_cell, "Cell"),
        (&in_cell_without_xn, "Cell"),
    ] {
        let log = guarantees(yaml, go);
        let last = log.lines.last().map(String::as_str);
        assert_eq!(
            last,
            Some(&*format!("11 9 refused {full}")),
            "{:?}",
            log.lines
        );
    }
}

/// The second gNB has room for one of them.
#[test]
fn the_session_with_the_most_important_flow_goes_to_the_second_gnb() {
    let yaml = TWO_AT_ONCE
        .replace(
            "    slice_rate: {\"1\": {uplink: 3Mbps, downlink: 3Mbps}}\n",
            "",
        )
        .replace(
            "channel: 650000",
            "channel: 650000, limits: {cell: {downlink: 3Mbps}}",
        );
    let yaml = yaml.replace("more: {at: 3s", "more: {at: 8s");
    let log = guarantees(&yaml, "");
    assert_eq!(log.lines, ["8 9 refused Cell"]);
}

/// Nothing can be full there, so the more important flow changes nothing.
#[test]
fn sessions_keep_their_order_in_a_handover_without_limits() {
    let yaml = TWO_AT_ONCE
        .replace(
            "    slice_rate: {\"1\": {uplink: 3Mbps, downlink: 3Mbps}}\n",
            "",
        )
        .replace(
            "  more: {at: 3s, who: g, do: add_second_gnb, to: east}\n",
            "",
        )
        .replace("    two_gnbs: 100%\n", "")
        .replace(
            "capture:",
            "  go: {at: 11s, who: g, do: hand_over, to: east}\ncapture:",
        );
    let without_xn = yaml.replace("position: {x: 0, y: 0}", "position: {x: 0, y: 0}, xn: []");
    for yaml in [yaml, without_xn] {
        let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
        let mut simulation = Simulation::new(&scenario).unwrap();
        let end = Time::from_nanos(20_000_000_000);
        simulation.sim.run_until(end, &mut Guarantees::default());
        let id = |wanted: &str| {
            let mut names = simulation.names.iter();
            *names.find(|(_, name)| *name == wanted).unwrap().0
        };
        let Some(AnyNode::Gnb(east)) = simulation.sim.node(id("east")) else {
            panic!("east is no gNB")
        };
        let sessions = east.data_sessions(id("g-1"));
        let tunnels: Vec<_> = sessions.map(|(_, session)| session.downlink).collect();
        assert_eq!(tunnels.len(), 2);
        assert!(tunnels.is_sorted(), "{tunnels:?}");
    }
}
