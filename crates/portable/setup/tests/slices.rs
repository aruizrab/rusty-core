//! Phones that ask for slices, through the whole core, against `scenarios/slices.yaml`.

use std::collections::BTreeMap;

use rusty_core_amf as amf;
use rusty_core_codec::nas::SliceRefusal::{self, NotInNetwork};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_ue as ue;

const EXAMPLE: &str = include_str!("../../../../scenarios/slices.yaml");

/// The slices that each phone was refused, and how many registrations worked.
#[derive(Default)]
struct Log {
    refused: BTreeMap<NodeId, Vec<(String, SliceRefusal)>>,
    registered: usize,
    rejected: usize,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Reported(Event::Phone(ue::Event::SlicesRefused(slices))) => {
                let slices = slices.iter();
                let slices = slices.map(|refused| (refused.slice.to_string(), refused.reason));
                self.refused.insert(event.node, slices.collect());
            }
            EventKind::Reported(Event::Phone(ue::Event::Registered { .. })) => self.registered += 1,
            EventKind::Reported(Event::Amf(amf::Event::NotRegistered { .. })) => self.rejected += 1,
            _ => {}
        }
    }
}

#[test]
fn phones_learn_which_slices_they_may_not_use() {
    let scenario = Scenario::parse(EXAMPLE).unwrap();
    let Simulation { mut sim, names, .. } = Simulation::new(&scenario).unwrap();
    let mut log = Log::default();
    sim.run_until(Time::ZERO.after(scenario.stop.at), &mut log);
    assert_eq!((log.registered, log.rejected), (9, 0));
    let expected: [(&str, &[&str]); 3] = [
        ("cameras-1", &[]),
        ("tablets-1", &["2", "7"]),
        ("meters-1", &["2"]),
    ];
    for (phone, slices) in expected {
        let (node, _) = names.iter().find(|(_, name)| *name == phone).unwrap();
        let refused = log.refused.remove(node).unwrap_or_default();
        let slices = slices.iter().map(|slice| (slice.to_string(), NotInNetwork));
        assert_eq!(refused, slices.collect::<Vec<_>>(), "{phone}");
    }
}
