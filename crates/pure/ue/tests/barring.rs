//! What a phone does when its gNB has no room for it (TS 38.331 §5.3.15).

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod online;

use std::time::Duration;

use common::{Bench, Did, guti};
use online::{HOST, id};
use rusty_core_codec::ngap::RrcEstablishmentCause;
use rusty_core_ue::{Command, Departure, Downlink, Event};

const NOTHING: [Did; 0] = [];
const SECOND: Duration = Duration::from_secs(1);
const FULL: Downlink = Downlink::Reject { wait: Some(5) };

const fn has_to_wait(seconds: u64) -> Did {
    let after = Duration::from_secs(seconds);
    Did::Reported(Event::NoRoom { after })
}

/// Why the phone connects, which is all that it does.
#[track_caller]
fn cause(did: &[Did]) -> RrcEstablishmentCause {
    match did {
        [Did::Connected(cause, ..)] => *cause,
        _ => panic!("unexpected {did:?}"),
    }
}

fn ping() -> Command {
    Command::Ping {
        session: id(1),
        to: HOST,
    }
}

/// No attempt counts, so it goes on for as long as the cell is full.
#[test]
fn registers_once_there_is_room() {
    let mut bench = Bench::registering();
    for _ in 0..20 {
        assert_eq!(bench.radio(FULL), [has_to_wait(5)]);
        assert_eq!(bench.wait(4 * SECOND), NOTHING);
        assert_eq!(
            cause(&bench.wait(SECOND)),
            RrcEstablishmentCause::MoSignalling
        );
    }
}

/// Also if it is told to register again in the meantime.
#[test]
fn waits_whatever_the_user_wants() {
    let mut bench = Bench::registering();
    bench.radio(FULL);
    bench.wait(SECOND);
    assert_eq!(bench.register(), NOTHING);
    assert_eq!(bench.wait(3 * SECOND), NOTHING);
    cause(&bench.wait(SECOND));

    bench.radio(FULL);
    let did = bench.tell(Command::Deregister);
    assert_eq!(did, [Did::Reported(Event::NothingToLeave)]);
    assert_eq!(bench.wait(60 * SECOND), NOTHING);
}

#[test]
fn a_phone_that_was_off_does_not_remember() {
    let mut bench = Bench::registering();
    bench.radio(FULL);
    bench.tell(Command::SwitchOff);
    cause(&bench.register());
}

#[test]
fn sends_what_waits_once_there_is_room() {
    let mut bench = Bench::online();
    bench.radio(Downlink::Release);
    assert_eq!(cause(&bench.tell(ping())), RrcEstablishmentCause::MoData);
    assert_eq!(bench.radio(FULL), [has_to_wait(5)]);
    assert_eq!(bench.tell(ping()), NOTHING);
    assert_eq!(
        cause(&bench.wait(5 * SECOND)),
        RrcEstablishmentCause::MoData
    );
}

/// Access category 0 is never barred (TS 38.331 §5.3.14.2).
#[test]
fn answers_a_call_at_once() {
    let mut bench = Bench::online();
    bench.radio(Downlink::Release);
    bench.tell(ping());
    bench.radio(FULL);
    let did = bench.radio(Downlink::Page(guti().s_tmsi()));
    assert_eq!(did[0], Did::Reported(Event::Paged));
    assert_eq!(cause(&did[1..]), RrcEstablishmentCause::MtAccess);

    // If the gNB has no room even for that, the network has to call again.
    assert_eq!(bench.radio(FULL), [has_to_wait(5)]);
    assert_eq!(
        cause(&bench.wait(5 * SECOND)),
        RrcEstablishmentCause::MoData
    );
}

/// The phone does not have to say that it leaves (TS 24.501 §5.5.2.2.6 b).
#[test]
fn leaves_without_a_word_when_there_is_no_room() {
    let mut bench = Bench::online();
    bench.radio(Downlink::Release);
    bench.tell(ping());
    bench.radio(FULL);
    let did = bench.tell(Command::Deregister);
    let gone = Did::Reported(Event::Deregistered(Departure::Wanted));
    assert!(did.contains(&gone), "{did:?}");
    assert!(!did.iter().any(|did| matches!(did, Did::Connected(..))));
}
