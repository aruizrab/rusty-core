//! Several real gNBs at one real core, one of which fails or loses its association.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{fmt::Write, time::Duration};

use rusty_core_amf as amf;
use rusty_core_codec::{
    nas::sm::SmCause,
    ngap::{Cause, CauseMisc, Message as Ngap, NgReset, ResetType},
    session::SessionType,
};
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::{PduSessionId, Supi};
use rusty_core_ue::{self as ue, Command};

const ONE_REGISTRATION: &str = include_str!("../../../../scenarios/one-registration.yaml");
/// Tells the phones what to do.
const OUTSIDE: NodeId = NodeId::new(8, 0);
const GNBS: usize = 3;
const PHONES_PER_GNB: usize = 2;

/// What nodes reported.
#[derive(Default)]
struct Reports(Vec<(NodeId, Event)>);

impl Observer<AnyNode> for Reports {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(report) = event.kind {
            self.0.push((event.node, report.clone()));
        }
    }
}

/// What can happen between a gNB and the AMF.
#[derive(Clone, Copy, Debug)]
enum Failure {
    /// The association is lost.
    Loss,
    /// Each tells the other to forget everything.
    Reset,
}

const FAILURES: [Failure; 2] = [Failure::Loss, Failure::Reset];

struct Network(Simulation);

impl Network {
    /// The phones 0 and 1 belong to the first gNB, 2 and 3 to the second, and so on. Each
    /// does these things, at a number of milliseconds.
    fn new(steps: &[(u64, &str)]) -> Self {
        let (start, _) = ONE_REGISTRATION.split_once("gnbs:").unwrap();
        let (_, end) = ONE_REGISTRATION.split_once("capture:").unwrap();
        let [mut gnbs, mut phones, mut timeline] = [const { String::new() }; 3];
        for gnb in 0..GNBS {
            writeln!(
                gnbs,
                "  gnb-{gnb}: {{id: 00000{gnb}/24, tracking_area: \"000001\"}}"
            )
            .unwrap();
        }
        for phone in 0..GNBS * PHONES_PER_GNB {
            let gnb = phone / PHONES_PER_GNB;
            writeln!(
                phones,
                "  phone-{phone}: {{supi: {}, gnb: gnb-{gnb}}}",
                supi(phone)
            )
            .unwrap();
        }
        for (number, (at, action)) in (100..).zip(steps) {
            for phone in 0..GNBS * PHONES_PER_GNB {
                writeln!(
                    timeline,
                    "  s{number}-{phone}: {{at: {at}ms, who: phone-{phone}, do: {action}}}"
                )
                .unwrap();
            }
        }
        let end = end.replace("at: 2s", "at: 1h");
        let yaml = format!(
            "{start}gnbs:\n{gnbs}\nphones:\n{phones}\ntimeline:\n{timeline}\ncapture:{end}"
        );
        let scenario = Scenario::parse(&yaml).unwrap();
        Self(Simulation::new(&scenario).unwrap())
    }

    fn node(&self, name: &str) -> NodeId {
        let mut names = self.0.names.iter();
        *names.find(|(_, other)| *other == name).unwrap().0
    }

    fn gnb(&self, number: usize) -> NodeId {
        self.node(&format!("gnb-{number}"))
    }

    fn amf(&self) -> &amf::Amf {
        match self.0.sim.node(self.node("amf")) {
            Some(AnyNode::Amf(amf)) => amf,
            _ => panic!("no AMF"),
        }
    }

    fn run_for(&mut self, time: Duration) -> Vec<(NodeId, Event)> {
        let mut reports = Reports::default();
        let end = self.0.sim.now().after(time);
        self.0.sim.run_until(end, &mut reports);
        reports.0
    }

    /// Both ends of N2 learn of a failure at the same time.
    fn fail(&mut self, gnb: usize, failure: Failure) {
        let message = match failure {
            Failure::Loss => Message::N2Lost,
            Failure::Reset => {
                let reset = Ngap::from(NgReset {
                    cause: Some(Cause::Misc(CauseMisc::Unspecified)),
                    reset: ResetType::All,
                });
                Message::N2(reset.encode().unwrap())
            }
        };
        let [gnb, amf] = [self.gnb(gnb), self.node("amf")];
        let sim = &mut self.0.sim;
        sim.send(gnb, amf, message.clone(), &mut ());
        sim.send(amf, gnb, message, &mut ());
    }

    /// Whether each phone takes itself for registered.
    fn registered(&self) -> Vec<bool> {
        let phones = 0..GNBS * PHONES_PER_GNB;
        let is_registered = phones.map(|number| {
            let node = self.0.sim.node(self.node(&format!("phone-{number}")));
            matches!(node, Some(AnyNode::Phone(phone)) if phone.is_registered())
        });
        is_registered.collect()
    }

    /// The phones that are connected and registered, as the AMF sees it.
    fn served(&self) -> Vec<usize> {
        let phones = 0..GNBS * PHONES_PER_GNB;
        let served = |number: &usize| self.amf().registration(supi(*number)).is_some();
        phones.filter(served).collect()
    }

    /// Every phone registers anew, and everyone is served in the end.
    fn assert_all_can_register(&mut self) {
        for number in 0..GNBS * PHONES_PER_GNB {
            let phone = self.node(&format!("phone-{number}"));
            let command = Command::Register.into();
            self.0.sim.send(OUTSIDE, phone, command, &mut ());
        }
        self.run_for(Duration::from_secs(60));
        assert_eq!(self.registered(), [true; GNBS * PHONES_PER_GNB]);
        assert_eq!(self.served(), Vec::from_iter(0..GNBS * PHONES_PER_GNB));
        assert_eq!(self.amf().connected_phones(), GNBS * PHONES_PER_GNB);
        for (_, node) in self.0.sim.nodes() {
            if let AnyNode::Gnb(gnb) = node {
                assert!(gnb.is_ready());
            }
        }
    }
}

fn supi(phone: usize) -> Supi {
    format!("imsi-99970000000000{phone}").parse().unwrap()
}

#[test]
fn a_failure_only_affects_the_phones_of_one_gnb() {
    for failure in FAILURES {
        let mut network = Network::new(&[(1000, "register"), (2000, "open_session")]);
        network.run_for(Duration::from_secs(5));
        assert_eq!(network.served(), [0, 1, 2, 3, 4, 5]);

        network.fail(1, failure);
        let reports = network.run_for(Duration::from_secs(5));

        assert_eq!(network.served(), [0, 1, 4, 5], "{failure:?}");
        // The phones stay registered without a connection.
        assert_eq!(network.registered(), [true; 6]);
        let failed = network.gnb(1);
        let of_gnbs = reports.iter().filter_map(|(node, event)| match event {
            Event::Gnb(gnb::Event::PhoneReleased { .. }) => Some(*node),
            _ => None,
        });
        assert_eq!(of_gnbs.collect::<Vec<_>>(), [failed, failed]);
        for number in 0..GNBS * PHONES_PER_GNB {
            let phone = network.node(&format!("phone-{number}"));
            let gnb = network.gnb(number / PHONES_PER_GNB);
            let Some(AnyNode::Gnb(node)) = network.0.sim.node(gnb) else {
                panic!("no gNB");
            };
            let sessions = node.data_sessions(phone).count();
            assert_eq!(sessions, usize::from(gnb != failed));
        }
        network.assert_all_can_register();
    }
}

/// Also while phones register or open sessions, and while messages are on their way.
#[test]
fn a_failure_can_come_at_any_moment() {
    for steps in [
        &[(1000, "register")][..],
        &[(1000, "register"), (2000, "open_session")],
    ] {
        let mut network = Network::new(steps);
        let last = steps.last().unwrap().0;
        // The setup of the gNBs can also fail.
        if steps.len() > 1 {
            network.run_for(Duration::from_millis(last - 1));
        }
        let end = Time::ZERO.after(Duration::from_millis(last + 900));
        let mut count = 0;
        // A few steps of the simulation later each time, until nothing more happens. The
        // number has no factor in common with that of the phones or gNBs.
        while network.0.sim.next_time().is_some_and(|next| next < end) {
            let before = network.0.sim.clone();
            for failure in FAILURES {
                network.fail(1, failure);
                network.run_for(Duration::from_secs(60));
                let served = network.served();
                assert!([0, 1, 4, 5].iter().all(|phone| served.contains(phone)));
                network.assert_all_can_register();
                network.0.sim = before.clone();
            }
            for _ in 0..7 {
                network.0.sim.step(&mut ());
            }
            count += 1;
        }
        assert!(count > 10, "{count}");
    }
}

#[test]
fn a_saved_run_recovers_like_the_original() {
    let mut network = Network::new(&[(1000, "register")]);
    network.run_for(Duration::from_secs(2));
    network.fail(1, Failure::Loss);
    network.run_for(Duration::from_millis(500));
    let saved = serde_json::to_string(&network.0.sim).unwrap();
    network.assert_all_can_register();
    let after = serde_json::to_string(&network.0.sim).unwrap();

    network.0.sim = serde_json::from_str(&saved).unwrap();
    network.assert_all_can_register();
    assert_eq!(serde_json::to_string(&network.0.sim).unwrap(), after);
}

/// The phones lost their connections, so they ask for a service first.
#[test]
fn a_phone_that_lost_its_connection_can_still_open_and_close_sessions() {
    for failure in FAILURES {
        let mut network = Network::new(&[(1000, "register"), (2000, "open_session")]);
        network.run_for(Duration::from_secs(5));
        network.fail(1, failure);
        network.run_for(Duration::from_secs(5));
        assert_eq!(network.served(), [0, 1, 4, 5]);
        let [closing, opening] = [2, 3].map(|number| network.node(&format!("phone-{number}")));
        let commands = [
            (closing, Command::CloseSession(session(1))),
            (
                opening,
                Command::OpenSession {
                    session: session(2),
                    session_type: SessionType::Ipv4,
                    dnn: None,
                },
            ),
        ];
        for (phone, command) in commands {
            network.0.sim.send(OUTSIDE, phone, command.into(), &mut ());
        }

        let reports = network.run_for(Duration::from_secs(5));

        assert_eq!(network.served(), [0, 1, 2, 3, 4, 5]);
        let of_phones = |event: &ue::Event| {
            let event = Event::Phone(event.clone());
            Vec::from_iter(
                (reports.iter())
                    .filter(|(_, other)| *other == event)
                    .map(|(node, _)| *node),
            )
        };
        assert_eq!(of_phones(&ue::Event::ServiceAccepted), [closing, opening]);
        let closed = ue::Event::SessionClosed {
            session: session(1),
            reason: ue::SessionEnd::Released(SmCause::RegularDeactivation),
        };
        assert_eq!(of_phones(&closed), [closing]);
        // Nobody had to register again.
        let is_registration = |(_, event): &(_, Event)| {
            matches!(event, Event::Amf(amf::Event::RegistrationRequested { .. }))
        };
        assert!(!reports.iter().any(is_registration));
        // The phone and the core agree.
        for (phone, numbers) in [(closing, &[][..]), (opening, &[1, 2])] {
            let Some(AnyNode::Phone(node)) = network.0.sim.node(phone) else {
                panic!("no phone");
            };
            let sessions = node.data_sessions().map(|(id, _)| id.get());
            assert_eq!(Vec::from_iter(sessions), numbers);
        }
        let Some(AnyNode::Smf(smf)) = network.0.sim.node(network.node("smf")) else {
            panic!("no SMF");
        };
        assert_eq!(smf.sessions().count(), GNBS * PHONES_PER_GNB);
    }
}

fn session(number: u8) -> PduSessionId {
    PduSessionId::new(number).unwrap()
}
