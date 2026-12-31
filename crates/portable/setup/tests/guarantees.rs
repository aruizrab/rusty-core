//! Which flows with a guaranteed rate a cell takes, in the network of `scenarios/emergency-crews.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::{BTreeMap, BTreeSet};

use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_smf as smf;
use rusty_core_types::Supi;

const EXAMPLE: &str = include_str!("../../../../scenarios/emergency-crews.yaml");

#[derive(Default)]
struct Log {
    names: BTreeMap<NodeId, String>,
    /// What the gNB did, with the second and the phone.
    refused: Vec<(u64, String)>,
    ended: Vec<(u64, String)>,
    /// Whose guaranteed rate the gNB no longer keeps, or keeps again.
    news: Vec<(u64, String, bool)>,
    /// How many of these the SMF heard of.
    heard: usize,
    /// The phones that have the flow after the SMF.
    with_flow: BTreeSet<Supi>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let second = event.time.as_nanos() / 1_000_000_000;
        match &event.kind {
            EventKind::Reported(Event::Gnb(gnb::Event::FlowRefused { phone, .. })) => {
                let phone = self.names[&phone.unwrap()].clone();
                self.refused.push((second, phone));
            }
            EventKind::Reported(Event::Gnb(gnb::Event::FlowEnded { phone, .. })) => {
                self.ended.push((second, self.names[phone].clone()));
            }
            EventKind::Reported(Event::Smf(
                smf::Event::DataSessionOpened { supi, flows, .. }
                | smf::Event::DataSessionChanged { supi, flows, .. },
            )) => {
                if flows.is_empty() {
                    self.with_flow.remove(supi);
                } else {
                    self.with_flow.insert(*supi);
                }
            }
            EventKind::Reported(Event::Gnb(gnb::Event::RateNotKept { phone, .. })) => {
                self.news.push((second, self.names[phone].clone(), false));
            }
            EventKind::Reported(Event::Gnb(gnb::Event::RateKeptAgain { phone, .. })) => {
                self.news.push((second, self.names[phone].clone(), true));
            }
            EventKind::Reported(Event::Smf(smf::Event::GuaranteeChanged { .. })) => self.heard += 1,
            _ => {}
        }
    }
}

fn run(yaml: &str) -> Log {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log {
        names: (simulation.names.iter())
            .map(|(node, name)| (*node, name.clone()))
            .collect(),
        ..Log::default()
    };
    let end = Time::from_nanos(20_000_000_000);
    simulation.sim.run_until(end, &mut log);
    log
}

fn phones(numbers: &[(u64, &str)]) -> Vec<(u64, String)> {
    let numbers = numbers.iter();
    numbers
        .map(|(second, name)| (*second, (*name).to_owned()))
        .collect()
}

#[test]
fn the_lowest_number_gets_in_first() {
    let log = run(EXAMPLE);
    let refused = phones(&[(1, "residents-7"), (1, "residents-8")]);
    assert_eq!(log.refused, refused);
    let ended = phones(&[
        (10, "residents-6"),
        (10, "residents-5"),
        (10, "residents-4"),
    ]);
    assert_eq!(log.ended, ended);
    // The SMF knows who still has a flow: three residents and all rescuers.
    let known: Vec<_> = log.with_flow.iter().map(ToString::to_string).collect();
    let expected =
        [1_u64, 2, 3, 1001, 1002, 1003].map(|it| format!("imsi-{}", 999_700_000_000_000 + it));
    assert_eq!(known, expected);
}

/// A flow can say it instead of its contract, and nobody loses anything to one that is alike.
#[test]
fn a_flow_can_have_its_own_priority() {
    let own = EXAMPLE.replace(
        "        five_qi: 2 #",
        "        admission_priority: 10\n        five_qi: 2 #",
    );
    assert_ne!(own, EXAMPLE);
    let log = run(&own);
    assert_eq!(log.ended, []);
    assert_eq!(log.refused.len(), 5);
}

/// From 1 s on, the cell carries as much as three of them need.
#[test]
fn a_step_changes_how_much_a_cell_guarantees() {
    let step = "timeline:\n  fog: {at: 1s, for: 11s, who: valley, do: change_limits, uplink: 5Mbps, phones: 100}\n";
    let log = run(&EXAMPLE.replace("timeline:\n", step));
    // Three got in before, and nobody loses that to the fog.
    let refused = [(1, "residents-4"), (1, "residents-5"), (1, "residents-6")];
    assert_eq!(log.refused[..3], phones(&refused));
    let ended: Vec<_> = log.ended.iter().map(|(second, _)| *second).collect();
    assert_eq!(ended, [10, 10, 10]);
}

/// Six residents have 1500 kbit/s each in a cell of 10 Mbit/s. A flow that cannot get more keeps what it had.
#[test]
fn a_step_that_asks_for_too_much_takes_nothing_away() {
    let raised = |megabits: &str| {
        let rate = format!("{{uplink: {megabits}, downlink: {megabits}}}");
        let step = format!(
            "timeline:\n  more: {{at: 5s, for: 3s, who: pcf, do: change_policy, flows: {{video: {{streams: [video], \
             five_qi: 2, guaranteed: {rate}, highest: {rate}}}}}}}\n"
        );
        let yaml = EXAMPLE.replace("timeline:\n", &step);
        let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
        let mut simulation = Simulation::new(&scenario).unwrap();
        let mut flows = Rates::default();
        let end = Time::from_nanos(7_000_000_000);
        simulation.sim.run_until(end, &mut flows);
        let mut kilobits: Vec<_> = flows.0.into_values().collect();
        kilobits.sort_unstable();
        kilobits
    };
    assert_eq!(raised("3Mbps"), [0, 0, 1500, 1500, 1500, 1500, 1500, 1500]);
    assert_eq!(raised("2Mbps"), [0, 0, 1500, 1500, 1500, 1500, 2000, 2000]);
    assert_eq!(raised("1Mbps"), [1000; 8]);
}

/// The guaranteed rate of each phone after the SMF, in kilobits up.
#[derive(Default)]
struct Rates(BTreeMap<Supi, u64>);

impl Observer<AnyNode> for Rates {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Smf(
            smf::Event::DataSessionOpened { supi, flows, .. }
            | smf::Event::DataSessionChanged { supi, flows, .. },
        )) = &event.kind
        {
            let rates = flows.first().and_then(|flow| flow.rates);
            let kilobits = rates.map_or(0, |rates| rates.guaranteed_uplink.get() / 1000);
            self.0.insert(*supi, kilobits);
        }
    }
}

/// The gNB says whose rate it cannot keep for a while (TS 23.501 §5.7.2.4).
#[test]
fn a_smaller_cell_does_not_keep_every_rate() {
    let step =
        "timeline:\n  fog: {at: 5s, for: 3s, who: valley, do: change_limits, uplink: 7Mbps}\n";
    let log = run(&EXAMPLE.replace("timeline:\n", step));
    let news = [(5, false), (8, true)].map(|(second, is_kept)| {
        ["residents-5", "residents-6"].map(|name| (second, name.to_owned(), is_kept))
    });
    assert_eq!(log.news, news.concat());
    assert_eq!(log.heard, 4);
    // Everybody keeps the flow until the rescuers come.
    assert!(log.ended.iter().all(|(second, _)| *second == 10));
}
