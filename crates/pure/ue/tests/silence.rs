//! What a phone does when its gNB was off and is on again. The gNB has forgotten it, and the phone hears nothing of what
//! was said before.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod online;

use std::time::Duration;

use common::{Bench, Did, GNB, PHONE, accept};
use online::{HOST, id};
use rusty_core_codec::{
    nas::InitialMessage,
    ngap::{ChainingCount, NasPdu},
    rrc::InactiveRnti,
    session::SessionType,
};
use rusty_core_ue::{Command, Departure, Downlink, Event, Failure, Message};

const NOTHING: [Did; 0] = [];
const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_mins(1);
/// T3511 (TS 24.501 §10.2).
const TRIES_AGAIN: Duration = Duration::from_secs(10);
fn failed(event: fn(Failure) -> Event) -> Did {
    Did::Reported(event(Failure::ConnectionLost))
}

fn ping() -> Command {
    Command::Ping {
        session: id(1),
        to: HOST,
    }
}

/// Whether the phone asks for a connection once, and does nothing else.
fn connects(did: &[Did]) -> bool {
    matches!(did, [Did::Connected(..)])
}

/// Whether what the phone asks for with its new connection is a service, and not a registration.
fn asks_for_service(bench: &mut Bench, did: &[Did]) -> bool {
    let [Did::Connected(_, _, octets)] = did else {
        panic!("not one connection: {did:?}");
    };
    let request = bench.network.as_mut().unwrap().open_initial(octets);
    matches!(request.unwrap(), InitialMessage::Service(_))
}

/// A phone with session 1, but without a connection.
fn idle() -> Bench {
    let mut bench = Bench::online();
    bench.radio(Downlink::Release);
    bench
}

/// Nobody answers what the phone asked before, so it asks again at once (TS 24.501 §5.6.1.7 l).
#[test]
fn a_phone_asks_again_for_what_it_wanted() {
    let open = Command::OpenSession {
        session: id(2),
        session_type: SessionType::Ipv4,
        dnn: None,
    };
    for command in [ping(), open, Command::CloseSession(id(1))] {
        let mut bench = idle();
        let did = bench.tell(command.clone());
        assert!(asks_for_service(&mut bench, &did), "{command:?}");
        let did = bench.radio(Downlink::Signal);
        assert!(asks_for_service(&mut bench, &did), "{command:?}: {did:?}");
    }
}

/// TS 24.501 §5.5.1.2.7 e and §5.5.1.3.7 e.
#[test]
fn a_registration_fails_and_follows_later() {
    let mut first = Bench::registering();
    let mut update = Bench::idle();
    assert!(connects(&update.wait(54 * MINUTE)));
    let (gone, kept) = (Event::RegistrationFailed, Event::RegistrationUpdateFailed);
    for (bench, event) in [(&mut first, failed(gone)), (&mut update, failed(kept))] {
        let did = bench.radio(Downlink::Signal);
        let after = TRIES_AGAIN;
        assert_eq!(did, [event, Did::Reported(Event::WillRetry { after })]);
        // One that only updates has all that it was told to have.
        assert_eq!(bench.phone().is_busy(), !bench.phone().is_registered());
        assert_eq!(bench.wait(9 * SECOND), NOTHING);
        assert!(connects(&bench.wait(SECOND)));
    }
}

/// TS 24.501 §5.5.2.2.6 a.
#[test]
fn a_phone_that_leaves_is_gone() {
    let mut bench = idle();
    let did = bench.tell(Command::Deregister);
    assert!(matches!(did.last(), Some(Did::Connected(..))), "{did:?}");
    let gone = Did::Reported(Event::Deregistered(Departure::Wanted));
    let did = bench.radio(Downlink::Signal);
    assert!(did.contains(&gone), "{did:?}");
    assert!(!bench.phone().is_busy());
    assert_eq!(bench.wait(MINUTE), NOTHING);
}

/// T319 ends with the cell (TS 38.331 §5.3.13.6).
#[test]
fn a_phone_that_wants_to_go_on_connects_anew() {
    let mut bench = Bench::online();
    bench.radio(Downlink::Rest {
        identity: InactiveRnti::new(1, 7),
        update_every: 30 * MINUTE,
        neighbors: vec![],
        chaining_count: ChainingCount::default(),
    });
    // One that only listens does nothing. It learns of it when it wants something.
    assert_eq!(bench.radio(Downlink::Signal), NOTHING);
    assert!(matches!(bench.tell(ping())[..], [Did::Resumes(..)]));
    let did = bench.radio(Downlink::Signal);
    assert!(
        matches!(
            did[..],
            [Did::Reported(Event::NotResumed), Did::Connected(..)]
        ),
        "{did:?}"
    );
}

/// What the gNB said before it was off can arrive afterwards.
#[test]
fn a_late_answer_does_not_count() {
    for late in [
        Downlink::Reject { wait: Some(5) },
        Downlink::Reject { wait: None },
        Downlink::Nas(NasPdu(vec![0x7e, 0, 0x4e])),
        Downlink::Release,
    ] {
        let mut bench = idle();
        bench.tell(ping());
        for downlink in [Downlink::Signal, late.clone()] {
            bench
                .sim
                .send(GNB, PHONE, Message::Downlink(downlink), &mut ());
        }
        let did = bench.wait(Duration::ZERO);
        assert!(connects(&did), "{late:?}: {did:?}");
        // An answer to the new request counts.
        let did = bench.radio(Downlink::Reject { wait: Some(5) });
        let after = 5 * SECOND;
        assert_eq!(did, [Did::Reported(Event::NoRoom { after })]);
    }
}

/// A phone with a connection learns only later that its gNB has forgotten it. One without has nothing to do.
#[test]
fn a_phone_that_asks_for_nothing_goes_on() {
    for mut bench in [Bench::online(), idle(), Bench::new()] {
        assert_eq!(bench.radio(Downlink::Signal), NOTHING);
        assert!(!bench.phone().is_busy());
    }
}

#[test]
fn a_phone_is_busy_until_it_has_what_it_wants() {
    let mut bench = Bench::new();
    bench.register();
    assert!(bench.phone().is_busy());
    let mut bench = bench.secure();
    assert!(bench.phone().is_busy());
    bench.protected(accept());
    assert!(!bench.phone().is_busy());

    // A session that it opens, and then one that it closes.
    bench.tell(Command::OpenSession {
        session: id(1),
        session_type: SessionType::Ipv4,
        dnn: None,
    });
    assert!(bench.phone().is_busy());
    bench.smf(1, 1, online::accept());
    assert!(!bench.phone().is_busy());
    bench.radio(Downlink::Release);
    // To send something changes nothing that it has.
    bench.tell(ping());
    assert!(!bench.phone().is_busy());
    bench.tell(Command::CloseSession(id(1)));
    assert!(bench.phone().is_busy());

    let mut bench = Bench::registered();
    bench.tell(Command::Deregister);
    assert!(bench.phone().is_busy());
}
