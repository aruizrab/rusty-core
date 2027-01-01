//! Phones that move, through the whole core, against `scenarios/moving-phones.yaml`.

use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_codec::ngap::{self, Cause, CauseRadioNetwork};
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_radio::Position;
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AMF, AnyNode, Event, INTERNET, Message, Simulation, Timer, UPF};
use rusty_core_smf as smf;
use rusty_core_types::{
    PduSessionId,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_ue as ue;
use serde_json::{Value, json};

const EXAMPLE: &str = include_str!("../../../../scenarios/moving-phones.yaml");

/// Where each phone was at each time in nanoseconds, and its gNB.
#[derive(Default)]
struct Log(BTreeMap<NodeId, BTreeMap<u64, (Position, NodeId)>>);

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Phone(ue::Event::Measured { position, gnb, .. })) =
            event.kind
        {
            let own = self.0.entry(event.node).or_default();
            own.insert(event.time.as_nanos(), (*position, *gnb));
        }
    }
}

/// The phones whose pings were answered.
#[derive(Default)]
struct Answers(Vec<NodeId>);

impl Observer<AnyNode> for Answers {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Phone(ue::Event::PingAnswered { .. })) = event.kind {
            self.0.push(event.node);
        }
    }
}

/// How the core and one phone get to each other.
struct Contacts {
    phone: NodeId,
    /// How often a gNB let it go because it was quiet.
    quiet: u32,
    /// The gNBs that called it.
    called: Vec<NodeId>,
    /// The packets for it from the data network.
    from_host: Vec<Message>,
    /// How many packets it got.
    received: u32,
}

impl Observer<AnyNode> for Contacts {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let inactivity = Cause::RadioNetwork(CauseRadioNetwork::UserInactivity);
        match event.kind {
            EventKind::Reported(Event::Gnb(gnb::Event::PhoneReleased {
                phone, reason, ..
            })) => {
                let is_quiet = *reason == gnb::ReleaseReason::Command(Some(inactivity));
                self.quiet += u32::from(is_quiet && *phone == self.phone);
            }
            EventKind::Reported(Event::Gnb(gnb::Event::PhonePaged { phone }))
                if *phone == self.phone =>
            {
                self.called.push(event.node);
            }
            EventKind::Sent { to, message, .. } => match message.without_keys() {
                message @ Message::N6(_) if event.node == INTERNET => self.from_host.push(message),
                Message::Downlink(gnb::Downlink::Data { .. }) if to == self.phone => {
                    self.received += 1;
                }
                _ => {}
            },
            _ => {}
        }
    }
}

/// What the phones of each name reported, with their gNBs by name.
fn run(yaml: &str) -> BTreeMap<String, Vec<(u64, Position, String)>> {
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let mut log = Log::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    for (id, node) in simulation.sim.nodes() {
        if let AnyNode::Phone(phone) = node {
            assert!(phone.is_registered(), "{}", simulation.names[&id]);
        }
    }
    let name = |id: NodeId| simulation.names[&id].clone();
    let phones = log.0.into_iter().map(|(phone, own)| {
        let own = own.into_iter();
        let own = own.map(|(at, (position, gnb))| (at, position, name(gnb)));
        (name(phone), own.collect())
    });
    phones.collect()
}

#[test]
fn every_phone_registers_with_a_gnb_nearby() {
    let phones = run(EXAMPLE);
    assert_eq!(phones.len(), 30);
    let mut near = 0;
    for (phone, reports) in &phones {
        let (_, first, gnb) = &reports[0];
        let place = |x| Position { x, y: 0 };
        let gnbs = [
            ("west", place(0)),
            ("middle", place(50_000)),
            ("east", place(100_000)),
        ];
        let nearest = gnbs.iter().min_by_key(|(_, at)| first.distance(*at));
        near += u32::from(nearest.expect("three gNBs").0 == gnb);
        // Every 200 ms.
        let times = reports.iter().zip(&reports[1..]);
        assert!(times.clone().all(|(a, b)| b.0 - a.0 == 200_000_000));
        let moves = times.filter(|(a, b)| a.1 != b.1).count();
        assert_eq!(moves == 0, phone.starts_with("sensors"), "{phone}");
    }
    // Obstacles make another one better at times.
    assert!((20..=30).contains(&near), "{near}");
}

/// Nobody tells a phone without a connection to change its gNB. It asks for a service there, and
/// the core sends its packets the new way.
#[test]
fn a_phone_without_a_connection_takes_its_session_to_another_gnb() {
    let scenario = Scenario::parse(EXAMPLE).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let node = |name: &str| {
        let mut names = simulation.names.iter();
        *names.find(|(_, it)| *it == name).expect("a node").0
    };
    let [phone, west, east] = ["bus-1", "west", "east"].map(node);
    let sim = &mut simulation.sim;
    let at = |seconds| Time::ZERO.after(Duration::from_secs(seconds));

    let mut log = Log::default();
    sim.run_until(at(5), &mut log);
    let last = |log: &Log| *log.0[&phone].last_key_value().expect("a report").1;
    assert_eq!(last(&log).1, west);
    let gone = Message::Uplink(gnb::Uplink::Release);
    sim.send(phone, west, gone, &mut ());
    let released = Message::Downlink(gnb::Downlink::Release);
    sim.send(west, phone, released, &mut ());
    // The bus is at the other end after 74 s.
    sim.run_until(at(71), &mut log);
    assert_eq!(last(&log).1, east);

    let ping = ue::Command::Ping {
        session: PduSessionId::new(1).expect("a valid number"),
        to: Ipv4Addr::new(198, 51, 100, 1),
    };
    sim.send(phone, phone, ping.into(), &mut ());
    let mut answers = Answers::default();
    sim.run_until(at(72), &mut answers);
    assert_eq!(answers.0, [phone]);
}

/// Pings on the way from the data network to its UPF, and phones that were called.
#[derive(Default)]
struct Calls {
    from_host: Vec<Message>,
    called: Vec<NodeId>,
}

impl Observer<AnyNode> for Calls {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Reported(Event::Phone(ue::Event::Paged)) => self.called.push(event.node),
            EventKind::Sent {
                to: UPF, message, ..
            } if event.node == INTERNET => {
                self.from_host.push(message.without_keys());
            }
            _ => {}
        }
    }
}

/// The phone does not notice that its gNB starts again, and still listens there.
#[test]
fn a_gnb_that_restarted_still_reaches_sleeping_phones() {
    let crash = "timeline:\n  crash: {at: 5s, do: restart, who: west}";
    let scenario =
        Scenario::parse(&EXAMPLE.replacen("timeline:", crash, 1)).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let node = |name: &str| {
        let mut names = simulation.names.iter();
        *names.find(|(_, it)| *it == name).expect("a node").0
    };
    let [phone, west] = ["bus-1", "west"].map(node);
    let sim = &mut simulation.sim;
    let at = |seconds| Time::ZERO.after(Duration::from_secs(seconds));
    let ping = ue::Command::Ping {
        session: PduSessionId::new(1).expect("a valid number"),
        to: Ipv4Addr::new(198, 51, 100, 1),
    };
    sim.run_until(at(3), &mut ());
    sim.send(phone, phone, ping.into(), &mut ());
    let mut calls = Calls::default();
    sim.run_until(at(4), &mut calls);
    let [packet] = &calls.from_host[..] else {
        panic!("not one answer: {:?}", calls.from_host);
    };
    let gone = Message::Uplink(gnb::Uplink::Release);
    sim.send(phone, west, gone, &mut ());
    let released = Message::Downlink(gnb::Downlink::Release);
    sim.send(west, phone, released, &mut ());

    sim.run_until(at(7), &mut ());
    sim.send(INTERNET, UPF, packet.clone(), &mut ());
    let mut calls = Calls::default();
    sim.run_until(at(8), &mut calls);
    assert_eq!(calls.called, [phone]);
}

/// TS 23.502 §4.2.6 and §4.2.3.3: a gNB lets a quiet phone go, and it falls asleep. It keeps its
/// session, and the core finds it where it is now when a packet for it arrives.
#[test]
fn a_sleeping_phone_is_called_where_it_is_now() {
    a_sleeping_phone_is_called(EXAMPLE, 0);
}

/// TS 24.501 §5.5.1.3.2 a: it tells the core that it came to another area, because only the gNBs of
/// one area call it.
#[test]
fn a_sleeping_phone_is_called_in_another_tracking_area() {
    let (others, east) = EXAMPLE.split_once("  east:").expect("a gNB in the east");
    let east = east.replacen("000001", "000002", 1);
    a_sleeping_phone_is_called(&format!("{others}  east:{east}"), 1);
}

/// It connects this often to update its registration.
fn a_sleeping_phone_is_called(example: &str, updates: u32) {
    let mut sleepy = String::new();
    for line in example.lines() {
        sleepy.extend([line, "\n"]);
        if line.starts_with("    tracking_area:") {
            sleepy.push_str("    inactivity_timer: 5s\n");
        }
    }
    let scenario = Scenario::parse(&sleepy).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let node = |name: &str| {
        let mut names = simulation.names.iter();
        *names.find(|(_, it)| *it == name).expect("a node").0
    };
    let [phone, east] = ["bus-1", "east"].map(node);
    let sim = &mut simulation.sim;
    let at = |seconds| Time::ZERO.after(Duration::from_secs(seconds));
    let ping = ue::Command::Ping {
        session: PduSessionId::new(1).expect("a valid number"),
        to: Ipv4Addr::new(198, 51, 100, 1),
    };
    // It opens its session after 2 s.
    sim.run_until(at(3), &mut ());
    sim.send(phone, phone, ping.into(), &mut ());
    let mut log = Contacts {
        phone,
        quiet: 0,
        called: Vec::new(),
        from_host: Vec::new(),
        received: 0,
    };
    sim.run_until(at(4), &mut log);
    assert_eq!((log.received, log.quiet), (1, 0));
    let packet = log.from_host.pop().expect("the answer to the ping");

    sim.run_until(at(9), &mut log);
    assert_eq!(log.quiet, 1);
    sim.run_until(at(70), &mut log);
    assert_eq!((log.quiet, log.received), (1 + updates, 1));
    assert_eq!(log.called, []);

    sim.send(INTERNET, UPF, packet, &mut ());
    sim.run_until(at(71), &mut log);
    assert_eq!(log.called, [east]);
    assert_eq!(log.received, 2);
}

#[test]
fn a_phone_moves_the_same_whatever_happens_around_it() {
    let before = run(EXAMPLE);
    let traffic = EXAMPLE.replace("simple_phone/1", "simple_camera/1");
    let more = traffic.replace(
        "count: 5\n    first_supi: imsi-999700000001001",
        "count: 9\n    first_supi: imsi-999700000001001",
    );
    assert_ne!(more, traffic);
    let after = run(&more);
    assert_eq!(after.len(), 34);
    for (phone, reports) in before {
        assert_eq!(after[&phone], reports, "{phone}");
    }
}

/// How handovers go, and which gNB each phone is at.
#[derive(Default)]
struct Handovers {
    /// The phones that went to another gNB, with that one.
    done: Vec<(NodeId, NodeId)>,
    failed: Vec<gnb::Event>,
    /// Connections that ended for another reason than a handover.
    lost: Vec<gnb::ReleaseReason>,
    /// Where steps sent phones.
    goals: Vec<(NodeId, Position)>,
    /// How often a gNB asked for a handover on each path.
    paths: [u32; 2],
    /// How often a gNB heard that nothing more comes in a tunnel. Over Xn, both gNBs do.
    ended_tunnels: usize,
    /// Packets and end markers that went from one gNB to another.
    forwarded: u32,
    answers: u32,
    /// How often the SMF changed a data session.
    changed: u32,
}

impl Observer<AnyNode> for Handovers {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let success = Cause::RadioNetwork(CauseRadioNetwork::SuccessfulHandover);
        match event.kind {
            EventKind::Reported(Event::Smf(smf::Event::DataSessionChanged { .. })) => {
                self.changed += 1;
            }
            EventKind::Reported(Event::Gnb(report)) => match report {
                gnb::Event::HandoverRequested { path, .. } => {
                    self.paths[usize::from(*path == gnb::HandoverPath::Xn)] += 1;
                }
                gnb::Event::TunnelEnded(_) => self.ended_tunnels += 1,
                gnb::Event::PhoneArrived { phone, .. } => self.done.push((*phone, event.node)),
                gnb::Event::HandoverFailed { .. }
                | gnb::Event::PhoneNotTaken { .. }
                | gnb::Event::PhoneNotArrived { .. } => self.failed.push(report.clone()),
                gnb::Event::PhoneReleased { reason, .. }
                    if ![
                        gnb::ReleaseReason::HandedOver,
                        gnb::ReleaseReason::Command(Some(success)),
                    ]
                    .contains(reason) =>
                {
                    self.lost.push(*reason);
                }
                _ => {}
            },
            EventKind::Reported(Event::Phone(ue::Event::PingAnswered { .. })) => self.answers += 1,
            EventKind::Reported(Event::Phone(ue::Event::Moves { to, .. })) => {
                self.goals.push((event.node, *to));
            }
            EventKind::Sent { message, .. } => {
                let is_forwarded = matches!(message.with_keys(), Message::XnU(_));
                self.forwarded += u32::from(is_forwarded);
            }
            _ => {}
        }
    }
}

/// TS 23.502 §4.9.1: a bus drives past three gNBs, and pings all the way.
fn drive(scenario: &str) -> [u32; 2] {
    let scenario = Scenario::parse(scenario).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let [phone, middle, east] = ["bus-1", "middle", "east"].map(|name| node(&simulation, name));
    let mut log = Handovers::default();
    ping_all_the_time(&mut simulation, phone, 3..73, &mut log);
    simulation
        .sim
        .run_until(Time::ZERO.after(Duration::from_secs(80)), &mut log);
    let own: Vec<_> = log.done.iter().filter(|(id, _)| *id == phone).collect();
    assert_eq!(own, [&(phone, middle), &(phone, east)]);
    assert_eq!(log.failed, []);
    assert_eq!(log.lost, []);
    assert_eq!(log.answers, 700);
    // Each phone has one session, and no packet gets lost.
    assert_eq!(log.ended_tunnels, 2 * log.done.len());
    for (_, node) in simulation.sim.nodes() {
        if let AnyNode::Gnb(gnb) = node {
            assert_eq!(gnb.lost_between_gnbs().count(), 0);
        }
    }
    assert_eq!(known_phones(&simulation), 30);
    log.paths
}

/// With how many phones the gNBs are connected, or wait for them.
fn known_phones(simulation: &Simulation) -> usize {
    let gnbs = simulation.sim.nodes().filter_map(|(_, node)| match node {
        AnyNode::Gnb(gnb) => Some(gnb.known_phones()),
        _ => None,
    });
    gnbs.sum()
}

#[test]
fn a_phone_keeps_its_session_from_gnb_to_gnb() {
    let [over_n2, over_xn] = drive(EXAMPLE);
    assert_eq!(over_n2, 0);
    let unconnected = EXAMPLE.replace("    tracking_area", "    xn: []\n    tracking_area");
    assert_eq!(drive(&unconnected), [over_xn, 0]);
}

/// TS 38.300 §9.2.3.2.3: packets that reach the old gNB of a phone go on to the new one, between gNBs
/// that are not connected through the UPF (TS 23.502 §4.9.1.3.3).
#[test]
fn packets_follow_the_phones() {
    let delays = "timeline:
  far: {at: 0s, do: delay, by: 30ms, who: {interface: n6}}
  slow: {at: 0s, do: delay, by: 20ms, who: {interface: radio}}
  slower: {at: 0s, do: delay, by: 5ms, who: {interface: xn}}";
    let traffic = "traffic: {app: {every: 40ms, \
                   uplink: {packets: 1, octets: 60}, downlink: {packets: 3, octets: 200}}}";
    let busy = EXAMPLE.replacen("timeline:", delays, 1);
    let busy = busy.replace(
        "    mobility:\n      model: r",
        &format!("    {traffic}\n    mobility:\n      model: r"),
    );
    let unconnected = busy.replace("    tracking_area", "    xn: []\n    tracking_area");
    for (yaml, is_connected) in [(busy, true), (unconnected, false)] {
        let scenario = Scenario::parse(&yaml).expect("a valid scenario");
        let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let mut log = Handovers::default();
        let end = Time::ZERO.after(scenario.stop.at);
        simulation.sim.run_until(end, &mut log);
        assert_eq!(missed(&simulation), 0);
        assert_eq!(log.forwarded > 0, is_connected);
    }
}

/// How many packets that phones asked for did not come.
fn missed(simulation: &Simulation) -> u64 {
    let phones = simulation.sim.nodes().filter_map(|(_, node)| match node {
        AnyNode::Phone(phone) => Some(phone.traffic()),
        _ => None,
    });
    phones
        .map(|traffic| traffic.wanted.packets - traffic.received.packets)
        .sum()
}

/// The SMF asks the UPF for the tunnel between the gNBs again before the AMF gives up the handover.
#[test]
fn a_lost_message_to_the_upf_does_not_stop_a_handover() {
    for to in ["upf", "smf"] {
        let yaml = format!(
            r#"
format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1"]}}
radio: {{environment: rural_macro}}
gnbs:
  west: {{id: 000001/24, tracking_area: "000001", position: {{x: 0, y: 0}}, xn: []}}
  east: {{id: 000002/24, tracking_area: "000001", position: {{x: 1000, y: 0}}, xn: []}}
phones: {{}}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    open_session_after: 1s
    traffic: {{app: {{every: 20ms, uplink: {{packets: 1, octets: 100}}, downlink: {{packets: 5, octets: 200}}}}}}
    points: [{{x: 100, y: 30}}, {{x: 900, y: 30}}]
    mobility: {{model: path, speed: 300km/h}}
timeline:
  start: {{at: 1s, who: bus, do: register}}
  lost: {{at: 4s, do: drop, who: {{interface: n4, to: {to}}}, count: 1}}
capture: {{interfaces: []}}
stop: {{at: 20s}}
"#
        );
        let scenario = Scenario::parse(&yaml).expect("a valid scenario");
        let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let mut log = Handovers::default();
        let end = Time::ZERO.after(scenario.stop.at);
        simulation.sim.run_until(end, &mut log);
        let [phone, east] = ["bus-1", "east"].map(|name| node(&simulation, name));
        assert_eq!(log.done.first(), Some(&(phone, east)), "{to}");
        assert_eq!(log.failed, [], "{to}");
        assert_eq!(missed(&simulation), 0, "{to}");
    }
}

/// Whatever gets lost between the gNBs, the phone stays or comes back, and nobody waits for it
/// without end.
#[test]
fn a_phone_survives_what_is_lost_between_gnbs() {
    for (from, to, count) in [
        ("west", "middle", 1),
        ("west", "middle", 9),
        ("middle", "west", 1),
        ("middle", "west", 9),
        ("middle", "amf", 1),
        ("amf", "middle", 1),
        ("amf", "middle", 9),
    ] {
        let interface = if [from, to].contains(&"amf") {
            "n2"
        } else {
            "xn"
        };
        let fault = format!(
            "timeline:\n  loss: {{at: 20s, do: drop, who: {{interface: {interface}, from: {from}, to: {to}}}, count: {count}}}"
        );
        let scenario = EXAMPLE.replacen("timeline:", &fault, 1);
        let scenario = Scenario::parse(&scenario).expect("a valid scenario");
        let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let phone = node(&simulation, "bus-1");
        let mut log = Handovers::default();
        ping_all_the_time(&mut simulation, phone, 20..60, &mut log);
        let before = log.answers;
        ping_all_the_time(&mut simulation, phone, 60..70, &mut log);
        assert_eq!(log.answers - before, 100, "{from} to {to}, {count}");
        let end = Time::ZERO.after(Duration::from_secs(120));
        simulation.sim.run_until(end, &mut log);
        assert!(known_phones(&simulation) <= 30, "{from} to {to}, {count}");
    }
}

/// The new gNB tells the AMF that the phone moved, before the AMF hears from the old one that the
/// session of the phone was set up.
#[test]
fn a_session_can_move_before_it_is_open() {
    let yaml = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 500, y: 0}}
phones: {}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000001001
    gnbs: [west, east]
    open_session_after: 10080ms
    points: [{x: 0, y: 30}, {x: 500, y: 30}]
    mobility: {model: path, speed: 30m/s}
timeline:
  start: {at: 1s, who: bus, do: register}
  slow: {at: 10s, for: 3s, do: delay, by: 100ms, who: {interface: n2, from: west}}
capture: {interfaces: []}
stop: {at: 60s}
"#;
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let [phone, east] = ["bus-1", "east"].map(|name| node(&simulation, name));
    let mut log = Handovers::default();
    ping_all_the_time(&mut simulation, phone, 13..15, &mut log);
    assert_eq!(log.done, [(phone, east)]);
    assert_eq!(log.lost, []);
    assert_eq!(log.answers, 20);
}

/// The command to go, the arrival and the answer to that can get lost. The phone finds out, and
/// comes back when it has something to send.
#[test]
fn a_phone_comes_back_after_a_lost_handover() {
    for (from, to) in [("west", "bus-1"), ("bus-1", "middle"), ("middle", "bus-1")] {
        let fault = format!(
            "timeline:\n  loss: {{at: 5s, do: drop, who: {{interface: radio, from: {from}, to: {to}}}, count: 1}}"
        );
        let scenario = EXAMPLE.replacen("timeline:", &fault, 1);
        let scenario = Scenario::parse(&scenario).expect("a valid scenario");
        let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let phone = node(&simulation, "bus-1");
        let mut log = Handovers::default();
        // The first handover is at 23 s.
        let end = Time::ZERO.after(Duration::from_secs(45));
        simulation.sim.run_until(end, &mut log);
        let arrived = log.done.iter().any(|(id, _)| *id == phone);
        assert_eq!(arrived, from == "middle", "{from} to {to}");
        ping_all_the_time(&mut simulation, phone, 45..60, &mut log);
        simulation
            .sim
            .run_until(Time::ZERO.after(Duration::from_secs(62)), &mut log);
        assert_eq!(log.answers, 150, "{from} to {to}");
    }
}

/// TS 33.501 §6.9.2.3.3 and §6.9.2.3.4: the new gNB and the phone make their keys on their own, so a
/// mistake of the AMF shows. The phone is not at the new gNB then, but connects again.
#[test]
fn a_wrong_key_of_the_amf_makes_a_handover_fail() {
    let unconnected = EXAMPLE.replace("    tracking_area", "    xn: []\n    tracking_area");
    let scenario = Scenario::parse(&unconnected).expect("a valid scenario");
    // The phone goes to the next gNB at 23 s and at 49 s. The first time, the AMF makes the key from
    // the one of the first gNB. A next hop takes its place, so another one follows. The second time,
    // only the count is wrong.
    let wrong_hop = |keys: &Value| Some(json!({"Link": [1, keys.get("Start")?]}));
    let wrong_count = |keys: &Value| {
        let last = keys.get("Link")?;
        Some(json!({"Link": [(last[0].as_u64()? + 1) % 8, last[1]]}))
    };
    let changes: [(&Change, u64); 4] = [
        (&|_| None, 20),
        (&|_| None, 45),
        (&wrong_hop, 20),
        (&wrong_count, 45),
    ];
    for (number, (change, at)) in changes.into_iter().enumerate() {
        let is_right = number < 2;
        let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let phone = node(&simulation, "bus-1");
        let start = Time::ZERO.after(Duration::from_secs(at));
        simulation.sim.run_until(start, &mut ());
        let mut saved = serde_json::to_value(&simulation.sim).expect("the state can be saved");
        assert_eq!(change_keys(&mut saved, change) == 0, is_right);
        simulation.sim = serde_json::from_value(saved).expect("the state can be loaded");

        let mut log = Handovers::default();
        let end = start.after(Duration::from_secs(20));
        simulation.sim.run_until(end, &mut log);
        let arrived = log.done.iter().any(|(id, _)| *id == phone);
        assert_eq!(arrived, is_right, "{number}");
        ping_all_the_time(&mut simulation, phone, at + 20..at + 35, &mut log);
        assert_eq!(log.answers, 150, "{number}");
    }
}

/// The AMF gives phones new keys before their counts run out. The phone and the gNBs make the key of
/// the next handover from these then (TS 33.501 §6.9.2.3.3 and §6.9.2.3.4), with the same count of
/// messages.
#[test]
fn handovers_go_on_with_new_keys() {
    for has_xn in [true, false] {
        let yaml = if has_xn {
            EXAMPLE.to_owned()
        } else {
            EXAMPLE.replace("    tracking_area", "    xn: []\n    tracking_area")
        };
        let scenario = Scenario::parse(&yaml).expect("a valid scenario");
        let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let start = Time::ZERO.after(Duration::from_secs(15));
        simulation.sim.run_until(start, &mut ());
        let mut saved = serde_json::to_value(&simulation.sim).expect("the state can be saved");
        assert!(use_up_counts(&mut saved) > 0);
        simulation.sim = serde_json::from_value(saved).expect("the state can be loaded");

        let mut log = NewKeys::default();
        let end = start.after(Duration::from_secs(85));
        simulation.sim.run_until(end, &mut log);
        let NewKeys { told, claims } = log;
        assert!(told > 0, "{has_xn}");
        assert!(claims.0.len() > 5, "{has_xn}");
        assert!(claims.0.iter().all(|(_, taken)| *taken), "{has_xn}");
    }
}

/// Has the phones and the AMF near the end of the counts of their messages. Returns how many counts
/// that are.
fn use_up_counts(state: &mut Value) -> usize {
    match state {
        Value::Object(fields) => (fields.iter_mut())
            .map(|(name, value)| {
                if name == "next_sent" || name == "next_received" {
                    *value = ((1 << 24) - 1000).into();
                    1
                } else {
                    use_up_counts(value)
                }
            })
            .sum(),
        Value::Array(items) => items.iter_mut().map(use_up_counts).sum(),
        _ => 0,
    }
}

/// How often a phone heard of a new key for its next handover, or in one.
#[derive(Default)]
struct NewKeys {
    told: usize,
    claims: Claims,
}

impl Observer<AnyNode> for NewKeys {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Input(Input::Message { message, .. }) = event.kind {
            self.told += usize::from(match message.with_keys() {
                Message::Downlink(gnb::Downlink::NewKey(_)) => true,
                Message::Downlink(gnb::Downlink::HandOver { command, .. }) => command.has_new_key,
                _ => false,
            });
        }
        self.claims.event(event);
    }
}

/// What the AMF has instead of these keys, if a change is about them.
type Change = dyn Fn(&Value) -> Option<Value>;

/// Changes what the AMF makes the next key of each phone from. Returns for how many.
fn change_keys(state: &mut Value, change: &Change) -> usize {
    match state {
        Value::Object(fields) => {
            if let Some(changed) = fields.get("keys").and_then(change) {
                fields.insert("keys".to_owned(), changed);
                return 1;
            }
            let fields = fields.values_mut();
            fields.map(|field| change_keys(field, change)).sum()
        }
        Value::Array(items) => (items.iter_mut())
            .map(|item| change_keys(item, change))
            .sum(),
        _ => 0,
    }
}

/// Which phone says to which gNB that it arrives, when, and with which identity.
#[derive(Default)]
struct Arrivals {
    /// When a gNB said that another one can send a phone.
    expected: Vec<(NodeId, Time)>,
    said: Vec<(NodeId, NodeId, u16, Time)>,
    handovers: Handovers,
}

impl Observer<AnyNode> for Arrivals {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Reported(Event::Gnb(gnb::Event::PhoneExpected { .. })) => {
                self.expected.push((event.node, event.time));
            }
            EventKind::Input(Input::Message { from, message }) => {
                if let Message::Uplink(gnb::Uplink::Arrive { identity, .. }) = message.with_keys() {
                    self.said.push((from, event.node, *identity, event.time));
                }
            }
            _ => {}
        }
        self.handovers.event(event);
    }
}

/// Who claimed to come from another gNB, and whether the gNB took the phone.
#[derive(Default)]
struct Claims(Vec<(NodeId, bool)>);

impl Observer<AnyNode> for Claims {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Gnb(event)) = event.kind {
            match event {
                gnb::Event::ArrivalRefused { phone } => self.0.push((*phone, false)),
                gnb::Event::PhoneArrived { phone, .. } => self.0.push((*phone, true)),
                _ => {}
            }
        }
    }
}

/// The example of the guide shows what it is about: the gNB waits for the bus, refuses the thief,
/// and then takes the bus.
#[test]
fn the_thief_of_the_example_meets_the_bus() {
    let example = include_str!("../../../../scenarios/stolen-handover.yaml");
    let scenario = Scenario::parse(example).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let [thief, bus] = ["thief", "bus-1"].map(|name| node(&simulation, name));
    let mut log = Claims::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    // The bus changes between the gNBs twice before that.
    let expected = [(bus, true), (bus, true), (thief, false), (bus, true)];
    assert_eq!(log.0, expected);
}

/// It knows the identity of the phone that is on its way, but not the key.
#[test]
fn a_phone_cannot_take_over_the_connection_of_another() {
    // The first gNB is asked for its phones at the same time in both runs.
    let slow = "timeline:\n  slow: {at: 0s, do: delay, by: 50ms, who: {interface: radio}}";
    let with_thief = |step: &str| {
        let phones = "phones:\n  thief: {supi: imsi-999700000009999, gnb: middle}\n";
        let yaml = EXAMPLE.replacen("phones: {}\n", phones, 1);
        assert_ne!(yaml, EXAMPLE);
        let yaml = yaml.replacen("timeline:", &format!("{slow}{step}"), 1);
        let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
        let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let mut log = Arrivals::default();
        let end = Time::ZERO.after(scenario.stop.at);
        simulation.sim.run_until(end, &mut log);
        let [thief, middle] = ["thief", "middle"].map(|name| node(&simulation, name));
        (log, thief, middle)
    };
    let (honest, _, middle) = with_thief("");
    let expected = honest.expected.iter().find(|(gnb, _)| *gnb == middle);
    let (_, first) = expected.expect("a phone goes there");
    let at = first.as_nanos() / 1_000_000 - 40;
    let step =
        format!("\n  steals: {{at: {at}ms, who: thief, do: take_over, every: 1ms, times: 20}}");
    let (log, thief, _) = with_thief(&step);

    let of_thief = log.said.iter().filter(|(from, ..)| *from == thief);
    let is_right = |claim: &&(NodeId, NodeId, u16, Time)| {
        let (_, gnb, identity, time) = **claim;
        let mut honest = log.said.iter().filter(|(from, ..)| *from != thief);
        time > *first
            && honest.any(|(_, to, own, later)| (*to, *own) == (gnb, identity) && *later > time)
    };
    assert!(
        of_thief.clone().any(|claim| is_right(&claim)),
        "{:?}",
        log.said
    );
    assert_eq!(of_thief.count(), 20);
    assert_eq!(log.handovers.done, honest.handovers.done);
    assert_eq!(log.handovers.failed, []);
}

fn node(simulation: &Simulation, name: &str) -> NodeId {
    let mut names = simulation.names.iter();
    *names.find(|(_, it)| *it == name).expect("a node").0
}

/// The phone sends a ping every 100 ms during these seconds.
fn ping_all_the_time(
    simulation: &mut Simulation,
    phone: NodeId,
    seconds: core::ops::Range<u64>,
    log: &mut Handovers,
) {
    let sim = &mut simulation.sim;
    sim.run_until(Time::ZERO.after(Duration::from_secs(seconds.start)), log);
    for tenth in seconds.start * 10..seconds.end * 10 {
        let ping = ue::Command::Ping {
            session: PduSessionId::new(1).expect("a valid number"),
            to: Ipv4Addr::new(198, 51, 100, 1),
        };
        sim.send(phone, phone, ping.into(), &mut ());
        let end = Time::ZERO.after(Duration::from_millis(100 * (tenth + 1)));
        sim.run_until(end, log);
    }
}

/// The connections between gNBs that were made, one entry for each end and time.
#[derive(Default)]
struct Links(Vec<[NodeId; 2]>);

impl Observer<AnyNode> for Links {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Gnb(gnb::Event::XnSetUp { gnb })) = event.kind {
            self.0.push([event.node, *gnb]);
        }
    }
}

fn links(yaml: &str) -> (Simulation, Vec<[String; 2]>) {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let mut log = Links::default();
    let end = Time::ZERO.after(Duration::from_secs(12));
    simulation.sim.run_until(end, &mut log);
    let name = |id: NodeId| simulation.names[&id].clone();
    let links = log.0.into_iter().map(|ends| ends.map(name)).collect();
    (simulation, links)
}

/// TS 38.423 §8.4.1.
#[test]
fn gnbs_that_share_moving_phones_are_connected() {
    let with = |old: &str, new: &str| {
        let yaml = EXAMPLE.replacen(old, new, 1);
        assert_ne!(yaml, EXAMPLE);
        let mut links = links(&yaml).1;
        links.sort();
        links.dedup();
        links
    };
    let pairs = |pairs: &[[&str; 2]]| {
        let both = pairs.iter().flat_map(|&[a, b]| [[a, b], [b, a]]);
        let mut ends: Vec<_> = both.map(|ends| ends.map(str::to_owned)).collect();
        ends.sort();
        ends
    };
    let [west, middle, east] = ["west", "middle", "east"];
    let all = pairs(&[[west, middle], [middle, east], [west, east]]);

    let (_, mut every) = links(EXAMPLE);
    every.sort();
    // Each connection is made once.
    assert_eq!(every, all);
    let some = with("    height: 40", "    xn: [middle]");
    assert_eq!(some, pairs(&[[west, middle], [middle, east]]));
    let some = with("    height: 40", "    xn: []");
    assert_eq!(some, pairs(&[[west, middle]]));
    // Nobody moves to or from it.
    let fewer = EXAMPLE.replace("gnbs: [west, middle, east]", "gnbs: [west, middle]");
    assert_eq!(links(&fewer).1.len(), 2);

    // Whatever gets lost, they find each other.
    for (from, to) in [(west, middle), (middle, west)] {
        let loss = format!(
            "timeline:\n  loss: {{at: 0s, do: drop, who: {{interface: xn, from: {from}, to: {to}}}, count: 2}}"
        );
        assert_eq!(with("timeline:", &loss), all);
    }
    for node in [west, middle, east, "amf"] {
        let restart = format!("timeline:\n  restart: {{at: 5s, do: restart, who: {node}}}");
        assert_eq!(with("timeline:", &restart), all);
        let (simulation, links) = links(&EXAMPLE.replacen("timeline:", &restart, 1));
        let again = if node == "amf" { 0 } else { 4 };
        assert_eq!(links.len(), all.len() + again, "{node}: {links:?}");
        for (id, state) in simulation.sim.nodes() {
            let AnyNode::Gnb(gnb) = state else { continue };
            let others = simulation
                .sim
                .nodes()
                .filter(|(_, it)| matches!(it, AnyNode::Gnb(_)));
            let mut others = others.map(|(other, _)| other).filter(|other| *other != id);
            assert!(others.all(|other| gnb.has_xn_with(other)), "{node}");
        }
    }
}

/// The gNB in the middle is in an area without the only slice of the phone.
const WITHOUT_SLICE: &str = r#"
format: 2
seed: 1
network:
  plmn: 999-70
  slices: ["1", "3"]
  nssf: {}
radio: {environment: urban_macro}
gnbs:
  west:   {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, inactivity_timer: 5s}
  middle: {id: 000002/24, tracking_area: "000002", position: {x: 1000, y: 0}, inactivity_timer: 5s}
  east:   {id: 000003/24, tracking_area: "000003", position: {x: 2000, y: 0}, inactivity_timer: 5s}
phones: {}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000001001
    gnbs: [west, middle, east]
    slice: "3"
    open_session_after: 1s
    points: [{x: 0, y: 30}, {x: 2000, y: 30}]
    mobility: {model: path, speed: 20m/s}
timeline:
  arrive: {at: 1s, who: bus, do: register}
  no-slice: {at: 0s, who: nssf, do: withdraw_slice, slice: "3", tracking_areas: ["000002"]}
capture: {interfaces: []}
stop: {at: 4000s}
"#;

/// The network refuses it there, and it registers again in the next area. Whether it asks for the
/// slice decides how it is refused.
#[test]
fn a_sleeping_phone_survives_an_area_without_its_slice() {
    let asks = WITHOUT_SLICE.replace(
        "slice: \"3\"\n    o",
        "slice: \"3\"\n    requested_slices: [\"3\"]\n    o",
    );
    assert_ne!(asks, WITHOUT_SLICE);
    for yaml in [WITHOUT_SLICE, &asks] {
        let scenario = Scenario::parse(yaml).expect("a valid scenario");
        let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let phone = node(&simulation, "bus-1");
        let mut refusals = 0;
        let mut silent_for = 0;
        for seconds in 2..4000 {
            let at = Time::ZERO.after(Duration::from_secs(seconds));
            simulation.sim.run_until(at, &mut ());
            let Some(AnyNode::Phone(phone)) = simulation.sim.node(phone) else {
                panic!("the phone is gone");
            };
            let Some(AnyNode::Amf(amf)) = simulation.sim.node(AMF) else {
                panic!("the AMF is gone");
            };
            if amf.is_registered(phone.supi()) {
                silent_for = 0;
            } else {
                refusals += u32::from(silent_for == 0);
                silent_for += 1;
            }
            // It measures often, and is in another area soon.
            assert!(silent_for < 60, "at {seconds} s");
        }
        assert!(refusals > 0);
    }
}

/// A phone with a session goes from one gNB to the other at 9.6 s, and does this meanwhile.
fn while_a_phone_goes(steps: &str) -> String {
    format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"]}}
radio: {{environment: urban_macro, measure_every: 100ms}}
gnbs:
  west: {{id: 000001/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}}}
  east: {{id: 000002/24, tracking_area: \"000001\", position: {{x: 600, y: 0}}}}
phones: {{}}
groups:
  w:
    count: 1
    first_supi: imsi-999700000001001
    gnbs: [west, east]
    points: [{{x: 50, y: 10}}, {{x: 550, y: 10}}]
    mobility: {{model: path, speed: 30m/s}}
timeline:
  a: {{at: 1s, who: w-1, do: register}}
  b: {{at: 1500ms, who: w-1, do: open_session}}
{steps}capture: {{interfaces: []}}
stop: {{at: 13s}}
"
    )
}

/// Issue #982. Whoever ends the session, and however far the handover is, the phone hears of it as soon
/// as it is at the new gNB, and can open the session again.
#[test]
fn a_session_can_end_while_its_phone_goes_to_another_gnb() {
    let scenario = |lag: &str, action: &str, at: u32| {
        while_a_phone_goes(&format!(
            "  shut: {{at: {at}ms, who: w-1, do: {action}}}
  again: {{at: 9800ms, who: w-1, do: open_session}}
  ping: {{at: 12s, who: w-1, do: ping}}
{lag}"
        ))
    };
    let slow = "  lag: {at: 0s, who: {interface: radio}, do: delay, by: 20ms, fault: false}\n";
    let mut given_back = 0;
    for lag in ["", slow] {
        for action in ["close_session", "network_close_session"] {
            for at in (9590..=9660).step_by(10) {
                let yaml = scenario(lag, action, at);
                let mut simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
                let mut log = GivenBack::default();
                let end = Time::ZERO.after(Duration::from_secs(13));
                simulation.sim.run_until(end, &mut log);
                let AnyNode::Phone(phone) = simulation.sim.node(node(&simulation, "w-1")).unwrap()
                else {
                    panic!("not a phone");
                };
                assert_eq!(phone.answered_pings(), 1, "{yaml}");
                assert_eq!(log.lost, [], "{yaml}");
                given_back += log.count;
            }
        }
    }
    // The old gNB had something for a phone that was gone.
    assert!(given_back >= 8, "{given_back}");
}

/// What gNBs give back to the AMF, and the connections that end for another reason than a handover.
#[derive(Default)]
struct GivenBack {
    count: u32,
    lost: Vec<gnb::ReleaseReason>,
}

impl Observer<AnyNode> for GivenBack {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Sent {
                to: AMF, message, ..
            } => {
                if let Message::N2(octets) = message.without_keys() {
                    let message = ngap::Message::decode(&octets).expect("it was sent").message;
                    let is_back = matches!(message, ngap::Message::NasNonDeliveryIndication(_));
                    self.count += u32::from(is_back);
                }
            }
            EventKind::Reported(Event::Gnb(gnb::Event::PhoneReleased { reason, .. }))
                if *reason != gnb::ReleaseReason::HandedOver =>
            {
                self.lost.push(*reason);
            }
            _ => {}
        }
    }
}

/// The old gNB refuses the session, because the phone is on its way, so the new one is asked.
#[test]
fn a_session_can_open_while_its_phone_goes_to_another_gnb() {
    for at in (9560..=9660).step_by(10) {
        let yaml = while_a_phone_goes(&format!(
            "  lag: {{at: 0s, who: {{interface: radio}}, do: delay, by: 20ms, fault: false}}
  open: {{at: {at}ms, who: w-1, do: open_session, session: 2}}
"
        ));
        let mut simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
        let end = Time::ZERO.after(Duration::from_secs(13));
        simulation.sim.run_until(end, &mut ());
        let phone = simulation.sim.node(node(&simulation, "w-1")).unwrap();
        let AnyNode::Phone(phone) = phone else {
            panic!("not a phone");
        };
        assert_eq!(phone.data_sessions().count(), 2, "{yaml}");
    }
}

const ON_THE_MOVE: &str = include_str!("../../../../scenarios/on-the-move.yaml");

/// Runs until the end, and checks that nobody lost a packet or a session.
fn run_moves(yaml: &str) -> (Simulation, Handovers) {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|error| panic!("{yaml}{error:?}"));
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let mut log = Handovers::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    assert_eq!(simulation.outcome().1, [""; 0]);
    assert_eq!(simulation.wrong_steps(), [""; 0]);
    assert_eq!(missed(&simulation), 0);
    assert_eq!((&log.failed[..], &log.lost[..]), (&[][..], &[][..]));
    (simulation, log)
}

/// The radio decides about the bus, and the operator about the camera.
#[test]
fn a_step_leads_phones_to_another_gnb_during_heavy_traffic() {
    let unconnected = ON_THE_MOVE.replace("    tracking_area", "    xn: []\n    tracking_area");
    for (yaml, over_xn) in [(ON_THE_MOVE, true), (&unconnected, false)] {
        let (simulation, log) = run_moves(yaml);
        let east = node(&simulation, "east");
        for phone in ["bus-1", "bus-2", "bus-3", "bus-4", "bus-5", "camera-1"] {
            let phone = node(&simulation, phone);
            assert!(log.done.contains(&(phone, east)), "{phone}");
        }
        // Each visitor goes to a place of its own.
        let visitors = simulation.names.iter();
        let visitors = visitors.filter(|(_, name)| name.starts_with("visitors-"));
        let visitors: BTreeSet<_> = visitors.map(|(id, _)| id).collect();
        let goals = log.goals.iter().filter(|(id, _)| visitors.contains(id));
        let goals: BTreeSet<_> = goals.map(|(_, to)| (to.x, to.y)).collect();
        assert_eq!((visitors.len(), goals.len()), (20, 20));
        assert_eq!(log.paths[usize::from(!over_xn)], 0);
        assert!(log.paths[usize::from(over_xn)] >= 6);
    }
    let stays = ON_THE_MOVE.replace("  camera-changes", "  # camera-changes");
    let (simulation, log) = run_moves(&stays);
    let camera = node(&simulation, "camera-1");
    assert!(log.done.iter().all(|(phone, _)| *phone != camera));
}

/// Each round leads somewhere else, whatever another step does between two rounds.
#[test]
fn commuters_go_to_another_place_each_time() {
    let goals = |work: &str| {
        let yaml = format!(
            "
format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"]}}
radio: {{environment: urban_macro}}
gnbs:
  west: {{id: 000001/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}}}
phones: {{}}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west]
    area: {{from: {{x: 0, y: 0}}, to: {{x: 9, y: 9}}}}
timeline:
  home:
    at: 10s
    who: g
    do: move
    to: {{from: {{x: 0, y: 0}}, to: {{x: 200, y: 200}}}}
    speed: 100m/s
    every: 20s
    times: 4
{work}capture: {{interfaces: []}}
stop: {{at: 100s}}
"
        );
        let (_, log) = run_moves(&yaml);
        let goals: Vec<_> = log.goals.iter().map(|(_, to)| (to.x, to.y)).collect();
        goals
    };
    let home = goals("");
    let work = "  work: {at: 20s, who: g, do: move, every: 20s, times: 3, \
                mobility: {model: random_waypoint, speed: 9m/s}, \
                area: {from: {x: 400, y: 0}, to: {x: 600, y: 200}}}\n";
    let both = goals(work);
    assert_eq!((home.len(), both.len()), (4, 7));
    assert_eq!(BTreeSet::from_iter(&both).len(), 7);
    assert!(both.iter().step_by(2).eq(&home));
}

/// A change reaches the phone when it is about to go to `east`, which can have a limit.
fn change_at_handover(delay: u32, at: u32, change: &str, limits: &str) -> String {
    format!(
        "
format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], pcf: {{}}}}
limits:
  links: {{n2: {{delay: {delay}ms}}, n4: {{delay: {delay}ms}}, sbi: {{delay: {delay}ms}}}}
radio: {{environment: urban_macro}}
gnbs:
  west: {{id: 000001/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}, xn: []}}
  east: {{id: 000002/24, tracking_area: \"000001\", position: {{x: 500, y: 0}}, xn: []{limits}}}
contracts:
  month: {{data: {{included: 1GB, then: {{slow_down: {{session_rate: {{downlink: 1Mbps}}}}}}}}}}
phones:
  other: {{supi: imsi-999700000000002, gnbs: [east], position: {{x: 490, y: 10}}}}
  bus:
    supi: imsi-999700000000001
    contract: month
    gnbs: [west, east]
    position: {{x: 50, y: 20}}
    traffic: {{game: {{every: 1s, downlink: {{size: 100B}}}}}}
timeline:
  join: {{at: 1s, who: [bus, other], do: register}}
  open: {{at: 3s, who: bus, do: open_session}}
  drive: {{at: 5s, who: bus, do: move, to: {{x: 450, y: 20}}, speed: 90km/h}}
  change: {{at: {at}ms, {change}}}
capture: {{interfaces: []}}
stop: {{at: 25s}}
"
    )
}

/// Issue #1217. The gNB gave the handover up for the change, and the SMF the change for the handover,
/// so that with some delays both started over for ever.
#[test]
fn a_change_of_the_policy_and_a_handover_both_end() {
    let changes = [
        "who: pcf, do: change_policy, slice: \"1\", session_rate: {downlink: 5Mbps}",
        "who: pcf, do: change_policy, slice: \"1\", five_qi: 8",
        "who: pcf, do: change_policy, slice: \"1\", flows: {game: {streams: [game], five_qi: 80}}",
        "who: bus, do: use_up_data",
    ];
    for delay in [5, 50, 100] {
        for at in (14_600..15_300).step_by(20) {
            let change = changes[at as usize / 20 % changes.len()];
            let yaml = change_at_handover(delay, at, change, "");
            let (simulation, log) = run_moves(&yaml);
            let phones = ["bus", "east"].map(|name| node(&simulation, name));
            assert_eq!(log.done, [(phones[0], phones[1])], "{yaml}");
            assert_eq!((log.paths, log.changed), ([1, 0], 1), "{yaml}");
        }
    }
}

/// The same if the other gNB refuses the phone each time. Then a change is no reason to ask it sooner.
#[test]
fn a_change_of_the_policy_ends_at_a_phone_that_cannot_move() {
    let change = "who: pcf, do: change_policy, slice: \"1\", session_rate: {downlink: 5Mbps}";
    for delay in [25, 50, 100] {
        for at in (14_600..15_300).step_by(50) {
            let full = ", limits: {cell: {phones: 1}}";
            let yaml = change_at_handover(delay, at, change, full);
            let mut simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
            let mut log = Handovers::default();
            let end = Time::ZERO.after(Duration::from_secs(25));
            simulation.sim.run_until(end, &mut log);
            assert_eq!((&log.done[..], log.changed), (&[][..], 1), "{yaml}");
            assert!((3..6).contains(&log.paths[0]), "{:?} {yaml}", log.paths);
        }
    }
}

/// `at_gnb` finds phones that `validate` would refuse by their names.
#[test]
fn phones_that_never_hear_a_gnb_are_not_sent_there() {
    let yaml = "
format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"]}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: \"000001\", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: \"000001\", position: {x: 600, y: 0}}
phones:
  solo: {supi: imsi-999700000009001, gnb: west}
groups:
  goes:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    area: {from: {x: 290, y: 0}, to: {x: 290, y: 0}}
    open_session_after: 1s
  stays:
    count: 1
    first_supi: imsi-999700000000101
    gnbs: [west]
    area: {from: {x: 290, y: 0}, to: {x: 290, y: 0}}
    open_session_after: 1s
timeline:
  join: {at: 1s, who: [goes, stays, solo], do: register}
  open: {at: 2s, who: solo, do: open_session}
  order: {at: 5s, who: {at_gnb: west}, do: hand_over, to: east}
  ping: {at: 6s, who: [solo, stays], do: ping}
capture: {interfaces: []}
stop: {at: 30s}
";
    let (simulation, log) = run_moves(yaml);
    let went: BTreeSet<_> = log.done.iter().map(|(phone, _)| *phone).collect();
    assert_eq!(went, BTreeSet::from([node(&simulation, "goes-1")]));
}

/// Issue #507. A slow link to the AMF has a gNB ask twice to switch a path. The second request must
/// not bring a phone back that has moved on, or take a session away that is newer than the request. The
/// same goes for a copy that comes when the number of a session belongs to a newer one.
#[test]
fn a_late_request_does_not_bring_a_phone_back() {
    let scenario = |delay: &str, steps: &str| {
        format!(
            "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"]}}
radio: {{environment: urban_macro, measure_every: 100ms, handover: {{offset: 15, hysteresis: 15}}}}
gnbs:
  west: {{id: 000001/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}}}
  east: {{id: 000002/24, tracking_area: \"000001\", position: {{x: 100, y: 0}}{delay}}}
  north: {{id: 000003/24, tracking_area: \"000001\", position: {{x: 50, y: 90}}}}
phones: {{}}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000001001
    gnbs: [west, east, north]
    open_session_after: 500ms
    area: {{from: {{x: 50, y: 30}}, to: {{x: 51, y: 31}}}}
timeline:
  a: {{at: 20s, who: bus, do: register}}
  there: {{at: 40s, who: bus, do: hand_over, to: east}}
{steps}capture: {{interfaces: []}}
stop: {{at: 120s}}
"
        )
    };
    let on = "  on: {at: 44500ms, who: bus, do: hand_over, to: north}
  again: {at: 50s, who: bus, do: hand_over, to: north}
  ping: {at: 60s, who: bus, do: ping, every: 10s, times: 2}
";
    let open = "  late:
    when: {kind: sent, interface: xn, name: HandoverRequest}
    for: 1ms
    who: {interface: n2, from: east, to: amf}
    do: delay
    by: 6s
    count: 1
  open: {at: 44s, who: bus, do: open_session, session: 2}
  ping: {at: 60s, who: bus, do: ping, session: 2, every: 10s, times: 2}
";
    let anew = "  copy:
    at: 40s
    for: 1ms
    who: {interface: n2, from: east, to: amf}
    do: duplicate
    by: 6s
  close: {at: 42s, who: bus, do: close_session}
  open: {at: 44s, who: bus, do: open_session}
  ping: {at: 60s, who: bus, do: ping, every: 10s, times: 2}
";
    let slow = ", limits: {links: {n2: {delay: 2s}}}";
    let scenarios = [
        (scenario(slow, on), "north"),
        (scenario("", open), "east"),
        (scenario("", anew), "east"),
    ];
    for (yaml, last) in scenarios {
        let mut simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
        let mut log = Handovers::default();
        let end = Time::ZERO.after(Duration::from_secs(120));
        simulation.sim.run_until(end, &mut log);
        let phone = simulation.sim.node(node(&simulation, "bus-1")).unwrap();
        let AnyNode::Phone(phone) = phone else {
            panic!("not a phone");
        };
        assert_eq!(phone.answered_pings(), 2, "{yaml}");
        let (_, gnb) = log.done.last().unwrap();
        assert_eq!(*gnb, node(&simulation, last), "{yaml}");
    }
}
