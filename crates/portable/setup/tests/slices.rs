//! Phones that ask for slices, through the whole core, against `scenarios/slices.yaml` and
//! `scenarios/slice-outages.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_amf as amf;
use rusty_core_codec::nas::SliceRefusal::{self, NotInArea, NotInNetwork};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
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

/// A slice goes away in the first area just when the gNB of the second one is back. That does not
/// concern the phones there, whichever message about all areas is late or lost.
#[test]
fn a_change_elsewhere_takes_nothing_from_phones_at_a_new_gnb() {
    let to_nssf = "{interface: sbi, from: amf, to: nssf}";
    let to_amf = "{interface: sbi, from: nssf, to: amf}";
    let mut cases = vec![
        (
            "4500ms",
            format!("at: 3s, do: delay, by: 300ms, who: {to_nssf}"),
        ),
        (
            "4500ms",
            format!("at: 3s, do: delay, by: 300ms, who: {to_amf}"),
        ),
        (
            "3900ms",
            format!("at: 3800ms, for: 150ms, do: delay, by: 1s, who: {to_amf}"),
        ),
    ];
    for who in [to_nssf, to_amf] {
        let first = format!("at: 3s, do: drop, who: {who}, count: 1");
        let others = (1..4).map(|skip| format!("{first}, skip: {skip}"));
        cases.extend(others.map(|lost| ("4500ms", lost)));
        cases.push(("4500ms", first));
    }
    for (away, fault) in cases {
        let yaml = format!(
            "format: 2
seed: 1
network:
  plmn: 999-70
  slices: [\"1\", \"2\", \"3\"]
  nssf: {{}}
gnbs:
  gnb-1: {{id: 000001/24, tracking_area: \"000001\"}}
  gnb-2: {{id: 000002/24, tracking_area: \"000002\"}}
phones: {{}}
groups:
  far:
    count: 2
    first_supi: imsi-999700000000101
    gnbs: [gnb-2]
    requested_slices: [\"1\", \"2\"]
timeline:
  cut: {{at: 3s, who: gnb-2, do: disconnect}}
  fault: {{{fault}}}
  far: {{at: 4100ms, who: far, do: register}}
  away: {{at: {away}, who: nssf, do: withdraw_slice, slice: \"3\", tracking_areas: [\"000001\"]}}
capture: {{interfaces: [], export_keys: false}}
stop: {{at: 12s}}
"
        );
        let (log, ..) = run(&yaml);
        assert_eq!((log.registered, log.rejected), (2, 0), "{fault}");
        assert!(log.changes.is_empty(), "{fault}");
    }
}

/// A slice is away only in the first area. The phone moves to the second one without Xn, and asks there
/// only for the slices that it may ask for.
#[test]
fn a_phone_that_moves_gets_the_slice_that_was_away_before() {
    let yaml = r#"format: 2
seed: 1
network: {plmn: 999-70, slices: ["1", "2", "3", "4"], nssf: {}}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, xn: []}
  east: {id: 000002/24, tracking_area: "000002", position: {x: 1000, y: 0}, xn: []}
phones: {}
groups:
  w:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    requested_slices: ["1", "2", "3", "4"]
    open_session_after: 500ms
    points: [{x: 50, y: 20}, {x: 950, y: 20}]
    mobility: {model: path, speed: 200km/h}
timeline:
  join: {at: 1s, who: w, do: register}
  away: {at: 4s, who: nssf, do: withdraw_slice, slice: "2", tracking_areas: ["000001"]}
  east: {at: 19s, who: nssf, do: withdraw_slice, slice: "4", tracking_areas: ["000002"]}
capture: {interfaces: [], export_keys: false}
stop: {at: 20s}
"#;
    let (log, names, _) = run(yaml);
    let told = log.changes[&names["w-1"]].last().unwrap();
    assert_eq!(told, &["1", "2", "3"], "all except the last one to go");
}

/// All slices that the phone wants are away in the first area, so it has only its default one. It gives
/// that up again in the second area, whatever it asked for on its way.
#[test]
fn a_phone_that_moves_gives_up_the_default_slice_that_it_got_instead() {
    let yaml = r#"format: 2
seed: 1
network: {plmn: 999-70, slices: ["1", "2", "3"], nssf: {}}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, xn: []}
  east: {id: 000002/24, tracking_area: "000002", position: {x: 1000, y: 0}, xn: []}
phones: {}
groups:
  w:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    requested_slices: ["2", "3"]
    open_session_after: 500ms
    points: [{x: 50, y: 20}, {x: 950, y: 20}]
    mobility: {model: path, speed: 200km/h}
timeline:
  join: {at: 1s, who: w, do: register}
  two: {at: 4s, who: nssf, do: withdraw_slice, slice: "2", tracking_areas: ["000001"]}
  three: {at: 5s, who: nssf, do: withdraw_slice, slice: "3", tracking_areas: ["000001"]}
  again: {at: 6s, who: w, do: open_session, session: 2}
capture: {interfaces: [], export_keys: false}
stop: {at: 24s}
"#;
    assert_eq!(allowed_at_the_end(yaml), ["2", "3"]);
}

/// The phone gets its own slice in the first of two updates in a row, after a handover over Xn. Its
/// session in the default slice ends although the release comes to the AMF during the second one.
#[test]
fn a_session_in_a_lost_slice_ends_between_two_updates() {
    let yaml = r#"format: 2
seed: 1
network: {plmn: 999-70, slices: ["1", "2"], nssf: {}}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: "000002", position: {x: 1000, y: 0}}
phones: {}
groups:
  w:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    requested_slices: ["2"]
    open_session_after: 500ms
    points: [{x: 50, y: 20}, {x: 950, y: 20}]
    mobility: {model: path, speed: 200km/h}
timeline:
  away: {at: 0s, who: nssf, do: withdraw_slice, slice: "2", tracking_areas: ["000001"]}
  join: {at: 1s, who: w, do: register}
capture: {interfaces: [], export_keys: false}
stop: {at: 14s}
"#;
    let (log, names, _) = run(yaml);
    assert!(log.lost_sessions.contains(&names["w-1"]));
    assert_eq!(allowed_at_the_end(yaml), ["2"]);
}

/// The phone may not ask for the slice that is away when it registers anew, and gets it back later. If
/// all that it says comes twice, the AMF authenticates it again on the way.
#[test]
fn a_phone_that_registers_anew_while_a_slice_is_away_gets_it_back() {
    let once = r#"format: 2
seed: 1
network: {plmn: 999-70, slices: ["1", "2", "3"], nssf: {}}
gnbs:
  west: {id: 000001/24, tracking_area: "000001"}
phones:
  w-1: {supi: imsi-999700000000001, gnb: west, requested_slices: ["2", "3"]}
timeline:
  join: {at: 1s, who: w-1, do: register}
  away: {at: 4s, for: 6s, who: nssf, do: withdraw_slice, slice: "2"}
  again: {at: 6s, who: w-1, do: register}
capture: {interfaces: [], export_keys: false}
stop: {at: 20s}
"#;
    let fault = "\n  copies: {at: 6s, for: 1ms, who: {interface: radio, from: w-1}, do: duplicate}\ncapture:";
    let twice = once.replace("\ncapture:", fault);
    for yaml in [once, &twice] {
        assert_eq!(allowed_at_the_end(yaml), ["2", "3"]);
    }
}

/// What the phone wants meanwhile waits for its next update, which comes after 12 minutes. Otherwise it would
/// register anew while the slice is away, and never come back (#1291).
#[test]
fn a_phone_that_wants_something_while_its_only_slice_is_away_comes_back() {
    const SCENARIO: &str = r#"format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"], nssf: {}}
gnbs: {west: {id: 000001/24, tracking_area: "000001"}}
phones:
  w-1: {supi: imsi-999700000000001, gnb: west, requested_slices: ["1"], open_session_after: 1s}
timeline:
  join: {at: 1s, who: w-1, do: register}
  away: {at: 10s, for: 2s, who: nssf, do: withdraw_slice, slice: "1"}
  wish: {at: 11s, who: w-1, do: ping}
  later: {at: 13s, who: w-1, do: ping}
capture: {interfaces: [], export_keys: false}
stop: {at: 800s}
"#;
    let traffic = "open_session_after: 1s, traffic: {data: {every: 5s, uplink: {packets: 1, octets: 200}}}}\ntimeline";
    for (from, to, sessions) in [
        ("do: ping", "do: ping", 1),
        (
            "do: ping}\n  later",
            "do: open_session, session: 2}\n  later",
            2,
        ),
        ("do: ping}\n  later", "do: close_session}\n  later", 0),
        ("open_session_after: 1s}\ntimeline", traffic, 1),
    ] {
        let yaml = SCENARIO.replace(from, to);
        assert_eq!(at_the_end(&yaml), (true, sessions), "{to}");
        assert_eq!(allowed_at_the_end(&yaml), ["1"], "{to}");
    }
}

/// It tries again every 12 minutes, also if it registers for the first time while the slice is away, if the
/// rejection of its update is lost, or if the slice is full when it is back (#1296).
#[test]
fn a_phone_comes_back_after_a_long_outage_of_its_only_slice() {
    const SCENARIO: &str = r#"format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"], nssf: {}}
gnbs: {west: {id: 000001/24, tracking_area: "000001"}}
phones:
  other: {supi: imsi-999700000000002, gnb: west, requested_slices: ["1"]}
  w-1: {supi: imsi-999700000000001, gnb: west, requested_slices: ["1"], open_session_after: 1s}
timeline:
  join: {at: 1s, who: w-1, do: register}
  away: {at: 10s, for: 15min, who: nssf, do: withdraw_slice, slice: "1"}
capture: {interfaces: [], export_keys: false}
stop: {at: 27min}
"#;
    let lose = "  lose: {at: 10s, for: 1ms, who: {interface: n2, to: west}, do: drop, skip: 2, count: 1}\n  wish: {at: 11s, who: w-1, do: ping}\ncapture:";
    let full = "nssf: {}, nsacf: {slices: {\"1\": {phones: 1}}}}\ngnbs";
    let other = "  come: {at: 16min, who: other, do: register}\n  go: {at: 26min, who: other, do: deregister}\ncapture:";
    for changes in [
        vec![],
        vec![("for: 15min", "for: 2h"), ("at: 27min", "at: 133min")],
        vec![("join: {at: 1s", "join: {at: 11s")],
        vec![("capture:", lose)],
        vec![
            ("nssf: {}}\ngnbs", full),
            ("capture:", other),
            ("at: 27min", "at: 28min"),
        ],
    ] {
        let mut yaml = SCENARIO.to_owned();
        for (from, to) in &changes {
            assert!(yaml.contains(from), "{from}");
            yaml = yaml.replace(from, to);
        }
        assert_eq!(at_the_end(&yaml), (true, 1), "{changes:?}");
    }
}

/// Whether the phone `w-1` is registered at the end, and how many data sessions it has.
fn at_the_end(yaml: &str) -> (bool, usize) {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut ());
    let phone = simulation.names.iter().find(|(_, name)| *name == "w-1");
    let Some(AnyNode::Phone(phone)) = simulation.sim.node(*phone.unwrap().0) else {
        panic!("no phone");
    };
    (phone.is_registered(), phone.data_sessions().count())
}

/// The slices of the only phone at the end, as the AMF knows them.
fn allowed_at_the_end(yaml: &str) -> Vec<String> {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut ());
    let amf = simulation.names.iter().find(|(_, name)| *name == "amf");
    let Some(AnyNode::Amf(amf)) = simulation.sim.node(*amf.unwrap().0) else {
        panic!("no AMF");
    };
    let registration = amf.registration("imsi-999700000000001".parse().unwrap());
    let slices = &registration.unwrap().allowed_slices;
    slices.iter().map(ToString::to_string).collect()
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
