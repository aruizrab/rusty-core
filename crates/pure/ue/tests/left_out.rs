//! A phone whose contract leaves out areas. There it is registered, and asks for nothing (TS 24.501
//! §5.3.5.2). What it is told waits until it is somewhere else.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod moving;
mod online;

use std::time::Duration;

use common::{Bench, Did, UPDATED, accept, accept_update, guti};
use moving::{EAST, accept_in, area, from_east, two_areas, until_it_connects};
use online::{HOST, id};
use rusty_core_codec::{
    nas::{
        InitialMessage, Message as Nas, RegistrationAccept, RegistrationKind, ServiceAccept,
        ServiceRequest, ServiceType,
    },
    session::SessionType,
};
use rusty_core_types::ServiceArea;
use rusty_core_ue::{Command, Downlink, Event, Message, SendFailure, SessionFailure};

const LEFT_OUT: Did = Did::Reported(Event::NotServedHere);
const NOTHING: [Did; 0] = [];
const MINUTE: Duration = Duration::from_mins(1);
const T3517: Duration = Duration::from_secs(15);

/// The network serves the phone everywhere but in the area in the east.
fn only_west(accept: RegistrationAccept) -> RegistrationAccept {
    RegistrationAccept {
        service_area: Some(Box::new(ServiceArea::NotIn(vec![area(2)]))),
        ..accept
    }
}

fn open(session: u8) -> Command {
    Command::OpenSession {
        session: id(session),
        session_type: SessionType::Ipv4,
        dnn: None,
    }
}

fn waits(session: u8) -> [Did; 1] {
    let session = id(session);
    [Did::Reported(Event::SessionWaits { session })]
}

fn not_sent(session: u8) -> [Did; 1] {
    let session = id(session);
    let reason = SendFailure::NotServedHere;
    [Did::Reported(Event::PingNotSent { session, reason })]
}

fn ping(bench: &mut Bench, session: u8) -> Vec<Did> {
    let session = id(session);
    bench.tell(Command::Ping { session, to: HOST })
}

/// What the phone said about sessions.
fn requests(did: &[Did]) -> usize {
    let is_request = |did: &&Did| matches!(did, Did::Said(Nas::UlNasTransport(_)));
    did.iter().filter(is_request).count()
}

/// The first message of a connection.
fn first(bench: &mut Bench, did: &[Did]) -> InitialMessage {
    let connects = did.iter().find_map(|did| match did {
        Did::Connected(_, _, octets) => Some(octets),
        _ => None,
    });
    let octets = connects.unwrap_or_else(|| panic!("it did not connect: {did:?}"));
    let network = bench.network.as_mut().unwrap();
    network.open_initial(octets).unwrap()
}

/// A phone with session 1 that came to the area in the east without a connection, and that is
/// registered there. It is connected.
fn in_the_east() -> Bench {
    let mut bench = two_areas(10);
    bench.open(1, 1, online::accept());
    bench.radio(Downlink::Release);
    until_it_connects(&mut bench);
    let did = from_east(&mut bench, accept_in(2, only_west(accept_update())));
    assert!(did.contains(&LEFT_OUT), "{did:?}");
    assert!(did.contains(&UPDATED), "{did:?}");
    assert_eq!(requests(&did), 0);
    bench
}

/// It says so in the same way whether the network names the areas where the phone is served, or the
/// others, and if the phone cannot say in which one it is.
#[test]
fn a_phone_learns_where_it_is_served() {
    let here = || vec![area(1)];
    let there = || vec![area(2)];
    for (served, is_served) in [
        (None, true),
        (Some(ServiceArea::OnlyIn(here())), true),
        (Some(ServiceArea::OnlyIn(there())), false),
        (Some(ServiceArea::NotIn(here())), false),
        (Some(ServiceArea::NotIn(there())), true),
    ] {
        for areas in [Some(here()), None] {
            let mut bench = Bench::secured();
            // A phone that does not know its area takes itself for served.
            let is_served = is_served || areas.is_none();
            let did = bench.protected(RegistrationAccept {
                service_area: served.clone().map(Box::new),
                tracking_areas: areas,
                ..accept()
            });
            assert_eq!(did.contains(&LEFT_OUT), !is_served, "{served:?}");
            let did = bench.tell(open(1));
            assert_eq!(requests(&did), usize::from(is_served));
            assert_eq!(did == waits(1), !is_served);
        }
    }
}

/// With a connection and without one.
#[test]
fn what_a_phone_is_told_waits_for_another_area() {
    for is_connected in [true, false] {
        let mut bench = in_the_east();
        if !is_connected {
            bench.send(EAST, Message::Downlink(Downlink::Release));
        }
        assert_eq!(bench.tell(open(2)), waits(2));
        assert_eq!(bench.tell(Command::CloseSession(id(1))), waits(1));
        assert_eq!(ping(&mut bench, 1), not_sent(1));
        assert_eq!(ping(&mut bench, 2), not_sent(2));
        // Once more, it is the same wish.
        assert_eq!(requests(&bench.tell(open(2))), 0);
        bench.sim = {
            let saved = serde_json::to_string(&bench.sim).unwrap();
            serde_json::from_str(&saved).unwrap()
        };
        if is_connected {
            bench.send(EAST, Message::Downlink(Downlink::Release));
        }

        let (_, did) = until_it_connects(&mut bench);
        let InitialMessage::Registration(request) = first(&mut bench, &did) else {
            panic!("no registration");
        };
        assert_eq!(request.kind, RegistrationKind::MobilityUpdate);
        let did = bench.protected(accept_in(1, only_west(accept_update())));
        assert!(!did.contains(&LEFT_OUT));
        assert_eq!(requests(&did), 2, "{did:?}");
    }
}

/// On the way, nobody knows yet whether it will be served.
#[test]
fn a_phone_that_left_the_area_does_not_say_that_it_waits() {
    let mut bench = in_the_east();
    bench.send(EAST, Message::Downlink(Downlink::Release));
    until_it_connects(&mut bench);
    assert_eq!(bench.tell(open(2)), NOTHING);
    let did = bench.protected(accept_in(1, only_west(accept_update())));
    assert_eq!(requests(&did), 1, "{did:?}");
}

/// The network can register it in several areas at once, of which only some are left out.
#[test]
fn the_area_where_the_phone_is_counts() {
    let mut bench = two_areas(10);
    bench.radio(Downlink::Release);
    until_it_connects(&mut bench);
    let both = RegistrationAccept {
        tracking_areas: Some(vec![area(1), area(2)]),
        ..only_west(accept_update())
    };
    let did = from_east(&mut bench, both);
    assert!(did.contains(&LEFT_OUT), "{did:?}");
}

/// It can also change its mind before.
#[test]
fn a_session_that_waits_can_be_given_up() {
    let mut bench = in_the_east();
    bench.tell(open(2));
    let not_opened = Event::SessionNotOpened {
        session: id(2),
        reason: SessionFailure::Withdrawn,
    };
    let did = bench.tell(Command::CloseSession(id(2)));
    assert_eq!(did, [Did::Reported(not_opened)]);
    // The same the other way round: the session that is open stays open.
    assert_eq!(bench.tell(Command::CloseSession(id(1))), waits(1));
    assert_eq!(bench.tell(open(2)), waits(2));
    let not_closed = Event::SessionNotClosed {
        session: id(1),
        reason: SessionFailure::Withdrawn,
    };
    assert_eq!(bench.tell(open(1)), [Did::Reported(not_closed)]);
    bench.send(EAST, Message::Downlink(Downlink::Release));
    until_it_connects(&mut bench);
    let did = bench.protected(accept_in(1, only_west(accept_update())));
    // It opens the session 2.
    assert_eq!(requests(&did), 1, "{did:?}");
}

/// What it wanted before it came there waits too. An update there changes nothing, and it says so
/// only once.
#[test]
fn what_waited_for_the_update_waits_on() {
    let mut bench = two_areas(1000);
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(Duration::from_secs(90)), NOTHING);
    let did = bench.tell(open(1));
    assert!(matches!(
        first(&mut bench, &did),
        InitialMessage::Registration(_)
    ));
    let did = from_east(&mut bench, accept_in(2, only_west(accept_update())));
    assert!(did.contains(&LEFT_OUT), "{did:?}");
    assert!(did.contains(&waits(1)[0]), "{did:?}");
    assert_eq!(requests(&did), 0);
}

/// A phone that stays there says from time to time that it is still there.
#[test]
fn a_phone_that_stays_updates_its_registration() {
    let there = |accept| RegistrationAccept {
        service_area: Some(Box::new(ServiceArea::OnlyIn(vec![area(2)]))),
        ..accept_in(1, accept)
    };
    let mut bench = Bench::secured();
    bench.protected(there(accept()));
    assert_eq!(bench.tell(open(1)), waits(1));
    bench.radio(Downlink::Release);
    for _ in 0..2 {
        assert_eq!(bench.wait(MINUTE * 53), NOTHING);
        let did = bench.wait(MINUTE);
        let InitialMessage::Registration(request) = first(&mut bench, &did) else {
            panic!("no registration");
        };
        assert_eq!(request.kind, RegistrationKind::PeriodicUpdate);
        let did = bench.protected(there(accept_update()));
        assert_eq!(did.last(), Some(&UPDATED));
        assert!(!did.contains(&LEFT_OUT) && !did.contains(&waits(1)[0]));
        bench.radio(Downlink::Release);
    }
    // The network can also take the rule back.
    bench.wait(MINUTE * 54);
    let did = bench.protected(accept_in(1, accept_update()));
    assert_eq!(requests(&did), 1, "{did:?}");
}

/// The phone answers when it is called, and still asks for nothing of its own.
#[test]
fn a_called_phone_answers() {
    let mut bench = in_the_east();
    bench.send(EAST, Message::Downlink(Downlink::Release));
    bench.tell(open(2));
    ping(&mut bench, 1);
    let page = || Message::Downlink(Downlink::Page(guti().s_tmsi()));
    let answers = |bench: &mut Bench| {
        let did = bench.send(EAST, page());
        let InitialMessage::Service(ServiceRequest {
            kind, uplink_data, ..
        }) = first(bench, &did)
        else {
            panic!("no service request");
        };
        assert_eq!((kind, uplink_data), (ServiceType::MobileTerminated, None));
    };
    // Nobody answers.
    answers(&mut bench);
    let did = bench.wait(T3517);
    assert!(did.contains(&Did::Left), "{did:?}");
    assert_eq!(ping(&mut bench, 1), not_sent(1));
    // The gNB ends the connection before the network answers. The phone does not ask by itself.
    answers(&mut bench);
    let did = bench.send(EAST, Message::Downlink(Downlink::Release));
    assert_eq!(did, NOTHING);
    assert_eq!(ping(&mut bench, 1), not_sent(1));

    answers(&mut bench);
    let did = from_east(&mut bench, ServiceAccept::default());
    assert!(did.contains(&Did::Reported(Event::ServiceAccepted)));
    assert_eq!(requests(&did), 0, "{did:?}");
    assert!(!did.contains(&waits(2)[0]), "it said so already");
    assert_eq!(bench.tell(open(3)), waits(3));
    assert_eq!(ping(&mut bench, 1), not_sent(1));
    bench.send(EAST, Message::Downlink(Downlink::Release));

    until_it_connects(&mut bench);
    let did = bench.protected(accept_in(1, only_west(accept_update())));
    assert_eq!(requests(&did), 2, "{did:?}");
}
