//! Phones that misbehave cannot crash the core, do not make it believe anything, and do no harm
//! to honest ones.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{fmt::Write, time::Duration};

use rusty_core_amf as amf;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};

const HONEST: [&str; 2] = ["honest-1", "honest-2"];
const VILLAIN: &str = "villain";

/// Two honest phones register at one second, use a data session, leave and come back. Another
/// one at the gNB of the first does what `steps` say, each with its time in milliseconds.
fn scenario(seed: u64, steps: &[(u32, &str)]) -> Scenario {
    let mut all = Vec::new();
    for phone in HONEST {
        for (at, action) in [
            (1000, "register"),
            (3000, "open_session"),
            (5000, "ping"),
            (9000, "deregister"),
            (12_000, "register"),
            (14_000, "open_session"),
            (18_000, "ping"),
        ] {
            all.push((at, phone, action));
        }
    }
    all.extend(steps.iter().map(|(at, action)| (*at, VILLAIN, *action)));
    all.sort_by_key(|(at, ..)| *at);
    let mut timeline = String::new();
    for (number, (at, phone, action)) in (100..).zip(all) {
        let who = format!("who: {phone}");
        writeln!(timeline, "  s{number}: {{at: {at}ms, {who}, do: {action}}}").unwrap();
    }
    let yaml = format!(
        "format: 2
seed: {seed}
network: {{plmn: 999-70, slices: [\"1\"]}}
gnbs:
  gnb-1: {{id: 000001/24, tracking_area: \"000001\"}}
  gnb-2: {{id: 000002/24, tracking_area: \"000001\"}}
phones:
  honest-1: {{supi: imsi-999700000000001, gnb: gnb-1}}
  honest-2: {{supi: imsi-999700000000002, gnb: gnb-2}}
  villain: {{supi: imsi-999700000000003, gnb: gnb-1}}
timeline:
{timeline}
capture: {{interfaces: []}}
stop: {{at: 60s}}
"
    );
    Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?} in\n{yaml}"))
}

/// What the AMF reports, and when.
#[derive(Default)]
struct Reports(Vec<(Time, amf::Event)>);

impl Observer<AnyNode> for Reports {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Amf(report)) = event.kind {
            self.0.push((event.time, report.clone()));
        }
    }
}

fn run(scenario: &Scenario) -> (Simulation, Reports) {
    let mut simulation = Simulation::new(scenario).unwrap();
    let mut reports = Reports::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut reports);
    (simulation, reports)
}

fn node<'a>(simulation: &'a Simulation, name: &str) -> &'a AnyNode {
    let mut names = simulation.names.iter();
    let (id, _) = names.find(|(_, other)| *other == name).unwrap();
    let id: NodeId = *id;
    simulation.sim.node(id).unwrap()
}

/// Whether the phone is registered, how many data sessions it has, and how many of its pings
/// were answered.
fn state(simulation: &Simulation, name: &str) -> (bool, usize, u64) {
    let AnyNode::Phone(phone) = node(simulation, name) else {
        panic!("{name} is no phone")
    };
    let sessions = phone.data_sessions().count();
    (phone.is_registered(), sessions, phone.answered_pings())
}

/// Runs with several seeds, and expects that honest phones get everything, that the core and
/// the gNBs forget every connection that is gone, and that the villain is served once it
/// behaves.
fn does_no_harm(steps: &[(u32, &str)]) {
    let after = [
        (40_000, "register"),
        (40_001, "open_session"),
        (43_000, "ping"),
    ];
    let steps = [steps, &after].concat();
    for seed in 0..4 {
        let (simulation, _) = run(&scenario(seed, &steps));
        for phone in HONEST {
            assert_eq!(state(&simulation, phone), (true, 1, 2), "seed {seed}");
        }
        assert_eq!(state(&simulation, VILLAIN), (true, 1, 1), "seed {seed}");
        let AnyNode::Amf(amf) = node(&simulation, "amf") else {
            panic!("no AMF")
        };
        assert_eq!(amf.connected_phones(), 3, "seed {seed}");
        for (gnb, phones) in [("gnb-1", 2), ("gnb-2", 1)] {
            let AnyNode::Gnb(gnb) = node(&simulation, gnb) else {
                panic!("no gNB")
            };
            assert_eq!(gnb.known_phones(), phones, "seed {seed}");
        }
    }
}

/// Before the villain registers, right after that, and with a data session.
fn does_no_harm_at_any_time(misbehavior: &str) {
    does_no_harm(&[(500, misbehavior)]);
    does_no_harm(&[(900, "register"), (900, misbehavior)]);
    does_no_harm(&[
        (900, "register"),
        (2000, "open_session"),
        (2900, misbehavior),
    ]);
}

#[test]
fn replayed_messages_do_no_harm() {
    does_no_harm_at_any_time("replay, times: 1000, every: 20ms");
}

#[test]
fn a_flood_does_no_harm() {
    does_no_harm_at_any_time("flood, times: 2000, every: 10ms");
}

#[test]
fn malformed_messages_do_no_harm() {
    does_no_harm_at_any_time("malformed, times: 2000, every: 10ms");
}

#[test]
fn wrong_keys_do_no_harm() {
    does_no_harm_at_any_time("wrong_keys, times: 1000, every: 20ms");
}

#[test]
fn claims_to_come_from_another_gnb_do_no_harm() {
    does_no_harm_at_any_time("take_over, times: 1000, every: 20ms");
}

/// The answers to its last messages must not end its new registration, also if it sends them at
/// the very moment when it has to register, or if another command comes first.
#[test]
fn a_phone_that_is_interrupted_is_served() {
    for misbehavior in ["replay", "flood", "malformed", "wrong_keys", "take_over"] {
        let endless = format!("{misbehavior}, times: 10000, every: 20ms");
        does_no_harm(&[
            (900, "register"),
            (2000, "open_session"),
            (35_000, &endless),
        ]);
        let last = format!("{misbehavior}, times: 251, every: 20ms");
        does_no_harm(&[(900, "register"), (35_000, &last)]);
        for first in ["deregister", "switch_off", "register"] {
            let start = [(900, "register"), (2000, "open_session")];
            does_no_harm(&[&start[..], &[(35_000, &endless), (40_000, first)]].concat());
        }
    }
}

/// The answer to a ping can get lost if the phone misbehaves at the same moment, so nobody
/// counts on it. A ping before that is counted.
#[test]
fn an_answer_that_misbehavior_can_lose_is_not_expected() {
    let start = [(900, "register"), (2000, "open_session"), (3000, "ping")];
    let mut lost = 0;
    for misbehavior in ["replay", "flood", "malformed", "wrong_keys", "take_over"] {
        let misbehavior = format!("{misbehavior}, times: 5, every: 1ms");
        for later in [false, true] {
            let at = 5000 + u32::from(later);
            let steps = [&start[..], &[(5000, "ping"), (at, &misbehavior)]].concat();
            for seed in 0..10 {
                let (simulation, _) = run(&scenario(seed, &steps));
                let mut names = simulation.names.iter();
                let (villain, _) = names.find(|(_, name)| *name == VILLAIN).unwrap();
                let is_counted = !simulation.expected().uncounted_pings.contains(villain);
                assert_eq!(is_counted, later, "seed {seed}: {misbehavior}");
                let (.., answers) = state(&simulation, VILLAIN);
                if is_counted {
                    assert_eq!(simulation.expected().answered_pings[villain], 2);
                    assert_eq!(answers, 2, "seed {seed}: {misbehavior}");
                } else {
                    lost += 2 - answers;
                }
                for phone in HONEST {
                    assert_eq!(state(&simulation, phone), (true, 1, 2), "seed {seed}");
                }
            }
        }
    }
    assert!(lost > 0);
}

/// None of these messages proves anything, so the AMF neither takes one for a phone that comes
/// back nor lets a phone leave.
#[test]
fn the_core_believes_neither_replays_nor_wrong_keys() {
    // The phone has sent a request to leave before, which it can replay.
    let start = [
        (900, "register"),
        (2000, "deregister"),
        (2500, "register"),
        (3000, "open_session"),
    ];
    // Also on new connections.
    let without_connection = [(900, "register"), (2000, "deregister")];
    let from = Time::ZERO.after(Duration::from_secs(20));
    for misbehavior in [
        "replay, times: 1000, every: 20ms",
        "wrong_keys, times: 1000, every: 20ms",
    ] {
        for start in [&start[..], &without_connection] {
            let steps = [start, &[(20_000, misbehavior)]].concat();
            for seed in 0..4 {
                let (simulation, reports) = run(&scenario(seed, &steps));
                let mut late = reports.0.iter().filter(|(time, _)| *time >= from);
                let believed = late.find(|(_, report)| {
                    matches!(
                        report,
                        amf::Event::Recognized(_) | amf::Event::Deregistered { .. }
                    )
                });
                assert_eq!(believed, None, "seed {seed}: {misbehavior}");
                if misbehavior.starts_with("wrong_keys") && start.len() == 4 {
                    // Its real connection goes on, because nobody says that it should not.
                    assert_eq!(state(&simulation, VILLAIN), (true, 1, 0), "seed {seed}");
                }
            }
        }
    }
}
