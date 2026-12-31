//! Phones and the core find together again after something went wrong.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{net::Ipv4Addr, time::Duration};

use rusty_core_amf as amf;
use rusty_core_codec::{nas::GmmCause, session::SessionType};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Between, Event, Message, Simulation, Timer};
use rusty_core_sim::Sim;
use rusty_core_types::{PduSessionId, Supi};
use rusty_core_udm as udm;
use rusty_core_ue as ue;
use serde_json::Value;

const ONE_REGISTRATION: &str = include_str!("../../../../scenarios/one-registration.yaml");

const METHODS: [&str; 2] = ["5g_aka", "eap_aka_prime"];

/// What the nodes reported. The measurements go on also if nothing happens.
#[derive(Default)]
struct Log(Vec<Event>);

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(report) = event.kind
            && !matches!(report, Event::Measured(_))
        {
            self.0.push(report.clone());
        }
    }
}

impl Log {
    fn count(&self, wanted: impl Fn(&Event) -> bool) -> usize {
        self.0.iter().filter(|event| wanted(event)).count()
    }

    fn registered(&self) -> usize {
        self.count(|event| matches!(event, Event::Amf(amf::Event::Registered { .. })))
    }

    fn recognized(&self) -> usize {
        self.count(|event| matches!(event, Event::Amf(amf::Event::Recognized(_))))
    }

    fn authenticated(&self) -> usize {
        self.count(|event| matches!(event, Event::Amf(amf::Event::Authenticated(_))))
    }
}

const fn second(number: u64) -> Time {
    Time::from_nanos(number * 1_000_000_000)
}

/// A run in which the phone is told to register at these times, in milliseconds.
struct Run {
    sim: Sim<AnyNode, Between>,
    amf: NodeId,
    phone: NodeId,
}

impl Run {
    fn new(times: &[u32]) -> Self {
        Self::with(times, "5g_aka")
    }

    fn with(times: &[u32], authentication: &str) -> Self {
        let step = "  join:\n    at: 1s\n    who: phone-1\n    do: register\n";
        let steps: String = (times.iter())
            .enumerate()
            .map(|(number, time)| {
                let step = step.replace("1s", &format!("{time}ms"));
                step.replace("join", &format!("join-{number}"))
            })
            .collect();
        let scenario = (ONE_REGISTRATION.replace(step, &steps)).replace("at: 2s", "at: 1h");
        let method = format!("gnb: gnb-1\n    authentication: {authentication}");
        let scenario = scenario.replace("gnb: gnb-1", &method);
        let scenario = Scenario::parse(&scenario).unwrap();
        let Simulation { sim, names, .. } = Simulation::new(&scenario).unwrap();
        let named = |name| *names.iter().find(|(_, other)| *other == name).unwrap().0;
        Self {
            sim,
            amf: named("amf"),
            phone: named("phone-1"),
        }
    }

    fn until(&mut self, seconds: u64) -> Log {
        let mut log = Log::default();
        self.sim.run_until(second(seconds), &mut log);
        log
    }

    fn amf(&self) -> &amf::Amf {
        match self.sim.node(self.amf) {
            Some(AnyNode::Amf(amf)) => amf,
            _ => panic!("no AMF"),
        }
    }

    /// Both sides agree that there is one phone, which is registered.
    fn assert_registered(&self) {
        let supi: Supi = "imsi-999700000000001".parse().unwrap();
        assert!(self.amf().registration(supi).is_some());
        assert_eq!(self.amf().connected_phones(), 1);
        let phone = self.sim.node(self.phone);
        assert!(matches!(phone, Some(AnyNode::Phone(phone)) if phone.is_registered()));
    }

    /// Changes the saved state, wherever it has a field with this name. Returns how often
    /// that was.
    fn change(&mut self, field: &str, change: impl Fn(&mut Value)) -> usize {
        fn visit(value: &mut Value, field: &str, change: &impl Fn(&mut Value)) -> usize {
            match value {
                Value::Object(fields) => (fields.iter_mut())
                    .map(|(name, value)| {
                        if name == field {
                            change(value);
                            1
                        } else {
                            visit(value, field, change)
                        }
                    })
                    .sum(),
                Value::Array(values) => values
                    .iter_mut()
                    .map(|value| visit(value, field, change))
                    .sum(),
                _ => 0,
            }
        }
        let mut saved = serde_json::to_value(&self.sim).unwrap();
        let changed = visit(&mut saved, field, &change);
        // Through text, because the state has maps with numbers as keys.
        self.sim = serde_json::from_str(&saved.to_string()).unwrap();
        changed
    }
}

/// The first request is still on its way through the core when the second one comes.
#[test]
fn two_registrations_at_once_end_in_one() {
    let mut run = Run::new(&[1000, 1000, 1000]);
    let log = run.until(100);
    run.assert_registered();
    assert_eq!(log.registered(), 1);
    // The gNB and the AMF have nothing left of the first two.
    let connected =
        log.count(|event| matches!(event, Event::Amf(amf::Event::PhoneConnected { .. })));
    let released = log.count(|event| matches!(event, Event::Amf(amf::Event::PhoneReleased(_))));
    assert_eq!(connected, released + 1);
}

/// The second registration comes at any point of the first one.
#[test]
fn a_collision_at_any_moment_ends_well() {
    for method in METHODS {
        collides_at_any_moment(method);
    }
}

fn collides_at_any_moment(method: &str) {
    let steps_of_one = {
        let mut run = Run::with(&[1000], method);
        run.until(0);
        let mut steps = 0;
        while (run.sim.next_time()).is_some_and(|next| next <= second(1)) {
            run.sim.step(&mut ());
            steps += 1;
        }
        steps
    };
    assert!(steps_of_one > 20);
    for moment in 0..=steps_of_one {
        let mut run = Run::with(&[1000], method);
        run.until(0);
        for _ in 0..moment {
            run.sim.step(&mut ());
        }
        let command = Message::Command(ue::Command::Register);
        run.sim.send(run.amf, run.phone, command, &mut ());
        run.until(100);
        run.assert_registered();
    }
}

#[test]
fn a_phone_registers_again_with_its_temporary_identity() {
    let mut run = Run::new(&[1000, 2000, 3000]);
    let log = run.until(100);
    run.assert_registered();
    assert_eq!(log.registered(), 3);
    assert_eq!(log.recognized(), 2);
    assert_eq!(log.authenticated(), 1);
}

/// The SIM is ahead of the UDM (TS 33.501 §6.1.3.3.2).
#[test]
fn a_sequence_number_that_does_not_fit_is_repaired() {
    let of_5g_aka = ue::Event::ChallengeRefused(GmmCause::SynchronizationFailure);
    let of_eap = ue::Event::EapChallengeRefused(ue::EapRefusal::WrongSequenceNumber);
    for (method, refused) in METHODS.into_iter().zip([of_5g_aka, of_eap]) {
        let mut run = Run::with(&[1000], method);
        let changed = run.change("accepted", |numbers| *numbers = vec![5000; 32].into());
        assert_eq!(changed, 1);
        let log = run.until(100);
        run.assert_registered();
        let refused = Event::Phone(refused);
        assert_eq!(log.count(|event| *event == refused), 1);
        let repaired = |event: &Event| matches!(event, Event::Udm(udm::Event::Resynchronized(_)));
        assert_eq!(log.count(repaired), 1);
        // Before any timer had to help.
        assert_eq!(run.until(1000).0, []);
    }
}

/// TS 24.501 §4.4.3.5.
#[test]
fn a_phone_gets_new_keys_before_its_counters_wrap_around() {
    let mut run = Run::new(&[1000, 2000, 3000]);
    run.until(1);
    for field in ["next_sent", "next_received"] {
        let near_the_end = (1 << 24) - 1000;
        // Of the AMF and the phone.
        assert_eq!(run.change(field, |count| *count = near_the_end.into()), 2);
    }
    let log = run.until(2);
    run.assert_registered();
    assert_eq!((log.recognized(), log.authenticated()), (1, 1));
    // The new ones last.
    let log = run.until(100);
    run.assert_registered();
    assert_eq!((log.recognized(), log.authenticated()), (1, 0));
}

/// The AUSF does not exist for a while. The phone gives up first or the AMF does, and in
/// the end nothing is left of the attempts.
#[test]
fn a_phone_registers_once_the_core_answers_again() {
    let mut run = Run::new(&[1000]);
    let ausf = NodeId::new(2, 0);
    let whole = run.sim.node(ausf).cloned().unwrap();
    let nodes: Vec<_> = (run.sim.nodes())
        .filter(|(id, _)| *id != ausf)
        .map(|(id, node)| (id, node.clone()))
        .collect();
    let mut sim = Sim::with_hook(1, run.sim.hook().clone());
    for (id, node) in nodes {
        sim.insert(id, node, Time::ZERO).unwrap();
    }
    run.sim = sim;
    let log = run.until(60);
    let cause = GmmCause::ProtocolErrorUnspecified;
    let rejected = ue::Event::RegistrationFailed(ue::Failure::Rejected(cause));
    assert_eq!(
        log.count(|event| *event == Event::Phone(rejected.clone())),
        1
    );
    assert_eq!(run.amf().connected_phones(), 0);

    let now = run.sim.now();
    run.sim.insert(ausf, whole, now).unwrap();
    // T3502, because the core said that it cannot help.
    run.until(1000);
    run.assert_registered();
}

/// A registered phone and the core are content with silence.
#[test]
fn nothing_happens_once_everyone_is_registered() {
    let mut run = Run::new(&[1000]);
    run.until(1);
    assert_eq!(run.until(3600).0, []);
    run.assert_registered();
}

/// A phone comes back after a pause, and the first messages of one node get lost, or already the one
/// that ended its connection. It pings all the time, and gets answers again in the end. The same if only
/// the session was quiet, and the connection stays.
#[test]
fn a_session_gets_its_user_plane_back_after_lost_messages() {
    let area = "tracking_area: \"000001\"";
    comes_back(area, &format!("{area}\n    inactivity_timer: 5s"));
    comes_back("network:", "network:\n  session_inactivity_timer: 5s");
}

fn comes_back(key: &str, with_timer: &str) {
    for (interface, from, start, most) in [
        ("radio", "gnb-1", 19, 5),
        ("radio", "gnb-1", 5, 5),
        ("n2", "gnb-1", 19, 5),
        ("n2", "amf", 19, 5),
        // After four tries without an answer, the AMF gives the session up on both sides.
        ("sbi", "amf", 19, 3),
        ("sbi", "smf", 19, 3),
    ] {
        for count in 1..=most {
            let fault = format!(
                "timeline:\n  loss: {{at: {start}s, do: drop, who: {{interface: {interface}, from: {from}}}, count: {count}}}"
            );
            let scenario = ONE_REGISTRATION
                .replacen("timeline:", &fault, 1)
                .replace(key, with_timer)
                .replace("at: 2s", "at: 1h");
            let scenario = Scenario::parse(&scenario).unwrap();
            let Simulation { mut sim, names, .. } = Simulation::new(&scenario).unwrap();
            let phone = *names.iter().find(|(_, name)| *name == "phone-1").unwrap().0;
            let session = PduSessionId::new(1).unwrap();
            sim.run_until(second(2), &mut ());
            let open = ue::Command::OpenSession {
                session,
                dnn: None,
                session_type: SessionType::Ipv4,
            };
            sim.send(phone, phone, open.into(), &mut ());
            let mut log = Log::default();
            // After five tries without an answer, the phone waits a minute (TS 24.501 §5.6.1.7).
            for at in 20..200 {
                sim.run_until(second(at), &mut ());
                let to = Ipv4Addr::new(198, 51, 100, 1);
                let ping = ue::Command::Ping { session, to };
                sim.send(phone, phone, ping.into(), &mut ());
                if at >= 190 {
                    sim.run_until(second(at).after(Duration::from_millis(1)), &mut log);
                }
            }
            let is_answer =
                |event: &Event| matches!(event, Event::Phone(ue::Event::PingAnswered { .. }));
            assert_eq!(
                log.count(is_answer),
                10,
                "{with_timer}, {interface} from {from} at {start} s, {count}"
            );
        }
    }
}
