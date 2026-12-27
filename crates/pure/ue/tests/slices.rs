//! The slices that a phone asks for, and what it makes of a refusal (TS 24.501 §4.6.2.2).

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use rusty_core_codec::nas::{
    GmmCause, InitialMessage, Message as Nas, NasContainer, RefusedSlice, RegistrationAccept,
    RegistrationReject, RegistrationRequest, SecurityModeComplete, SliceRefusal,
};
use rusty_core_codec::session::SessionType;
use rusty_core_crypto::NasAlgorithm;
use rusty_core_types::{PduSessionId, Snssai, Tai};
use rusty_core_ue::{Command, Config, Downlink, Event, Failure, Message};

use common::*;

const REFUSED: GmmCause = GmmCause::NoNetworkSlicesAvailable;

fn slices(types: &[u8]) -> Vec<Snssai> {
    types.iter().map(|sst| Snssai::new(*sst, None)).collect()
}

fn refused(sst: u8, reason: SliceRefusal) -> RefusedSlice {
    let slice = Snssai::new(sst, None);
    RefusedSlice { slice, reason }
}

fn area(code: &str) -> Vec<Tai> {
    let plmn = "999-70".parse().unwrap();
    let tac = code.parse().unwrap();
    vec![Tai { plmn, tac }]
}

/// A phone that asks for these slices, up to when messages are protected.
fn secured(types: &[u8]) -> Bench {
    let mut bench = Bench::with(Config {
        slices: slices(types),
        ..config()
    });
    let did = bench.register();
    let [Did::Connected(_, _, first)] = &did[..] else {
        panic!("unexpected {did:?}");
    };
    // The slices are secret, so they come later (§4.4.6).
    let Ok(Nas::RegistrationRequest(first)) = Nas::decode(first) else {
        panic!("not a request");
    };
    assert_eq!(first.requested_slices, None);
    let (challenge, expected) = challenge(1);
    bench.plain(challenge);
    bench.network = Some(expected.security(NasAlgorithm::Aes));
    let did = bench.protected(command(NasAlgorithm::Aes));
    let whole = RegistrationRequest {
        requested_slices: Some(slices(types)),
        ..first
    };
    let container = Some(NasContainer(Nas::from(whole).encode().unwrap()));
    assert_eq!(did[0], Did::Said(SecurityModeComplete { container }.into()));
    bench
}

/// A phone that asked for the slices 1 to 3, and got 1, but not the others.
fn registered(others: [RefusedSlice; 2]) -> Bench {
    let mut bench = secured(&[1, 2, 3]);
    let did = bench.protected(accept_with(&[1], &others));
    let expected = Did::Reported(Event::SlicesRefused(others.to_vec()));
    assert_eq!(did[0], expected);
    bench
}

fn accept_with(allowed: &[u8], refused: &[RefusedSlice]) -> RegistrationAccept {
    RegistrationAccept {
        tracking_areas: Some(area("000001")),
        allowed_slices: Some(slices(allowed)),
        refused_slices: refused.to_vec(),
        ..accept()
    }
}

/// Registers the phone, which has keys, again. Returns the slices that it asks for.
fn asks_for(bench: &mut Bench) -> Option<Vec<Snssai>> {
    let did = bench.register();
    let Some(Did::Connected(_, _, octets)) = did.last() else {
        panic!("unexpected {did:?}");
    };
    let network = bench.network.as_mut().unwrap();
    match network.open_initial(octets).unwrap() {
        InitialMessage::Registration(request) => request.requested_slices,
        other => panic!("unexpected {other:?}"),
    }
}

fn tell(bench: &mut Bench, command: Command) {
    bench.send(USER, Message::Command(command));
}

#[test]
fn does_not_ask_again_for_what_was_refused() {
    let others = [
        refused(2, SliceRefusal::NotInNetwork),
        refused(3, SliceRefusal::NotInArea),
    ];
    let mut bench = registered(others);
    assert_eq!(asks_for(&mut bench), Some(slices(&[1])));

    // In the same area, nothing changes. In another one, the third may be there.
    bench.protected(accept_with(&[1], &[]));
    assert_eq!(asks_for(&mut bench), Some(slices(&[1])));
    bench.protected(RegistrationAccept {
        tracking_areas: Some(area("000002")),
        ..accept_with(&[1], &[])
    });
    assert_eq!(asks_for(&mut bench), Some(slices(&[1, 3])));

    // The network can change its mind.
    bench.protected(accept_with(
        &[2, 3],
        &[refused(1, SliceRefusal::NotInNetwork)],
    ));
    assert_eq!(asks_for(&mut bench), Some(slices(&[2, 3])));
}

/// §4.6.2.2 c and §5.5.1.2.4.
#[test]
fn forgets_a_refusal_when_it_leaves_or_is_switched_off() {
    let others = [
        refused(2, SliceRefusal::NotAuthenticated),
        refused(3, SliceRefusal::NotInArea),
    ];
    for (command, expected) in [
        (Command::Deregister, &[1, 3][..]),
        (Command::SwitchOff, &[1, 2, 3]),
    ] {
        let mut bench = registered(others);
        bench.radio(Downlink::Release);
        tell(&mut bench, command);
        assert_eq!(asks_for(&mut bench), Some(slices(expected)));
    }
}

/// The phone gives up its registration, because no count is left to protect a request.
#[test]
fn forgets_a_refusal_when_it_has_to_register_from_the_start() {
    let others = [2, 3].map(|slice| refused(slice, SliceRefusal::NotInArea));
    let is_known = |bench: &Bench| {
        let saved = serde_json::to_string(bench.phone()).unwrap();
        saved.contains("NotInArea")
    };
    let mut bench = registered(others);
    bench.leave_counts(0);
    bench.radio(Downlink::Release);
    assert!(is_known(&bench));
    tell(
        &mut bench,
        Command::OpenSession {
            session: PduSessionId::new(1).unwrap(),
            session_type: SessionType::Ipv4,
            dnn: None,
        },
    );
    assert!(!bench.phone().is_registered());
    assert!(!is_known(&bench));
}

/// Otherwise a network could fill its memory.
#[test]
fn does_not_keep_refusals_of_slices_that_it_does_not_want() {
    let known = |bench: &Bench| {
        let saved = serde_json::to_string(bench.phone()).unwrap();
        ["\"2\"", "\"9\""].map(|slice| saved.contains(slice))
    };
    let mut bench = secured(&[1, 2]);
    let others = [2, 9].map(|slice| refused(slice, SliceRefusal::NotInNetwork));
    let did = bench.protected(accept_with(&[1], &others));
    assert_eq!(did[0], Did::Reported(Event::SlicesRefused(others.to_vec())));
    assert_eq!(known(&bench), [true, false]);
}

#[test]
fn asks_for_what_it_has_if_all_that_it_wants_was_refused() {
    let mut bench = secured(&[1]);
    bench.protected(accept_with(&[5], &[refused(1, SliceRefusal::NotInNetwork)]));
    assert_eq!(asks_for(&mut bench), Some(slices(&[5])));
}

/// §5.5.1.2.5, cause 62. After another cause, a refusal does not count any more.
#[test]
fn a_phone_that_gets_no_slice_learns_why() {
    for (cause, expected) in [
        (REFUSED, None),
        (GmmCause::Congestion, Some(slices(&[1, 2]))),
    ] {
        let mut bench = secured(&[1, 2]);
        bench.protected(accept_with(&[1, 2], &[]));
        assert_eq!(asks_for(&mut bench), Some(slices(&[1, 2])));
        let refused_slices = vec![
            refused(1, SliceRefusal::NotInNetwork),
            refused(2, SliceRefusal::NotInNetwork),
        ];
        let did = bench.protected(RegistrationReject {
            cause,
            refused_slices: refused_slices.clone(),
        });
        let failed = Event::RegistrationFailed(Failure::Rejected(cause));
        let expected_events = [Event::SlicesRefused(refused_slices), failed];
        assert_eq!(did[1..3], expected_events.map(Did::Reported));
        assert_eq!(asks_for(&mut bench), expected);
    }
}

/// Anyone can send a reject without protection.
#[test]
fn a_reject_without_protection_takes_no_slices() {
    let mut bench = registered([
        refused(2, SliceRefusal::NotInNetwork),
        refused(3, SliceRefusal::NotInNetwork),
    ]);
    assert_eq!(asks_for(&mut bench), Some(slices(&[1])));
    let did = bench.plain(RegistrationReject {
        cause: REFUSED,
        refused_slices: vec![refused(1, SliceRefusal::NotInNetwork)],
    });
    let failed = Event::RegistrationFailed(Failure::Rejected(REFUSED));
    assert_eq!(did[0], Did::Reported(failed));
    assert_eq!(asks_for(&mut bench), Some(slices(&[1])));
}

#[test]
fn asks_for_at_most_eight() {
    let mut bench = secured(&[1, 2, 3, 4, 5, 6, 7, 8]);
    let all: Vec<_> = (1..=8).collect();
    bench.protected(accept_with(&all, &[]));
    assert_eq!(asks_for(&mut bench), Some(slices(&all)));
}
