//! A phone that is gone from one moment to the next, without a word.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::time::Duration;

use common::{Bench, Did, GNB, PHONE, USER, accept, challenge, command, guti};
use rusty_core_codec::nas::{
    GmmCause, InitialMessage, Message as Nas, MobileIdentity, RegistrationKind, RegistrationReject,
    ServiceReject,
};
use rusty_core_codec::ngap::NasPdu;
use rusty_core_crypto::NasAlgorithm;
use rusty_core_ue::{Command, Downlink, Event, Message, Misbehavior};

const NOTHING: [Did; 0] = [];
const LONG: Duration = Duration::from_hours(100);

fn vanish(bench: &mut Bench, keeps_keys: bool) -> Vec<Did> {
    let command = Command::Vanish { keeps_keys };
    bench.send(USER, Message::Command(command))
}

/// What a gNB sent before may still be on its way when the phone is back.
#[test]
fn it_numbers_its_connection_when_it_comes_back() {
    let mut bench = Bench::registered();
    vanish(&mut bench, false);
    let end = bench.sim.now();
    let register = Message::Command(Command::Register);
    bench.sim.send(USER, PHONE, register, &mut ());
    bench.sim.run_until(end, &mut ());
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    assert_eq!(bench.radio(Downlink::Heard(1)), NOTHING);
    assert_ne!(bench.radio(Downlink::Release), NOTHING);
}

/// What the phone says first when it registers again: who it is, and with which keys.
fn comes_back(bench: &mut Bench) -> (MobileIdentity, bool) {
    let did = bench.register();
    assert_eq!(did[0], Did::Reported(Event::CameBack));
    let Some(Did::Connected(_, _, octets)) = did.last() else {
        panic!("no connection: {did:?}");
    };
    if let Some(network) = &mut bench.network
        && let Ok(message) = network.open_initial(octets)
    {
        let InitialMessage::Registration(request) = message else {
            panic!("no request: {message:?}");
        };
        assert_eq!(request.kind, RegistrationKind::Initial);
        return (request.identity, true);
    }
    let Ok(Nas::RegistrationRequest(request)) = Nas::decode(octets) else {
        panic!("no request: {octets:?}");
    };
    assert_eq!(request.kind, RegistrationKind::Initial);
    assert_eq!(request.key_set, None);
    (request.identity, false)
}

#[test]
fn its_gnb_only_stops_to_hear_it() {
    let mut bench = Bench::registered();
    assert_eq!(
        vanish(&mut bench, false),
        [Did::Reported(Event::Vanished), Did::Left]
    );
    assert!(!bench.phone().is_registered());
    assert!(bench.phone().has_vanished_from_network());
    // It neither hears nor says anything.
    for downlink in [Downlink::Release, Downlink::Page(guti().s_tmsi())] {
        assert_eq!(bench.radio(downlink), [Did::Reported(Event::NotHeard)]);
    }
    // These can mean that its last message arrived only after it had vanished.
    for downlink in [Downlink::Arrived, Downlink::Nas(NasPdu(vec![1]))] {
        let did = bench.radio(downlink);
        assert_eq!(did, [Did::Reported(Event::NotHeard), Did::Left]);
    }
    assert_eq!(bench.wait(LONG), NOTHING);
    // It cannot vanish again, or leave.
    assert_eq!(vanish(&mut bench, false), NOTHING);
    let did = bench.send(USER, Message::Command(Command::SwitchOff));
    assert_eq!(did, [Did::Reported(Event::NothingToLeave)]);
}

/// The network should end its connection, but the phone does not do that any more when T3540 expires.
#[test]
fn a_refused_phone_can_vanish_before_its_connection_has_ended() {
    let gone = [Did::Reported(Event::Vanished), Did::Left];
    // It is not registered.
    let mut bench = Bench::secured();
    bench.protected(RegistrationReject::new(GmmCause::IllegalUe));
    assert_eq!(vanish(&mut bench, false), gone);
    let late = bench.radio(Downlink::Release);
    assert_eq!(late, [Did::Reported(Event::NotHeard)]);
    assert_eq!(bench.wait(LONG), NOTHING);

    // It stays registered.
    let mut bench = Bench::idle();
    let did = bench.radio(Downlink::Page(guti().s_tmsi()));
    assert!(matches!(did.last(), Some(Did::Connected(..))), "{did:?}");
    bench.protected(ServiceReject {
        cause: GmmCause::NoSuitableCells,
        sessions: None,
        wait: None,
    });
    assert!(bench.phone().is_registered());
    assert_eq!(vanish(&mut bench, false), gone);
    assert_eq!(bench.wait(LONG), NOTHING);
}

#[test]
fn nobody_hears_that_a_phone_without_a_connection_is_gone() {
    let mut bench = Bench::idle();
    assert_eq!(vanish(&mut bench, false), [Did::Reported(Event::Vanished)]);
    // The gNB still takes it for one that listens.
    assert_eq!(bench.listens, Some(guti().s_tmsi()));
    assert_eq!(bench.wait(LONG), NOTHING);
    comes_back(&mut bench);
    assert_eq!(bench.listens, None);
}

/// TS 24.501 §4.4.2.1 and §C.1.
#[test]
fn it_loses_its_keys_unless_it_stored_them() {
    for (keeps_keys, has_left) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut bench = Bench::registered();
        if has_left {
            bench.send(USER, Message::Command(Command::SwitchOff));
            bench.radio(Downlink::Release);
        }
        vanish(&mut bench, keeps_keys);
        assert_eq!(bench.phone().has_vanished_from_network(), !has_left);
        let expected = (MobileIdentity::Guti(guti()), keeps_keys || has_left);
        assert_eq!(comes_back(&mut bench), expected);
    }
}

#[test]
fn it_can_vanish_while_it_registers() {
    for mut bench in [
        Bench::registering(),
        Bench::challenged().0,
        Bench::secured(),
    ] {
        vanish(&mut bench, false);
        assert!(bench.phone().has_vanished_from_network());
        assert_eq!(bench.wait(LONG), NOTHING);
        bench.network = None;
        let (identity, _) = comes_back(&mut bench);
        assert!(matches!(identity, MobileIdentity::Suci(_)), "{identity:?}");
        // Its SIM card knows the first challenge already.
        let (challenge, expected) = challenge(2);
        bench.plain(challenge);
        bench.network = Some(expected.security(NasAlgorithm::Aes));
        bench.protected(command(NasAlgorithm::Aes));
        bench.protected(accept());
        assert!(bench.phone().is_registered());
    }
}

#[test]
fn a_phone_that_misbehaves_is_there_again() {
    let mut bench = Bench::registered();
    vanish(&mut bench, false);
    let did = bench.send(
        USER,
        Message::Command(Command::Misbehave {
            how: Misbehavior::Malformed,
            count: 1,
            every: Duration::from_secs(1),
        }),
    );
    assert_eq!(did[0], Did::Reported(Event::CameBack));
    assert!(!bench.phone().has_vanished_from_network());
    // A phone that is there drops this, but it heard it.
    let did = bench.send(GNB, Message::Downlink(Downlink::Arrived));
    assert_ne!(did, [Did::Reported(Event::NotHeard)]);
    assert!(bench.sim.node(PHONE).is_some());
}
