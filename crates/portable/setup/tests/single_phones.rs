//! Phones with names of their own and a place, through the whole core.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::OpenScenario;
use rusty_core_setup::{AnyNode, Change, Event, Message, Simulation, Timer};
use rusty_core_ue as ue;

const EXAMPLE: &str = include_str!("../../../../scenarios/single-phones.yaml");

#[derive(Default)]
struct Log {
    changes: Vec<Change>,
    /// How often each phone said where it is.
    measured: BTreeMap<NodeId, u32>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Reported(Event::Changed(change)) => self.changes.push(change.clone()),
            EventKind::Reported(Event::Phone(ue::Event::Measured { .. })) => {
                *self.measured.entry(event.node).or_default() += 1;
            }
            _ => {}
        }
    }
}

/// A recording says that they were added as phones, also if they have a place as those of a group do.
#[test]
fn phones_with_a_place_can_join_a_run() {
    let open = OpenScenario::parse(EXAMPLE).unwrap();
    let end = Time::ZERO.after(open.scenario().stop.at);
    let mut simulation = Simulation::new(&open.scenario()).unwrap();
    simulation.remember();
    let mut log = Log::default();
    let now = Duration::from_secs(20);
    simulation.sim.run_until(Time::ZERO.after(now), &mut log);
    let piece = "
phones:
  zoe: {supi: imsi-999700000000011, gnbs: [west, east], position: {x: 100, y: 0}, open_session_after: 1s}
  lift: {supi: imsi-999700000000012, gnb: west}
  ben: {supi: imsi-999700000000013, gnbs: [west, east], area: {from: {x: 0, y: 0}, to: {x: 50, y: 50}}}
groups:
  guests: {count: 2, first_supi: imsi-999700000000021, gnbs: [west]}
timeline:
  come: {at: 1s, who: [zoe, lift, ben, guests], do: register}
";
    let added = open.add(piece, now).unwrap();
    simulation.change(&added, &mut log).unwrap();
    simulation.sim.run_until(end, &mut log);

    let [change] = &log.changes[..] else {
        panic!("{:?}", log.changes);
    };
    assert_eq!(change.phones, ["ben", "lift", "zoe"]);
    assert_eq!(change.groups, ["guests"]);
    assert_eq!(change.steps, ["come"]);

    // Those with a place say where they are, until the end.
    let measured = log.measured.iter();
    let measured: BTreeMap<_, _> = measured
        .map(|(node, times)| (simulation.names[node].as_str(), *times))
        .collect();
    let names: Vec<_> = measured.keys().copied().collect();
    assert_eq!(names, ["anna", "ben", "bus", "zoe"]);
    assert!(measured["zoe"] > 400, "{measured:?}");
    assert_eq!(simulation.outcome().1, [""; 0]);
}
