//! Phones that ask for slices, through the whole core, against `scenarios/slices.yaml` and
//! `scenarios/slice-outages.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::{BTreeMap, BTreeSet};

use rusty_core_amf as amf;
use rusty_core_codec::nas::SliceRefusal::{self, NotInArea, NotInNetwork};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_ue as ue;

const EXAMPLE: &str = include_str!("../../../../scenarios/slices.yaml");
const OUTAGES: &str = include_str!("../../../../scenarios/slice-outages.yaml");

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

/// The slices that each phone of a group was refused, of how many phones the run
/// expects that they are registered at the end, and of how many it expects nothing.
fn run(yaml: &str) -> (Log, Vec<Vec<String>>, [usize; 2]) {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    let phones = (1..=8).map(|number| {
        let name = format!("tablets-{number}");
        let mut names = simulation.names.iter();
        let (node, _) = names.find(|(_, it)| **it == name).unwrap();
        let refused = log.refused.remove(node).unwrap_or_default();
        assert!(refused.iter().all(|(_, reason)| *reason == NotInArea));
        refused.into_iter().map(|(slice, _)| slice).collect()
    });
    let refused = phones.collect();
    let expected = [&simulation.registered_at_end, &simulation.unpredictable];
    (log, refused, expected.map(BTreeSet::len))
}

/// Phones register one second after the other, in turns in both areas. Slice 2 is away from 3
/// to 7 seconds, and slice 3 in the second area.
#[test]
fn phones_do_not_get_slices_that_are_away() {
    let (log, refused, expectations) = run(OUTAGES);
    assert_eq!((log.registered, log.rejected), (8, 0));
    let expected: [&[&str]; 8] = [
        &[],
        &["3"],
        &["2"],
        &["2", "3"],
        &["2"],
        &["2", "3"],
        &[],
        &["3"],
    ];
    assert_eq!(refused, expected);
    assert_eq!(expectations, [8, 0]);
}

/// The operator's decisions outlive the program.
#[test]
fn slices_stay_away_when_the_nssf_restarts() {
    let crash = "faults:\n  crash: {at: 3500ms, do: restart, node: nssf}\n";
    let (log, refused, _) = run(&format!("{OUTAGES}{crash}"));
    let (undisturbed, expected, _) = run(OUTAGES);
    assert_eq!(refused, expected);
    assert_eq!(log.registered, undisturbed.registered);
}

/// Those that register while their only slice is away stay outside, and nobody expected more.
#[test]
fn a_phone_whose_slices_are_all_away_is_not_registered() {
    let yaml = OUTAGES.replace("requested_slices: [\"1\", \"2\", \"3\"]", "slice: \"2\"");
    let (log, _, expectations) = run(&yaml);
    assert_eq!((log.registered, log.rejected), (4, 4));
    assert_eq!(expectations, [0, 8]);
}

/// A phone gets no slice that it does not ask for, except its default.
#[test]
fn only_the_slices_of_a_phone_count() {
    let requested = "requested_slices: [\"1\", \"2\", \"3\"]";
    let everywhere = "{slice: \"3\", from: 0s, tracking_areas: [\"000002\"]}";
    for (asks_for, also_away, is_certain) in [
        ("[\"2\"]", "\"3\"", true),
        ("[\"2\", \"3\"]", "\"3\"", true),
        ("[\"2\"]", "\"1\"", false),
        ("[\"1\", \"2\"]", "\"1\"", false),
        ("[\"3\"]", "\"1\"", true),
    ] {
        let yaml = (OUTAGES.replace(requested, &format!("requested_slices: {asks_for}")))
            .replace(everywhere, &format!("{{slice: {also_away}, from: 0s}}"));
        let (log, _, expectations) = run(&yaml);
        let expected = if is_certain { [8, 0] } else { [0, 8] };
        assert_eq!(expectations, expected, "{asks_for}, {also_away}");
        assert!(
            log.registered == 8 || !is_certain,
            "{asks_for}, {also_away}"
        );
    }
}

#[test]
fn an_nssf_without_outages_changes_nothing_for_phones() {
    let with = EXAMPLE.replace("  security:", "  nssf: {}\n  security:");
    let logs = [EXAMPLE, &with].map(|yaml| {
        let scenario = Scenario::parse(yaml).unwrap();
        let mut sim = Simulation::new(&scenario).unwrap().sim;
        let mut log = Log::default();
        sim.run_until(Time::ZERO.after(scenario.stop.at), &mut log);
        (log.refused, log.registered, log.rejected)
    });
    assert_eq!(logs[0], logs[1]);
}
