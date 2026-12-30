//! What a phone does when the core has too much to do, and says for how long (T3346, TS 24.501 §5.3.9).

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod online;

use std::{num::NonZeroU16, time::Duration};

use common::{Bench, Did, accept_update, challenge, command, guti};
use online::{HOST, id};
use rusty_core_codec::{
    nas::{
        AccessType, GmmCause, InitialMessage, NetworkDeregistrationRequest, RegistrationKind,
        RegistrationReject, ServiceAccept, ServiceReject,
    },
    ngap::RrcEstablishmentCause,
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_ue::{Command, Departure, Downlink, Event, Failure};

const NOTHING: [Did; 0] = [];
const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_mins(1);
const T3510: Duration = Duration::from_secs(15);
const T3517: Duration = Duration::from_secs(15);
const T3511: Duration = Duration::from_secs(10);
const BUSY: Failure = Failure::Rejected(GmmCause::Congestion);

/// How long the core tells phones to wait here.
const WAIT: Duration = Duration::from_secs(40);
const ALMOST: Duration = Duration::from_secs(39);

fn wait() -> Option<NonZeroU16> {
    NonZeroU16::new(40)
}

fn waits() -> Did {
    Did::Reported(Event::CoreIsBusy { after: WAIT })
}

fn no_registration() -> RegistrationReject {
    RegistrationReject {
        wait: wait(),
        ..RegistrationReject::new(GmmCause::Congestion)
    }
}

fn no_service() -> ServiceReject {
    ServiceReject {
        cause: GmmCause::Congestion,
        sessions: None,
        wait: wait(),
    }
}

fn removal(register_again: bool) -> NetworkDeregistrationRequest {
    NetworkDeregistrationRequest {
        register_again,
        access: AccessType::ThreeGpp,
        cause: Some(GmmCause::Congestion),
        wait: wait(),
    }
}

fn ping() -> Command {
    Command::Ping {
        session: id(1),
        to: HOST,
    }
}

fn connects(did: &[Did]) -> bool {
    did.iter().any(|did| matches!(did, Did::Connected(..)))
}

/// Why the phone connects, which is all that it does.
#[track_caller]
fn cause(did: &[Did]) -> RrcEstablishmentCause {
    match did {
        [Did::Connected(cause, ..)] => *cause,
        _ => panic!("unexpected {did:?}"),
    }
}

/// How long the phone waits.
#[track_caller]
fn time(did: &[Did]) -> Duration {
    let after = did.iter().find_map(|did| match did {
        Did::Reported(Event::CoreIsBusy { after }) => Some(*after),
        _ => None,
    });
    after.unwrap_or_else(|| panic!("{did:?}"))
}

/// A phone without a connection whose request for one was refused. It still wants to send a packet.
fn without_service() -> Bench {
    let mut bench = Bench::online();
    bench.radio(Downlink::Release);
    assert_eq!(cause(&bench.tell(ping())), RrcEstablishmentCause::MoData);
    let did = bench.protected(no_service());
    let refused = Did::Reported(Event::ServiceRejected(GmmCause::Congestion));
    assert_eq!(did[1..], [refused, waits()], "{did:?}");
    bench.radio(Downlink::Release);
    bench
}

/// A phone in an update of its registration.
fn updating() -> Bench {
    let mut bench = Bench::online();
    bench.radio(Downlink::Release);
    while !connects(&bench.wait(MINUTE / 10)) {}
    bench
}

/// The phone is not at fault, so no attempt counts, however often it is refused.
#[test]
fn registers_when_the_time_is_over() {
    let mut bench = Bench::registering();
    for round in 1..=20 {
        bench.network = None;
        let (request, expected) = challenge(round);
        bench.plain(request);
        bench.network = Some(expected.security(NasAlgorithm::Aes));
        bench.protected(command(NasAlgorithm::Aes));
        let did = bench.protected(no_registration());
        let failed = Did::Reported(Event::RegistrationFailed(BUSY));
        assert_eq!(did, [failed, waits()]);
        assert_eq!(bench.radio(Downlink::Release), NOTHING);
        assert_eq!(bench.wait(ALMOST), NOTHING);
        let did = bench.wait(SECOND);
        assert_eq!(cause(&did), RrcEstablishmentCause::MoSignalling);
    }
}

/// Anyone could have sent that, to keep the phone away. All phones that hear it come back at different times.
#[test]
fn takes_a_time_of_its_own_if_nothing_protects_the_message() {
    let mut bench = Bench::registering();
    let mut times = Vec::new();
    for _ in 0..20 {
        let after = time(&bench.plain(no_registration()));
        assert!(after >= 15 * MINUTE && after <= 30 * MINUTE, "{after:?}");
        bench.radio(Downlink::Release);
        assert_eq!(bench.wait(after.saturating_sub(SECOND)), NOTHING);
        cause(&bench.wait(SECOND));
        times.push(after);
    }
    times.sort_unstable();
    times.dedup();
    assert_eq!(times.len(), 20);
    assert!(times[0] < 20 * MINUTE && times[19] > 25 * MINUTE);
}

/// The time counts only with this cause, and the cause only with a time. Otherwise the phone tries again as after any
/// other refusal.
#[test]
fn needs_both_the_cause_and_the_time() {
    let without_time = RegistrationReject::new(GmmCause::Congestion);
    let other_cause = RegistrationReject {
        wait: wait(),
        ..RegistrationReject::new(GmmCause::ProtocolErrorUnspecified)
    };
    for reject in [without_time, other_cause] {
        let mut bench = Bench::secured();
        let did = bench.protected(reject);
        assert!(!did.contains(&waits()), "{did:?}");
    }
}

/// Anyone could have refused the service too.
#[test]
fn takes_a_time_of_its_own_if_nothing_protects_the_refusal_of_a_service() {
    let mut bench = Bench::online();
    bench.radio(Downlink::Release);
    bench.tell(ping());
    let after = time(&bench.plain(no_service()));
    assert!(after >= 15 * MINUTE && after <= 30 * MINUTE, "{after:?}");
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(after.saturating_sub(SECOND)), NOTHING);
    cause(&bench.wait(SECOND));
}

#[test]
fn asks_for_a_service_when_the_time_is_over() {
    let mut bench = without_service();
    assert_eq!(bench.tell(ping()), NOTHING);
    assert_eq!(bench.wait(ALMOST), NOTHING);
    assert_eq!(cause(&bench.wait(SECOND)), RrcEstablishmentCause::MoData);
}

/// Also if it was connected when it asked.
#[test]
fn a_connected_phone_waits_too() {
    let mut bench = Bench::online();
    bench.radio(Downlink::SessionReleased { session: id(1) });
    let did = bench.tell(ping());
    assert!(matches!(did[..], [Did::Said(_)]), "{did:?}");
    let did = bench.protected(no_service());
    assert_eq!(did.last(), Some(&waits()));
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    assert_eq!(bench.wait(ALMOST), NOTHING);
    cause(&bench.wait(SECOND));
}

#[test]
fn updates_when_the_time_is_over() {
    for is_protected in [false, true] {
        let mut bench = updating();
        let did = if is_protected {
            bench.protected(no_registration())
        } else {
            bench.plain(no_registration())
        };
        let failed = Did::Reported(Event::RegistrationUpdateFailed(BUSY));
        assert!(did.contains(&failed), "{did:?}");
        let after = time(&did);
        assert_eq!(after == WAIT, is_protected);
        bench.radio(Downlink::Release);
        assert_eq!(bench.wait(after.saturating_sub(SECOND)), NOTHING);
        assert!(connects(&bench.wait(SECOND)));
        let did = bench.protected(accept_update());
        assert!(!connects(&did), "{did:?}");
    }
}

/// The registration does not count until the core accepts an update (§5.2.3.2.3 a and g), also in the area of the phone.
#[test]
fn updates_before_anything_else() {
    for is_called in [false, true] {
        let mut bench = updating();
        bench.protected(no_registration());
        bench.radio(Downlink::Release);
        let did = if is_called {
            bench.radio(Downlink::Page(guti().s_tmsi()))
        } else {
            assert_eq!(bench.tell(ping()), NOTHING);
            bench.wait(WAIT)
        };
        let Some(Did::Connected(_, _, octets)) = did.last() else {
            panic!("{did:?}");
        };
        let request = bench.network.as_mut().unwrap().open_initial(octets);
        let updates = matches!(&request, Ok(InitialMessage::Registration(it)) if it.kind != RegistrationKind::Initial);
        assert!(updates, "{request:?}");
    }
}

/// The core has time for what it calls the phone for (§5.6.2.2.1).
#[test]
fn a_call_ends_the_wait() {
    let mut bench = without_service();
    bench.wait(SECOND);
    let did = bench.radio(Downlink::Page(guti().s_tmsi()));
    assert_eq!(did[0], Did::Reported(Event::Paged));
    assert_eq!(cause(&did[1..]), RrcEstablishmentCause::MtAccess);
    // The next refusal counts from the start.
    let did = bench.protected(no_service());
    assert_eq!(time(&did), WAIT);
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(ALMOST), NOTHING);

    // After the call, it may ask for what it likes.
    let mut bench = without_service();
    bench.radio(Downlink::Page(guti().s_tmsi()));
    bench.radio(Downlink::SessionReady { session: id(1) });
    bench.protected(ServiceAccept {
        sessions: None,
        not_reactivated: None,
    });
    bench.radio(Downlink::Release);
    cause(&bench.tell(ping()));
}

/// The core may send a phone away to have less to do.
#[test]
fn a_removed_phone_registers_when_the_time_is_over() {
    let mut bench = Bench::registered();
    let did = bench.protected(removal(false));
    let gone = Event::Deregistered(Departure::Removed(Some(GmmCause::Congestion)));
    assert_eq!(did[1..], [Did::Reported(gone), waits()], "{did:?}");
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(ALMOST), NOTHING);
    let did = bench.wait(SECOND);
    let [Did::Connected(_, _, octets)] = &did[..] else {
        panic!("{did:?}");
    };
    // The network still knows who it is.
    let request = match bench.network.as_mut().unwrap().open_initial(octets) {
        Ok(InitialMessage::Registration(request)) => request,
        other => panic!("{other:?}"),
    };
    assert_eq!(request.kind, RegistrationKind::Initial);
}

/// Then the cause does not count (§5.5.2.3.2), and no time that runs (§5.5.1.2.7 a).
#[test]
fn a_phone_that_shall_register_again_does_not_wait() {
    let mut bench = Bench::registered();
    let did = bench.protected(removal(true));
    assert!(!did.contains(&waits()), "{did:?}");
    assert!(connects(&bench.radio(Downlink::Release)));
}

/// The core sends the phone away while it leaves by itself.
#[test]
fn a_phone_that_leaves_listens_to_the_core() {
    let leaving = || {
        let mut bench = without_service();
        bench.wait(30 * SECOND);
        assert!(connects(&bench.tell(Command::Deregister)));
        bench
    };
    let mut bench = leaving();
    bench.protected(removal(true));
    bench.radio(Downlink::Release);
    cause(&bench.register());

    // Only the new time counts.
    let mut bench = leaving();
    assert!(bench.protected(removal(false)).contains(&waits()));
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(ALMOST), NOTHING);
    cause(&bench.wait(SECOND));
}

/// The same for a service (§5.6.1.5), of which the fifth attempt in a row that fails leads to a pause.
#[test]
fn a_wait_resets_the_attempts_for_a_service() {
    let mut bench = Bench::online();
    bench.radio(Downlink::Release);
    bench.tell(ping());
    for _ in 0..4 {
        assert!(connects(&bench.wait(T3517)));
    }
    bench.protected(no_service());
    bench.radio(Downlink::Release);
    cause(&bench.wait(WAIT));
    let did = bench.wait(T3517);
    assert!(connects(&did), "{did:?}");
}

/// After four attempts that failed and the wait, the next one is the first again (§5.5.1.2.5 and §5.5.1.3.5).
#[test]
fn a_wait_resets_the_attempts() {
    for (mut bench, has_registered) in [(Bench::registering(), false), (updating(), true)] {
        for _ in 0..4 {
            bench.wait(T3510);
            assert!(connects(&bench.wait(T3511)));
        }
        let after = time(&bench.plain(no_registration()));
        bench.radio(Downlink::Release);
        assert!(connects(&bench.wait(after)));
        let did = bench.wait(T3510);
        let retry = Did::Reported(Event::WillRetry { after: T3511 });
        assert!(did.contains(&retry), "{did:?}");
        assert_eq!(bench.phone().is_registered(), has_registered);
    }
}

/// The phone may leave at any time (§5.5.2.2.1), but the time goes on (§5.3.9).
#[test]
fn a_phone_that_leaves_waits_before_it_comes_back() {
    let mut bench = without_service();
    assert!(connects(&bench.tell(Command::Deregister)));
    bench.protected(rusty_core_codec::nas::DeregistrationAccept);
    bench.radio(Downlink::Release);
    bench.wait(SECOND);
    assert_eq!(bench.register(), NOTHING);
    assert_eq!(bench.wait(38 * SECOND), NOTHING);
    cause(&bench.wait(SECOND));
}

/// Nor does it help to switch the phone off and on.
#[test]
fn a_phone_that_was_off_still_waits() {
    let mut bench = Bench::secured();
    bench.protected(no_registration());
    bench.radio(Downlink::Release);
    bench.tell(Command::SwitchOff);
    bench.wait(10 * SECOND);
    assert_eq!(bench.register(), NOTHING);
    assert_eq!(bench.wait(29 * SECOND), NOTHING);
    cause(&bench.wait(SECOND));

    // A phone that stays off does nothing.
    let mut bench = Bench::secured();
    bench.protected(no_registration());
    bench.radio(Downlink::Release);
    bench.tell(Command::SwitchOff);
    assert_eq!(bench.wait(WAIT), NOTHING);
    cause(&bench.register());
}

/// It waits for the core and for its gNB.
#[test]
fn waits_for_the_core_and_for_the_gnb() {
    let mut bench = Bench::secured();
    bench.protected(no_registration());
    bench.radio(Downlink::Release);
    cause(&bench.wait(WAIT));
    bench.radio(Downlink::Reject { wait: Some(5) });
    assert_eq!(bench.wait(4 * SECOND), NOTHING);
    cause(&bench.wait(SECOND));
}

#[test]
fn a_saved_phone_goes_on_waiting() {
    let mut bench = without_service();
    bench.wait(SECOND);
    let saved = serde_json::to_string(&bench.sim).unwrap();
    bench.sim = serde_json::from_str(&saved).unwrap();
    assert_eq!(bench.wait(38 * SECOND), NOTHING);
    cause(&bench.wait(SECOND));
}

/// T3540 (§5.3.1.3 j): the phone ends the connection if the core does not. It still waits.
#[test]
fn a_phone_that_waits_ends_a_connection_that_nobody_uses() {
    let registering = || {
        let mut bench = Bench::secured();
        bench.protected(no_registration());
        bench
    };
    let removed = || {
        let mut bench = Bench::registered();
        bench.protected(removal(false));
        bench
    };
    let updating = || {
        let mut bench = updating();
        bench.protected(no_registration());
        bench
    };
    let asking = || {
        let mut bench = Bench::online();
        bench.radio(Downlink::Release);
        bench.tell(ping());
        bench.protected(no_service());
        bench
    };
    let refused: [&dyn Fn() -> Bench; 4] = [&registering, &removed, &updating, &asking];
    for refused in refused {
        let mut bench = refused();
        assert_eq!(bench.wait(9 * SECOND), NOTHING);
        assert_eq!(bench.wait(SECOND), [Did::Left]);
        assert_eq!(bench.wait(29 * SECOND), NOTHING);
        cause(&bench.wait(SECOND));
    }
}
