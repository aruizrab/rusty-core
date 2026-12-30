//! gNBs that send weaker for a while, and phones that are too far away.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_node::{EventKind, FaultEffect, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_ue as ue;

/// One phone stays 100 m from the gNB in the west, and may use both.
const TWO: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 400, y: 0}}
phones: {}
groups:
  one: {count: 1, first_supi: imsi-999700000000001, gnbs: GNBS, area: {from: {x: 100, y: 0}, to: {x: 100, y: 0}}, open_session_after: 1s}
capture: {interfaces: []}
stop: {at: 60s}
timeline:
  join: {at: 1s, who: one, do: register}
"#;

/// What the phone reports, and the levels of its gNB in hundredths of dBm. Times are in milliseconds.
#[derive(Default)]
struct Log {
    names: BTreeMap<NodeId, String>,
    said: Vec<(u128, &'static str)>,
    levels: BTreeMap<u128, (String, i32)>,
    /// How each gNB was told to change.
    changes: Vec<(u128, u16, Duration)>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let at = event.time.since(Time::ZERO).as_millis();
        let said = match &event.kind {
            EventKind::Fault {
                effect: FaultEffect::Weakened { by, over },
                ..
            } => return self.changes.push((at, *by, *over)),
            EventKind::Reported(Event::Phone(event)) => match event {
                ue::Event::Measured { gnb, rsrp, .. } => {
                    let level = (self.names[gnb].clone(), rsrp.hundredths());
                    self.levels.insert(at, level);
                    return;
                }
                ue::Event::Registered { .. } => "registered",
                ue::Event::HandedOver { .. } => "handed over",
                ue::Event::RadioLinkFailed { .. } => "link failed",
                ue::Event::NoCell => "no cell",
                ue::Event::CellFound { .. } => "cell found",
                ue::Event::PingAnswered { .. } => "answered",
                _ => return,
            },
            _ => return,
        };
        self.said.push((at, said));
    }
}

impl Log {
    /// How much weaker the gNB of the phone is than at two seconds.
    fn weaker(&self, at: u128) -> i32 {
        let (first, usual) = &self.levels[&2000];
        let (gnb, level) = &self.levels[&at];
        assert_eq!(gnb, first);
        usual - level
    }
}

/// Runs until the end. What the steps expect has to be true then.
fn run(gnbs: &str, steps: &[&str]) -> (Simulation, Log) {
    let steps = steps.join("\n  ");
    run_all(&format!("{}  {steps}\n", TWO.replacen("GNBS", gnbs, 1)))
}

fn run_all(yaml: &str) -> (Simulation, Log) {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    assert_eq!(simulation.outcome().1, [""; 0], "{yaml}");
    assert_eq!(simulation.wrong_steps(), [""; 0], "{yaml}");
    (simulation, log)
}

fn gnb_of_phone(simulation: &Simulation) -> &str {
    let mut phones = simulation.sim.nodes().filter_map(|(_, node)| match node {
        AnyNode::Phone(phone) => Some(phone.gnb()),
        _ => None,
    });
    &simulation.names[&phones.next().unwrap()]
}

#[test]
fn a_phone_goes_to_another_gnb_and_back() {
    let steps = ["ice: {at: 10s, for: 20s, who: west, do: weaken, by: 60}"];
    let (simulation, log) = run("[west, east]", &steps);
    let expected = [
        (1000, "registered"),
        // After 320 ms, at the next measurement.
        (10_400, "handed over"),
        (30_400, "handed over"),
    ];
    assert_eq!(log.said, expected);
    assert_eq!(gnb_of_phone(&simulation), "west");
    let at_once = Duration::ZERO;
    let changes = [(10_000, 6000, at_once), (30_000, 0, at_once)];
    assert_eq!(log.changes, changes);
}

#[test]
fn a_phone_without_another_gnb_waits() {
    let steps = [
        "ice: {at: 10s, for: 20s, who: west, do: weaken, by: 80}",
        "ping: {at: 20s, who: one, do: ping}",
    ];
    let (_, log) = run("[west]", &steps);
    let expected = [
        (1000, "registered"),
        (11_000, "link failed"),
        (11_000, "no cell"),
        (30_000, "cell found"),
        (30_000, "answered"),
    ];
    assert_eq!(log.said, expected);
}

/// The phone notices it only after a while, and uses its connection until then.
#[test]
fn a_short_dip_does_no_harm() {
    let steps = ["ice: {at: 10s, for: 900ms, who: west, do: weaken, by: 80}"];
    let (_, log) = run("[west]", &steps);
    assert_eq!(log.said, [(1000, "registered")]);
}

#[test]
fn a_gnb_gets_weaker_little_by_little() {
    let steps = ["ice: {at: 10s, for: 20s, who: west, do: weaken, by: 20, ramp: 4s}"];
    let (_, log) = run("[west]", &steps);
    let found = [
        9800, 10_000, 11_000, 13_000, 14_000, 29_800, 31_000, 33_000, 34_000, 50_000,
    ];
    let found = found.map(|at| log.weaker(at));
    assert_eq!(found, [0, 0, 500, 1500, 2000, 2000, 1500, 500, 0, 0]);
}

/// It goes on from the level that the gNB has by then, and the end of the older step does nothing.
#[test]
fn the_newest_step_counts() {
    let steps = [
        "a: {at: 10s, for: 5s, who: west, do: weaken, by: 20, ramp: 4s}",
        "b: {at: 12s, who: west, do: weaken, by: 30, ramp: 2s}",
        "c: {at: 40s, who: west, do: weaken, by: 0}",
    ];
    let (_, log) = run("[west]", &steps);
    let found = [12_000, 13_000, 14_000, 20_000, 39_800, 40_000, 59_800];
    let found = found.map(|at| log.weaker(at));
    assert_eq!(found, [1000, 2000, 3000, 3000, 3000, 0, 0]);
}

#[test]
fn a_restart_does_not_repair_an_antenna() {
    let steps = [
        "ice: {at: 10s, who: west, do: weaken, by: 10}",
        "again: {at: 20s, for: 5s, who: west, do: fail}",
    ];
    let (_, log) = run("[west]", &steps);
    assert_eq!([19_800, 50_000].map(|at| log.weaker(at)), [1000; 2]);
}

/// The seed draws a new number for each round.
#[test]
fn rounds_differ() {
    let steps =
        ["ice: {at: 10s, for: 2s, who: west, do: weaken, by: {from: 5, to: 15}, every: 10s}"];
    let (_, log) = run("[west]", &steps);
    let drawn = log
        .changes
        .iter()
        .map(|(_, by, _)| *by)
        .filter(|by| *by > 0);
    let mut drawn: Vec<_> = drawn.collect();
    assert_eq!(drawn.len(), 5);
    assert!(drawn.iter().all(|by| (500..1500).contains(by)), "{drawn:?}");
    drawn.sort_unstable();
    drawn.dedup();
    assert_eq!(drawn.len(), 5);
}

/// It registers as soon as it gets there.
#[test]
fn a_phone_that_is_too_far_away_has_no_network() {
    let yaml = TWO.replacen("GNBS", "[west]", 1).replacen(
        "{x: 100, y: 0}, to: {x: 100, y: 0}",
        "{x: 50000, y: 0}, to: {x: 50000, y: 0}",
        1,
    );
    let (_, log) = run_all(&yaml);
    assert_eq!(log.said, [(1000, "no cell")]);
    let steps = "  home: {at: 20s, who: one, do: move, to: {x: 100, y: 0}, speed: 500km/h}\n";
    let yaml = yaml.replacen("50000", "3000", 2);
    let (_, log) = run_all(&format!("{yaml}{steps}"));
    let said = log.said.iter().map(|(_, said)| *said);
    assert_eq!(
        said.collect::<Vec<_>>(),
        ["no cell", "cell found", "registered"]
    );
    // With a lower limit, it is there from the start.
    let yaml = yaml.replacen(
        "{environment: urban_macro}",
        "{environment: urban_macro, lowest_level: -140}",
        1,
    );
    let yaml = yaml.replacen("3000", "1000", 2);
    let (_, log) = run_all(&yaml);
    assert_eq!(log.said, [(1000, "registered")]);
}
