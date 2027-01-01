//! Phones and gNBs that come and go by themselves, with a real network.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_node::{EventId, EventKind, FaultEffect, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::BTreeMap;

const TOWN: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs:
  mast: {id: 000001/24, tracking_area: "000001"}
gnb_groups:
  street: {count: 200, first_id: 000101/24, tracking_area: "000001"}
phones: {}
groups:
  homes: {count: 200, first_supi: imsi-999700000100001, gnbs: [mast], open_session_after: 1s}
  shops: {count: 200, first_supi: imsi-999700000200001, gnbs: [street], open_session_after: 1s}
capture: {interfaces: []}
stop: {at: 2h}
timeline:
"#;

fn ready(steps: &str) -> Simulation {
    let yaml = format!("{TOWN}{steps}");
    Simulation::new(&Scenario::parse(&yaml).unwrap_or_else(|error| panic!("{yaml}{error:?}")))
        .unwrap()
}

/// What happened to gNBs.
#[derive(Default)]
struct Log {
    /// Those that failed and have not started since, with the event.
    failed: BTreeMap<NodeId, EventId>,
    /// How many failed, were switched off, started after a failure and started otherwise.
    counts: [u32; 4],
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let EventKind::Fault { effect, .. } = &event.kind else {
            return;
        };
        let what = match effect {
            FaultEffect::Failed => {
                self.failed.insert(event.node, event.id);
                0
            }
            FaultEffect::SwitchedOff => 1,
            FaultEffect::Started => {
                if let Some(failure) = self.failed.remove(&event.node) {
                    // So it has the label of the failure.
                    assert_eq!(event.cause, Some(failure));
                    2
                } else {
                    3
                }
            }
            _ => return,
        };
        self.counts[what] += 1;
    }
}

fn gnbs_on(simulation: &Simulation) -> usize {
    let nodes = simulation.sim.nodes();
    nodes
        .filter(|(id, node)| matches!(node, AnyNode::Gnb(_)) && !simulation.sim.is_off(*id))
        .count()
}

fn registered(simulation: &Simulation) -> usize {
    let nodes = simulation.sim.nodes();
    nodes
        .filter(|(_, node)| matches!(node, AnyNode::Phone(phone) if phone.is_registered()))
        .count()
}

fn at(minutes: u64) -> Time {
    Time::ZERO.after(Duration::from_mins(minutes))
}

#[test]
fn gnbs_come_and_go_around_their_average() {
    let mut simulation = ready(
        "  cells: {at: 0s, who: street, do: keep_online, average: 140, stay: 20min, abrupt: \"50%\"}
  fewer: {at: 1h, who: street, do: keep_online, average: \"30%\", stay: 10min, ramp: 20min}
",
    );
    let mut log = Log::default();
    // Those that are not there from the start on have not failed.
    let start = Time::ZERO.after(Duration::from_millis(1));
    simulation.sim.run_until(start, &mut log);
    assert_eq!(log.counts[0], 0, "nothing fails as the run starts");
    for (minutes, expected) in [
        (1, 140),
        (20, 140),
        (40, 140),
        (60, 140),
        (70, 100),
        (80, 60),
        (119, 60),
    ] {
        simulation.sim.run_until(at(minutes), &mut log);
        // The mast is always on. Four standard deviations are at most 28.
        let found = gnbs_on(&simulation) - 1;
        assert!(
            found.abs_diff(expected) <= 28,
            "{found} after {minutes} min"
        );
    }
    let [failed, switched_off, repaired, started] = log.counts;
    assert!(
        failed > 100 && switched_off > 100 && repaired > 50 && started > 50,
        "{:?}",
        log.counts
    );
    simulation.sim.run_until(at(120), &mut log);
    assert_eq!(simulation.wrong_steps(), [""; 0]);
    assert!(simulation.has_interference());
}

/// Those with an average go on next to those who follow a timeline, and the core has all who are there.
#[test]
fn phones_with_an_average_go_with_others() {
    let mut simulation = ready(
        "  life: {at: 0s, who: homes, do: keep_online, average: \"50%\", stay: 10min, abrupt: \"20%\"}
  open: {at: 30min, who: shops, do: register, over: 10min}
",
    );
    for (minutes, expected) in [(1, 100), (29, 100), (50, 300), (90, 300)] {
        simulation.sim.run_until(at(minutes), &mut ());
        let found = registered(&simulation);
        assert!(
            found.abs_diff(expected) <= 29,
            "{found} after {minutes} min"
        );
    }
    simulation.sim.run_until(at(120), &mut ());
    assert_eq!(simulation.outcome().1, [""; 0]);
    let expected = simulation.expected();
    // Nobody checks those of whom chance decides whether they are there.
    assert_eq!(expected.registered.len(), 200);
    assert!(!simulation.has_interference());
}

/// Everything comes from the seed.
#[test]
fn a_saved_run_goes_on_the_same_way() {
    let steps = "  life: {at: 0s, who: homes, do: keep_online, average: {from: \"20%\", to: \"80%\"}, stay: 5min}
  cells: {at: 0s, who: street, do: keep_online, average: \"50%\", stay: 5min, abrupt: \"50%\"}
";
    let state = |parts: &[u64]| {
        let mut simulation = ready(steps);
        for &minutes in parts {
            simulation.sim.run_until(at(minutes), &mut ());
        }
        (
            registered(&simulation),
            gnbs_on(&simulation),
            serde_json::to_string(&simulation.sim).unwrap(),
        )
    };
    assert_eq!(state(&[30]), state(&[7, 13, 30]));
}
