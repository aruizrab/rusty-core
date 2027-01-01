//! The AMF checks the device of a phone with the equipment identity register, between a
//! scripted phone and register.

use std::time::Duration;

use rusty_core_amf::{Event, Failure, Message as Sent};
use rusty_core_codec::{
    nas::{
        self, GmmCause, IdentityRequest, IdentityResponse, IdentityType, MobileIdentity,
        RegistrationComplete, RegistrationReject, SecurityContext, SecurityModeComplete,
    },
    sbi::neir::{self, EquipmentStatus},
};
use rusty_core_types::Imeisv;

use crate::{network::*, open_accept, recovery::PHONE_TIMEOUT, supi};

fn device() -> Imeisv {
    "imeisv-0099970000000103".parse().unwrap()
}

/// Until the phone is asked for its device, after security is on.
fn asked() -> (Network, SecurityContext, Log) {
    let (mut network, mut phone) = Network::with_eir().secure();
    let complete = SecurityModeComplete::default();
    let log = network.uplink(phone.protect(&complete.into()).unwrap());
    (network, phone, log)
}

fn asks_for_the_device(phone: &mut SecurityContext, log: &Log) {
    let identity = IdentityType::Imeisv;
    assert_eq!(
        phone.open(log.nas()),
        Ok(IdentityRequest { identity }.into())
    );
    assert_eq!(log.udm, []);
    assert_eq!(log.eir, []);
}

fn name_device(network: &mut Network, phone: &mut SecurityContext) -> Log {
    let identity = Some(MobileIdentity::Imeisv(device()));
    let response = IdentityResponse { identity };
    network.uplink(phone.protect(&response.into()).unwrap())
}

fn answer(network: &mut Network, asked: &Log, status: EquipmentStatus) -> Log {
    let [neir::Message::CheckEquipmentIdentity(question)] = &asked.eir[..] else {
        panic!("unexpected {:?}", asked.eir);
    };
    assert_eq!(question.operation.pei, device());
    assert_eq!(question.operation.supi, supi());
    let response = question.respond(Ok(status));
    let answer = neir::Message::CheckEquipmentIdentityResponse(response);
    network.send(EIR, Sent::Neir(answer))
}

/// From the question to the UDM to a registered phone.
fn finishes(network: &mut Network, phone: &mut SecurityContext, asked: &Log) {
    let asked = network.answer_registration(asked, Ok(()));
    let log = network.answer_access_data(&asked);
    open_accept(phone, &log);
    let log = network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
    assert!(matches!(log.reported[..], [Event::Registered { .. }]));
}

#[test]
fn registers_a_phone_whose_device_is_permitted() {
    let (mut network, mut phone, log) = asked();
    asks_for_the_device(&mut phone, &log);
    let log = name_device(&mut network, &mut phone);
    assert_eq!(log.udm, []);
    let log = answer(&mut network, &log, EquipmentStatus::Permitted);
    let (phone_id, status) = (network.id, EquipmentStatus::Permitted);
    let checked = Event::DeviceChecked {
        phone: phone_id,
        pei: device(),
        status,
    };
    assert_eq!(log.reported, [checked]);
    finishes(&mut network, &mut phone, &log);
}

#[test]
fn refuses_a_phone_whose_device_is_prohibited() {
    let (mut network, mut phone, _) = asked();
    let log = name_device(&mut network, &mut phone);
    let log = answer(&mut network, &log, EquipmentStatus::Prohibited);
    let cause = GmmCause::IllegalMe;
    let reject = RegistrationReject {
        cause,
        refused_slices: Vec::new(),
        wait: None,
        extended_refusals: false,
    };
    assert_eq!(phone.open(log.nas()), Ok(reject.into()));
    assert_eq!(log.udm, []);
    assert_eq!(log.failure(), Failure::Rejected(cause));
    network.assert_released();
}

#[test]
fn a_phone_goes_on_if_the_register_does_not_answer() {
    let (mut network, mut phone, _) = asked();
    let question = name_device(&mut network, &mut phone);
    // It is asked again, and then given up on after 10 seconds.
    let log = network.wait(Duration::from_secs(10));
    assert_eq!(log.eir.len(), 4);
    let phone_id = network.id;
    let skipped = Event::DeviceNotChecked {
        phone: phone_id,
        pei: device(),
    };
    assert_eq!(log.reported, [skipped]);
    finishes(&mut network, &mut phone, &log);
    // An answer that comes too late changes nothing.
    let log = answer(&mut network, &question, EquipmentStatus::Prohibited);
    assert_eq!(log.reported, [Event::Ignored]);
    log.assert_silent();
}

#[test]
fn asks_again_and_gives_up_on_a_phone_that_does_not_name_its_device() {
    let (mut network, mut phone, _) = asked();
    for _ in 0..4 {
        let log = network.wait(PHONE_TIMEOUT);
        asks_for_the_device(&mut phone, &log);
    }
    let log = network.wait(PHONE_TIMEOUT);
    assert_eq!(log.failure(), Failure::NoAnswer);
}

#[test]
fn refuses_a_phone_that_does_not_name_its_device() {
    let (mut network, mut phone, _) = asked();
    let response = IdentityResponse { identity: None };
    let log = network.uplink(phone.protect(&response.into()).unwrap());
    let cause = GmmCause::UeIdentityCannotBeDerived;
    assert!(matches!(
        phone.open(log.nas()),
        Ok(nas::Message::RegistrationReject(reject)) if reject.cause == cause
    ));
    assert_eq!(log.eir, []);
}

#[test]
fn does_not_believe_the_register_of_somebody_else() {
    let (mut network, mut phone, _) = asked();
    let log = name_device(&mut network, &mut phone);
    let [neir::Message::CheckEquipmentIdentity(question)] = &log.eir[..] else {
        panic!("unexpected {:?}", log.eir);
    };
    let response = question.respond(Ok(EquipmentStatus::Permitted));
    let answer = neir::Message::CheckEquipmentIdentityResponse(response);
    let log = network.send(UDM, Sent::Neir(answer));
    assert_eq!(log.reported, [Event::Ignored]);
    log.assert_silent();
}

#[test]
fn a_saved_amf_goes_on_while_it_checks_a_device() {
    let (mut network, mut phone, _) = asked();
    let log = name_device(&mut network, &mut phone);
    let saved = serde_json::to_string(network.amf()).unwrap();
    let amf: rusty_core_amf::Amf = serde_json::from_str(&saved).unwrap();
    assert_eq!(&amf, network.amf());
    let log = answer(&mut network, &log, EquipmentStatus::Permitted);
    finishes(&mut network, &mut phone, &log);
}

#[test]
fn checks_the_device_of_a_phone_that_comes_back_with_its_keys() {
    let (mut network, mut phone, _) = asked();
    let log = name_device(&mut network, &mut phone);
    let log = answer(&mut network, &log, EquipmentStatus::Permitted);
    finishes(&mut network, &mut phone, &log);
    let request = returning(&network);
    network.leave();

    let log = network.connect_in(1, phone.protect_initial(request).unwrap());

    assert_eq!(log.ausf, []);
    asks_for_the_device(&mut phone, &log);
    let log = name_device(&mut network, &mut phone);
    let log = answer(&mut network, &log, EquipmentStatus::Prohibited);
    assert_eq!(log.failure(), Failure::Rejected(GmmCause::IllegalMe));
}

#[test]
fn refuses_a_device_identity_in_place_of_the_subscription() {
    let imei = MobileIdentity::Imei("00999700000001".parse().unwrap());
    for identity in [imei, MobileIdentity::Imeisv(device())] {
        let mut network = Network::with_eir();
        let unknown = nas::RegistrationRequest {
            identity: guti(),
            ..request()
        };
        network.connect(unknown);
        let response = IdentityResponse {
            identity: Some(identity),
        };
        let log = network.say(response);
        let cause = GmmCause::UeIdentityCannotBeDerived;
        assert_eq!(log.failure(), Failure::Rejected(cause));
        assert_eq!(log.eir, []);
    }
}

#[test]
fn a_question_to_the_register_that_is_lost_is_asked_again() {
    let (mut network, mut phone, _) = asked();
    let first = name_device(&mut network, &mut phone);
    let again = network.wait(Duration::from_secs(2));
    assert_eq!(again.eir, first.eir);
    let log = answer(&mut network, &again, EquipmentStatus::Permitted);
    finishes(&mut network, &mut phone, &log);
}
