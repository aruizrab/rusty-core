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
use rusty_core_scenario::{Eir, FaultKind, Scenario};
use rusty_core_setup::{AnyNode, Event, Message, SetupError, Simulation, Timer};
use rusty_core_types::Supi;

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
fn run(register: Option<&[&str]>, faults: &str) -> (Simulation, Log) {
    let yaml = EXAMPLE
        .replace(
            "phones:\n",
            "phones:\n  phone-2:\n    supi: imsi-999700000000002\n    gnb: gnb-1\n",
        )
        .replace(
            "timeline:\n",
            "timeline:\n  - at: 1s\n    phone: phone-2\n    do: register\n",
        );
    let mut scenario = Scenario::parse(&format!("{yaml}{faults}")).unwrap();
    // The file format has no name for the register yet.
    for fault in scenario.faults.values_mut() {
        if let FaultKind::Messages(messages) = &mut fault.kind {
            messages.from = Some("eir".parse().unwrap());
        }
    }
    if let Some(prohibited) = register {
        let eir = scenario.network.eir.insert(Eir::default());
        eir.prohibited
            .extend(prohibited.iter().map(|supi| supi.parse::<Supi>().unwrap()));
    }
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
    let (simulation, log) = run(Some(&["imsi-999700000000002"]), "");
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
            simulation.registered_at_end.contains(&id)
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
    let lost = "\nfaults: {silent: {at: 0s, do: drop, interface: sbi, from: udm}}\n";
    let (simulation, log) = run(Some(&["imsi-999700000000002"]), lost);
    assert!(is_registered(&simulation, "phone-1"));
    assert!(is_registered(&simulation, "phone-2"));
    assert_eq!((log.not_checked, log.checked.len()), (2, 0));
}

#[test]
fn no_phone_has_the_name_of_the_register() {
    let yaml = EXAMPLE.replace("phone-1", "eir");
    let mut scenario = Scenario::parse(&yaml).unwrap();
    assert!(Simulation::new(&scenario).is_ok());
    scenario.network.eir = Some(Eir::default());
    let name = "eir".parse().unwrap();
    assert_eq!(
        Simulation::new(&scenario).err(),
        Some(SetupError::NameInUse(name))
    );
}
