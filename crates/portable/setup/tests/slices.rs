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

/// What the phones were told, and how many registrations worked.
#[derive(Default)]
struct Log {
    /// The slices that each phone was refused last.
    refused: BTreeMap<NodeId, Vec<(String, SliceRefusal)>>,
    /// The slices that each registered phone got instead of those that it had, one after the
    /// other.
    changes: BTreeMap<NodeId, Vec<Vec<String>>>,
    /// The phones whose data session the network released.
    lost_sessions: BTreeSet<NodeId>,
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
            EventKind::Reported(Event::Phone(ue::Event::SlicesChanged(allowed))) => {
                let allowed = allowed.iter().map(ToString::to_string).collect();
                self.changes.entry(event.node).or_default().push(allowed);
            }
            EventKind::Reported(Event::Phone(ue::Event::SessionClosed {
                reason: ue::SessionEnd::Released(_),
                ..
            })) => {
                self.lost_sessions.insert(event.node);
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

/// The slices that a phone was refused last, and those that it got while it was registered.
type Told = (&'static [&'static str], &'static [&'static [&'static str]]);

/// What the phones were told, their names, how many the run expects to be registered at the end,
/// and of how many it expects nothing.
fn run(yaml: &str) -> (Log, BTreeMap<String, NodeId>, [usize; 2]) {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    let names = simulation.names.iter();
    let names = names.map(|(node, name)| (name.clone(), *node)).collect();
    let expected = simulation.expected();
    let expected = [&expected.registered, &expected.unpredictable];
    (log, names, expected.map(BTreeSet::len))
}

/// Phones register one second after the other, in turns in both areas. Slice 2 is away from 3
/// to 7 seconds, and slice 3 in the second area.
#[test]
fn phones_follow_the_slices_that_go_away_and_come_back() {
    let (log, names, expectations) = run(OUTAGES);
    assert_eq!((log.registered, log.rejected), (10, 0));
    let expected: [(&str, Told); 10] = [
        ("tablets-1", (&["2"], &[&["1", "3"], &["1", "2", "3"]])),
        ("tablets-2", (&["3"], &[&["1"], &["1", "2"]])),
        ("tablets-3", (&["2"], &[&["1", "2", "3"]])),
        ("tablets-4", (&["3"], &[&["1", "2"]])),
        ("tablets-5", (&["2"], &[&["1", "2", "3"]])),
        ("tablets-6", (&["3"], &[&["1", "2"]])),
        ("tablets-7", (&[], &[])),
        ("tablets-8", (&["3"], &[])),
        ("meters-1", (&["2"], &[&["3"], &["2", "3"]])),
        ("meters-2", (&["2"], &[&["3"], &["2", "3"]])),
    ];
    for (name, (refused, changes)) in expected {
        let node = names[name];
        let told = log.refused.get(&node).cloned().unwrap_or_default();
        let refused: Vec<_> = (refused.iter())
            .map(|slice| (slice.to_string(), NotInArea))
            .collect();
        assert_eq!(told, refused, "{name}");
        let got = log.changes.get(&node).cloned().unwrap_or_default();
        assert_eq!(got, changes, "{name}");
    }
    // Their data sessions were in slice 2, and those of the others in slice 1.
    let lost = ["meters-1", "meters-2"].map(|name| names[name]);
    assert_eq!(log.lost_sessions, lost.into());
    // Nobody can say how it ends for these two.
    assert_eq!(expectations, [8, 2]);
}

/// The operator's decisions outlive the program.
#[test]
fn slices_stay_away_when_the_nssf_restarts() {
    let crash = "timeline:\n  crash: {at: 3500ms, do: restart, who: nssf}";
    let (log, ..) = run(&OUTAGES.replacen("timeline:", crash, 1));
    let (undisturbed, ..) = run(OUTAGES);
    assert_eq!(log.refused, undisturbed.refused);
    assert_eq!(log.registered, undisturbed.registered);
}

/// The AMF and the NSSF lose the first messages about all areas, in one direction or the other. The
/// phones learn a little later what they would have learned, and have the same slices at the end.
#[test]
fn a_lost_report_or_answer_is_made_up_for() {
    let final_slices = |log: &Log| -> BTreeMap<NodeId, Vec<String>> {
        let last = |told: &Vec<Vec<String>>| told.last().unwrap().clone();
        let changes = log.changes.iter();
        changes.map(|(phone, told)| (*phone, last(told))).collect()
    };
    let (undisturbed, ..) = run(OUTAGES);
    for (from, to) in [("amf", "nssf"), ("nssf", "amf")] {
        for count in 1..=4 {
            let lost = format!(
                "timeline:\n  lost: {{at: 0s, for: 900ms, do: drop, who: {{interface: sbi, from: \
                 {from}, to: {to}}}, count: {count}}}"
            );
            let (log, ..) = run(&OUTAGES.replacen("timeline:", &lost, 1));
            assert_eq!((log.registered, log.rejected), (10, 0), "{from}, {count}");
            assert_eq!(
                final_slices(&log),
                final_slices(&undisturbed),
                "{from}, {count}"
            );
            assert_eq!(log.lost_sessions, undisturbed.lost_sessions);
        }
    }
}

/// Those that register while their only slice is away stay outside. Those that have it register
/// again, and are rejected. Nobody expected more.
#[test]
fn a_phone_whose_slices_are_all_away_is_not_registered() {
    let yaml = OUTAGES.replace("requested_slices: [\"1\", \"2\", \"3\"]", "slice: \"2\"");
    let (log, names, expectations) = run(&yaml);
    assert_eq!((log.registered, log.rejected), (6, 6));
    assert_eq!(expectations, [0, 10]);
    let none: Vec<Vec<String>> = vec![vec![]];
    for name in ["tablets-1", "tablets-2"] {
        assert_eq!(log.changes[&names[name]], none, "{name}");
    }
}

/// Data sessions go to the default slice if the phone gets it, or else to the lowest one.
#[test]
fn a_run_expects_nothing_if_the_slice_of_the_sessions_goes_away() {
    let requested = "requested_slices: [\"1\", \"2\", \"3\"]";
    let only_there = "slice: \"3\", tracking_areas: [\"000002\"]";
    for (asks_for, also_away, is_certain) in [
        ("[\"2\"]", "\"3\"", false),
        ("[\"1\", \"2\"]", "\"3\"", true),
        ("[\"1\", \"2\"]", "\"1\"", false),
        ("[\"3\"]", "\"1\"", true),
        ("[\"3\", \"2\"]", "\"1\"", false),
    ] {
        let yaml = (OUTAGES.replace(requested, &format!("requested_slices: {asks_for}")))
            .replace(only_there, &format!("slice: {also_away}"));
        let (log, _, expectations) = run(&yaml);
        let expected = if is_certain { [8, 2] } else { [0, 10] };
        assert_eq!(expectations, expected, "{asks_for}, {also_away}");
        assert!(
            log.registered == 10 || !is_certain,
            "{asks_for}, {also_away}"
        );
    }
}

#[test]
fn an_nssf_that_withdraws_nothing_changes_nothing_for_phones() {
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
