//! Phones that leave the real core, over and over.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_amf as amf;
use rusty_core_codec::nas::GmmCause;
use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::{PduSessionId, Supi};
use rusty_core_ue::{self as ue, Command};

const ONE_REGISTRATION: &str = include_str!("../../../../scenarios/one-registration.yaml");
/// Tells the phone what to do.
const OUTSIDE: NodeId = NodeId::new(8, 0);
const WAYS_TO_LEAVE: [&str; 3] = ["deregister", "switch_off", "network_deregister"];

/// What nodes reported.
#[derive(Default)]
struct Reports(Vec<Event>);

impl Observer<AnyNode> for Reports {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(report) = event.kind {
            self.0.push(report.clone());
        }
    }
}

struct Network {
    simulation: Simulation,
    supi: Supi,
}

impl Network {
    /// One phone that does these things, each after a number of milliseconds.
    fn new(steps: &[(u64, &str)]) -> Self {
        let numbers = 100..;
        let steps = numbers.zip(steps).map(|(number, (millis, action))| {
            format!("  s{number}: {{at: {millis}ms, who: phone-1, do: {action}}}\n")
        });
        let (start, _) = ONE_REGISTRATION.split_once("timeline:").unwrap();
        let (_, end) = ONE_REGISTRATION.split_once("capture:").unwrap();
        let end = end.replace("at: 2s", "at: 1h");
        let steps = String::from_iter(steps);
        let yaml = format!("{start}timeline:\n{steps}\ncapture:{end}");
        let scenario = Scenario::parse(&yaml).unwrap();
        Self {
            simulation: Simulation::new(&scenario).unwrap(),
            supi: "imsi-999700000000001".parse().unwrap(),
        }
    }

    fn phone_is_registered(&self) -> bool {
        let phone = self.simulation.sim.node(self.node("phone-1"));
        matches!(phone, Some(AnyNode::Phone(phone)) if phone.is_registered())
    }

    fn node(&self, name: &str) -> NodeId {
        let mut names = self.simulation.names.iter();
        *names.find(|(_, other)| *other == name).unwrap().0
    }

    fn run_until(&mut self, millis: u64) -> Vec<Event> {
        let mut reports = Reports::default();
        let end = Time::ZERO.after(Duration::from_millis(millis));
        self.simulation.sim.run_until(end, &mut reports);
        reports.0
    }

    /// Sends messages at the same time, and returns what follows within a second.
    fn send(&mut self, messages: impl IntoIterator<Item = (NodeId, Message)>) -> Vec<Event> {
        let sim = &mut self.simulation.sim;
        for (to, message) in messages {
            sim.send(OUTSIDE, to, message, &mut ());
        }
        let mut reports = Reports::default();
        sim.run_until(sim.now().after(Duration::from_secs(1)), &mut reports);
        reports.0
    }

    /// The phone loses its connection, which the gNB tells it.
    fn disconnect(&mut self) {
        let [phone, gnb] = ["phone-1", "gnb-1"].map(|name| self.node(name));
        let release = Message::Downlink(Downlink::Release);
        let mut reports = Reports::default();
        let sim = &mut self.simulation.sim;
        sim.send(gnb, phone, release, &mut reports);
        sim.run_until(sim.now(), &mut reports);
        let dropped = |event: &Event| matches!(event, Event::Phone(ue::Event::Unexpected { .. }));
        assert!(!reports.0.iter().any(dropped), "{:?}", reports.0);
    }

    /// How many data sessions the phone, the SMF and the UPF have, if the phone and the core
    /// agree on whether it is registered.
    fn sessions(&self, is_registered: bool) -> [usize; 3] {
        let sim = &self.simulation.sim;
        let [mut of_phone, mut of_smf, mut of_upf] = [usize::MAX; 3];
        for (_, node) in sim.nodes() {
            match node {
                AnyNode::Amf(amf) => {
                    assert_eq!(amf.registration(self.supi).is_some(), is_registered);
                    assert_eq!(amf.connected_phones(), usize::from(is_registered));
                }
                AnyNode::Ausf(ausf) => assert!(ausf.is_idle()),
                AnyNode::Udm(udm) => {
                    assert_eq!(udm.serving_amf(self.supi).is_some(), is_registered);
                }
                AnyNode::Smf(smf) => of_smf = smf.sessions().count(),
                AnyNode::Upf(upf) => of_upf = upf.sessions().count(),
                AnyNode::Phone(phone) => {
                    assert_eq!(phone.is_registered(), is_registered);
                    of_phone = phone.data_sessions().count();
                }
                AnyNode::Gnb(gnb) => {
                    let sessions = gnb.data_sessions(self.node("phone-1")).count();
                    assert!(is_registered || sessions == 0);
                }
                AnyNode::Nssf(_)
                | AnyNode::Pcf(_)
                | AnyNode::Eir(_)
                | AnyNode::Nsacf(_)
                | AnyNode::DataNetwork(_) => {}
            }
        }
        [of_phone, of_smf, of_upf]
    }

    /// The state of every node, without what only counts up or is random.
    fn state(&self) -> String {
        let nodes = self.simulation.sim.nodes();
        let mut state = serde_json::to_string(&Vec::from_iter(nodes)).unwrap();
        state.retain(|character| !character.is_ascii_hexdigit());
        state
    }
}

/// Whether the AMF got a phone on a new connection.
fn has_connected(reports: &[Event]) -> bool {
    let connected = |event: &Event| matches!(event, Event::Amf(amf::Event::PhoneConnected { .. }));
    reports.iter().any(connected)
}

fn departures(reports: &[Event]) -> Vec<String> {
    let departures = reports.iter().filter_map(|event| match event {
        Event::Amf(amf::Event::Deregistered { departure, .. }) => Some(format!("{departure:?}")),
        Event::Phone(ue::Event::Deregistered(departure)) => Some(format!("phone {departure:?}")),
        _ => None,
    });
    departures.collect()
}

/// Every way to leave, several times, with data sessions that nobody closed.
#[test]
fn a_phone_that_comes_and_goes_leaves_nothing_behind() {
    const ROUNDS: usize = 10;
    let ways = WAYS_TO_LEAVE.repeat(ROUNDS);
    let mut steps = Vec::new();
    for (way, number) in ways.iter().zip(1..) {
        let at = number * 10_000;
        steps.extend([
            (at, "register"),
            (at + 1000, "open_session"),
            (at + 1000, "open_session, session: 2"),
            (at + 2000, "ping"),
            (at + 2000, "ping, session: 2"),
            (at + 3000, way),
        ]);
    }
    let mut network = Network::new(&steps);
    let mut states = [const { Vec::new() }; 3];
    for (way, number) in ways.iter().zip(1..) {
        let at = number * 10_000;
        network.run_until(at + 2900);
        assert_eq!(network.sessions(true), [2, 2, 2]);

        let reports = network.run_until(at + 9900);

        let departure = match *way {
            "deregister" => "Wanted",
            "switch_off" => "SwitchedOff",
            _ => "Removed(ServicesNotAllowed)",
        };
        let of_phone = match *way {
            "network_deregister" => "phone Removed(Some(ServicesNotAllowed))".to_owned(),
            _ => format!("phone {departure}"),
        };
        let mut told = departures(&reports);
        told.sort();
        assert_eq!(told, [departure.to_owned(), of_phone]);
        assert_eq!(network.sessions(false), [0, 0, 0]);
        let position = WAYS_TO_LEAVE.iter().position(|other| other == way);
        states[position.unwrap()].push(network.state());
    }
    let expected = network.simulation.expected();
    assert_eq!(expected.registered, [].into());
    assert_eq!(expected.sessions, [].into());
    // The first three rounds are different: nobody has registered before, and the core remembers
    // the requests of the last 75 seconds.
    for states in &mut states {
        states.drain(..3);
        states.dedup();
        assert_eq!(states.len(), 1);
    }
    let phone = network.node("phone-1");
    let Some(AnyNode::Phone(phone)) = network.simulation.sim.node(phone) else {
        panic!("no phone");
    };
    assert_eq!(phone.answered_pings(), 60);
}

/// The radio fails, and the phone leaves on a new connection.
#[test]
fn a_phone_without_a_connection_can_leave() {
    for command in [Command::Deregister, Command::SwitchOff] {
        let mut network = Network::new(&[(1000, "register"), (2000, "open_session")]);
        network.run_until(3000);
        network.disconnect();
        // The core has not noticed anything.
        let phone = network.node("phone-1");
        let reports = network.send([(phone, command.into())]);
        assert!(has_connected(&reports), "{reports:?}");
        assert_eq!(departures(&reports).len(), 2, "{reports:?}");
        assert_eq!(network.sessions(false), [0, 0, 0]);
    }
}

/// The phone does not learn it, but can register again.
#[test]
fn a_phone_without_a_connection_can_be_removed() {
    let mut network = Network::new(&[(1000, "register"), (2000, "open_session")]);
    network.run_until(3000);
    let [phone, gnb, amf] = ["phone-1", "gnb-1", "amf"].map(|name| network.node(name));
    let sim = &mut network.simulation.sim;
    sim.send(phone, gnb, Message::Uplink(Uplink::Release), &mut ());
    network.disconnect();
    let removal = amf::Command::Deregister {
        supi: network.supi,
        cause: GmmCause::ServicesNotAllowed,
    };
    let reports = network.send([(amf, removal.into())]);
    assert_eq!(departures(&reports), ["Removed(ServicesNotAllowed)"]);
    assert!(network.phone_is_registered(), "it does not know yet");

    let reports = network.send([(phone, Command::Register.into())]);
    assert!(has_connected(&reports), "{reports:?}");
    assert_eq!(network.sessions(true), [0, 0, 0]);
    let session = PduSessionId::new(1).unwrap();
    assert_eq!(
        network.simulation.expected().sessions,
        [(phone, session)].into()
    );
}

/// TS 24.501 §5.5.2.2.6 d and §5.5.2.3.5 d: whoever is first, both agree in the end.
#[test]
fn the_phone_and_the_network_can_end_the_registration_at_once() {
    for own in ["deregister", "switch_off"] {
        for order in [[own, "network_deregister"], ["network_deregister", own]] {
            let [first, second] = order.map(|way| (2000, way));
            let mut network = Network::new(&[
                (1000, "register"),
                (1500, "open_session"),
                first,
                second,
                (100_000, "register"),
            ]);
            let reports = network.run_until(90_000);
            assert_eq!(departures(&reports).len(), 2, "{reports:?}");
            assert_eq!(network.sessions(false), [0, 0, 0]);
            network.run_until(101_000);
            assert_eq!(network.sessions(true), [0, 0, 0]);
        }
    }
}

/// The AMF hears of the removal first, so the phone registers after it (TS 24.501
/// §5.5.2.3.5 d).
#[test]
fn a_registration_wins_over_a_removal_at_the_same_time() {
    for start in [&[][..], &[(1000, "register"), (1500, "open_session")]] {
        for ways in [
            ["register", "network_deregister"],
            ["network_deregister", "register"],
        ] {
            if start.is_empty() && ways[0] == "network_deregister" {
                continue; // `validate` refuses it.
            }
            let mut steps = start.to_vec();
            steps.extend(ways.map(|way| (2000, way)));
            let mut network = Network::new(&steps);
            network.run_until(60_000);
            assert!(!network.simulation.expected().registered.is_empty());
            assert_eq!(network.simulation.expected().sessions, [].into());
            assert_eq!(network.sessions(true), [0, 0, 0]);
        }
    }
}

/// While the registration, or the opening of a session, is still under way.
#[test]
fn a_phone_can_leave_at_any_moment() {
    for steps in [
        &[(1000, "register")][..],
        &[(1000, "register"), (2000, "open_session")],
        &[(1000, "register"), (2000, "register")],
    ] {
        for way in WAYS_TO_LEAVE {
            let mut network = Network::new(steps);
            let last = steps.last().unwrap().0;
            network.run_until(last - 1);
            // One step of the simulation later each time, until nothing more happens then.
            let before = network.simulation.sim.clone();
            for wait in 0.. {
                network.simulation.sim = before.clone();
                let sim = &mut network.simulation.sim;
                for _ in 0..wait {
                    sim.step(&mut ());
                }
                let is_over = sim.now() > Time::ZERO.after(Duration::from_millis(last));
                let [phone, amf] = ["phone-1", "amf"].map(|name| network.node(name));
                let message = match way {
                    "deregister" => (phone, Command::Deregister.into()),
                    "switch_off" => (phone, Command::SwitchOff.into()),
                    _ => {
                        let supi = network.supi;
                        let cause = GmmCause::ServicesNotAllowed;
                        (amf, amf::Command::Deregister { supi, cause }.into())
                    }
                };
                network.send([message]);
                network.run_until(last + 60_000);
                let is_registered = network.phone_is_registered();
                let sessions = network.sessions(is_registered);
                assert!(
                    is_registered || sessions == [0, 0, 0],
                    "{way} after {wait} steps"
                );
                if is_over {
                    assert!(wait > 1);
                    break;
                }
            }
        }
    }
}
