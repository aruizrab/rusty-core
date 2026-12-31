//! Phones that vanish without a word and join again, through the whole core (TS 24.501
//! §5.5.1.2.8 f and §5.3.7).

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_amf as amf;
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, StepEvent, Timer};
use rusty_core_types::collections::BTreeSet;
use rusty_core_ue::{self as ue, Command};

const DEAD_BATTERY: &str = include_str!("../../../../scenarios/dead-battery.yaml");
const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
/// The core gives up a phone after ten minutes without a word.
const PHONE: &str = r#"
format: 2
seed: 1
network:
  plmn: 999-70
  slices: ["1"]
  periodic_update: 1min
gnbs:
  gnb-1:
    id: 000001/24
    tracking_area: "000001"
phones:
  phone-1:
    supi: imsi-999700000000001
    gnb: gnb-1
groups:
  crowd:
    count: 3
    first_supi: imsi-999700000001001
    gnbs: [gnb-1]
    open_session_after: 100ms
    traffic: {app: {every: 1s, uplink: {packets: 1, octets: 100}}}
capture: {interfaces: []}
stop: {at: 30min}
timeline:
"#;

/// What is of interest here, with the time in milliseconds.
#[derive(Default)]
struct Log {
    said: Vec<(u128, NodeId, String)>,
    /// Who was told what because of an `Undone`.
    undone: BTreeSet<u64>,
    told: Vec<(u128, NodeId)>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let at = event.time.since(Time::ZERO).as_millis();
        let mut say = |what: &str| self.said.push((at, event.node, what.to_owned()));
        match event.kind {
            EventKind::Reported(Event::Phone(event)) => match event {
                ue::Event::Vanished => say("vanished"),
                ue::Event::CameBack => say("came back"),
                ue::Event::Registered { .. } => say("registered"),
                ue::Event::SessionOpened { .. } => say("opened"),
                _ => {}
            },
            EventKind::Reported(Event::Amf(event)) => match event {
                amf::Event::StillRegistered(_) => say("still registered"),
                amf::Event::Recognized(_) => say("recognized"),
                amf::Event::Deregistered { departure, .. } => say(&format!("{departure:?}")),
                _ => {}
            },
            EventKind::Reported(Event::Gnb(gnb::Event::PhoneReleased {
                reason: gnb::ReleaseReason::PhoneSilent,
                ..
            })) => say("silent"),
            EventKind::Reported(Event::Step(StepEvent::Undone(_))) => {
                say("undone");
                self.undone.insert(event.id.as_u64());
            }
            EventKind::Sent { to, message }
                if matches!(message.without_keys(), Message::Command(Command::Register)) =>
            {
                let cause = event.cause.unwrap().as_u64();
                if self.undone.contains(&cause) {
                    self.told.push((at, to));
                }
            }
            _ => {}
        }
    }
}

impl Log {
    fn times(&self, what: &str) -> Vec<u128> {
        let said = self.said.iter().filter(|(_, _, said)| said == what);
        said.map(|(at, ..)| *at).collect()
    }
}

fn ready(yaml: &str) -> Simulation {
    Simulation::new(&Scenario::parse(yaml).unwrap_or_else(|error| panic!("{yaml}{error:?}")))
        .unwrap()
}

/// Runs until the end. What the steps expect has to be true then.
fn run(yaml: &str) -> (Simulation, Log) {
    let mut simulation = ready(yaml);
    let mut log = Log::default();
    let end = Scenario::parse(yaml).unwrap().stop.at;
    simulation.sim.run_until(Time::ZERO.after(end), &mut log);
    assert_eq!(simulation.outcome().1, [""; 0], "{yaml}");
    assert_eq!(simulation.wrong_steps(), [""; 0], "{yaml}");
    assert_agrees(&simulation, yaml);
    (simulation, log)
}

fn with(steps: &[&str]) -> String {
    let steps = steps.iter().map(|step| format!("  {step}\n"));
    format!("{PHONE}{}", steps.collect::<String>())
}

/// Nothing is left of a former life: whoever is registered has one connection at most, and the
/// SMF and the UPF have the sessions that the phones have.
fn assert_agrees(simulation: &Simulation, what: &str) {
    let nodes = || simulation.sim.nodes().map(|(_, node)| node);
    let phones = nodes().filter_map(|node| match node {
        AnyNode::Phone(phone) if phone.is_registered() => Some(phone),
        _ => None,
    });
    let phones: Vec<_> = phones.collect();
    let sessions: usize = phones.iter().map(|it| it.data_sessions().count()).sum();
    for node in nodes() {
        match node {
            AnyNode::Amf(amf) => {
                for phone in &phones {
                    assert!(amf.registration(phone.supi()).is_some(), "{what}");
                }
                assert!(amf.connected_phones() <= phones.len(), "{what}");
            }
            AnyNode::Smf(smf) => assert_eq!(smf.sessions().count(), sessions, "{what}"),
            AnyNode::Upf(upf) => assert_eq!(upf.sessions().count(), sessions, "{what}"),
            _ => {}
        }
    }
}

const JOIN: &str = "join: {at: 1s, who: phone-1, do: register}";
const OPEN: &str = "open: {at: 2s, who: phone-1, do: open_session}";

/// It comes back while the network counts it as registered, before and after the gNB noticed, and
/// after the network gave it up. With its keys, the AMF recognizes it.
#[test]
fn a_phone_comes_back_whatever_the_network_knows() {
    for (away, is_noticed, is_given_up) in [
        ("1ns", false, false),
        ("2s", false, false),
        ("8s", true, false),
        ("7min", true, false),
        ("15min", true, true),
    ] {
        for keeps_keys in [false, true] {
            let gone = format!(
                "gone: {{at: 5s, for: {away}, who: phone-1, do: vanish, keeps_keys: {keeps_keys}}}"
            );
            let again = "again: {after: gone, wait: 1s, who: phone-1, do: open_session}";
            let (_, log) = run(&with(&[JOIN, OPEN, &gone, again]));

            let what = format!("{away}, {keeps_keys}");
            assert_eq!(log.times("vanished"), [5000], "{what}");
            assert_eq!(log.times("registered").len(), 2, "{what}");
            assert_eq!(log.times("opened").len(), 2, "{what}");
            let silent = if is_noticed { vec![10_000] } else { vec![] };
            assert_eq!(log.times("silent"), silent, "{what}");
            // The mobile reachable timer and the one after it, from the end of the connection.
            let given_up = if is_given_up { vec![610_000] } else { vec![] };
            assert_eq!(log.times("Silent"), given_up, "{what}");
            let still = usize::from(!is_given_up);
            assert_eq!(log.times("still registered").len(), still, "{what}");
            let recognized = usize::from(keeps_keys);
            assert_eq!(log.times("recognized").len(), recognized, "{what}");
            // Everything of the new life goes back to the end of the step.
            assert_eq!(
                log.told,
                [(log.times("came back")[0], log.said[1].1)],
                "{what}"
            );
        }
    }
}

/// The network gives up a phone that does not come back.
#[test]
fn a_phone_that_stays_away_is_given_up() {
    let gone = "gone: {at: 5s, who: phone-1, do: vanish}";
    let (simulation, log) = run(&with(&[JOIN, OPEN, gone]));
    assert_eq!(log.times("silent"), [10_000]);
    assert_eq!(log.times("Silent"), [610_000]);
    let known = simulation.sim.nodes().find_map(|(_, node)| match node {
        AnyNode::Amf(amf) => Some(amf.registered_phones()),
        _ => None,
    });
    assert_eq!(known, Some(0));
}

/// A phone can be gone at any moment of what it does, and be back at any time.
#[test]
fn a_phone_can_vanish_at_any_moment() {
    const OUTSIDE: NodeId = NodeId::new(9, 9);
    for (steps, last) in [
        (&[JOIN][..], 1000),
        (&[JOIN, OPEN], 2000),
        (
            &[JOIN, "rejoin: {at: 2s, who: phone-1, do: register}"],
            2000,
        ),
        (
            &[JOIN, OPEN, "leave: {at: 3s, who: phone-1, do: deregister}"],
            3000,
        ),
        (
            &[JOIN, OPEN, "off: {at: 3s, who: phone-1, do: switch_off}"],
            3000,
        ),
        (
            &[
                JOIN,
                OPEN,
                "out: {at: 3s, who: phone-1, do: network_deregister}",
            ],
            3000,
        ),
    ] {
        let mut simulation = ready(&with(steps));
        let at = |millis| Time::ZERO.after(Duration::from_millis(millis));
        simulation.sim.run_until(at(last - 1), &mut ());
        let phone = *simulation
            .names
            .iter()
            .find(|(_, name)| *name == "phone-1")
            .unwrap()
            .0;
        let before = simulation.sim.clone();
        for wait in 0.. {
            for (away, keeps_keys) in [(0, false), (1, true), (7, false), (800, true), (800, false)]
            {
                simulation.sim = before.clone();
                let sim = &mut simulation.sim;
                for _ in 0..wait {
                    sim.step(&mut ());
                }
                sim.send(
                    OUTSIDE,
                    phone,
                    Command::Vanish { keeps_keys }.into(),
                    &mut (),
                );
                sim.run_until(sim.now().after(Duration::from_secs(away)), &mut ());
                sim.send(OUTSIDE, phone, Command::Register.into(), &mut ());
                sim.run_until(sim.now().after(Duration::from_secs(200)), &mut ());

                let what = format!("{steps:?} after {wait} steps, for {away} s");
                let Some(AnyNode::Phone(phone)) = sim.node(phone) else {
                    panic!("no phone");
                };
                // The step that lets it go can come after both.
                let can_leave_again = away == 0 && steps.len() > 2;
                assert!(phone.is_registered() || can_leave_again, "{what}");
                assert_agrees(&simulation, &what);
            }
            let sim = &mut before.clone();
            for _ in 0..wait {
                sim.step(&mut ());
            }
            if sim.now() > at(last) {
                assert!(wait > 1);
                break;
            }
        }
    }
}

/// A phone that was told something else meanwhile does not come back because of the first step.
#[test]
fn what_a_phone_is_told_meanwhile_counts() {
    let gone = "gone: {at: 5s, for: 10s, who: phone-1, do: vanish}";
    for (other, back) in [
        // It goes on being away for longer, or for good.
        (
            "more: {at: 8s, for: 20s, who: phone-1, do: vanish}",
            vec![28_000],
        ),
        ("more: {at: 8s, who: phone-1, do: vanish}", vec![]),
        // At the same moment, what ends comes first.
        (
            "more: {at: 15s, for: 1s, who: phone-1, do: vanish}",
            vec![15_000, 16_000],
        ),
        // It is there again before.
        ("back: {at: 8s, who: phone-1, do: register}", vec![8000]),
    ] {
        let (_, log) = run(&with(&[JOIN, gone, other]));
        assert_eq!(log.times("came back"), back, "{other}");
    }
    // Whoever was not registered stays so.
    let left = "left: {at: 4s, who: phone-1, do: deregister}";
    let yaml = with(&[JOIN, left, gone]);
    assert!(Scenario::parse(&yaml).is_err());
    let some = with(&[
        "join: {at: 1s, who: {of: crowd, count: 1}, do: register}",
        "gone: {at: 5s, for: 10s, who: crowd, do: vanish}",
    ]);
    let (_, log) = run(&some);
    assert_eq!(log.times("vanished").len(), 3);
    assert_eq!(log.times("undone"), [15_000]);
    assert_eq!(log.times("came back"), [15_000]);
}

/// Each one is back so long after its own turn, and does what it always does by itself.
#[test]
fn a_group_vanishes_and_comes_back_again_and_again() {
    let (_, log) = run(&with(&[
        "join: {at: 1s, who: crowd, do: register}",
        "gone: {at: 10s, for: 5s, who: crowd, do: vanish, over: 10s, every: 1min, times: 3}",
    ]));
    let (gone, back) = (log.times("vanished"), log.times("came back"));
    assert_eq!(gone.len(), 9);
    let mut expected: Vec<_> = gone.iter().map(|at| at + 5000).collect();
    expected.sort_unstable();
    let close = expected
        .iter()
        .zip(&back)
        .all(|(own, back)| own.abs_diff(*back) <= 1);
    assert!(close && back.len() == 9, "{expected:?} {back:?}");
    assert_eq!(log.times("opened").len(), 12);
}

/// It comes back in another cell, while the gNB before still waits for it and after that.
#[test]
fn a_phone_comes_back_elsewhere() {
    let (start, end) = MOVING.split_once("timeline:").unwrap();
    let (_, end) = end.split_once("\ncapture:").unwrap();
    for (away, seeds) in [("3s", 1..4), ("40s", 4..8)] {
        let mut elsewhere = 0;
        for seed in seeds {
            let steps = format!(
                "timeline:\n  a: {{at: 1s, who: walkers, do: register}}\n  b: {{at: 10s, for: {away}, \
                 who: walkers, do: vanish, over: 20s}}\n"
            );
            let start = start.replacen("seed: 1", &format!("seed: {seed}"), 1);
            let end = end.replacen("at: 30s", "at: 90s", 1);
            let yaml = format!("{start}{steps}\ncapture:{end}");
            let mut simulation = ready(&yaml);
            let gnbs = |simulation: &Simulation| {
                let phones = simulation.sim.nodes().filter_map(|(id, node)| match node {
                    AnyNode::Phone(phone) => Some((id, phone.gnb())),
                    _ => None,
                });
                phones.collect::<Vec<_>>()
            };
            simulation
                .sim
                .run_until(Time::ZERO.after(Duration::from_secs(10)), &mut ());
            let before = gnbs(&simulation);
            simulation
                .sim
                .run_until(Time::ZERO.after(Duration::from_secs(90)), &mut ());
            let after = gnbs(&simulation);
            elsewhere += before.iter().zip(&after).filter(|(a, b)| a != b).count();
            assert_agrees(&simulation, &yaml);
            assert_eq!(simulation.outcome().1, [""; 0], "{yaml}");
        }
        assert!(elsewhere > 0);
    }
}

/// What it said last reaches the gNB only after it has vanished. Then the gNB has to miss it too.
#[test]
fn a_phone_is_missed_whose_last_message_was_late() {
    let steps = [
        "slow: {at: 1s, for: 1s, who: {interface: radio}, do: delay, by: 100ms, fault: false}",
        "gone: {at: 1080ms, who: phone-1, do: vanish}",
    ];
    let (_, log) = run(&with(&[&[JOIN], &steps[..]].concat()));
    // The answer to its request reaches it at 1.2 s.
    assert_eq!(log.times("silent"), [6200]);

    let (start, _) = MOVING.split_once("groups:").unwrap();
    let start = start.replacen(
        "slices: [\"1\"]",
        "slices: [\"1\"]\n  periodic_update: 1min",
        1,
    );
    for wait in [40, 79, 80, 90, 120, 159, 160, 200] {
        let yaml = format!(
            "{start}groups:
  bus:
    count: 1
    first_supi: imsi-999700000001001
    gnbs: [west, middle]
    open_session_after: 1s
    points: [{{x: 0, y: 30}}, {{x: 500, y: 30}}]
    mobility: {{model: path, speed: 50km/h}}
timeline:
  start: {{at: 1s, who: bus, do: register}}
  slow: {{at: 0s, who: {{interface: radio}}, do: delay, by: 80ms, fault: false}}
  dead: {{when: {{kind: sent, name: HandoverRequest}}, wait: {wait}ms, who: bus, do: vanish}}
capture: {{interfaces: []}}
stop: {{at: 20min}}
"
        );
        let (_, log) = run(&yaml);
        assert_eq!(log.times("silent").len(), 1, "{wait}");
        assert_eq!(log.times("Silent").len(), 1, "{wait}");
    }
}

/// A phone that floods is not registered, but its gNB has a connection for it.
#[test]
fn a_phone_that_misbehaved_is_missed_too() {
    for how in ["flood", "replay", "malformed", "wrong_keys", "take_over"] {
        let bad = format!("bad: {{at: 5s, who: phone-1, do: {how}, every: 500ms}}");
        let gone = "gone: {at: 7250ms, for: 9s, who: phone-1, do: vanish}";
        let (_, log) = run(&with(&[JOIN, &bad, gone]));
        assert_eq!(log.times("silent"), [12_250], "{how}");
        let back = if how == "flood" { vec![] } else { vec![16_250] };
        assert_eq!(log.times("undone"), back, "{how}");
        assert_eq!(log.times("came back"), back, "{how}");
    }
}

/// It was about to register again.
#[test]
fn a_phone_that_stopped_to_misbehave_at_the_same_moment_comes_back() {
    let (_, log) = run(&with(&[
        JOIN,
        "a: {at: 5s, who: phone-1, do: flood}",
        "b: {at: 5s, who: phone-1, do: register}",
        "c: {at: 5s, for: 2s, who: phone-1, do: vanish}",
    ]));
    assert_eq!(log.times("came back"), [7000]);
}

#[test]
fn the_example_does_what_it_says() {
    let (simulation, log) = run(DEAD_BATTERY);
    let dead = log.times("vanished").len();
    assert_eq!(log.times("came back"), [7000]);
    assert_eq!(log.times("still registered"), [7000]);
    // The gNB and then the core miss all but the first one.
    assert_eq!(log.times("silent").len(), dead - 1);
    assert_eq!(log.times("Silent").len(), dead - 1);
    assert_eq!(log.times("Wanted").len(), 101 - dead);
    let totals = simulation.outcome().0.to_string();
    assert!(
        totals.contains("1 of 101 phones registered, 1 data sessions"),
        "{totals}"
    );
}
