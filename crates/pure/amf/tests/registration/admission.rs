//! The AMF asks the NSACF before a phone gets a slice that can be full (TS 23.502 §4.2.11.2), between a
//! scripted phone and NSACF.

use std::time::Duration;

use rusty_core_amf::{Config, Event, Failure, Message as Sent, NsacfChoice};
use rusty_core_codec::{
    nas::{
        self, GmmCause, NasContainer, RegistrationAccept, RegistrationComplete, RegistrationKind,
        RegistrationRequest, SecurityContext, SecurityModeComplete, SliceRefusal, Timer,
    },
    sbi::nnsacf::{self, Change, Refusal, UpdatePhones},
};
use rusty_core_types::Snssai;

use crate::{
    deregistration::wish,
    network::*,
    recovery::protected,
    slice_selection::{selected, settle, there},
    update::changed,
};

/// These slices can be full.
fn config_with(texts: &[&str]) -> Config {
    Config {
        nsacf: Some(NsacfChoice {
            nsacf: NSACF,
            slices: slices(texts).into_iter().collect(),
        }),
        ..config()
    }
}

/// What the phone asks for. It reads extended lists, unless it is an old one.
fn wants(texts: &[&str], is_old: bool) -> SecurityModeComplete {
    let request = RegistrationRequest {
        requested_slices: (!texts.is_empty()).then(|| slices(texts)),
        reads_extended_refusals: !is_old,
        ..request()
    };
    SecurityModeComplete {
        container: Some(NasContainer(encoded(request))),
    }
}

/// What the AMF tells the NSACF, and nothing else.
fn told(log: &Log) -> Vec<(Snssai, Change)> {
    let [nnsacf::Message::UpdatePhones(request)] = &log.nsacf[..] else {
        panic!("unexpected {:?}", log.nsacf);
    };
    assert_eq!(request.operation.supi, supi());
    request.operation.slices.clone()
}

fn all(change: Change, texts: &[&str]) -> Vec<(Snssai, Change)> {
    let slices = slices(texts).into_iter();
    slices.map(|slice| (slice, change)).collect()
}

/// There is room in all slices of the question but these.
fn answer(network: &mut Network, asked: &Log, full: &[&str]) -> Log {
    let [nnsacf::Message::UpdatePhones(request)] = &asked.nsacf[..] else {
        panic!("unexpected {:?}", asked.nsacf);
    };
    let full = slices(full).into_iter();
    let full = full.map(|slice| (slice, Refusal::TooManyPhones)).collect();
    let answer = nnsacf::Message::UpdatePhonesResponse(request.respond(Ok(full)));
    network.send(NSACF, Sent::Nnsacf(answer))
}

/// A phone that asked for these slices, until the AMF asks the NSACF.
fn asked(limited: &[&str], wanted: &[&str], is_old: bool) -> (Network, SecurityContext, Log) {
    let (mut network, mut phone) = Network::with_config(config_with(limited)).secure();
    let log = network.finish(&mut phone, wants(wanted, is_old));
    assert_eq!(log.n2, []);
    (network, phone, log)
}

fn registered(limited: &[&str], wanted: &[&str], full: &[&str]) -> (Network, SecurityContext) {
    let (mut network, mut phone, log) = asked(limited, wanted, false);
    let log = answer(&mut network, &log, full);
    open_accept(&mut phone, &log);
    network.uplink(protected(&mut phone, RegistrationComplete));
    (network, phone)
}

fn full(network: &Network, texts: &[&str]) -> Event {
    Event::SlicesFull {
        phone: network.id,
        slices: slices(texts),
    }
}

/// The slices that were refused, and that each time to wait is one that a phone can use.
fn refused(accept: &[nas::RefusedSlice]) -> Vec<Snssai> {
    let refused = accept.iter().map(|refused| {
        let SliceRefusal::TooManyPhones { back_off } = refused.reason else {
            panic!("{refused:?}");
        };
        assert!(matches!(back_off, Some(Timer::Seconds(32..=62))));
        refused.slice
    });
    refused.collect()
}

fn updated(phone: &mut SecurityContext, log: &Log) -> RegistrationAccept {
    match phone.open(log.nas()) {
        Ok(nas::Message::RegistrationAccept(accept)) => accept,
        other => panic!("unexpected {other:?}"),
    }
}

fn switch_off(network: &mut Network, phone: &mut SecurityContext) -> Log {
    let request = wish(network, true);
    network.uplink(protected(phone, request))
}

/// The phone asks for these slices again.
fn update(network: &Network, texts: &[&str]) -> RegistrationRequest {
    RegistrationRequest {
        requested_slices: Some(slices(texts)),
        reads_extended_refusals: true,
        ..changed(network, None)
    }
}

fn periodic_update(network: &Network) -> RegistrationRequest {
    RegistrationRequest {
        kind: RegistrationKind::PeriodicUpdate,
        security_capability: None,
        requested_slices: None,
        ..update(network, &[])
    }
}

#[test]
fn a_phone_gets_the_slices_that_have_room() {
    let (mut network, mut phone, log) = asked(&["2", "3", "4"], &["1", "2", "3"], false);
    // Slice 1 is never full, and the phone does not want slice 4.
    assert_eq!(told(&log), all(Change::Enter, &["2", "3"]));
    let log = answer(&mut network, &log, &["2"]);
    assert_eq!(log.reported, [full(&network, &["2"])]);
    assert_eq!(log.nsacf, []);
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["1", "3"])));
    assert_eq!(refused(&accept.refused_slices), slices(&["2"]));
    network.uplink(protected(&mut phone, RegistrationComplete));

    let log = switch_off(&mut network, &mut phone);
    assert_eq!(told(&log), all(Change::Leave, &["3"]));
}

/// It would not understand the right cause (TS 24.501 §5.5.1.2.4).
#[test]
fn an_old_phone_is_told_that_the_slice_is_not_there() {
    let (mut network, mut phone, log) = asked(&["2"], &["1", "2"], true);
    let log = answer(&mut network, &log, &["2"]);
    let accept = open_accept(&mut phone, &log);
    let expected = nas::RefusedSlice {
        slice: "2".parse().unwrap(),
        reason: SliceRefusal::NotInArea,
    };
    assert_eq!(accept.refused_slices, [expected]);
    assert!(!accept.extended_refusals);
}

#[test]
fn a_phone_gets_the_default_slice_if_the_others_are_full() {
    let (mut network, mut phone, log) = asked(&["2"], &["2"], false);
    let log = answer(&mut network, &log, &["2"]);
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["1"])));
    assert_eq!(refused(&accept.refused_slices), slices(&["2"]));
}

/// It does not get the default one, because phones are counted there (TS 24.501 §5.5.1.2.4).
#[test]
fn a_phone_without_any_slice_is_rejected() {
    let (mut network, mut phone, log) = asked(&["1", "2"], &["2"], false);
    let log = answer(&mut network, &log, &["2"]);
    let Ok(nas::Message::RegistrationReject(reject)) = phone.open(log.nas()) else {
        panic!("not rejected");
    };
    assert_eq!(reject.cause, GmmCause::NoNetworkSlicesAvailable);
    // It did not ask for the other one.
    assert_eq!(refused(&reject.refused_slices), slices(&["2"]));
    let reason = Failure::Rejected(GmmCause::NoNetworkSlicesAvailable);
    assert_eq!(log.failure(), reason);
    // It counts nowhere.
    assert_eq!(log.nsacf, []);
    network.assert_released();
}

/// If it asked for nothing, the AMF cannot say that its slices are not there (§A.3).
#[test]
fn a_phone_that_asked_for_nothing_is_told_to_look_elsewhere() {
    let (mut network, mut phone) = Network::with_config(config_with(&["1"])).secure();
    let log = network.finish(&mut phone, wants(&[], false));
    assert_eq!(log.nsacf, []);
    let reject = nas::RegistrationReject::new(GmmCause::NoSuitableCells);
    assert_eq!(phone.open(log.nas()), Ok(reject.into()));
}

#[test]
fn a_phone_gets_in_if_the_nsacf_does_not_answer() {
    let (mut network, mut phone, _) = asked(&["2"], &["2"], false);
    let log = network.wait(Duration::from_secs(10));
    assert_eq!(log.nsacf.len(), 4);
    assert_eq!(log.reported, [Event::SlicesNotCounted(network.id)]);
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["2"])));
    network.uplink(protected(&mut phone, RegistrationComplete));
    // The question may have arrived.
    let log = switch_off(&mut network, &mut phone);
    assert_eq!(told(&log), all(Change::Leave, &["2"]));
}

#[test]
fn a_phone_that_leaves_before_the_answer_does_not_count() {
    let (mut network, _, log) = asked(&["2"], &["2"], false);
    let left = network.disconnect();
    assert_eq!(told(&left), all(Change::Leave, &["2"]));
    let late = answer(&mut network, &log, &[]);
    late.assert_silent();
    assert_eq!(late.reported, []);

    // Otherwise the place would stay taken if that was lost.
    let again = network.wait(Duration::from_secs(2));
    assert_eq!(again.nsacf, left.nsacf);
    answer(&mut network, &again, &[]).assert_silent();
    let later = network.wait(Duration::from_secs(600));
    assert_eq!(later.nsacf, []);
}

/// Four minutes, like the end of a session.
#[test]
fn the_nsacf_does_not_hear_for_ever_that_a_phone_left() {
    let (mut network, _, _) = asked(&["2"], &["2"], false);
    network.disconnect();
    let later = network.wait(Duration::from_secs(3600));
    let [first, others @ ..] = &later.nsacf[..] else {
        panic!("never again");
    };
    assert_eq!(others.len(), 6);
    assert!(others.iter().all(|other| other == first));
}

#[test]
fn a_registered_phone_asks_again_once_there_is_room() {
    let (mut network, mut phone) = registered(&["1", "2"], &["1", "2"], &["2"]);
    let request = update(&network, &["1", "2"]);
    let log = network.uplink(protected(&mut phone, request));
    // It counts in slice 1 already.
    assert_eq!(told(&log), all(Change::Enter, &["2"]));
    assert_eq!(log.n2, []);
    let log = answer(&mut network, &log, &[]);
    let accept = updated(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["1", "2"])));
    assert_eq!(accept.refused_slices, []);
    network.uplink(protected(&mut phone, RegistrationComplete));
    let registration = network.amf().registration(supi()).unwrap();
    assert_eq!(registration.allowed_slices, slices(&["1", "2"]));
}

#[test]
fn a_registered_phone_keeps_what_it_has_if_the_slice_is_still_full() {
    let (mut network, mut phone) = registered(&["2"], &["1", "2"], &["2"]);
    let request = update(&network, &["1", "2"]);
    let log = network.uplink(protected(&mut phone, request));
    let log = answer(&mut network, &log, &["2"]);
    let accept = updated(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["1"])));
    assert_eq!(refused(&accept.refused_slices), slices(&["2"]));
}

/// The gNB in area 2 has only slice 2.
#[test]
fn a_phone_counts_only_in_the_slices_that_it_has_where_it_is() {
    let (mut network, mut phone) = registered(&["1", "2"], &["1", "2"], &[]);
    let request = update(&network, &["1", "2"]);
    network.leave();
    let log = network.connect_in(2, phone.protect_initial(request).unwrap());
    assert_eq!(told(&log), all(Change::Leave, &["1"]));
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["2"])));
}

/// In another area, it leaves out what it was refused until its time to wait is over, and does not get it either.
#[test]
fn a_phone_that_waits_does_not_get_the_slice_earlier() {
    let (mut network, mut phone) = registered(&["2"], &["1", "2"], &["2"]);
    let request = update(&network, &["1"]);
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(log.nsacf, []);
    let accept = updated(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["1"])));
    network.uplink(protected(&mut phone, RegistrationComplete));

    let request = update(&network, &["1", "2"]);
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(told(&log), all(Change::Enter, &["2"]));
}

#[test]
fn a_periodic_update_does_not_ask_again() {
    let (mut network, mut phone) = registered(&["2"], &["2"], &[]);
    let request = periodic_update(&network);
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(log.nsacf, []);
    let accept = updated(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["2"])));
}

/// It names no slices, so it does not end the time to wait either (TS 24.501 §8.2.6.5).
#[test]
fn a_periodic_update_does_not_ask_for_a_full_slice() {
    let (mut network, mut phone) = registered(&["2"], &["2"], &["2"]);
    let request = periodic_update(&network);
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(log.nsacf, []);
    let accept = updated(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["1"])));
    assert_eq!(accept.refused_slices, []);
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    assert_eq!((log.n2, log.nsacf), (vec![], vec![]));

    let request = update(&network, &["2"]);
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(told(&log), all(Change::Enter, &["2"]));
}

/// With an NSSF, the slices of a phone can change at any time, but not while an update decides them.
#[test]
fn an_update_asks_only_once() {
    let mut network = Network::with_config(Config {
        nssf: Some(NSSF),
        ..config_with(&["2"])
    });
    let log = network.n2(setup(1, "999-70"));
    settle(&mut network, &log);
    let (mut network, mut phone) = network.secure();
    let log = network.finish(&mut phone, wants(&["2"], false));
    let log = network.select(&log, Ok(selected(&["2"])));
    let log = answer(&mut network, &log, &["2"]);
    assert_eq!(
        open_accept(&mut phone, &log).allowed_slices,
        Some(slices(&["1"]))
    );
    network.uplink(protected(&mut phone, RegistrationComplete));

    let request = update(&network, &["2"]);
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(told(&log), all(Change::Enter, &["2"]));
    let log = answer(&mut network, &log, &["2"]);
    assert_eq!(log.reported.first(), Some(&full(&network, &["2"])));
    assert_eq!(log.nsacf, []);
}

/// The NSSF does not know where phones are counted.
#[test]
fn a_counted_default_slice_of_the_nssf_is_not_for_a_phone_that_does_not_ask() {
    let mut network = Network::with_config(Config {
        nssf: Some(NSSF),
        ..config_with(&["1"])
    });
    let log = network.n2(setup(1, "999-70"));
    settle(&mut network, &log);
    let (mut network, mut phone) = network.secure();
    let log = network.finish(&mut phone, wants(&[], false));
    let log = network.select(&log, Ok(selected(&["1"])));
    assert_eq!(log.nsacf, []);
    let reject = nas::RegistrationReject::new(GmmCause::NoSuitableCells);
    assert_eq!(phone.open(log.nas()), Ok(reject.into()));
}

/// A phone that lost slice 2, which has now come back. The question for room is in the log.
fn back() -> (Network, SecurityContext, Log) {
    let mut network = Network::with_config(Config {
        nssf: Some(NSSF),
        ..config_with(&["2"])
    });
    let log = network.n2(setup(1, "999-70"));
    settle(&mut network, &log);
    let (mut network, mut phone) = network.secure();
    let log = network.finish(&mut phone, wants(&["1", "2"], false));
    let log = network.select(&log, Ok(selected(&["1", "2"])));
    let log = answer(&mut network, &log, &[]);
    open_accept(&mut phone, &log);
    network.uplink(protected(&mut phone, RegistrationComplete));

    network.notify(there(&[(1, &["1"])]));
    let confirmed = protected(&mut phone, nas::ConfigurationUpdateComplete);
    let log = network.uplink(confirmed);
    assert_eq!(told(&log), all(Change::Leave, &["2"]));
    answer(&mut network, &log, &[]);

    let log = network.notify_with(4, network.subscription, there(&[(1, &["1", "2"])]));
    assert_eq!(told(&log), all(Change::Enter, &["2"]));
    assert_eq!(log.n2, []);
    (network, phone, log)
}

/// Like at a registration.
#[test]
fn a_phone_gets_a_slice_back_if_the_nsacf_does_not_answer() {
    let (mut network, mut phone, _) = back();
    let log = network.wait(Duration::from_secs(9));
    assert_eq!((log.nsacf.len(), log.reported), (4, vec![]));
    let log = network.wait(Duration::from_secs(1));
    assert_eq!(log.nsacf, []);
    assert_eq!(log.reported, [Event::SlicesNotCounted(network.id)]);
    let command = phone.open(log.nas());
    let Ok(nas::Message::ConfigurationUpdateCommand(command)) = command else {
        panic!("unexpected {command:?}");
    };
    assert_eq!(command.allowed_slices, Some(slices(&["1", "2"])));
}

/// The phone would take another reason for the end of its time to wait, and not ask any more.
#[test]
fn a_phone_goes_on_to_wait_while_the_slice_is_away() {
    let (mut network, mut phone, log) = back();
    let log = answer(&mut network, &log, &["2"]);
    phone.open(log.nas()).unwrap();
    network.uplink(protected(&mut phone, nas::ConfigurationUpdateComplete));
    network.notify_with(5, network.subscription, there(&[(1, &["1"])]));

    let request = periodic_update(&network);
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(updated(&mut phone, &log).refused_slices, []);
    network.uplink(protected(&mut phone, RegistrationComplete));
    let log = network.notify_with(6, network.subscription, there(&[(1, &["1", "2"])]));
    assert_eq!((log.n2, log.nsacf), (vec![], vec![]));

    let request = update(&network, &["1", "2"]);
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(told(&log), all(Change::Enter, &["2"]));
}

/// It would never ask for it otherwise.
#[test]
fn a_phone_that_may_not_have_heard_that_a_slice_is_full_hears_it_again() {
    let (mut network, mut phone, log) = back();
    let log = answer(&mut network, &log, &["2"]);
    assert_eq!(log.n2.len(), 1);
    let log = network.wait(Duration::from_secs(30));
    assert!(
        log.reported
            .contains(&Event::SlicesNotConfirmed(network.id))
    );

    let request = periodic_update(&network);
    let log = network.uplink(protected(&mut phone, request));
    updated(&mut phone, &log);
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    let command = phone.open(log.nas());
    let Ok(nas::Message::ConfigurationUpdateCommand(command)) = command else {
        panic!("unexpected {command:?}");
    };
    assert_eq!(refused(&command.refused_slices), slices(&["2"]));
}

/// One answer counts, and then nobody waits for another.
#[test]
fn an_answer_to_a_repeated_question_counts() {
    let (mut network, _, _) = back();
    let log = network.wait(Duration::from_secs(2));
    let log = answer(&mut network, &log, &[]);
    assert_eq!(log.n2.len(), 1);
    let later = network.wait(Duration::from_secs(5));
    assert_eq!((later.nsacf, later.reported), (vec![], vec![]));
}

/// The place would stay taken otherwise.
#[test]
fn a_phone_does_not_count_in_a_slice_that_went_away_again() {
    let (mut network, _, _) = back();
    let log = network.notify_with(5, network.subscription, there(&[(1, &["1"])]));
    assert_eq!(told(&log), all(Change::Leave, &["2"]));
    answer(&mut network, &log, &[]);
    let later = network.wait(Duration::from_secs(600));
    assert_eq!((later.nsacf, later.reported), (vec![], vec![]));
}

/// The NSSF takes a slice away and brings it back. By then, others may have the place.
#[test]
fn a_slice_that_comes_back_needs_room_too() {
    for is_full in [false, true] {
        let (mut network, mut phone, log) = back();
        let log = answer(&mut network, &log, if is_full { &["2"] } else { &[] });
        let command = phone.open(log.nas());
        let Ok(nas::Message::ConfigurationUpdateCommand(command)) = command else {
            panic!("unexpected {command:?}");
        };
        if !is_full {
            assert_eq!(command.allowed_slices, Some(slices(&["1", "2"])));
            continue;
        }
        // It has to know how long to wait, because it would not ask again otherwise.
        assert_eq!(log.reported, [full(&network, &["2"])]);
        assert_eq!(command.allowed_slices, Some(slices(&["1"])));
        assert_eq!(refused(&command.refused_slices), slices(&["2"]));
        // Once is enough.
        let confirmed = protected(&mut phone, nas::ConfigurationUpdateComplete);
        let log = network.uplink(confirmed);
        assert_eq!((log.n2, log.nsacf), (vec![], vec![]));
    }
}

#[test]
fn an_answer_that_nobody_waits_for_is_dropped() {
    let mut network = Network::with_config(config_with(&["2"]));
    let request = rusty_core_codec::sbi::Request {
        id: rusty_core_codec::sbi::RequestId(77),
        operation: UpdatePhones {
            supi: supi(),
            slices: vec![],
            recovery_time: rusty_core_codec::sbi::RecoveryTime::ZERO,
        },
    };
    let response = nnsacf::Message::UpdatePhonesResponse(request.respond(Ok(vec![])));
    let log = network.send(NSACF, Sent::Nnsacf(response));
    assert_eq!(log.reported, []);
    let log = network.send(NSACF, Sent::Nnsacf(nnsacf::Message::UpdatePhones(request)));
    assert_eq!(log.reported, [Event::Ignored]);
}
