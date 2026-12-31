//! Tests of a phone that the network refuses in one tracking area, and that comes to another. The
//! test plays the gNBs.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod moving;
mod online;

use std::time::Duration;

use rusty_core_codec::nas::{
    AccessType, ConfigurationUpdateCommand, GmmCause, InitialMessage, Message as Nas,
    NetworkDeregistrationRequest, RegistrationKind, RegistrationReject, ServiceReject,
};
use rusty_core_codec::{
    ngap::{ChainingCount, NasPdu},
    rrc::HandoverCommand,
    session::SessionType,
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_node::NodeId;
use rusty_core_types::Snssai;
use rusty_core_ue::{Command, Config, Downlink, Event, Message, SessionFailure};

use common::{Bench, Did, PHONE, UPDATED, USER, accept, accept_update, challenge, command};
use moving::{
    EAST, WEST, accept_in, area, from_east, moving_config, two_area_config, two_areas,
    until_it_connects,
};

/// These refuse the phone in this tracking area (TS 24.501 §5.3.13).
const HERE: [GmmCause; 3] = [
    GmmCause::TrackingAreaNotAllowed,
    GmmCause::RoamingNotAllowed,
    GmmCause::NoSuitableCells,
];
/// T3247 runs for at most this long.
const T3247: Duration = Duration::from_hours(1);
const T3540: Duration = Duration::from_secs(10);
const MEASUREMENT: Duration = Duration::from_secs(10);
/// The phone is in both areas in this time.
const THERE_AND_BACK: Duration = Duration::from_secs(220);

/// An idle phone that has come to the area in the east, and asks to update its registration.
fn asks_in_the_east() -> Bench {
    let mut bench = two_areas(10);
    bench.radio(Downlink::Release);
    arrives_in_the_east(&mut bench);
    bench
}

fn arrives_in_the_east(bench: &mut Bench) {
    let (_, did) = until_it_connects(bench);
    assert_eq!(kind(bench, &did), Some(RegistrationKind::MobilityUpdate));
    assert_eq!(gnb(bench), EAST);
}

/// The gNB that the phone would use.
fn gnb(bench: &Bench) -> NodeId {
    bench.sim.node(PHONE).unwrap().gnb()
}

/// What the phone asked for when it connected. `None` if that is no registration.
fn kind(bench: &mut Bench, did: &[Did]) -> Option<RegistrationKind> {
    let Some(Did::Connected(_, _, octets)) =
        did.iter().find(|did| matches!(did, Did::Connected(..)))
    else {
        panic!("it did not connect: {did:?}");
    };
    // A phone without keys protects nothing.
    if let Ok(Nas::RegistrationRequest(request)) = Nas::decode(octets) {
        return Some(request.kind);
    }
    let network = bench.network.as_mut().unwrap();
    match network.open_initial(octets).unwrap() {
        InitialMessage::Registration(request) => Some(request.kind),
        _ => None,
    }
}

/// The gNB in the east passes on the message without protection.
fn plain_from_east(bench: &mut Bench, message: impl Into<Nas>) -> Vec<Did> {
    let octets = message.into().encode().unwrap();
    bench.send(EAST, Message::Downlink(Downlink::Nas(NasPdu(octets))))
}

fn opens_a_session(bench: &mut Bench) -> Vec<Did> {
    let open = Command::OpenSession {
        session: online::id(1),
        session_type: SessionType::Ipv4,
        dnn: None,
    };
    bench.send(USER, Message::Command(open))
}

fn release_in_the_east(bench: &mut Bench) {
    bench.send(EAST, Message::Downlink(Downlink::Release));
}

#[track_caller]
fn assert_silent(bench: &mut Bench, time: Duration) {
    let did = bench.wait(time);
    let connects = |did: &&Did| matches!(did, Did::Connected(..));
    assert_eq!(did.iter().find(connects), None);
}

/// The phone uses another cell at once, and does not come back to the area.
#[test]
fn a_refused_phone_looks_for_another_area() {
    for cause in HERE {
        let mut bench = asks_in_the_east();
        from_east(&mut bench, RegistrationReject::new(cause));
        release_in_the_east(&mut bench);
        let did = bench.wait(MEASUREMENT);
        // It is not registered any more after this cause, and otherwise has to say where it is.
        let expected = if cause == GmmCause::TrackingAreaNotAllowed {
            RegistrationKind::Initial
        } else {
            RegistrationKind::MobilityUpdate
        };
        assert_eq!(kind(&mut bench, &did), Some(expected), "{cause:?}");
        assert_eq!(gnb(&bench), WEST);
        if expected == RegistrationKind::MobilityUpdate {
            assert!(
                bench
                    .protected(accept_in(1, accept_update()))
                    .contains(&UPDATED)
            );
            bench.radio(Downlink::Release);
            assert_silent(&mut bench, THERE_AND_BACK);
        }
    }
}

/// So that it can use its sessions again.
#[test]
fn a_refused_phone_asks_for_services_in_another_area() {
    let mut bench = asks_in_the_east();
    from_east(
        &mut bench,
        RegistrationReject::new(GmmCause::NoSuitableCells),
    );
    release_in_the_east(&mut bench);
    bench.wait(MEASUREMENT);
    bench.protected(accept_in(1, accept_update()));
    bench.radio(Downlink::Release);
    let did = opens_a_session(&mut bench);
    assert_eq!(kind(&mut bench, &did), None);
}

/// Its gNB must not hand it over to the area either.
#[test]
fn a_connected_phone_does_not_go_back_to_the_area() {
    let mut bench = asks_in_the_east();
    from_east(
        &mut bench,
        RegistrationReject::new(GmmCause::NoSuitableCells),
    );
    release_in_the_east(&mut bench);
    bench.wait(MEASUREMENT);
    bench.protected(accept_in(1, accept_update()));
    // It would name the gNB in the east while it is close to that. The bench shows that as leaving.
    let did = bench.wait(THERE_AND_BACK);
    assert!(!did.contains(&Did::Left), "{did:?}");
}

/// The same when the network refuses a service. The area of the phone is then the one in which it
/// is registered.
#[test]
fn a_phone_without_service_looks_for_another_area() {
    for cause in HERE {
        let mut bench = two_areas(10);
        bench.radio(Downlink::Release);
        let did = opens_a_session(&mut bench);
        assert_eq!(kind(&mut bench, &did), None);
        bench.protected(ServiceReject {
            cause,
            sessions: None,
            wait: None,
        });
        bench.radio(Downlink::Release);
        let did = bench.wait(MEASUREMENT);
        assert!(kind(&mut bench, &did).is_some(), "{cause:?}");
        assert_eq!(gnb(&bench), EAST);
    }
}

/// And when the network removes it from there.
#[test]
fn a_removed_phone_looks_for_another_area() {
    let without_area = [GmmCause::NoNetworkSlicesAvailable, GmmCause::IllegalUe];
    for cause in HERE.into_iter().chain(without_area) {
        let mut bench = two_areas(10);
        bench.protected(NetworkDeregistrationRequest {
            register_again: false,
            access: AccessType::ThreeGpp,
            cause: Some(cause),
            wait: None,
        });
        bench.radio(Downlink::Release);
        if HERE.contains(&cause) {
            let did = bench.wait(MEASUREMENT);
            assert_eq!(kind(&mut bench, &did), Some(RegistrationKind::Initial));
            assert_eq!(gnb(&bench), EAST);
        } else {
            assert_silent(&mut bench, THERE_AND_BACK);
        }
    }
}

/// It stays registered nowhere if it is told to leave meanwhile.
#[test]
fn a_refused_phone_that_leaves_does_not_register() {
    let mut bench = asks_in_the_east();
    from_east(
        &mut bench,
        RegistrationReject::new(GmmCause::TrackingAreaNotAllowed),
    );
    release_in_the_east(&mut bench);
    let did = bench.send(USER, Message::Command(Command::Deregister));
    assert_eq!(did, [Did::Reported(Event::NothingToLeave)]);
    assert_silent(&mut bench, THERE_AND_BACK);
}

/// Then there is nowhere to go, until the phone forgets the areas (TS 24.501 §5.3.13).
#[test]
fn a_phone_that_is_refused_everywhere_waits_for_half_a_day() {
    let mut bench = asks_in_the_east();
    let reject = || RegistrationReject::new(GmmCause::NoSuitableCells);
    from_east(&mut bench, reject());
    release_in_the_east(&mut bench);
    bench.wait(MEASUREMENT);
    // The time counts from the first one, which was a measurement ago.
    bench.protected(reject());
    bench.radio(Downlink::Release);
    assert_silent(&mut bench, Duration::from_secs(12 * 3600 - 20));
    let did = bench.wait(MEASUREMENT * 2);
    assert!(kind(&mut bench, &did).is_some());
}

/// A refusal that anyone could have sent counts until T3247 expires (TS 24.501 §5.3.20.2).
#[test]
fn a_phone_forgets_a_refusal_that_it_doubts() {
    for is_doubted in [true, false] {
        let mut bench = asks_in_the_east();
        let reject = RegistrationReject::new(GmmCause::NoSuitableCells);
        if is_doubted {
            plain_from_east(&mut bench, reject);
        } else {
            from_east(&mut bench, reject);
        }
        release_in_the_east(&mut bench);
        bench.wait(MEASUREMENT);
        bench.protected(accept_in(1, accept_update()));
        // While it is connected, it says nothing about where it is.
        bench.wait(T3247);
        bench.radio(Downlink::Release);
        if is_doubted {
            arrives_in_the_east(&mut bench);
        } else {
            assert_silent(&mut bench, THERE_AND_BACK);
        }
    }
}

/// If the phone hears a refusal again that it can believe, it does.
#[test]
fn a_phone_believes_the_second_refusal() {
    let mut bench = asks_in_the_east();
    let reject = || RegistrationReject::new(GmmCause::NoSuitableCells);
    plain_from_east(&mut bench, reject());
    release_in_the_east(&mut bench);
    bench.wait(MEASUREMENT);
    // The west refuses it too, so it stays there. Then it is told to try once more.
    bench.plain(reject());
    bench.radio(Downlink::Release);
    bench.register();
    assert_eq!(gnb(&bench), WEST);
    bench.protected(reject());
    bench.radio(Downlink::Release);
    // Only the refusal in the east does not count any more after this. The phone is closer to the
    // west again.
    bench.wait(T3247 + Duration::from_secs(110));
    assert_eq!(gnb(&bench), EAST);
}

/// The network can say that it serves the phone there after all (TS 24.501 §5.3.13).
#[test]
fn a_phone_goes_to_a_refused_area_that_the_network_names() {
    let mut bench = asks_in_the_east();
    from_east(
        &mut bench,
        RegistrationReject::new(GmmCause::NoSuitableCells),
    );
    release_in_the_east(&mut bench);
    bench.wait(MEASUREMENT);
    bench.protected(accept_in(1, accept_update()));
    for areas in [vec![area(1), area(2)], vec![area(1)]] {
        bench.protected(ConfigurationUpdateCommand {
            tracking_areas: Some(areas),
            ..ConfigurationUpdateCommand::default()
        });
    }
    bench.radio(Downlink::Release);
    arrives_in_the_east(&mut bench);
}

/// TS 24.501 §5.3.13: it forgets them when it is switched off.
#[test]
fn a_phone_that_was_switched_off_goes_to_a_refused_area() {
    let mut bench = asks_in_the_east();
    from_east(
        &mut bench,
        RegistrationReject::new(GmmCause::TrackingAreaNotAllowed),
    );
    release_in_the_east(&mut bench);
    bench.send(USER, Message::Command(Command::SwitchOff));
    // It is close to the gNB in the east for a while.
    bench.register();
    assert_eq!(gnb(&bench), EAST);
}

/// TS 24.501 §5.2.3.2.3 d: a phone that waits after a failed attempt does not wait in another
/// area.
#[test]
fn a_phone_does_not_wait_in_another_area() {
    let mut bench = asks_in_the_east();
    let reject = RegistrationReject::new(GmmCause::NoNetworkSlicesAvailable);
    from_east(&mut bench, reject);
    release_in_the_east(&mut bench);
    // The area is not forbidden, so the phone stays in it and waits as long as it is there.
    let (seconds, did) = until_it_connects(&mut bench);
    assert!((90..=130).contains(&seconds), "{seconds}");
    assert_eq!(
        kind(&mut bench, &did),
        Some(RegistrationKind::MobilityUpdate)
    );
    assert_eq!(gnb(&bench), WEST);
}

/// The same before it does anything else, also if it has not measured since.
#[test]
fn a_phone_notices_another_area_before_it_asks_for_a_service() {
    let mut bench = Bench::registering_with(two_area_config(60)).secure();
    bench.protected(accept_in(1, accept()));
    bench.radio(Downlink::Release);
    arrives_in_the_east(&mut bench);
    let reject = RegistrationReject::new(GmmCause::ProtocolErrorUnspecified);
    from_east(&mut bench, reject);
    release_in_the_east(&mut bench);
    // It started 60 s ago, so it is back in the west after 100 s, and measured 20 s ago.
    assert_silent(&mut bench, Duration::from_secs(110));
    let did = opens_a_session(&mut bench);
    assert_eq!(
        kind(&mut bench, &did),
        Some(RegistrationKind::MobilityUpdate)
    );
    assert_eq!(gnb(&bench), WEST);
}

/// TS 24.501 §5.2.2.3.3 d: a phone that is not registered does not wait in another area either.
#[test]
fn a_phone_registers_at_once_in_another_area() {
    let slices = vec![Snssai::new(3, None)];
    for (slices, cause) in [
        (vec![], GmmCause::NoNetworkSlicesAvailable),
        (slices, GmmCause::NoNetworkSlicesAvailable),
        (vec![], GmmCause::ProtocolErrorUnspecified),
    ] {
        let config = Config {
            slices,
            ..two_area_config(10)
        };
        let mut bench = Bench::registering_with(config).secure();
        bench.protected(RegistrationReject::new(cause));
        bench.radio(Downlink::Release);
        let (seconds, did) = until_it_connects(&mut bench);
        assert_eq!(seconds, 50);
        assert_eq!(kind(&mut bench, &did), Some(RegistrationKind::Initial));
        assert_eq!(gnb(&bench), EAST);
    }
    // Any other refusal counts everywhere.
    let mut bench = Bench::registering_with(two_area_config(10)).secure();
    bench.protected(RegistrationReject::new(GmmCause::IllegalUe));
    bench.radio(Downlink::Release);
    assert_silent(&mut bench, THERE_AND_BACK);
}

/// It has not given up, whether the network has ended its connection or not.
#[test]
fn a_phone_opens_a_session_once_it_is_registered_in_another_area() {
    for hears_the_end in [true, false] {
        let mut bench = Bench::registering_with(two_area_config(10)).secure();
        bench.protected(RegistrationReject::new(GmmCause::NoSuitableCells));
        if hears_the_end {
            bench.radio(Downlink::Release);
        }
        assert_eq!(opens_a_session(&mut bench), []);
        let (_, did) = until_it_connects(&mut bench);
        assert_eq!(kind(&mut bench, &did), Some(RegistrationKind::Initial));
        assert_eq!(gnb(&bench), EAST);
        // It has forgotten its keys.
        bench.network = None;
        let (request, expected) = challenge(2);
        plain_from_east(&mut bench, request);
        bench.network = Some(expected.security(NasAlgorithm::Aes));
        from_east(&mut bench, command(NasAlgorithm::Aes));
        let did = from_east(&mut bench, accept_in(2, accept()));
        let asks = |did: &Did| matches!(did, Did::Said(Nas::UlNasTransport(_)));
        assert!(did.iter().any(asks), "{did:?}");
    }
}

#[test]
fn a_phone_that_does_not_go_to_another_area_opens_no_session() {
    let not_opened = || {
        Did::Reported(Event::SessionNotOpened {
            session: online::id(1),
            reason: SessionFailure::NotConnected,
        })
    };
    // There is no other area, it may use its own again as soon as it comes to another one, or it may
    // use none.
    for (config, cause) in [
        (moving_config(), GmmCause::NoSuitableCells),
        (two_area_config(10), GmmCause::NoNetworkSlicesAvailable),
        (two_area_config(10), GmmCause::IllegalUe),
    ] {
        let mut bench = Bench::registering_with(config).secure();
        bench.protected(RegistrationReject::new(cause));
        assert_eq!(opens_a_session(&mut bench), [not_opened()]);
    }
    let mut bench = Bench::registering_with(two_area_config(10)).secure();
    bench.protected(RegistrationReject::new(GmmCause::NoSuitableCells));
    bench.send(USER, Message::Command(Command::Deregister));
    assert_eq!(opens_a_session(&mut bench), [not_opened()]);
}

/// TS 24.501 §5.3.1.3 a asks for that after most of these.
#[test]
fn a_phone_ends_the_connection_after_a_refused_update() {
    for cause in [
        GmmCause::TrackingAreaNotAllowed,
        GmmCause::RoamingNotAllowed,
        GmmCause::NoSuitableCells,
        GmmCause::N1ModeNotAllowed,
        GmmCause::NoNetworkSlicesAvailable,
    ] {
        for hears_the_end in [true, false] {
            let mut bench = two_areas(70);
            bench.radio(Downlink::Release);
            arrives_in_the_east(&mut bench);
            from_east(&mut bench, RegistrationReject::new(cause));
            if hears_the_end {
                release_in_the_east(&mut bench);
            }
            let did = bench.wait(T3540);
            assert_eq!(did.contains(&Did::Left), !hears_the_end, "{cause:?}");
        }
    }
}

/// It was about to register, so it does so once it is there again.
#[test]
fn a_refused_phone_that_vanishes_on_its_way_to_another_area_comes_back() {
    for hears_the_end in [true, false] {
        for (cause, comes_back) in [
            (GmmCause::NoSuitableCells, true),
            (GmmCause::IllegalUe, false),
        ] {
            let mut bench = Bench::registering_with(two_area_config(10)).secure();
            bench.protected(RegistrationReject::new(cause));
            if hears_the_end {
                bench.radio(Downlink::Release);
            }
            let vanish = Command::Vanish { keeps_keys: false };
            bench.send(USER, Message::Command(vanish));
            let phone = bench.sim.node(PHONE).unwrap();
            assert_eq!(phone.has_vanished_from_network(), comes_back);
        }
    }
}

/// A handover takes it to an area where it may try, but its old connection is still there.
#[test]
fn a_refused_phone_that_is_handed_over_waits_for_the_end_of_its_connection() {
    let mut bench = is_handed_over_after_a_refusal();
    // It is about to register there, so it opens the session after that.
    assert_eq!(opens_a_session(&mut bench), []);
    release_in_the_east(&mut bench);
    let (_, did) = until_it_connects(&mut bench);
    assert_eq!(kind(&mut bench, &did), Some(RegistrationKind::Initial));

    // So it also does that when it is back after it vanished.
    let mut bench = is_handed_over_after_a_refusal();
    let vanish = Command::Vanish { keeps_keys: false };
    bench.send(USER, Message::Command(vanish));
    assert!(bench.sim.node(PHONE).unwrap().has_vanished_from_network());
}

fn is_handed_over_after_a_refusal() -> Bench {
    let mut bench = Bench::registering_with(two_area_config(70)).secure();
    bench.protected(RegistrationReject::new(GmmCause::NoSuitableCells));
    bench.radio(Downlink::HandOver {
        to: EAST,
        command: HandoverCommand {
            identity: 7,
            chaining_count: ChainingCount::default(),
            has_new_key: false,
        },
        without: vec![],
    });
    assert_eq!(gnb(&bench), EAST);
    let arrived = Message::Downlink(Downlink::Arrived);
    assert_eq!(bench.send(EAST, arrived), []);
    bench
}

/// The gNB in the west would not hear of the new connection.
#[test]
fn a_phone_ends_the_old_connection_before_it_uses_another_gnb() {
    // It goes there by itself, or because the user registers it.
    for is_told in [false, true] {
        let mut bench = two_areas(10);
        bench.radio(Downlink::Release);
        arrives_in_the_east(&mut bench);
        from_east(
            &mut bench,
            RegistrationReject::new(GmmCause::NoSuitableCells),
        );
        let did = if is_told {
            bench.register()
        } else {
            bench.wait(MEASUREMENT)
        };
        let left = did.iter().position(|did| *did == Did::Left);
        let connected = (did.iter()).position(|did| matches!(did, Did::Connected(..)));
        assert!(left.is_some() && left < connected, "{did:?}");
        assert_eq!(gnb(&bench), WEST);
        // The new one stays.
        assert!(!bench.wait(T3540).contains(&Did::Left));
    }
}

/// A gNB without room turned it away before. The one in the other area may have some, and has to
/// hear first that the phone is there.
#[test]
fn does_not_wait_for_room_in_another_area() {
    let idle = || {
        let mut bench = two_areas(1);
        bench.radio(Downlink::Release);
        bench
    };
    let (arrives, _) = until_it_connects(&mut idle());

    let mut bench = idle();
    bench.wait(Duration::from_secs(arrives - 3));
    let did = bench.tell(Command::OpenSession {
        session: online::id(1),
        session_type: SessionType::Ipv4,
        dnn: None,
    });
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    let after = Duration::from_secs(16);
    let did = bench.radio(Downlink::Reject { wait: Some(16) });
    assert_eq!(did, [Did::Reported(Event::NoRoom { after })]);
    let (seconds, did) = until_it_connects(&mut bench);
    assert_eq!(seconds, 3);
    assert_eq!(
        kind(&mut bench, &did),
        Some(RegistrationKind::MobilityUpdate)
    );
    assert_eq!(gnb(&bench), EAST);
}
