//! An equipment identity register keeps a stolen device out, through the whole core, against
//! `scenarios/one-ping.yaml` with a second phone.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_amf as amf;
use rusty_core_codec::{nas::GmmCause, sbi::neir::EquipmentStatus};
use rusty_core_node::{EventKind, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{
    AnyNode, Event, LinkKind, LinkLimits, Message, NetworkLimits, Simulation, Timer,
};
use rusty_core_types::Random;

const EXAMPLE: &str = include_str!("../../../../scenarios/one-ping.yaml");

/// What the AMF says about devices and phones, and how often the register was asked.
#[derive(Default)]
struct Log {
    checked: Vec<(String, EquipmentStatus)>,
    not_checked: usize,
    refused: Vec<amf::Failure>,
    asked: usize,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Reported(Event::Amf(amf::Event::DeviceChecked { pei, status, .. })) => {
                self.checked.push((pei.to_string(), *status));
            }
            EventKind::Reported(Event::Amf(amf::Event::DeviceNotChecked { .. })) => {
                self.not_checked += 1;
            }
            EventKind::Reported(Event::Amf(amf::Event::NotRegistered { reason, .. })) => {
                self.refused.push(*reason);
            }
            EventKind::Sent { message, .. } if matches!(message.with_keys(), Message::Neir(_)) => {
                self.asked += 1;
            }
            _ => {}
        }
    }
}

/// Runs the example with a second phone, and with a register that does not allow the devices
/// of these subscribers.
fn run(register: Option<&str>, faults: &str) -> (Simulation, Log) {
    let yaml = EXAMPLE
        .replace(
            "phones:\n",
            "phones:\n  phone-2:\n    supi: imsi-999700000000002\n    gnb: gnb-1\n",
        )
        .replace(
            "timeline:\n",
            &format!("timeline:\n  second: {{at: 1s, who: phone-2, do: register}}\n{faults}"),
        );
    let yaml = match register {
        Some(register) => yaml.replace("network:\n", &format!("network:\n  eir: {register}\n")),
        None => yaml,
    };
    let scenario = Scenario::parse(&yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log::default();
    let end = Time::ZERO.after(Duration::from_secs(20));
    simulation.sim.run_until(end, &mut log);
    (simulation, log)
}

fn is_registered(simulation: &Simulation, name: &str) -> bool {
    let (node, _) = (simulation.names.iter())
        .find(|(_, other)| *other == name)
        .unwrap();
    let Some(AnyNode::Phone(phone)) = simulation.sim.node(*node) else {
        panic!("no phone");
    };
    phone.is_registered()
}

#[test]
fn a_stolen_device_is_kept_out() {
    let (simulation, log) = run(Some("{prohibited: [phone-2]}"), "");
    assert!(is_registered(&simulation, "phone-1"));
    assert!(!is_registered(&simulation, "phone-2"));
    assert_eq!(log.refused, [amf::Failure::Rejected(GmmCause::IllegalMe)]);
    let mut checked = log.checked;
    checked.sort_by(|a, b| a.0.cmp(&b.0));
    let permitted = EquipmentStatus::Permitted;
    let prohibited = EquipmentStatus::Prohibited;
    assert_eq!(
        checked,
        [
            ("imeisv-0001000000000100".to_owned(), permitted),
            ("imeisv-0001000000000200".to_owned(), prohibited),
        ]
    );
    // It was not expected to get in, so the run does not fail for it.
    let phones = (simulation.sim.nodes()).filter(|(_, node)| matches!(node, AnyNode::Phone(_)));
    for (id, node) in phones {
        let AnyNode::Phone(phone) = node else {
            continue;
        };
        assert_eq!(
            phone.is_registered(),
            simulation.expected().registered.contains(&id)
        );
    }
}

#[test]
fn nobody_is_asked_without_a_register() {
    let (simulation, log) = run(None, "");
    assert!(is_registered(&simulation, "phone-2"));
    assert_eq!((log.asked, log.checked.len()), (0, 0));
}

#[test]
fn a_register_that_does_not_answer_keeps_nobody_out() {
    let lost = "  silent: {at: 0s, who: {interface: sbi, from: eir}, do: drop}\n";
    let (simulation, log) = run(Some("{prohibited: [phone-2]}"), lost);
    assert!(is_registered(&simulation, "phone-1"));
    assert!(is_registered(&simulation, "phone-2"));
    assert_eq!((log.not_checked, log.checked.len()), (2, 0));
}

#[test]
fn a_whole_group_of_devices_can_be_kept_out() {
    let groups = "groups:\n  pair: {count: 2, first_supi: imsi-999700000000010, gnbs: [gnb-1]}\n";
    let yaml = EXAMPLE
        .replace("network:\n", "network:\n  eir: {prohibited: [pair]}\n")
        .replace(
            "timeline:\n",
            "timeline:\n  both: {at: 1s, who: pair, do: register}\n",
        )
        .replace("phones:\n", &format!("{groups}phones:\n"));
    let scenario = Scenario::parse(&yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log::default();
    let end = Time::ZERO.after(Duration::from_secs(20));
    simulation.sim.run_until(end, &mut log);
    assert_eq!(log.refused.len(), 2);
    assert!(is_registered(&simulation, "phone-1"));
    for name in ["pair-1", "pair-2"] {
        assert!(!is_registered(&simulation, name));
    }
}

/// The question to the register and its answer take as long as other messages between
/// functions.
#[test]
fn the_register_is_behind_the_links_between_functions() {
    #[derive(Default)]
    struct Times {
        asked: Option<Time>,
        answered: Option<Time>,
    }
    impl Observer<AnyNode> for Times {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            match event.kind {
                EventKind::Sent { message, .. }
                    if matches!(message.with_keys(), Message::Neir(_)) =>
                {
                    self.asked.get_or_insert(event.time);
                }
                EventKind::Reported(Event::Amf(amf::Event::DeviceChecked { .. })) => {
                    self.answered = Some(event.time);
                }
                _ => {}
            }
        }
    }
    let yaml = EXAMPLE.replace("network:\n", "network:\n  eir: {}\n");
    let scenario = Scenario::parse(&yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let delay = Duration::from_millis(200);
    let link = LinkLimits {
        delay: Random::Fixed(200_000_000),
        ..LinkLimits::default()
    };
    let limits = NetworkLimits {
        links: [(LinkKind::Sbi, link)].into(),
        ..NetworkLimits::default()
    };
    simulation.limit(&limits, Duration::from_millis(100));
    let mut times = Times::default();
    let end = Time::ZERO.after(Duration::from_secs(20));
    simulation.sim.run_until(end, &mut times);
    let (asked, answered) = (times.asked.unwrap(), times.answered.unwrap());
    assert_eq!(answered, asked.after(delay).after(delay));
}
