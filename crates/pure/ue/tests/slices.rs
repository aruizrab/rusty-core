//! The slices that a phone asks for, and what it makes of a refusal (TS 24.501 §4.6.2.2).

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::{num::NonZeroU16, time::Duration};

use rusty_core_codec::nas::{
    ConfigurationUpdateCommand, ConfigurationUpdateComplete, GmmCause, InitialMessage,
    Message as Nas, NasContainer, RefusedSlice, RegistrationAccept, RegistrationKind,
    RegistrationReject, RegistrationRequest, SecurityModeComplete, SliceRefusal, Timer,
};
use rusty_core_codec::session::SessionType;
use rusty_core_crypto::NasAlgorithm;
use rusty_core_types::{PduSessionId, Snssai, Tai};
use rusty_core_ue::{Command, Config, Downlink, Event, Failure, Message};

use common::*;

const T3540: Duration = Duration::from_secs(10);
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
    requested(bench, &did)
}

/// The slices that a phone asks for, which connects to register.
fn requested(bench: &mut Bench, did: &[Did]) -> Option<Vec<Snssai>> {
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

/// §5.5.1.3.2 i: the network may have what it refused in the other area.
#[test]
fn asks_again_right_after_it_registers_in_another_area() {
    let refused = [refused(3, SliceRefusal::NotInArea)];
    for (code, updates) in [("000001", false), ("000002", true)] {
        let mut bench = secured(&[1, 3]);
        bench.protected(accept_with(&[1], &refused));
        assert_eq!(asks_for(&mut bench), Some(slices(&[1])));
        let did = bench.protected(RegistrationAccept {
            tracking_areas: Some(area(code)),
            ..accept_with(&[1], &[])
        });
        let request = did.into_iter().find_map(|did| match did {
            Did::Said(Nas::RegistrationRequest(request)) => Some(request),
            _ => None,
        });
        let asked = request.and_then(|it| it.requested_slices);
        assert_eq!(asked, updates.then(|| slices(&[1, 3])));
    }
}

/// §4.6.2.2 c and §5.5.1.2.4.
#[test]
fn forgets_a_refusal_when_it_leaves_or_is_switched_off() {
    let others = [
        refused(2, SliceRefusal::NotAuthenticated),
        refused(3, SliceRefusal::NotInArea),
    ];
    for (command, is_registering, expected) in [
        (Command::Deregister, false, &[1, 3][..]),
        (Command::Deregister, true, &[1, 3]),
        (Command::SwitchOff, false, &[1, 2, 3]),
        (Command::SwitchOff, true, &[1, 2, 3]),
    ] {
        let mut bench = registered(others);
        if is_registering {
            assert_eq!(asks_for(&mut bench), Some(slices(&[1])));
        } else {
            bench.radio(Downlink::Release);
        }
        tell(&mut bench, command);
        assert_eq!(asks_for(&mut bench), Some(slices(expected)));
    }
}

/// §4.6.2.2 c: also if the core only has too much to do.
#[test]
fn forgets_a_refusal_when_the_core_is_busy() {
    let others = [
        refused(2, SliceRefusal::NotInNetwork),
        refused(3, SliceRefusal::NotInArea),
    ];
    let mut bench = registered(others);
    assert_eq!(asks_for(&mut bench), Some(slices(&[1])));
    bench.protected(RegistrationReject {
        wait: NonZeroU16::new(2),
        ..RegistrationReject::new(GmmCause::Congestion)
    });
    let did = bench.wait(Duration::from_secs(2));
    assert_eq!(requested(&mut bench, &did), Some(slices(&[1, 2])));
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

/// The slice has no room, for so long.
fn full(sst: u8, back_off: Option<Timer>) -> RefusedSlice {
    refused(sst, SliceRefusal::TooManyPhones { back_off })
}

/// A phone that knows of full slices, and got this answer.
fn told_of_full(answer: impl Into<Nas>) -> (Bench, Vec<Did>) {
    let mut bench = Bench::registering_with(Config {
        slices: slices(&[1, 2, 3]),
        knows_full_slices: true,
        ..config()
    });
    let (challenge, expected) = challenge(1);
    bench.plain(challenge);
    bench.network = Some(expected.security(NasAlgorithm::Aes));
    let did = bench.protected(command(NasAlgorithm::Aes));
    let Did::Said(Nas::SecurityModeComplete(complete)) = &did[0] else {
        panic!("unexpected {did:?}");
    };
    let whole = Nas::decode(&complete.container.as_ref().unwrap().0);
    let Ok(Nas::RegistrationRequest(whole)) = whole else {
        panic!("unexpected {whole:?}");
    };
    assert!(whole.reads_extended_refusals);
    let did = bench.protected(answer);
    (bench, did)
}

fn accept_with_full(allowed: &[u8], refused: &[RefusedSlice]) -> RegistrationAccept {
    RegistrationAccept {
        extended_refusals: true,
        ..accept_with(allowed, refused)
    }
}

/// T3526, §4.6.2.2 and §5.5.1.3.2 w.
#[test]
fn a_registered_phone_asks_for_a_full_slice_again_after_some_time() {
    let seconds = |seconds| Some(Timer::Seconds(seconds));
    let accept = accept_with_full(&[1], &[full(2, seconds(40)), full(3, seconds(50))]);
    let (mut bench, _) = told_of_full(accept);
    assert_eq!(asks_for(&mut bench), Some(slices(&[1])));
    bench.protected(accept_with(&[1], &[]));
    assert_eq!(bench.wait(Duration::from_secs(39)), []);
    let asked = |did: &[Did]| match did {
        [Did::Said(Nas::RegistrationRequest(request))] => request.requested_slices.clone(),
        _ => panic!("unexpected {did:?}"),
    };
    let did = bench.wait(Duration::from_secs(1));
    assert_eq!(asked(&did), Some(slices(&[1, 2])));
    // Still full.
    bench.protected(accept_with_full(&[1], &[full(2, seconds(40))]));
    let did = bench.wait(Duration::from_secs(10));
    assert_eq!(asked(&did), Some(slices(&[1, 3])));
    bench.protected(accept_with(&[1, 3], &[]));
    // Also without a connection.
    bench.radio(Downlink::Release);
    let did = bench.wait(Duration::from_secs(30));
    let [Did::Connected(_, Some(_), octets)] = &did[..] else {
        panic!("unexpected {did:?}");
    };
    let request = bench.network.as_mut().unwrap().open_initial(octets);
    let Ok(InitialMessage::Registration(request)) = request else {
        panic!("unexpected {request:?}");
    };
    assert_eq!(request.requested_slices, Some(slices(&[1, 2, 3])));
    assert_eq!(request.kind, RegistrationKind::MobilityUpdate);
    bench.protected(accept_with(&[1, 2, 3], &[]));
    assert_eq!(bench.wait(Duration::from_secs(600)), []);
}

/// §5.5.1.2.5, cause 62.
#[test]
fn a_phone_that_got_no_slice_registers_again_after_some_time() {
    let back_off = Some(Timer::Seconds(40));
    let reject = |refused_slices| RegistrationReject {
        cause: REFUSED,
        refused_slices,
        extended_refusals: true,
        wait: None,
    };
    let all = [1, 2, 3].map(|slice| full(slice, back_off));
    let (mut bench, did) = told_of_full(reject(all.to_vec()));
    let failed = Event::RegistrationFailed(Failure::Rejected(REFUSED));
    let after = Duration::from_secs(40);
    let expected = [
        Event::SlicesRefused(all.to_vec()),
        failed,
        Event::WillRetry { after },
    ];
    assert_eq!(did, expected.map(Did::Reported));
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(Duration::from_secs(39)), []);
    let did = bench.wait(Duration::from_secs(1));
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");

    // Not if it was switched off since, or if time changes nothing.
    let (mut bench, _) = told_of_full(reject(all.to_vec()));
    bench.radio(Downlink::Release);
    tell(&mut bench, Command::SwitchOff);
    assert_eq!(bench.wait(Duration::from_secs(600)), []);
    let never = [1, 2, 3].map(|slice| full(slice, Some(Timer::Deactivated)));
    let (mut bench, did) = told_of_full(reject(never.to_vec()));
    assert_eq!(did.len(), 2, "{did:?}");
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(Duration::from_mins(100)), []);
}

/// A phone that registers again, which shows at once what it asks for, and is rejected.
fn turned_away(reject: RegistrationReject) -> (Bench, Vec<Did>) {
    let (mut bench, _) = told_of_full(accept_with_full(&[1, 2, 3], &[]));
    assert_eq!(asks_for(&mut bench), Some(slices(&[1, 2, 3])));
    let did = bench.protected(reject);
    (bench, did)
}

/// A phone that is not registered asks again every 12 minutes for a slice that is away, and earlier for a full one.
/// Then it asks for both (§4.6.2.2 c and §5.2.2.3.3).
#[test]
fn a_phone_that_got_no_slice_asks_again_for_one_that_is_away() {
    let away = |slice| refused(slice, SliceRefusal::NotInArea);
    let gone = |slice| refused(slice, SliceRefusal::NotInNetwork);
    let full = |slice, seconds| full(slice, Some(Timer::Seconds(seconds)));
    for (others, seconds, asked) in [
        ([away(1), away(2), away(3)], 720, [1, 2, 3].as_slice()),
        ([away(1), gone(2), gone(3)], 720, &[1]),
        ([away(1), full(2, 40), full(3, 50)], 40, &[1, 2]),
        ([full(1, 40), away(2), gone(3)], 40, &[1, 2]),
    ] {
        let reject = || RegistrationReject {
            cause: REFUSED,
            refused_slices: others.to_vec(),
            extended_refusals: true,
            wait: None,
        };
        let (mut bench, did) = turned_away(reject());
        let after = Duration::from_secs(seconds);
        // Only once.
        let plans = (did.iter()).filter(|it| matches!(it, Did::Reported(Event::WillRetry { .. })));
        let plans: Vec<_> = plans.collect();
        assert_eq!(plans, [&Did::Reported(Event::WillRetry { after })]);
        for _ in 0..3 {
            bench.radio(Downlink::Release);
            assert_eq!(bench.wait(Duration::from_secs(seconds - 1)), []);
            let did = bench.wait(Duration::from_secs(1));
            assert_eq!(requested(&mut bench, &did), Some(slices(asked)));
            bench.protected(reject());
        }
        // Nothing is left of its plan when it leaves.
        bench.radio(Downlink::Release);
        tell(&mut bench, Command::Deregister);
        assert_eq!(bench.wait(Duration::from_mins(100)), [], "{others:?}");
    }
    // Nobody brings back what the network does not have.
    let (mut bench, _) = turned_away(RegistrationReject {
        refused_slices: [1, 2, 3].map(gone).to_vec(),
        ..RegistrationReject::new(REFUSED)
    });
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(Duration::from_mins(100)), []);
}

/// The slices that it was refused still count then (§5.5.1.2.5, cause 62).
#[test]
fn a_phone_that_is_told_to_register_does_not_wait_any_more() {
    let others = [1, 2, 3].map(|slice| refused(slice, SliceRefusal::NotInArea));
    let (mut bench, _) = turned_away(RegistrationReject {
        refused_slices: others.to_vec(),
        ..RegistrationReject::new(REFUSED)
    });
    bench.radio(Downlink::Release);
    bench.wait(Duration::from_mins(5));
    assert_eq!(asks_for(&mut bench), None);
    bench.protected(RegistrationReject::new(GmmCause::NoSuitableCells));
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(Duration::from_mins(100)), []);
}

/// It is not registered, but that makes no difference for what it asks for when it comes again.
#[test]
fn a_phone_that_is_told_to_leave_while_it_waits_forgets_what_was_away() {
    let others = [1, 2, 3].map(|slice| refused(slice, SliceRefusal::NotInArea));
    let (mut bench, _) = turned_away(RegistrationReject {
        refused_slices: others.to_vec(),
        ..RegistrationReject::new(REFUSED)
    });
    bench.radio(Downlink::Release);
    tell(&mut bench, Command::Deregister);
    assert_eq!(asks_for(&mut bench), Some(slices(&[1, 2, 3])));
}

/// Anyone could have sent the second rejection. The phone waits only for the end of its doubt (§5.3.20.2), although
/// it still knows that its slices are away.
#[test]
fn a_phone_that_doubts_a_rejection_does_not_wait_for_a_slice_too() {
    let others = [1, 2, 3].map(|slice| refused(slice, SliceRefusal::NotInArea));
    let (mut bench, _) = turned_away(RegistrationReject {
        refused_slices: others.to_vec(),
        ..RegistrationReject::new(REFUSED)
    });
    bench.radio(Downlink::Release);
    assert_eq!(asks_for(&mut bench), None);
    let did = bench.plain(RegistrationReject::new(REFUSED));
    let plans = did.iter().filter_map(|it| match it {
        Did::Reported(Event::WillRetry { after }) => Some(*after),
        _ => None,
    });
    let plans: Vec<_> = plans.collect();
    assert!(
        matches!(plans[..], [after] if after >= Duration::from_mins(30)),
        "{did:?}"
    );
}

/// Until the network accepts an update, the phone asks for nothing else (§5.1.3.2.1.4.4 and §5.5.1.3.5, cause 62).
/// How long that takes depends on why it got no slice.
#[test]
fn a_registered_phone_that_got_no_slice_only_updates() {
    let back_off = Some(Timer::Seconds(40));
    for (reason, seconds) in [
        (SliceRefusal::TooManyPhones { back_off }, 40),
        (SliceRefusal::NotInArea, 720),
    ] {
        let (mut bench, _) = told_of_full(accept_with_full(&[1], &[]));
        bench.protected(register_again());
        let did = bench.radio(Downlink::Release);
        updates_with(&mut bench, &did);
        let did = bench.protected(RegistrationReject {
            cause: REFUSED,
            refused_slices: [1, 2, 3].map(|slice| refused(slice, reason)).to_vec(),
            extended_refusals: true,
            wait: None,
        });
        let after = Duration::from_secs(seconds);
        assert_eq!(did.last(), Some(&Did::Reported(Event::WillRetry { after })));
        bench.radio(Downlink::Release);
        let did = bench.send(USER, Message::Command(open_session()));
        assert_eq!(did, [], "{reason:?}");
        assert_eq!(bench.wait(Duration::from_secs(seconds - 1)), []);
        let did = bench.wait(Duration::from_secs(1));
        assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
        let did = bench.protected(accept_with(&[1], &[]));
        assert!(did.contains(&UPDATED));
        let session = did.last();
        assert!(matches!(session, Some(Did::Said(Nas::UlNasTransport(_)))));
    }
}

/// Anyone could have sent that, so the phone may go on as before (§5.3.20.2, item 8).
#[test]
fn a_reject_without_protection_does_not_silence_a_registered_phone() {
    let mut bench = Bench::registered();
    bench.protected(register_again());
    let did = bench.radio(Downlink::Release);
    updates_with(&mut bench, &did);
    bench.plain(RegistrationReject::new(REFUSED));
    bench.radio(Downlink::Release);
    let did = bench.send(USER, Message::Command(open_session()));
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
}

/// The network may name no time, or one that is over at once (§5.5.1.2.4).
#[test]
fn the_time_of_a_full_slice_can_be_absent_or_nothing() {
    let refused = [full(2, None), full(3, Some(Timer::Seconds(0)))];
    let (mut bench, _) = told_of_full(accept_with_full(&[1], &refused));
    assert_eq!(asks_for(&mut bench), Some(slices(&[1, 3])));
    bench.protected(accept_with(&[1, 3], &[]));
    assert_eq!(bench.wait(Duration::from_secs(59)), []);
    let did = bench.wait(Duration::from_secs(1));
    assert!(matches!(did[..], [Did::Said(Nas::RegistrationRequest(_))]));
}

/// Nothing says so to the network until it answers what it was asked first.
#[test]
fn a_slice_can_get_room_during_a_registration() {
    let refused = [full(2, Some(Timer::Seconds(10)))];
    let (mut bench, _) = told_of_full(accept_with_full(&[1, 3], &refused));
    bench.wait(Duration::from_secs(5));
    assert_eq!(asks_for(&mut bench), Some(slices(&[1, 3])));
    assert_eq!(bench.wait(Duration::from_secs(5)), []);
    let did = bench.protected(accept_with(&[1, 3], &[]));
    let request = did.into_iter().find_map(|did| match did {
        Did::Said(Nas::RegistrationRequest(request)) => Some(request),
        _ => None,
    });
    assert_eq!(request.unwrap().requested_slices, Some(slices(&[1, 2, 3])));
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
            wait: None,
            extended_refusals: false,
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
        wait: None,
        extended_refusals: false,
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

/// What the network tells a registered phone (§5.4.4).
fn change(allowed: &[u8], others: &[RefusedSlice]) -> ConfigurationUpdateCommand {
    ConfigurationUpdateCommand {
        acknowledge: true,
        register: false,
        tracking_areas: None,
        allowed_slices: Some(slices(allowed)),
        refused_slices: others.to_vec(),
        extended_refusals: false,
    }
}

fn changed_to(allowed: &[u8]) -> Did {
    Did::Reported(Event::SlicesChanged(slices(allowed)))
}

fn confirmed() -> Did {
    Did::Said(ConfigurationUpdateComplete.into())
}

#[test]
fn takes_the_slices_that_the_network_changes() {
    let gone = [refused(3, SliceRefusal::NotInArea)];
    let mut bench = registered([
        refused(2, SliceRefusal::NotInNetwork),
        refused(3, SliceRefusal::NotInArea),
    ]);
    // One comes, and another one goes.
    let one = [refused(1, SliceRefusal::NotInArea)];
    let expected = [
        changed_to(&[3]),
        Did::Reported(Event::SlicesRefused(one.to_vec())),
        confirmed(),
    ];
    assert_eq!(bench.protected(change(&[3], &one)), expected);
    // It did not see the confirmation.
    assert_eq!(bench.protected(change(&[3], &one)), expected);
    assert_eq!(asks_for(&mut bench), Some(slices(&[3])));
    bench.protected(accept_with(&[3], &[]));

    let did = bench.protected(change(&[1], &gone));
    assert_eq!(did.last(), Some(&confirmed()));
    assert_eq!(asks_for(&mut bench), Some(slices(&[1])));
}

/// §5.4.4.3: the new list of areas counts, so what the old area lacked does not (§4.6.2.2).
#[test]
fn a_change_can_come_with_another_area() {
    let mut bench = registered([
        refused(2, SliceRefusal::NotInNetwork),
        refused(3, SliceRefusal::NotInArea),
    ]);
    let here = ConfigurationUpdateCommand {
        tracking_areas: Some(area("000001")),
        ..change(&[1], &[])
    };
    bench.protected(here);
    assert_eq!(asks_for(&mut bench), Some(slices(&[1])));
    bench.protected(accept_with(&[1], &[]));
    let there = ConfigurationUpdateCommand {
        tracking_areas: Some(area("000002")),
        ..change(&[1], &[])
    };
    bench.protected(there);
    assert_eq!(asks_for(&mut bench), Some(slices(&[1, 3])));
}

/// A network can also tell the phone its name or the time, or not want an answer.
#[test]
fn answers_only_if_the_network_wants_that() {
    let mut bench = Bench::registered();
    let nothing = ConfigurationUpdateCommand::default();
    assert_eq!(bench.protected(nothing.clone()), []);
    let command = ConfigurationUpdateCommand {
        acknowledge: true,
        ..nothing
    };
    assert_eq!(bench.protected(command), [confirmed()]);
    let command = ConfigurationUpdateCommand {
        acknowledge: false,
        ..change(&[1], &[])
    };
    assert_eq!(bench.protected(command), [changed_to(&[1])]);
}

/// Otherwise anyone could take slices from the phone (§4.4.4.2).
#[test]
fn takes_no_change_without_protection() {
    let mut bench = registered([
        refused(2, SliceRefusal::NotInNetwork),
        refused(3, SliceRefusal::NotInArea),
    ]);
    let did = bench.octets(Nas::from(change(&[3], &[])).encode().unwrap());
    assert!(!did.contains(&changed_to(&[3])) && !did.contains(&confirmed()));
    assert_eq!(asks_for(&mut bench), Some(slices(&[1])));
}

fn open_session() -> Command {
    Command::OpenSession {
        session: PduSessionId::new(1).unwrap(),
        session_type: SessionType::Ipv4,
        dnn: None,
    }
}

fn register_again() -> ConfigurationUpdateCommand {
    ConfigurationUpdateCommand {
        acknowledge: true,
        register: true,
        ..ConfigurationUpdateCommand::default()
    }
}

/// The update in a new connection, which does not name the AMF. Returns the slices.
fn updates_with(bench: &mut Bench, did: &[Did]) -> Option<Vec<Snssai>> {
    let [Did::Connected(_, None, octets)] = did else {
        panic!("unexpected {did:?}");
    };
    let network = bench.network.as_mut().unwrap();
    match network.open_initial(octets).unwrap() {
        InitialMessage::Registration(request) => {
            assert_eq!(request.kind, RegistrationKind::MobilityUpdate);
            request.requested_slices
        }
        other => panic!("unexpected {other:?}"),
    }
}

/// §5.4.4.3, and TS 23.501 §5.15.5.2.2.
#[test]
fn registers_again_when_the_network_ends_the_connection() {
    let mut bench = registered([
        refused(2, SliceRefusal::NotInNetwork),
        refused(3, SliceRefusal::NotInArea),
    ]);
    let did = bench.protected(register_again());
    assert_eq!(did, [changed_to(&[]), confirmed()]);
    // It waits for the network, also with what the user wants.
    assert_eq!(bench.wait(Duration::from_secs(9)), []);
    let did = bench.radio(Downlink::Release);
    // What it knew about its slices does not count any more.
    assert_eq!(updates_with(&mut bench, &did), Some(slices(&[1, 2, 3])));
    let did = bench.protected(accept_with(&[2], &[]));
    assert!(did.contains(&UPDATED));
    // Later connections name the AMF again.
    bench.radio(Downlink::Release);
    let did = bench.send(USER, Message::Command(open_session()));
    assert!(matches!(did[..], [Did::Connected(_, Some(_), _)]));
}

/// T3540, §5.3.1.3 e.
#[test]
fn registers_again_although_it_missed_the_end_of_the_connection() {
    let mut bench = Bench::registered();
    bench.protected(register_again());
    let did = bench.wait(T3540);
    assert_eq!(did[0], Did::Left);
    updates_with(&mut bench, &did[1..]);
    // The timer stops with the connection.
    let mut bench = Bench::registered();
    bench.protected(register_again());
    bench.wait(Duration::from_secs(9));
    bench.radio(Downlink::Release);
    bench.protected(accept_update());
    assert_eq!(bench.wait(T3540), []);
}

/// A session that the user wants meanwhile waits for the slices.
#[test]
fn registers_again_before_it_asks_for_a_service() {
    let mut bench = Bench::registered();
    bench.protected(register_again());
    bench.radio(Downlink::Release);
    let did = bench.send(USER, Message::Command(open_session()));
    assert_eq!(did, []);
    let did = bench.protected(accept_update());
    assert_eq!(did[1], UPDATED);
    assert!(matches!(
        did.last(),
        Some(Did::Said(Nas::UlNasTransport(_)))
    ));
}
