//! A phone without a connection says from time to time that it is still there (TS 24.501 §5.3.7).

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::time::Duration;

use rusty_core_codec::nas::{
    ConfigurationUpdateCommand, InitialMessage, RegistrationAccept, RegistrationKind,
    RegistrationRequest, Timer,
};
use rusty_core_codec::ngap::RrcEstablishmentCause;
use rusty_core_ue::{Command, Downlink, Message};

use common::*;

const MINUTE: Duration = Duration::from_mins(1);
const NOTHING: [Did; 0] = [];

/// The phone connects only to say that it is there.
#[track_caller]
fn assert_says_it(bench: &mut Bench, did: &[Did]) {
    let [Did::Connected(RrcEstablishmentCause::MoSignalling, _, octets)] = did else {
        panic!("unexpected {did:?}");
    };
    let network = bench.network.as_mut().unwrap();
    let expected = RegistrationRequest {
        kind: RegistrationKind::PeriodicUpdate,
        security_capability: None,
        ..update(&[])
    };
    let request = network.open_initial(octets).unwrap();
    assert_eq!(request, InitialMessage::Registration(expected));
}

/// The network accepts the update, and ends the connection.
fn accept_and_release(bench: &mut Bench, timer: Option<Timer>) {
    let did = bench.protected(RegistrationAccept {
        periodic_update_timer: timer,
        ..accept_update()
    });
    assert_eq!(did.last(), Some(&UPDATED));
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
}

#[test]
fn a_phone_says_that_it_is_still_there() {
    let mut bench = Bench::registered();
    // Not while it has a connection.
    assert_eq!(bench.wait(MINUTE * 200), NOTHING);
    bench.radio(Downlink::Release);
    for _ in 0..3 {
        assert_eq!(bench.wait(MINUTE * 53), NOTHING);
        let did = bench.wait(MINUTE);
        assert_says_it(&mut bench, &did);
        accept_and_release(&mut bench, None);
    }
}

/// It names neither the slices that it wants nor what it can read about them (§8.2.6.3 and §8.2.6.5).
#[test]
fn a_phone_that_asks_for_slices_does_not_repeat_them() {
    let mut bench = Bench::registered_with(rusty_core_ue::Config {
        slices: vec![rusty_core_types::Snssai::new(1, None)],
        knows_full_slices: true,
        ..config()
    });
    bench.radio(Downlink::Release);
    let did = bench.wait(MINUTE * 54);
    assert_says_it(&mut bench, &did);
}

/// §5.5.1.3.4: the last value that the network named counts.
#[test]
fn the_network_says_how_often() {
    let mut bench = Bench::idle();
    let did = bench.wait(MINUTE * 54);
    assert_says_it(&mut bench, &did);
    for timer in [Some(Timer::Seconds(600)), None] {
        accept_and_release(&mut bench, timer);
        assert_eq!(bench.wait(MINUTE * 9), NOTHING);
        let did = bench.wait(MINUTE);
        assert_says_it(&mut bench, &did);
    }
    accept_and_release(&mut bench, Some(Timer::Deactivated));
    assert_eq!(bench.wait(MINUTE * 200), NOTHING);

    let mut bench = Bench::secured();
    bench.protected(RegistrationAccept {
        periodic_update_timer: Some(Timer::Seconds(600)),
        ..accept()
    });
    bench.radio(Downlink::Release);
    let did = bench.wait(MINUTE * 10);
    assert_says_it(&mut bench, &did);
}

#[test]
fn every_connection_starts_the_time_anew() {
    let mut bench = Bench::idle();
    bench.wait(MINUTE * 53);
    let session = rusty_core_types::PduSessionId::new(1).unwrap();
    let open = Command::OpenSession {
        session,
        session_type: rusty_core_codec::session::SessionType::Ipv4,
        dnn: None,
    };
    let did = bench.send(USER, Message::Command(open));
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    let did = bench.wait(Duration::from_secs(1));
    assert_eq!(did, NOTHING);
    bench.radio(Downlink::Reject { wait: None });
    bench.send(USER, Message::Command(Command::CloseSession(session)));
    let is_update = |did: &Did| matches!(did, Did::Connected(..));
    assert!(!bench.wait(MINUTE * 53).iter().any(is_update));
    let did = bench.wait(MINUTE);
    assert_says_it(&mut bench, &did);
}

/// It is no periodic one, even if the phone wanted to say before that it is still there.
#[test]
fn an_update_that_the_network_wants_replaces_the_periodic_one() {
    let mut bench = Bench::idle();
    let did = bench.wait(MINUTE * 54);
    assert_says_it(&mut bench, &did);
    // That failed, and before the next attempt the phone connects for something else.
    bench.radio(Downlink::Reject { wait: None });
    let open = Command::OpenSession {
        session: rusty_core_types::PduSessionId::new(1).unwrap(),
        session_type: rusty_core_codec::session::SessionType::Ipv4,
        dnn: None,
    };
    let did = bench.send(USER, Message::Command(open));
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    bench.protected(ConfigurationUpdateCommand {
        register: true,
        ..ConfigurationUpdateCommand::default()
    });
    let did = bench.radio(Downlink::Release);
    let octets = did.iter().find_map(|did| match did {
        Did::Connected(_, None, octets) => Some(octets),
        _ => None,
    });
    let Some(octets) = octets else {
        panic!("unexpected {did:?}");
    };
    let network = bench.network.as_mut().unwrap();
    let request = network.open_initial(octets).unwrap();
    assert_eq!(request, InitialMessage::Registration(update(&[])));
}

/// The time does not run on in the next registration.
#[test]
fn a_phone_that_left_says_nothing() {
    let mut bench = Bench::idle();
    bench.wait(MINUTE * 53);
    bench.send(USER, Message::Command(Command::SwitchOff));
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(MINUTE * 200), NOTHING);

    let mut bench = Bench::idle();
    bench.wait(MINUTE * 53);
    bench.register();
    bench.protected(accept());
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(MINUTE * 53), NOTHING);
    let did = bench.wait(MINUTE);
    assert_says_it(&mut bench, &did);
}
