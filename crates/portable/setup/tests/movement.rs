//! Phones that move, through the whole core, against `scenarios/moving-phones.yaml`.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_radio::Position;
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, INTERNET, Message, Simulation, Timer, UPF};
use rusty_core_types::PduSessionId;
use rusty_core_ue as ue;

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
        // It keeps the gNB for as long as it is connected.
        assert!(reports.iter().all(|(_, _, other)| other == gnb), "{phone}");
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

    // The bus is at the other end after 74 s.
    let mut log = Log::default();
    sim.run_until(at(70), &mut log);
    let last = |log: &Log| *log.0[&phone].last_key_value().expect("a report").1;
    assert_eq!(last(&log).1, west);
    let gone = Message::Uplink(gnb::Uplink::Release);
    sim.send(phone, west, gone, &mut ());
    let released = Message::Downlink(gnb::Downlink::Release);
    sim.send(west, phone, released, &mut ());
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
    let faults = "faults:\n  crash: {at: 5s, do: restart, node: west}\n";
    let scenario = Scenario::parse(&format!("{EXAMPLE}\n{faults}")).expect("a valid scenario");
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

#[test]
fn a_phone_moves_the_same_whatever_happens_around_it() {
    let before = run(EXAMPLE);
    let traffic = EXAMPLE.replace("device: smartphone", "device: camera");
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
