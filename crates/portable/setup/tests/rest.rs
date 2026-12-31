//! Phones that rest while the core takes them for connected, through the whole core (TS 23.501
//! §5.3.3.2.5, TS 38.300 §9.2.2).

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_amf as amf;
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::PduSessionId;
use rusty_core_ue as ue;

/// Five sensors that say and get something every ten seconds.
const SENSORS: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"], report_rests: true}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001", rest_after: 2s, inactivity_timer: 1min}
phones: {}
groups:
  sensors:
    count: 5
    first_supi: imsi-999700000001001
    gnbs: [gnb-1]
    open_session_after: 100ms
    traffic: {data: {every: 10s, uplink: {size: 200B}, downlink: {size: 300B}}}
timeline:
  start: {at: 1s, who: sensors, do: register, over: 1s}
capture: {interfaces: []}
stop: {at: 1min}
"#;

/// Two buses that go from one gNB to the other and back, and rest at any occasion.
const BUSES: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, rest_after: 1s}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 800, y: 0}, rest_after: 1s}
phones: {}
groups:
  bus:
    count: 2
    first_supi: imsi-999700000001001
    gnbs: [west, east]
    open_session_after: 1s
    points: [{x: 0, y: 30}, {x: 800, y: 30}]
    mobility: {model: path, speed: 20m/s}
    traffic: {data: {every: 7s, uplink: {size: 200B}, downlink: {size: 300B}}}
timeline:
  arrive: {at: 1s, who: bus, do: register, over: 5s}
capture: {interfaces: []}
stop: {at: 3min}
"#;

/// How often something happened, by its name.
#[derive(Default)]
struct Counts(BTreeMap<&'static str, u32>);

impl Counts {
    fn of(&self, name: &str) -> u32 {
        self.0.get(name).copied().unwrap_or(0)
    }
}

impl Observer<AnyNode> for Counts {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let EventKind::Reported(event) = event.kind else {
            return;
        };
        let name = match event {
            Event::Gnb(event) => match event {
                gnb::Event::PhoneRests { .. } => "gnb rests",
                gnb::Event::PhoneResumed { .. } => "gnb resumed",
                gnb::Event::PhoneNotResumed { .. } => "gnb not resumed",
                gnb::Event::PhoneStillRests { .. } => "gnb still rests",
                gnb::Event::RestingPhoneCalled { .. } => "called",
                gnb::Event::PhoneReleased { reason, .. } => match reason {
                    gnb::ReleaseReason::NotReached => "not reached",
                    gnb::ReleaseReason::MissedRest => "missed rest",
                    _ => "released",
                },
                gnb::Event::PhonePaged { .. } => "paged",
                gnb::Event::RestingPhoneWanted { .. } => "wanted",
                gnb::Event::RestingPhoneGone { .. } => "gone",
                gnb::Event::PathSwitched { .. } => "switched",
                gnb::Event::PacketDropped(_) => "dropped",
                gnb::Event::TunnelNotEnded(_) => "not ended",
                gnb::Event::Unexpected { .. } => "unexpected at gnb",
                _ => return,
            },
            Event::Phone(event) => match event {
                ue::Event::Rests => "rests",
                ue::Event::Resumed => "resumed",
                ue::Event::NotResumed => "not resumed",
                ue::Event::Unexpected { .. } => "unexpected",
                ue::Event::PingAnswered { .. } => "answered",
                _ => return,
            },
            Event::Amf(amf::Event::Rests(_)) => "amf rests",
            Event::Amf(amf::Event::RestsNoMore(_)) => "amf resumed",
            Event::Amf(amf::Event::ServiceAccepted { .. }) => "amf served",
            _ => return,
        };
        *self.0.entry(name).or_default() += 1;
    }
}

fn start(yaml: &str) -> (Simulation, Time) {
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    let simulation = Simulation::new(&scenario).expect("a scenario that can run");
    (simulation, Time::ZERO.after(scenario.stop.at))
}

/// What happened in a run, and what is wrong at its end.
fn run(yaml: &str) -> (Counts, Vec<String>) {
    let (mut simulation, end) = start(yaml);
    let mut counts = Counts::default();
    simulation.sim.run_until(end, &mut counts);
    (counts, simulation.outcome().1)
}

fn edited(yaml: &str, from: &str, to: &str) -> String {
    let edited = yaml.replace(from, to);
    assert_ne!(edited, yaml);
    edited
}

/// Nobody but the gNB and, if it asks, the AMF notices that they rest.
#[test]
fn sensors_rest_between_their_messages() {
    let (counts, wrong) = run(SENSORS);
    assert_eq!(wrong, [""; 0]);
    // Each does so six times.
    for name in ["gnb rests", "rests", "amf rests"] {
        assert_eq!(counts.of(name), 30, "{name}");
    }
    for name in ["gnb resumed", "resumed", "amf resumed"] {
        assert_eq!(counts.of(name), 25, "{name}");
    }
    for name in ["released", "paged", "unexpected", "not resumed"] {
        assert_eq!(counts.of(name), 0, "{name}");
    }

    let (counts, wrong) = run(&edited(SENSORS, ", report_rests: true", ""));
    assert_eq!(wrong, [""; 0]);
    let [phone, amf] = ["rests", "amf rests"].map(|name| counts.of(name));
    assert_eq!((phone, amf), (30, 0));
}

/// What a host sends reaches a phone that rests.
#[test]
fn a_gnb_calls_a_phone_for_a_packet() {
    let from_host = edited(SENSORS, "uplink: {size: 200B}, ", "");
    let (counts, wrong) = run(&from_host);
    assert_eq!(wrong, [""; 0]);
    let [called, resumed, paged] = ["called", "resumed", "paged"].map(|name| counts.of(name));
    assert!(called >= 25, "{called}");
    assert_eq!((resumed, paged), (called, 0));
}

/// The phone lets the core know nothing for an hour, so only its gNB hears of it.
#[test]
fn a_gnb_hears_now_and_then_from_a_phone_that_rests() {
    let quiet = SENSORS
        .replace("every: 10s", "every: 10h")
        .replace(", inactivity_timer: 1min", "")
        .replace("stop: {at: 1min}", "stop: {at: 100min}");
    let (counts, wrong) = run(&quiet);
    assert_eq!(wrong, [""; 0]);
    let [still, reached] = ["gnb still rests", "not reached"].map(|name| counts.of(name));
    // T380 is 30 minutes.
    assert_eq!((still, reached), (3 * 5, 0));
}

/// The next gNB gets what the last one knows of it, also if the phone is in another tracking area then or a gNB
/// calls it in the cell of another one.
#[test]
fn a_phone_that_rests_comes_back_elsewhere() {
    let in_east = "000002/24, tracking_area: \"000001\"";
    let two_areas = |yaml| edited(yaml, in_east, &in_east.replace("000001", "000002"));
    let only_from_host = edited(BUSES, "uplink: {size: 200B}, ", "");
    let without_traffic = edited(BUSES, "every: 7s", "every: 3h");
    for (what, yaml) in [
        ("one area", BUSES.to_owned()),
        ("two areas", two_areas(BUSES)),
        ("only from a host", only_from_host),
        ("without traffic", two_areas(&without_traffic)),
    ] {
        let (counts, wrong) = run(&yaml);
        assert_eq!(wrong, [""; 0], "{what}");
        let [wanted, gone, switched] = ["wanted", "gone", "switched"].map(|name| counts.of(name));
        assert!(wanted >= 10, "{what}: {wanted}");
        assert_eq!(gone, wanted, "{what}");
        // Some leave while they do not rest.
        assert_eq!(switched, counts.of("released"), "{what}");
        for nothing in [
            "unexpected",
            "unexpected at gnb",
            "not resumed",
            "not reached",
            "amf served",
            "paged",
            "dropped",
            "not ended",
        ] {
            assert_eq!(counts.of(nothing), 0, "{what}: {nothing}");
        }
    }
    // It tells nobody that it went to a cell that can call it.
    let (counts, wrong) = run(&without_traffic);
    assert_eq!(wrong, [""; 0]);
    assert_eq!(["resumed", "wanted"].map(|name| counts.of(name)), [0, 0]);
}

/// Without a connection between the two, the next gNB does not know it, and it starts anew there.
#[test]
fn a_phone_starts_anew_if_nobody_can_ask_its_last_gnb() {
    let (counts, wrong) = run(&edited(BUSES, "rest_after: 1s", "rest_after: 1s, xn: []"));
    assert_eq!(wrong, [""; 0]);
    let [lost, unknown] = ["not resumed", "gnb not resumed"].map(|name| counts.of(name));
    assert!(lost >= 4, "{lost}");
    assert_eq!((lost, counts.of("wanted")), (unknown, 0));
    assert!(counts.of("resumed") > 20);
    assert_eq!(counts.of("unexpected"), 0);
}

/// The core has nothing to do when they come back.
#[test]
fn the_example_does_what_it_says() {
    let yaml = include_str!("../../../../scenarios/resting-phones.yaml");
    let (counts, wrong) = run(yaml);
    assert_eq!(wrong, [""; 0]);
    let came_back = counts.of("resumed");
    assert!(came_back >= 100, "{came_back}");
    assert_eq!(counts.of("amf resumed"), came_back);
    // The gNB calls only those to which a host sends something.
    let called = counts.of("called");
    assert!(called > 0 && called < came_back, "{called}");
    for nothing in ["amf served", "paged", "released", "not resumed"] {
        assert_eq!(counts.of(nothing), 0, "{nothing}");
    }
}

/// The command to rest is lost. The phone notices as soon as it sends something, and is not called in vain.
#[test]
fn a_phone_that_does_not_know_that_it_should_rest_connects_again() {
    let start_and_fault = "timeline:
  lost: {at: 3500ms, for: 200ms, who: {interface: radio, to: g-1}, do: drop}
  open: {at: 10s, who: g, do: STEP}";
    for step in ["open_session, session: 2", "ping"] {
        let yaml = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"], report_rests: true}
gnbs: {gnb: {id: 000001/24, tracking_area: "000001", rest_after: 2s}}
phones: {}
groups:
  g: {count: 1, first_supi: imsi-999700000000001, gnbs: [gnb], open_session_after: 500ms}
timeline:
  start: {at: 1s, who: g, do: register}
  again: {at: 12s, who: g, do: ping}
capture: {interfaces: []}
stop: {at: 20s}
"#;
        let yaml = edited(yaml, "timeline:", &start_and_fault.replace("STEP", step));
        let (mut simulation, end) = start(&yaml);
        let mut counts = Counts::default();
        let before = Time::ZERO.after(Duration::from_secs(11));
        simulation.sim.run_until(before, &mut counts);
        assert_eq!(counts.of("missed rest"), 1, "{step}");
        assert_eq!(counts.of("called"), 0, "{step}");
        simulation.sim.run_until(end, &mut counts);
        assert_eq!(counts.of("answered"), 1, "{step}");
        // The packet with which it noticed is gone, and a request is not.
        let gone = ["g-1 has 1 of 2 answers to its pings"];
        let expected = if step == "ping" { &gone[..] } else { &[] };
        assert_eq!(simulation.outcome().1, expected, "{step}");
    }
}

/// What does not fit is no failure, and the last line says how much it was.
#[test]
fn a_run_says_what_resting_phones_missed() {
    let yaml = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs: {gnb: {id: 000001/24, tracking_area: "000001", rest_after: 1s}}
phones: {}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb]
    open_session_after: 1s
    traffic: {app: {every: 20s, downlink: {packets: 100, octets: 1000}}}
timeline:
  start: {at: 1s, who: g, do: register}
capture: {interfaces: []}
stop: {at: 45s}
"#;
    let (mut simulation, end) = start(yaml);
    simulation.sim.run_until(end, &mut ());
    let (totals, wrong) = simulation.outcome();
    assert_eq!(wrong, [""; 0]);
    // 32 of each burst have room.
    let told = " and 64 received, 136 packets dropped for phones that rested";
    assert!(totals.to_string().ends_with(told), "{totals}");
}

/// Whatever gets lost, late or twice, and whoever restarts: in the end, every phone is registered and gets
/// its answers.
#[test]
fn phones_that_rest_survive_faults() {
    for (number, fault) in [
        "do: drop, who: {interface: radio}, chance: 30%",
        "do: duplicate, who: {interface: radio}, chance: 50%",
        "do: delay, by: 700ms, who: {interface: radio}, chance: 50%",
        "do: delay, by: 3s, who: {interface: radio}, chance: 20%",
        "do: drop, who: {interface: n2}, chance: 20%",
        "do: duplicate, who: {interface: n2}, chance: 50%",
        "do: delay, by: 700ms, who: {interface: n2}, chance: 50%",
        "do: delay, by: 700ms, who: {interface: n3}, chance: 50%",
        "do: drop, who: {interface: xn}, chance: 30%",
        "do: duplicate, who: {interface: xn}, chance: 50%",
        "do: delay, by: 700ms, who: {interface: xn}, chance: 50%",
        "do: delay, by: 3s, who: {interface: xn}, chance: 20%",
    ]
    .into_iter()
    .enumerate()
    {
        for seed in 0..SEEDS {
            survives(number, seed, &format!("{{at: 20s, for: 1min, {fault}}}"));
        }
    }
    for (number, node) in ["amf", "smf", "upf", "west", "east"]
        .into_iter()
        .enumerate()
    {
        for seed in 0..SEEDS {
            survives(
                number,
                seed,
                &format!("{{at: 30s, who: {node}, do: restart}}"),
            );
        }
    }
}

const SEEDS: u32 = 2;

fn survives(number: usize, seed: u32, step: &str) {
    let what = format!("{number}, seed {seed}: {step}");
    let yaml = BUSES.replace("seed: 1", &format!("seed: {seed}"));
    let yaml = edited(
        &yaml,
        "timeline:\n",
        &format!("timeline:\n  fault: {step}\n"),
    );
    // It says every 10 minutes that it is there, and the core gives it up after 28.
    let yaml = edited(
        &yaml,
        "slices: [\"1\"]",
        "slices: [\"1\"], periodic_update: 10min",
    );
    let (mut simulation, _) = start(&yaml);
    let sim = &mut simulation.sim;
    let mut now = Time::ZERO.after(Duration::from_mins(30));
    sim.run_until(now, &mut ());
    let phones: Vec<NodeId> = (sim.nodes())
        .filter_map(|(id, node)| match node {
            AnyNode::Phone(phone) => {
                assert!(phone.is_registered(), "{what}");
                (phone.data_sessions().next().is_some()).then_some(id)
            }
            _ => None,
        })
        .collect();
    let mut counts = Counts::default();
    for phone in &phones {
        let ping = ue::Command::Ping {
            session: PduSessionId::new(1).expect("a valid number"),
            to: Ipv4Addr::new(198, 51, 100, 1),
        };
        sim.send(*phone, *phone, ping.into(), &mut ());
    }
    now = now.after(Duration::from_secs(20));
    sim.run_until(now, &mut counts);
    assert_eq!(counts.of("answered") as usize, phones.len(), "{what}");
}

/// A phone rests at one gNB and moves to the other before the core has something for it.
fn at_the_other_gnb(rest_after: &str, step: &str) -> (Counts, Vec<String>) {
    run(&format!(
        r#"
format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1"], report_rests: true, periodic_update: 1min}}
radio: {{environment: urban_macro}}
gnbs:
  west: {{id: 000001/24, tracking_area: "000001", position: {{x: 0, y: 0}}, rest_after: 2s}}
  east: {{id: 000002/24, tracking_area: "000001", position: {{x: 1000, y: 0}}{rest_after}}}
phones: {{}}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000001001
    gnbs: [west, east]
    open_session_after: 1s
    area: {{from: {{x: 0, y: 10}}, to: {{x: 1, y: 11}}}}
    mobility: {{model: still}}
timeline:
  start: {{at: 1s, who: bus, do: register}}
  go: {{at: 6s, who: bus, do: move, to: {{x: 1000, y: 20}}, speed: 200km/h}}
  step: {{at: 30s, who: bus, do: {step}}}
capture: {{interfaces: []}}
stop: {{at: 200s}}
"#
    ))
}

/// The core has forgotten the phone when that comes back for the request to leave.
#[test]
fn a_phone_that_rests_elsewhere_can_be_removed() {
    let (counts, wrong) = at_the_other_gnb(", rest_after: 2s", "network_deregister");
    assert_eq!(wrong, [""; 0]);
    assert_eq!(counts.of("gone"), 1);
}

/// Without `rest_after` there, the next gNB still says that the phone does not rest any more.
#[test]
fn the_core_learns_where_a_phone_stops_resting() {
    let (counts, wrong) = at_the_other_gnb("", "ping");
    assert_eq!(wrong, [""; 0]);
    let counts = ["gone", "answered", "amf rests", "amf resumed"].map(|name| counts.of(name));
    assert_eq!(counts, [1, 1, 1, 1]);
}
