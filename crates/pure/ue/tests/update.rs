//! A registered phone updates its registration (TS 24.501 §5.5.1.3).

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod online;

use std::{collections::BTreeSet, time::Duration};

use common::{Bench, Did, UPDATED, accept_update, guti, update, updates};
use online::{HOST, accept, id};
use rusty_core_codec::{
    nas::{
        GmmCause, InitialMessage, Message as Nas, RefusedSlice, RegistrationAccept,
        RegistrationComplete, RegistrationReject, ServiceAccept, ServiceReject, SliceRefusal,
    },
    ngap::RrcEstablishmentCause,
};
use rusty_core_types::{PduSessionId, Snssai};
use rusty_core_ue::{
    Command, Departure, Downlink, Event, Failure, SendFailure, SessionEnd, SessionFailure,
};

const NOTHING: [Did; 0] = [];
/// T3582, T3510, T3511 and T3502.
const T3582: Duration = Duration::from_secs(16);
const T3510: Duration = Duration::from_secs(15);
const T3511: Duration = Duration::from_secs(10);
const T3502: Duration = Duration::from_mins(12);
/// The longest that T3247 can run (§5.3.20.2).
const T3247: Duration = Duration::from_hours(1);

fn set(numbers: &[u8]) -> BTreeSet<PduSessionId> {
    numbers.iter().copied().map(id).collect()
}

/// What the phone did before it said that it will ask for session 1 again.
fn before_planning(did: &[Did]) -> &[Did] {
    match did {
        [
            did @ ..,
            Did::Reported(Event::WillOpenAgain { session, .. }),
        ] if *session == id(1) => did,
        _ => panic!("does not plan to ask again: {did:?}"),
    }
}

fn failed(failure: Failure) -> Did {
    Did::Reported(Event::RegistrationUpdateFailed(failure))
}

const fn will_retry(after: Duration) -> Did {
    Did::Reported(Event::WillRetry { after })
}

fn dropped(session: u8, reason: SessionFailure) -> Did {
    Did::Reported(Event::SessionClosed {
        session: id(session),
        reason: SessionEnd::Dropped(reason),
    })
}

impl Bench {
    /// A phone with the sessions 1 and 2.
    fn with_two() -> Self {
        let mut bench = Self::online();
        bench.open(2, 2, accept());
        bench
    }

    /// The same, after the network did not answer that it closes the session 2. T3510 runs since
    /// now.
    fn updating() -> Self {
        let mut bench = Self::with_two();
        bench.tell(Command::CloseSession(id(2)));
        for _ in 0..4 {
            bench.wait(T3582);
        }
        let expected = [dropped(2, SessionFailure::NoAnswer), updates(&[1])];
        assert_eq!(bench.wait(T3582), expected);
        bench
    }

    /// The phone also lost its connection meanwhile, so that it says so on another one.
    fn updating_anew() -> Self {
        let mut bench = Self::with_two();
        bench.tell(Command::CloseSession(id(2)));
        for _ in 0..4 {
            bench.wait(T3582);
        }
        assert_eq!(bench.radio(Downlink::Release), NOTHING);
        let did = bench.wait(T3582);
        assert_eq!(did[0], dropped(2, SessionFailure::NoAnswer));
        bench.assert_update(&did[1..], &[1]);
        bench
    }

    /// Checks that a phone without a connection sent an update with these sessions.
    fn assert_update(&mut self, did: &[Did], sessions: &[u8]) {
        let [Did::Connected(RrcEstablishmentCause::MoSignalling, s_tmsi, octets)] = did else {
            panic!("no update: {did:?}");
        };
        assert_eq!(*s_tmsi, Some(guti().s_tmsi()));
        let request = self.network.as_mut().unwrap().open_initial(octets);
        assert_eq!(request, Ok(InitialMessage::Registration(update(sessions))));
    }

    /// Leaves out that the connection is protected from now on.
    fn answer(&mut self, message: impl Into<Nas>) -> Vec<Did> {
        let mut did = self.protected(message);
        did.retain(|did| !matches!(did, Did::Reported(Event::Secured { .. })));
        did
    }

    fn sessions(&self) -> BTreeSet<PduSessionId> {
        self.phone().data_sessions().map(|(id, _)| id).collect()
    }

    /// The phone has a connection and does not wait for anything.
    fn assert_connected(&mut self) {
        let closes = self.tell(Command::CloseSession(id(1)));
        assert!(matches!(closes[..], [Did::Said(Nas::UlNasTransport(_))]));
    }
}

/// §5.5.1.3.2 and §5.5.1.3.4.
#[test]
fn tells_which_sessions_it_still_has() {
    for mut bench in [Bench::updating(), Bench::updating_anew()] {
        assert_eq!(bench.answer(accept_update()), [UPDATED]);
        assert_eq!(bench.sessions(), set(&[1]));
        assert_eq!(bench.wait(T3502), NOTHING);
        bench.assert_connected();
    }
}

#[test]
fn takes_what_the_accept_says() {
    let mut bench = Bench::updating();
    let new = "5g-guti-9997001004100000002".parse().unwrap();
    let did = bench.answer(RegistrationAccept {
        guti: Some(new),
        sessions: Some(set(&[])),
        ..accept_update()
    });
    let expected = [
        UPDATED,
        Did::Said(RegistrationComplete.into()),
        Did::Reported(Event::Registered { guti: Some(new) }),
        dropped(1, SessionFailure::UnknownToNetwork),
    ];
    assert_eq!(before_planning(&did), expected);
}

/// The network has not heard about a session that the phone dropped after its request.
#[test]
fn updates_again_if_more_changes_meanwhile() {
    let mut bench = Bench::with_two();
    bench.tell(Command::CloseSession(id(2)));
    let (earlier, rest) = (Duration::from_secs(14), Duration::from_secs(2));
    bench.wait(earlier);
    bench.tell(Command::CloseSession(id(1)));
    bench.wait(4 * T3582);
    let did = bench.wait(rest);
    let expected = [dropped(2, SessionFailure::NoAnswer), updates(&[1])];
    assert_eq!(did, expected);
    // The network has not answered when the second one ends too.
    let did = bench.wait(earlier);
    assert_eq!(did, [dropped(1, SessionFailure::NoAnswer)]);
    assert_eq!(bench.answer(accept_update()), [UPDATED, updates(&[])]);
    assert_eq!(bench.answer(accept_update()), [UPDATED]);
}

/// §5.5.1.3.7 c, and the attempts of §5.5.1.3.7.
#[test]
fn tries_five_times_and_makes_a_pause() {
    let mut bench = Bench::updating();
    for _ in 0..2 {
        for attempt in 1..=5 {
            let pause = if attempt == 5 { T3502 } else { T3511 };
            let left = Did::Reported(Event::Disconnected(Failure::NoAnswer));
            let expected = [
                failed(Failure::NoAnswer),
                will_retry(pause),
                Did::Left,
                left,
            ];
            assert_eq!(bench.wait(T3510), expected);
            let did = bench.wait(pause);
            bench.assert_update(&did, &[1]);
        }
    }
    // A success resets the count.
    assert_eq!(bench.answer(accept_update()), [UPDATED]);
}

/// §5.5.1.3.7 e.
#[test]
fn tries_again_after_the_connection_failed() {
    for (downlink, failure) in [
        (Downlink::Reject { wait: None }, Failure::NoConnection),
        (Downlink::Release, Failure::ConnectionLost),
    ] {
        let mut bench = Bench::updating_anew();
        let expected = [failed(failure), will_retry(T3511)];
        assert_eq!(bench.radio(downlink), expected);
        // It can ask for a service in the meantime, which does not replace the update.
        let session = id(1);
        let did = bench.tell(Command::Ping { session, to: HOST });
        assert!(matches!(did[..], [Did::Connected(..)]));
        bench.radio(Downlink::Release);
        let did = bench.wait(T3511);
        bench.assert_update(&did, &[1]);
    }
}

/// §5.5.1.3.7 b: no attempt counts.
#[test]
fn waits_until_the_gnb_has_room() {
    let mut bench = Bench::updating_anew();
    let after = Duration::from_secs(3);
    for _ in 0..10 {
        let wait = Some(3);
        let did = bench.radio(Downlink::Reject { wait });
        assert_eq!(did, [Did::Reported(Event::NoRoom { after })]);
        let did = bench.wait(after);
        bench.assert_update(&did, &[1]);
    }
    assert_eq!(bench.answer(accept_update()), [UPDATED]);
}

/// §5.5.1.3.5.
#[test]
fn does_what_the_cause_of_a_reject_says() {
    let rejected = |cause| failed(Failure::Rejected(cause));
    let ended = dropped(1, SessionFailure::RegistrationEnded);
    let gone = |departure| Did::Reported(Event::Deregistered(departure));

    let mut bench = Bench::updating();
    let cause = GmmCause::UeIdentityCannotBeDerived;
    let expected = [rejected(cause), ended, gone(Departure::ToRegisterAgain)];
    let did = bench.answer(RegistrationReject::new(cause));
    assert_eq!(before_planning(&did), expected);
    let did = bench.radio(Downlink::Release);
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");

    let mut bench = Bench::updating();
    let cause = GmmCause::IllegalUe;
    let expected = [
        rejected(cause),
        dropped(1, SessionFailure::RegistrationEnded),
        gone(Departure::Removed(Some(cause))),
    ];
    assert_eq!(bench.answer(RegistrationReject::new(cause)), expected);
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(T3502), NOTHING);

    // It may not use this area, and has no other.
    let mut bench = Bench::updating();
    let cause = GmmCause::NoSuitableCells;
    let did = bench.answer(RegistrationReject::new(cause));
    assert_eq!(did[0], rejected(cause));
    assert!(bench.phone().is_registered());
    let session = id(1);
    let did = bench.tell(Command::Ping { session, to: HOST });
    assert!(matches!(
        did[..],
        [Did::Reported(Event::PingNotSent { .. })]
    ));

    // Not even about another session that it can close only by itself then.
    let mut bench = Bench::updating();
    bench.tell(Command::CloseSession(id(1)));
    bench.answer(RegistrationReject::new(cause));
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    let closed = [dropped(1, SessionFailure::NoAnswer)];
    assert_eq!(bench.wait(T3502), closed);

    // Others, also the one after which a service request is followed by an update.
    for (cause, pause) in [
        (GmmCause::RestrictedServiceArea, T3511),
        (GmmCause::ProtocolErrorUnspecified, T3502),
        (GmmCause::NoNetworkSlicesAvailable, T3502),
    ] {
        let mut bench = Bench::updating();
        let did = bench.answer(RegistrationReject::new(cause));
        assert_eq!(did, [rejected(cause), will_retry(pause)]);
        assert_eq!(bench.radio(Downlink::Release), NOTHING);
        let did = bench.wait(pause);
        bench.assert_update(&did, &[1]);
    }
}

/// §5.5.1.3.2 m and §5.6.1.5: an update that failed before is not tried again. But if anyone
/// could have sent the refusal, it waits until T3247 expires (§5.3.20.2).
#[test]
fn a_phone_that_is_refused_everywhere_does_not_update() {
    const CAUSE: GmmCause = GmmCause::NoSuitableCells;
    let of_service: fn(&mut Bench) -> Nas = |bench| {
        bench.radio(Downlink::Release);
        let session = id(1);
        let did = bench.tell(Command::Ping { session, to: HOST });
        let [Did::Connected(_, _, octets)] = &did[..] else {
            panic!("unexpected {did:?}");
        };
        let network = bench.network.as_mut().unwrap();
        network.open_initial(octets).unwrap();
        let (cause, sessions) = (CAUSE, None);
        ServiceReject {
            cause,
            sessions,
            wait: None,
        }
        .into()
    };
    let of_update: fn(&mut Bench) -> Nas = |_| RegistrationReject::new(CAUSE).into();
    for refusal in [of_service, of_update] {
        let mut bench = Bench::updating_anew();
        let reject = refusal(&mut bench);
        bench.answer(reject);
        assert_eq!(bench.radio(Downlink::Release), NOTHING);
        assert_eq!(bench.wait(T3247), NOTHING);

        let mut bench = Bench::updating_anew();
        let reject = refusal(&mut bench);
        bench.plain(reject);
        assert_eq!(bench.radio(Downlink::Release), NOTHING);
        let did = bench.wait(T3247);
        bench.assert_update(&did[..1], &[1]);
    }
}

/// §5.5.1.3.5: the refusal resets the count of attempts. After four attempts that failed, the
/// next one after it is the first again.
#[test]
fn a_refusal_resets_the_attempts() {
    let mut bench = Bench::updating();
    for _ in 0..4 {
        bench.wait(T3510);
        bench.wait(T3511);
    }
    let cause = GmmCause::NoSuitableCells;
    bench.plain(RegistrationReject::new(cause));
    bench.radio(Downlink::Release);
    // T3247 expires, and then T3510.
    let did = bench.wait(T3247);
    let retries = did.iter().filter_map(|did| match did {
        Did::Reported(Event::WillRetry { after }) => Some(*after),
        _ => None,
    });
    assert_eq!(retries.take(2).collect::<Vec<_>>(), [T3511; 2]);
}

/// The update waits for the service request, also if that gets no answer (§5.6.1.7 a).
#[test]
fn updates_after_a_service_request_without_an_answer() {
    let mut bench = Bench::with_two();
    bench.radio(Downlink::Release);
    let did = bench.tell(Command::CloseSession(id(2)));
    let [Did::Connected(_, _, octets)] = &did[..] else {
        panic!("unexpected {did:?}");
    };
    let network = bench.network.as_mut().unwrap();
    network.open_initial(octets).unwrap();
    bench.answer(ServiceAccept {
        sessions: Some(set(&[1, 2])),
        not_reactivated: None,
    });
    for _ in 0..4 {
        bench.wait(T3582);
    }
    bench.wait(Duration::from_secs(5));
    let session = id(1);
    let did = bench.tell(Command::Ping { session, to: HOST });
    assert!(matches!(did[..], [Did::Said(Nas::ServiceRequest(_))]));
    let did = bench.wait(Duration::from_secs(11));
    assert_eq!(did, [dropped(2, SessionFailure::NoAnswer)]);
    // T3517 expires.
    let did = bench.wait(Duration::from_secs(5));
    let reason = SendFailure::NoUserPlane;
    let expected = Event::PingNotSent { session, reason };
    assert_eq!(did, [updates(&[1]), Did::Reported(expected)]);
}

/// §5.5.1.3.2 t. The phone may ask for a service again once the network accepted the update.
#[test]
fn updates_after_it_was_refused_in_a_restricted_area() {
    let mut bench = Bench::with_two();
    bench.radio(Downlink::Release);
    let session = id(1);
    let ping = Command::Ping { session, to: HOST };
    let did = bench.tell(ping.clone());
    let [Did::Connected(_, _, octets)] = &did[..] else {
        panic!("unexpected {did:?}");
    };
    let network = bench.network.as_mut().unwrap();
    network.open_initial(octets).unwrap();
    let cause = GmmCause::RestrictedServiceArea;
    let sessions = None;
    bench.answer(ServiceReject {
        cause,
        sessions,
        wait: None,
    });
    let did = bench.radio(Downlink::Release);
    bench.assert_update(&did, &[1, 2]);
    assert_eq!(bench.answer(accept_update()), [UPDATED]);
    let did = bench.tell(ping);
    assert!(matches!(did[..], [Did::Said(Nas::ServiceRequest(_))]));
}

/// §5.5.1.3.7 l. What waits is sent once the network has answered.
#[test]
fn does_not_forget_what_it_is_told_meanwhile() {
    let mut bench = Bench::updating_anew();
    assert_eq!(bench.tell(Command::CloseSession(id(1))), NOTHING);
    let did = bench.answer(accept_update());
    assert!(
        matches!(did[..], [UPDATED, Did::Said(Nas::UlNasTransport(_))]),
        "{did:?}"
    );

    // It leaves right away, and drops the connection soon.
    let mut bench = Bench::updating();
    let did = bench.tell(Command::SwitchOff);
    let said = |did: &Did| matches!(did, Did::Said(Nas::DeregistrationRequest(_)));
    assert!(did.iter().any(said), "{did:?}");
    assert_eq!(bench.wait(T3502), [Did::Left]);
}

#[test]
fn a_saved_phone_goes_on_with_its_update() {
    let mut bench = Bench::updating();
    let saved = serde_json::to_string(&bench.sim).unwrap();
    bench.sim = serde_json::from_str(&saved).unwrap();
    assert_eq!(bench.answer(accept_update()), [UPDATED]);
}

/// The slices that a phone asks for in an update that it just sent.
fn asked_for(bench: &mut Bench, did: &[Did]) -> Vec<Snssai> {
    let Some(Did::Connected(_, _, octets)) = did.last() else {
        panic!("unexpected {did:?}");
    };
    let network = bench.network.as_mut().unwrap();
    let Ok(InitialMessage::Registration(request)) = network.open_initial(octets) else {
        panic!("not an update");
    };
    request.requested_slices.unwrap()
}

fn wanted() -> Vec<Snssai> {
    vec![Snssai::new(1, None), Snssai::new(2, None)]
}

/// A phone that wants two slices sends an update without a connection.
fn updating_with_slices() -> Bench {
    let mut bench = Bench::registered_with(rusty_core_ue::Config {
        slices: wanted(),
        ..common::config()
    });
    bench.open(1, 1, accept());
    bench.open(2, 2, accept());
    bench.tell(Command::CloseSession(id(2)));
    for _ in 0..4 {
        bench.wait(T3582);
    }
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    let did = bench.wait(T3582);
    assert_eq!(asked_for(&mut bench, &did), wanted());
    bench
}

/// The network rejects the update and slice 1, with or without protection. Gives what the
/// phone does and which slices it asks for next.
fn slices_after_a_reject(is_protected: bool) -> (Vec<Did>, Vec<Snssai>) {
    let mut bench = updating_with_slices();
    let reject = RegistrationReject {
        cause: GmmCause::Congestion,
        refused_slices: vec![refused_slice()],
        wait: None,
        extended_refusals: false,
    };
    let answer = if is_protected {
        bench.protected(reject)
    } else {
        bench.plain(reject)
    };
    bench.radio(Downlink::Release);
    let did = bench.wait(T3511);
    let next = asked_for(&mut bench, &did);
    (answer, next)
}

fn refused_slice() -> RefusedSlice {
    RefusedSlice {
        slice: Snssai::new(1, None),
        reason: SliceRefusal::NotInNetwork,
    }
}

#[test]
fn a_reject_of_an_update_takes_slices() {
    let (did, next) = slices_after_a_reject(true);
    let refused = Event::SlicesRefused(vec![refused_slice()]);
    // The first is the protection itself.
    assert_eq!(did[1], Did::Reported(refused));
    assert_eq!(next, [Snssai::new(2, None)]);
}

#[test]
fn a_reject_of_an_update_without_protection_takes_no_slices() {
    let (did, next) = slices_after_a_reject(false);
    let rejected = Failure::Rejected(GmmCause::Congestion);
    assert_eq!(did[..2], [failed(rejected), will_retry(T3511)]);
    assert_eq!(next, wanted());
}

/// §4.6.2.2 c: the phone is not registered any more, and the cause is not about slices.
#[test]
fn a_reject_that_ends_the_registration_ends_the_refusals() {
    let mut bench = updating_with_slices();
    bench.protected(RegistrationReject {
        cause: GmmCause::ImplicitlyDeregistered,
        refused_slices: vec![refused_slice()],
        wait: None,
        extended_refusals: false,
    });
    assert!(!bench.phone().is_registered());
    // It registers again by itself when the connection ends.
    let did = bench.radio(Downlink::Release);
    assert_eq!(asked_for(&mut bench, &did), wanted());
}
