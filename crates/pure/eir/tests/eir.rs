//! A scripted AMF asks the register.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeSet;

use rusty_core_codec::sbi::{
    Request, RequestId, Response,
    neir::{self, CheckEquipmentIdentity, EquipmentStatus},
};
use rusty_core_eir::{Config, Eir, Event, Message, Timer};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_types::Supi;

const EIR: NodeId = NodeId::new(9, 0);
const AMF: NodeId = NodeId::new(1, 0);
const ID: RequestId = RequestId(7);

#[derive(Default)]
struct Log {
    sent: Vec<Message>,
    reported: Vec<Event>,
}

impl Observer<Eir> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Sent { to: AMF, message } => self.sent.push(message.with_keys().clone()),
            EventKind::Reported(report) => self.reported.push(report.clone()),
            _ => {}
        }
    }
}

fn supi() -> Supi {
    "imsi-999700000000001".parse().unwrap()
}

/// What a register that prohibits one device does with a message.
fn answer(message: neir::Message) -> Log {
    let prohibited = BTreeSet::from(["00999700000002".parse().unwrap()]);
    let mut sim = Sim::new(1);
    sim.insert(EIR, Eir::new(Config { prohibited }), Time::ZERO)
        .unwrap();
    let mut log = Log::default();
    sim.send(AMF, EIR, Message::Neir(message), &mut log);
    sim.run_until(Time::ZERO, &mut log);
    log
}

fn check(pei: &str) -> (EquipmentStatus, Vec<Event>) {
    let operation = CheckEquipmentIdentity {
        pei: pei.parse().unwrap(),
        supi: supi(),
    };
    let request = Request { id: ID, operation };
    let log = answer(neir::Message::CheckEquipmentIdentity(request));
    let [Message::Neir(neir::Message::CheckEquipmentIdentityResponse(response))] = &log.sent[..]
    else {
        panic!("no answer");
    };
    assert_eq!(response.id, ID);
    let status = response.result.unwrap();
    (status, log.reported)
}

#[test]
fn a_prohibited_device_stays_so_after_an_update_of_its_software() {
    for pei in ["imeisv-0099970000000200", "imeisv-0099970000000299"] {
        let (status, reported) = check(pei);
        assert_eq!(status, EquipmentStatus::Prohibited);
        let checked = Event::Checked {
            supi: supi(),
            status,
        };
        assert_eq!(reported, [checked]);
    }
}

#[test]
fn another_device_is_permitted() {
    let (status, _) = check("imeisv-0099970000000100");
    assert_eq!(status, EquipmentStatus::Permitted);
}

#[test]
fn an_answer_is_dropped() {
    let response = Response {
        overload: None,
        id: ID,
        result: Ok(EquipmentStatus::Permitted),
    };
    let log = answer(neir::Message::CheckEquipmentIdentityResponse(response));
    assert_eq!(log.sent.len(), 0);
    assert_eq!(log.reported, [Event::Ignored]);
}
