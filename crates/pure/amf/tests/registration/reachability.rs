//! Phones without a connection say from time to time that they are still there (TS 24.501 §5.3.7).

use std::time::Duration;

use rusty_core_amf::{Command, Departure, Event, Message as Sent};
use rusty_core_codec::{
    nas::{self, GmmCause, RegistrationComplete, RegistrationKind, RegistrationRequest, Timer},
    sbi::{
        namf::{self, Transferred},
        nudm,
    },
};

use crate::{
    data_sessions::{releases, transferred, with_sessions},
    deregistration::OPERATOR,
    network::*,
    paging::packets_wait,
    service,
    update::changed,
};

const MINUTE: Duration = Duration::from_mins(1);
/// The mobile reachable timer, and the implicit de-registration timer.
const LIMIT: Duration = Duration::from_mins(58);
const JUST_BEFORE: Duration = Duration::from_mins(57);

/// What a phone says that is still there.
fn still_there(network: &Network) -> RegistrationRequest {
    RegistrationRequest {
        kind: RegistrationKind::PeriodicUpdate,
        ..changed(network, None)
    }
}

fn assert_nobody_is_watched(network: &Network) {
    let saved = serde_json::to_value(network.amf()).unwrap();
    assert_eq!(saved["silent"], serde_json::json!({}));
}

#[test]
fn a_silent_phone_is_no_longer_called_and_then_given_up() {
    let (mut network, mut phone) = with_sessions();
    let request = service::wish(&network, Some(&[5]));
    network.disconnect();
    network.wait(JUST_BEFORE);
    let log = packets_wait(&mut network, 5);
    assert_eq!(log.smf, transferred(Ok(Transferred::Attempting)));

    network.wait(MINUTE);
    let log = packets_wait(&mut network, 5);
    assert_eq!(log.smf, transferred(Err(namf::Error::UeNotReachable)));
    assert_eq!(log.n2, []);
    let log = network.wait(JUST_BEFORE);
    log.assert_silent();
    assert_eq!(network.amf().registered_phones(), 1);

    let log = network.wait(MINUTE);
    let (supi, departure) = (supi(), Departure::Silent);
    assert_eq!(log.reported[0], Event::Deregistered { supi, departure });
    assert_eq!(releases(&log.smf).0.len(), 3);
    assert!(matches!(log.udm[..], [nudm::Message::DeregisterAmf(_)]));
    assert_eq!(network.amf().registered_phones(), 0);
    assert_nobody_is_watched(&network);

    // It learns that when it is back.
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let Ok(nas::Message::ServiceReject(reject)) = phone.open(log.nas()) else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(reject.cause, GmmCause::ImplicitlyDeregistered);
}

#[test]
fn a_phone_that_says_that_it_is_there_stays_registered() {
    // Also if the AMF does not call it any more.
    for silent in [JUST_BEFORE, LIMIT + MINUTE] {
        let (mut network, mut phone) = with_sessions();
        for _ in 0..3 {
            let request = still_there(&network);
            network.disconnect();
            network.wait(silent);
            let log = network.connect_in(1, phone.protect_initial(request).unwrap());
            open_accept(&mut phone, &log);
            assert_eq!((&log.ausf[..], &log.udm[..]), (&[][..], &[][..]));
            assert_nobody_is_watched(&network);
            network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
            // Nobody waits for one with a connection.
            assert_eq!(network.wait(LIMIT * 3).reported, []);
        }
        assert_eq!(network.amf().registered_phones(), 1);
        network.disconnect();
        let log = packets_wait(&mut network, 5);
        assert_eq!(log.smf, transferred(Ok(Transferred::Attempting)));
    }
}

/// It does not have its keys any more, so it says who it is.
#[test]
fn a_phone_that_registers_from_the_start_is_there_too() {
    let (mut network, _) = Network::registered();
    network.disconnect();
    network.wait(LIMIT + MINUTE);
    let asked = network.connect(request());
    assert!(!matches!(asked.ausf[..], []));
    network.authenticate(&asked);
    assert_nobody_is_watched(&network);
}

#[test]
fn a_phone_that_left_is_not_waited_for() {
    let (mut network, _) = Network::registered();
    network.disconnect();
    let (supi, cause) = (supi(), GmmCause::IllegalUe);
    network.send(OPERATOR, Sent::Command(Command::Deregister { supi, cause }));
    assert_nobody_is_watched(&network);

    // Nor one that never was registered.
    let (mut network, _) = Network::secured();
    network.disconnect();
    assert_nobody_is_watched(&network);
}

/// The usual time cannot be written in the message (TS 24.008 §10.5.7.4a), and is what a phone
/// takes that hears of none.
#[test]
fn phones_hear_how_often_to_say_it() {
    for (minutes, expected) in [(54, None), (10, Some(Timer::Seconds(600)))] {
        let network = Network::with_config(rusty_core_amf::Config {
            periodic_update: MINUTE * minutes,
            ..config()
        });
        let (mut network, mut phone) = network.secure();
        let log = network.finish(&mut phone, nas::SecurityModeComplete::default());
        let accept = open_accept(&mut phone, &log);
        assert_eq!(accept.periodic_update_timer, expected);
        network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
        network.disconnect();
        assert_eq!(network.wait(MINUTE * (minutes * 2 + 7)).reported, []);
        assert_eq!(network.wait(MINUTE).reported.len(), 1);
    }
}
