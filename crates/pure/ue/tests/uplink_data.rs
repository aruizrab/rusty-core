//! What a phone sends in a session that lost its user plane: it asks the network to bring that
//! back (TS 24.501 §5.6.1.1, cases d and e). Or the network calls it because something waits (case
//! a).

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod online;

use std::time::Duration;

use common::{Bench, Did, KEY_SET, config, guti};
use online::{HOST, accept, id};
use rusty_core_codec::{
    icmp::Echo,
    load::LoadPacket,
    nas::{
        ConfigurationUpdateCommand, GmmCause, InitialMessage, KeySet, Message as Nas,
        ServiceAccept, ServiceReject, ServiceRequest, ServiceType,
    },
    ngap::RrcEstablishmentCause,
    session::SessionType,
    stream::{First, Size, Stream},
};
use rusty_core_node::Time;
use rusty_core_types::{PduSessionId, Random, collections::BTreeSet};
use rusty_core_ue::{
    App, Command, Config, Downlink, Event, Failure, SendFailure, SessionFailure, Traffic,
};

const SERVED: Did = Did::Reported(Event::ServiceAccepted);
const NOTHING: [Did; 0] = [];
const SECOND: Duration = Duration::from_secs(1);
const MOMENT: Duration = Duration::from_millis(1);
const T3517: Duration = Duration::from_secs(15);

fn set(numbers: &[u8]) -> BTreeSet<PduSessionId> {
    numbers.iter().copied().map(id).collect()
}

impl Bench {
    /// A phone with the sessions 1 and 2, which lost its connection.
    fn cut_off() -> Self {
        Self::cut_off_with(None)
    }

    fn cut_off_with(traffic: Option<Traffic>) -> Self {
        let config = Config {
            traffic,
            ..config()
        };
        let mut bench = Self::registered_with(config);
        bench.open(1, 1, accept());
        bench.open(2, 2, accept());
        assert_eq!(bench.radio(Downlink::Release), NOTHING);
        bench
    }

    fn ping(&mut self, session: u8) -> Vec<Did> {
        let session = id(session);
        self.tell(Command::Ping { session, to: HOST })
    }

    fn ready(&mut self, session: u8) -> Vec<Did> {
        self.radio(Downlink::SessionReady {
            session: id(session),
        })
    }

    /// Reads the request of a phone without a connection.
    fn request(&mut self, did: &Did) -> ServiceRequest {
        let Did::Connected(cause, _, octets) = did else {
            panic!("no request: {did:?}");
        };
        match self.network.as_mut().unwrap().open_initial(octets) {
            Ok(InitialMessage::Service(request)) => {
                let expected = match request.kind {
                    ServiceType::MobileTerminated => RrcEstablishmentCause::MtAccess,
                    _ => RrcEstablishmentCause::MoData,
                };
                assert_eq!(*cause, expected);
                request
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Leaves out that the connection is protected from now on.
    fn accept(&mut self, sessions: Option<&[u8]>, not_reactivated: &[u8]) -> Vec<Did> {
        let mut did = self.protected(ServiceAccept {
            sessions: sessions.map(set),
            not_reactivated: Some(set(not_reactivated)),
        });
        did.retain(|did| !matches!(did, Did::Reported(Event::Secured { .. })));
        did
    }
}

/// The request of a phone with a connection does not say which sessions it has.
fn later_request(sessions: &[u8]) -> Did {
    let request = ServiceRequest {
        key_set: KeySet::native(KEY_SET),
        kind: ServiceType::Data,
        identity: guti().s_tmsi(),
        uplink_data: Some(set(sessions)),
        sessions: None,
        container: None,
    };
    Did::Said(request.into())
}

/// The sessions of the pings that the phone sent.
fn pings(did: &[Did]) -> Vec<PduSessionId> {
    let ping = |did: &Did| match did {
        Did::Packet(session, _, packet) => Echo::decode(&packet.octets).map(|_| *session),
        _ => None,
    };
    did.iter().filter_map(ping).collect()
}

fn not_sent(session: u8, reason: SendFailure) -> Did {
    let session = id(session);
    Did::Reported(Event::PingNotSent { session, reason })
}

#[test]
fn asks_for_the_user_plane_and_then_sends() {
    let mut bench = Bench::cut_off();
    let did = bench.ping(1);
    let [did] = &did[..] else {
        panic!("unexpected {did:?}");
    };
    let request = bench.request(did);
    assert_eq!(request.kind, ServiceType::Data);
    assert_eq!(request.uplink_data, Some(set(&[1])));
    assert_eq!(request.sessions, Some(set(&[1, 2])));
    // More of the same needs no other request.
    assert_eq!(bench.wait(SECOND), NOTHING);
    assert_eq!(bench.ping(1), NOTHING);

    let did = bench.ready(1);
    assert_eq!(pings(&did), [id(1), id(1)]);
    assert_eq!(bench.accept(Some(&[1, 2]), &[]), [SERVED]);
    // The answer counts from when the user wanted to send it.
    let Did::Packet(.., packet) = &did[0] else {
        panic!("unexpected {did:?}");
    };
    let answer = Echo::decode(&packet.octets).unwrap().reply();
    let answered = Event::PingAnswered {
        session: id(1),
        by: HOST,
        after: SECOND,
    };
    let did = bench.packet(1, answer.encode().unwrap());
    assert_eq!(did, [Did::Reported(answered)]);
    assert_eq!(pings(&bench.ping(1)), [id(1)]);
}

/// The other session needs a request of its own, on the connection that there is by then.
#[test]
fn asks_again_for_a_session_that_the_first_request_did_not_name() {
    let mut bench = Bench::cut_off();
    let did = bench.ping(1);
    bench.request(&did[0]);
    assert_eq!(bench.ping(2), NOTHING);
    assert_eq!(pings(&bench.ready(1)), [id(1)]);
    let did = bench.accept(Some(&[1, 2]), &[]);
    assert_eq!(did, [SERVED, later_request(&[2])]);
    assert_eq!(pings(&bench.ready(2)), [id(2)]);
    assert_eq!(bench.accept(None, &[]), [SERVED]);
}

/// The phone may be connected for another reason (§5.6.1.1, case e).
#[test]
fn a_connected_phone_asks_too() {
    let connected = || {
        let mut bench = Bench::cut_off();
        bench.tell(Command::CloseSession(id(2)));
        bench.protected(ServiceAccept::default());
        assert_eq!(bench.ping(1), [later_request(&[1])]);
        bench
    };
    let mut bench = connected();
    assert_eq!(
        bench.accept(None, &[1]),
        [SERVED, not_sent(1, SendFailure::NoUserPlane)]
    );
    // It can try again after a while.
    assert_eq!(bench.wait(SECOND * 10), NOTHING);
    assert_eq!(bench.ping(1), [later_request(&[1])]);
    assert_eq!(pings(&bench.ready(1)), [id(1)]);

    // §5.6.1.7 a: without an answer, the connection stays.
    let mut bench = connected();
    let failed = not_sent(1, SendFailure::NoUserPlane);
    assert_eq!(bench.wait(T3517), [failed]);
    assert_eq!(bench.ping(1), [later_request(&[1])]);
}

/// The network accepts each request, but brings no user plane. How long the phone then waits is our choice.
#[test]
fn asks_less_and_less_often_for_a_user_plane_that_does_not_come() {
    let mut bench = Bench::cut_off();
    let failed = || not_sent(1, SendFailure::NoUserPlane);
    let mut did = bench.ping(1);
    bench.request(&did[0]);
    for wait in [10, 20, 40, 60, 60] {
        assert_eq!(bench.accept(None, &[]), [SERVED, failed()]);
        bench.wait((SECOND * wait).checked_sub(MOMENT).unwrap());
        assert_eq!(bench.ping(1), [failed()]);
        // The other session does not matter.
        assert_eq!(bench.wait(MOMENT), NOTHING);
        did = bench.ping(1);
        assert_eq!(did, [later_request(&[1])]);
    }
    assert_eq!(pings(&bench.ready(1)), [id(1)]);
    assert_eq!(bench.accept(None, &[]), [SERVED]);

    // Once it had one, it starts anew, also without a connection.
    bench.radio(Downlink::SessionReleased { session: id(1) });
    assert_eq!(bench.ping(1), [later_request(&[1])]);
    assert_eq!(bench.accept(None, &[]), [SERVED, failed()]);
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(SECOND * 9), NOTHING);
    assert_eq!(bench.ping(1), [failed()]);
    // Another session has its own wait, and the network can still bring the user plane.
    let did = bench.ping(2);
    assert_eq!(bench.request(&did[0]).uplink_data, Some(set(&[2])));
    bench.ready(1);
    assert_eq!(pings(&bench.ping(1)), [id(1)]);
}

/// The end of the connection aborts the request (§5.6.1.7 l), but the data still wait (§5.6.1.1 d).
#[test]
fn asks_again_if_the_connection_ends_first() {
    let asking = || {
        let mut bench = Bench::cut_off();
        bench.tell(Command::CloseSession(id(2)));
        bench.protected(ServiceAccept::default());
        assert_eq!(bench.ping(1), [later_request(&[1])]);
        let did = bench.radio(Downlink::Release);
        let request = bench.request(did.last().unwrap());
        assert_eq!(request.uplink_data, Some(set(&[1])));
        bench
    };
    assert_eq!(pings(&asking().ready(1)), [id(1)]);

    // But not for ever, if the network ends that connection as well.
    let failed = not_sent(1, SendFailure::NoUserPlane);
    assert_eq!(asking().radio(Downlink::Release).last(), Some(&failed));
}

/// The network was never asked for what the phone wanted in the meantime.
#[test]
fn goes_on_after_a_request_without_an_answer() {
    let mut bench = Bench::cut_off();
    bench.tell(Command::OpenSession {
        session: id(3),
        session_type: SessionType::Ipv4,
        dnn: None,
    });
    bench.accept(Some(&[1, 2]), &[]);
    assert_eq!(bench.ping(1), [later_request(&[1])]);
    assert_eq!(bench.ping(2), NOTHING);
    let failed = not_sent(1, SendFailure::NoUserPlane);
    assert_eq!(bench.wait(T3517), [later_request(&[2]), failed]);
    assert_eq!(pings(&bench.ready(2)), [id(2)]);
}

#[test]
fn says_what_it_could_not_send() {
    let asking = || {
        let mut bench = Bench::cut_off();
        let did = bench.ping(1);
        bench.request(&did[0]);
        bench
    };
    let no_user_plane = || not_sent(1, SendFailure::NoUserPlane);

    let mut bench = asking();
    let did = bench.accept(Some(&[1, 2]), &[1]);
    assert_eq!(did, [SERVED, no_user_plane()]);

    let mut bench = asking();
    assert_eq!(bench.radio(Downlink::Release), [no_user_plane()]);

    let mut bench = asking();
    assert_eq!(
        bench.radio(Downlink::Reject { wait: None }),
        [no_user_plane()]
    );

    // The phone may ask again after the first, but not after the second.
    for (cause, asks_again) in [
        (GmmCause::Congestion, true),
        (GmmCause::NoSuitableCells, false),
    ] {
        let mut bench = asking();
        let sessions = None;
        let did = bench.protected(ServiceReject {
            cause,
            sessions,
            wait: None,
        });
        assert_eq!(did.last(), Some(&no_user_plane()));
        let did = bench.ping(1);
        assert_eq!(matches!(did[..], [Did::Connected(..)]), asks_again);
        assert_eq!(did == [no_user_plane()], !asks_again);
    }

    let mut bench = asking();
    let did = bench.protected(ServiceReject {
        cause: GmmCause::ImplicitlyDeregistered,
        sessions: None,
        wait: None,
    });
    let not_registered = not_sent(1, SendFailure::NotRegistered);
    assert_eq!(did.last(), Some(&not_registered));

    // The network lost the session.
    let mut bench = asking();
    let did = bench.accept(Some(&[2]), &[1]);
    assert_eq!(did.last(), Some(&not_sent(1, SendFailure::NotOpen)));
}

/// §5.3.1.3 e. The network wants an update in a new connection, but T3540 only ends one without a
/// user plane.
#[test]
fn keeps_a_connection_that_can_carry_packets() {
    let mut bench = Bench::online();
    bench.protected(ConfigurationUpdateCommand {
        acknowledge: true,
        register: true,
        ..ConfigurationUpdateCommand::default()
    });
    assert_eq!(bench.wait(Duration::from_secs(60)), []);
    let did = bench.radio(Downlink::Release);
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
}

/// §5.6.1.7 a. Each attempt asks for the same.
#[test]
fn keeps_what_it_wants_to_send_until_it_has_asked_too_often() {
    let mut bench = Bench::cut_off();
    let mut did = bench.ping(1);
    for _ in 1..5 {
        let request = bench.request(did.last().unwrap());
        assert_eq!(request.uplink_data, Some(set(&[1])));
        did = bench.wait(T3517);
        assert_eq!(
            did[1],
            Did::Reported(Event::Disconnected(Failure::NoAnswer))
        );
    }
    bench.request(did.last().unwrap());
    let failed = || not_sent(1, SendFailure::Pausing);
    assert_eq!(bench.wait(T3517).last(), Some(&failed()));
    // T3525 runs.
    assert_eq!(bench.ping(1), [failed()]);
}

/// Bursts wait as well, but not too many of them.
#[test]
fn traffic_goes_on_where_it_stopped() {
    let app = App {
        name: "app".into(),
        key: 1,
        session: id(1),
        stream: Stream {
            every: Random::Fixed(250_000_000),
            first: First::Every,
            uplink: Some(Size::Octets(Random::Fixed(100))),
            downlink: None,
        },
        on_failure: None,
    };
    let mut bench = Bench::cut_off_with(Some(Traffic {
        host: HOST,
        apps: [app].into(),
        key: 1,
        real: false,
        until: Time::MAX,
    }));
    let did = bench.wait(SECOND / 4);
    bench.request(&did[0]);
    assert_eq!(bench.wait(SECOND / 2), NOTHING);
    let did = bench.ready(1);
    let sent = |did: &Did| matches!(did, Did::Packet(_, _, packet) if LoadPacket::decode(&packet.octets).is_some());
    assert_eq!(did.iter().filter(|did| sent(did)).count(), 3);
    assert_eq!(bench.phone().traffic().bursts_not_sent, 0);

    bench.radio(Downlink::Release);
    let did = bench.wait(SECOND / 4);
    bench.request(&did[0]);
    assert_eq!(bench.wait(SECOND * 31 / 4), NOTHING);
    let reason = SendFailure::NoUserPlane;
    let failed = Event::BurstNotSent {
        session: id(1),
        stream: "app".into(),
        reason,
    };
    assert_eq!(bench.wait(SECOND / 4), [Did::Reported(failed)]);
    assert_eq!(bench.phone().traffic().bursts_not_sent, 1);

    // Nothing more can wait, but the phone will need the other session too.
    assert_eq!(bench.ping(2), [not_sent(2, SendFailure::NoUserPlane)]);
    let did = bench.accept(Some(&[1, 2]), &[1]);
    assert!(did.contains(&later_request(&[2])), "{did:?}");
}

/// Nothing is left to send in the second session.
#[test]
fn does_not_ask_for_a_session_that_it_closes() {
    let mut bench = Bench::cut_off();
    let did = bench.ping(1);
    bench.request(&did[0]);
    bench.ping(2);
    bench.tell(Command::CloseSession(id(2)));
    let did = bench.accept(Some(&[1, 2]), &[]);
    let asks = |did: &Did| matches!(did, Did::Said(Nas::ServiceRequest(_)));
    assert!(!did.iter().any(asks), "{did:?}");
    assert!(did.contains(&not_sent(2, SendFailure::NotOpen)), "{did:?}");
}

#[test]
fn a_saved_phone_still_sends_what_waits() {
    let mut bench = Bench::cut_off();
    bench.ping(1);
    let saved = serde_json::to_string(&bench.sim).unwrap();
    bench.sim = serde_json::from_str(&saved).unwrap();
    assert_eq!(pings(&bench.ready(1)), [id(1)]);
}

const PAGED: Did = Did::Reported(Event::Paged);

/// TS 24.501 §5.6.2.2.1.
#[test]
fn answers_when_the_network_calls() {
    let mut bench = Bench::cut_off();
    let identity = guti().s_tmsi();
    assert_eq!(bench.listens, Some(identity));
    let other = "004100000009".parse().unwrap();
    assert_eq!(bench.radio(Downlink::Page(other)), NOTHING);

    let did = bench.radio(Downlink::Page(identity));
    let [PAGED, did] = &did[..] else {
        panic!("unexpected {did:?}");
    };
    let request = bench.request(did);
    assert_eq!(request.kind, ServiceType::MobileTerminated);
    assert_eq!(request.uplink_data, None);
    assert_eq!(request.sessions, Some(set(&[1, 2])));
    // It is connecting already (§5.6.2.2.3 b).
    assert_eq!(bench.listens, None);
    assert_eq!(bench.radio(Downlink::Page(identity)), NOTHING);

    assert_eq!(bench.ready(1), NOTHING);
    let mut did = bench.protected(ServiceAccept::default());
    did.retain(|did| !matches!(did, Did::Reported(Event::Secured { .. })));
    assert_eq!(did, [SERVED]);
    assert_eq!(pings(&bench.ping(1)), [id(1)]);
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    assert_eq!(bench.listens, Some(identity));
}

/// The request of a phone that was called, and nothing else.
fn answer_to_page(bench: &mut Bench) -> ServiceRequest {
    let did = bench.radio(Downlink::Page(guti().s_tmsi()));
    let [PAGED, did] = &did[..] else {
        panic!("unexpected {did:?}");
    };
    let request = bench.request(did);
    assert_eq!(request.kind, ServiceType::MobileTerminated);
    assert_eq!(request.uplink_data, None);
    request
}

/// The pause goes on until the network has served the phone (§5.6.1.7 a, §10.2).
#[test]
fn answers_during_a_pause() {
    let mut bench = Bench::cut_off();
    bench.ping(1);
    // T3525 runs after the fifth try.
    bench.wait(T3517 * 5);
    let refused = || [not_sent(1, SendFailure::Pausing)];
    assert_eq!(bench.ping(1), refused());
    answer_to_page(&mut bench);
    assert_eq!(bench.ping(1), refused());
    // Without an answer, it waits until the network calls again.
    let left = Did::Reported(Event::Disconnected(Failure::NoAnswer));
    assert_eq!(bench.wait(T3517), [Did::Left, left]);
    assert_eq!(bench.listens, Some(guti().s_tmsi()));
    assert_eq!(bench.ping(1), refused());
    answer_to_page(&mut bench);
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    assert_eq!(bench.ping(1), refused());

    answer_to_page(&mut bench);
    assert_eq!(bench.accept(Some(&[1, 2]), &[]), [SERVED]);
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    let did = bench.ping(1);
    assert_eq!(bench.request(&did[0]).kind, ServiceType::Data);
}

/// The gNB did not even hear the last attempt, but it hears the phone again now.
#[test]
fn answers_after_nobody_heard_it() {
    let mut bench = Bench::cut_off();
    bench.ping(1);
    // Nobody says that the gNB heard these attempts.
    let end = bench.sim.now().after(T3517 * 5);
    bench.sim.run_until(end, &mut ());
    answer_to_page(&mut bench);
}

#[test]
fn does_not_answer_where_it_may_not_be_served() {
    let mut bench = Bench::cut_off();
    let did = bench.ping(1);
    bench.request(&did[0]);
    bench.protected(ServiceReject {
        cause: GmmCause::NoSuitableCells,
        sessions: None,
        wait: None,
    });
    assert_eq!(bench.radio(Downlink::Page(guti().s_tmsi())), [PAGED]);
}

/// §5.3.5.2: that is allowed also where no other service is.
#[test]
fn answers_in_a_restricted_area() {
    let mut bench = Bench::cut_off();
    let did = bench.ping(1);
    bench.request(&did[0]);
    bench.protected(ServiceReject {
        cause: GmmCause::RestrictedServiceArea,
        sessions: None,
        wait: None,
    });
    // It cannot update its registration either.
    bench.radio(Downlink::Release);
    bench.radio(Downlink::Reject { wait: None });
    assert_eq!(bench.ping(1), [not_sent(1, SendFailure::NoUserPlane)]);

    // Whether the network serves it then or not, it may ask for nothing else (§5.3.5.2).
    let refused = || [not_sent(1, SendFailure::NoUserPlane)];
    answer_to_page(&mut bench);
    assert_eq!(bench.radio(Downlink::Reject { wait: None }), NOTHING);
    assert_eq!(bench.ping(1), refused());
    answer_to_page(&mut bench);
    assert_eq!(bench.accept(Some(&[1, 2]), &[]), [SERVED]);
    assert_eq!(bench.ping(1), refused());
    let reason = SessionFailure::ServiceRejected(GmmCause::RestrictedServiceArea);
    let session = id(2);
    let not_closed = Event::SessionNotClosed { session, reason };
    let did = bench.tell(Command::CloseSession(session));
    assert_eq!(did, [Did::Reported(not_closed)]);
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    assert_eq!(bench.ping(1), refused());
}

/// The core had the gNB release a session, and did not say why. The phone keeps it, and finds out
/// when it wants to send (TS 24.501 §5.6.1.4.1).
#[test]
fn a_session_without_a_radio_part_is_asked_for_again() {
    let mut bench = Bench::online();
    bench.open(2, 2, accept());
    let released = |session| Downlink::SessionReleased {
        session: id(session),
    };
    assert_eq!(bench.radio(released(1)), NOTHING);
    assert_eq!(bench.radio(released(9)), NOTHING);
    assert_eq!(pings(&bench.ping(2)), [id(2)]);
    assert_eq!(bench.ping(1), [later_request(&[1])]);
    let did = bench.accept(Some(&[2]), &[1]);
    let closed = |did: &Did| matches!(did, Did::Reported(Event::SessionClosed { session, .. }) if *session == id(1));
    assert_eq!(did.iter().filter(|did| closed(did)).count(), 1);
    assert_eq!(did.last(), Some(&not_sent(1, SendFailure::NotOpen)));
    assert_eq!(bench.ping(1), [not_sent(1, SendFailure::NotOpen)]);
    assert_eq!(pings(&bench.ping(2)), [id(2)]);
}

/// TS 23.502 §4.3.7. The connection stays, and so does the other session.
#[test]
fn a_session_without_radio_can_come_back() {
    let mut bench = Bench::online();
    bench.open(2, 2, accept());
    let released = |session| Downlink::SessionReleased {
        session: id(session),
    };
    assert_eq!(bench.radio(released(1)), NOTHING);
    // One that it does not have changes nothing.
    assert_eq!(bench.radio(released(9)), NOTHING);
    assert_eq!(pings(&bench.ping(2)), [id(2)]);
    assert_eq!(bench.ping(1), [later_request(&[1])]);
    assert_eq!(pings(&bench.ready(1)), [id(1)]);
    assert_eq!(bench.accept(None, &[]), [SERVED]);
}
