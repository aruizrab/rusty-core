//! Registered phones get other slices when the NSSF takes some away or brings them back
//! (TS 24.501 §5.4.4, TS 23.501 §5.15.5.2.2).

use std::time::Duration;

use rusty_core_amf::{Event, Message as Sent};
use rusty_core_codec::{
    nas::{
        self, ConfigurationUpdateCommand, ConfigurationUpdateComplete, GmmCause,
        RegistrationAccept, RegistrationComplete, RegistrationKind, RegistrationReject,
        RegistrationRequest, SecurityContext, SliceRefusal, UlNasTransport,
    },
    ngap::{self, Cause, CauseNas},
    sbi::{
        RecoveryTime,
        nsmf::{self, ReleaseCause, SmContextRef, UpdateError, Updated},
    },
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_types::collections::BTreeSet;

use crate::{
    data_sessions::{
        self, FIRST, SECOND, activated, answer_creation, answer_update, assert_sent_back, creation,
        given_up, gnb_set_up, items, later, offer, releases, say, wish,
    },
    deregistration,
    handover::{answer_all, arrived, commanded, let_go, prepare, updates},
    network::*,
    path_switch::{done, moved},
    recovery::{PHONE_TIMEOUT, age, offer_new_keys, protected},
    repeating::GIVES_UP,
    service,
    slice_selection::{answer, refused, reported, selected, settle, settled, there},
    update::changed,
};

/// A registered phone that asked for these slices and got all of them.
fn registered(requested: &[&str]) -> (Network, SecurityContext) {
    registered_in(settled(), requested)
}

fn registered_in(network: Network, requested: &[&str]) -> (Network, SecurityContext) {
    let (mut network, mut phone) = network.secure();
    let asked = network.ask_for(&mut phone, requested);
    let log = network.select(&asked, Ok(selected(requested)));
    open_accept(&mut phone, &log);
    network.uplink(protected(&mut phone, RegistrationComplete));
    (network, phone)
}

/// From now on, there are only these slices where the phone is.
fn only(network: &mut Network, slices: &[&str]) -> Log {
    network.notify(there(&[(1, slices)]))
}

/// The command in the only message to the gNB.
fn command(phone: &mut SecurityContext, log: &Log) -> ConfigurationUpdateCommand {
    match phone.open(log.nas()) {
        Ok(nas::Message::ConfigurationUpdateCommand(command)) => command,
        other => panic!("unexpected {other:?}"),
    }
}

fn confirm(network: &mut Network, phone: &mut SecurityContext) -> Log {
    network.uplink(protected(phone, ConfigurationUpdateComplete))
}

fn allowed(network: &Network) -> Vec<rusty_core_types::Snssai> {
    let registration = network.amf().registration(supi());
    registration.unwrap().allowed_slices.clone()
}

/// The phone wants a session in this slice.
fn wish_in(number: u8, slice: &str) -> UlNasTransport {
    UlNasTransport {
        slice: Some(slice.parse().unwrap()),
        ..wish(number)
    }
}

fn open(network: &mut Network, phone: &mut SecurityContext, number: u8, slice: &str) {
    let log = say(network, phone, wish_in(number, slice));
    let (smf, sent) = if log.smf.is_empty() {
        (OTHER_SMF, &log.other_smf)
    } else {
        (SMF, &log.smf)
    };
    let context = SmContextRef(number.into());
    answer_creation(network, smf, creation(sent), Ok(context)).assert_silent();
}

fn sent_to_smfs(log: &Log) -> Vec<Sent> {
    [&log.smf[..], &log.other_smf[..]].concat()
}

/// The contexts in slices that the phone lost.
pub(crate) fn to_release(sent: &[Sent]) -> Vec<SmContextRef> {
    let requests = updates(sent).into_iter().map(|request| {
        let operation = request.operation;
        assert_eq!(operation.release, Some(ReleaseCause::SliceNotAvailable));
        assert_eq!((operation.nas, operation.gnb), (None, None));
        assert_eq!((operation.user_plane, operation.handover), (None, None));
        operation.context
    });
    requests.collect()
}

fn changed_to(network: &Network, texts: &[&str]) -> Event {
    Event::SlicesChanged {
        phone: network.id,
        allowed: slices(texts),
    }
}

#[test]
fn a_phone_and_its_sessions_follow_the_slices() {
    let (mut network, mut phone) = registered(&["1", "2", "3"]);
    open(&mut network, &mut phone, 5, "1");
    open(&mut network, &mut phone, 6, "3");

    let log = only(&mut network, &["2", "3"]);
    let expected = ConfigurationUpdateCommand {
        acknowledge: true,
        register: false,
        tracking_areas: None,
        allowed_slices: Some(slices(&["2", "3"])),
        refused_slices: vec![refused("1", SliceRefusal::NotInArea)],
        extended_refusals: false,
    };
    assert_eq!(command(&mut phone, &log), expected);
    // Only once the phone has said that it knows.
    assert_eq!((&log.smf[..], &log.other_smf[..]), (&[][..], &[][..]));
    assert_eq!(allowed(&network), slices(&["1", "2", "3"]));

    let log = confirm(&mut network, &mut phone);
    assert_eq!(log.reported, [changed_to(&network, &["2", "3"])]);
    assert_eq!(to_release(&log.smf), [SmContextRef(5)]);
    assert_eq!((&log.other_smf[..], &log.n2[..]), (&[][..], &[][..]));
    assert_eq!(allowed(&network), slices(&["2", "3"]));
    let registration = network.amf().registration(supi()).unwrap();
    assert_eq!(registration.default_slice, "2".parse().unwrap());
    network.wait(PHONE_TIMEOUT * 9).assert_silent();

    // It comes back.
    let log = only(&mut network, &["1", "2", "3"]);
    let expected = ConfigurationUpdateCommand {
        allowed_slices: Some(slices(&["1", "2", "3"])),
        refused_slices: vec![],
        ..expected
    };
    assert_eq!(command(&mut phone, &log), expected);
    let log = confirm(&mut network, &mut phone);
    assert_eq!(log.reported, [changed_to(&network, &["1", "2", "3"])]);
    assert_eq!((&log.smf[..], &log.other_smf[..]), (&[][..], &[][..]));

    // Nothing changes for the phone.
    let log = only(&mut network, &["1", "2", "3", "4"]);
    log.assert_silent();
}

/// The wish to end a session in a slice that is away gets lost, or reaches the SMF after something later. The SMF still
/// has the session, but the phone may not keep it.
#[test]
fn a_session_in_a_slice_that_is_away_ends_although_the_wish_came_too_late() {
    for is_lost in [true, false] {
        let (mut network, mut phone) = registered(&["1", "2"]);
        open(&mut network, &mut phone, 5, "1");
        network.smfs.are_silent = true;
        only(&mut network, &["2"]);
        let wish = confirm(&mut network, &mut phone);
        assert_eq!(to_release(&wish.smf), [SmContextRef(5)]);
        let other = say(&mut network, &mut phone, later(5, 0xC1));
        let done = answer_update(
            &mut network,
            data_sessions::update(&other.smf),
            Ok(Updated::default()),
        );
        done.assert_silent();

        let log = if is_lost {
            network.wait(Duration::from_secs(GIVES_UP))
        } else {
            let too_late = UpdateError {
                error: nsmf::Error::TimedOutRequest,
                nas: None,
                gnb: None,
                recovery_time: RecoveryTime::ZERO,
            };
            answer_update(
                &mut network,
                data_sessions::update(&wish.smf),
                Err(too_late),
            )
        };
        assert_eq!(log.reported, []);
        let again: Vec<_> = log
            .smf
            .into_iter()
            .filter(|it| *it != wish.smf[0])
            .collect();
        assert_eq!(to_release(&again), [SmContextRef(5)], "{is_lost}");
    }
}

/// The phone asks for nothing, so it gets a default slice, and nobody names slices to it.
#[test]
fn a_phone_that_asked_for_nothing_only_learns_what_it_has() {
    let (mut network, mut phone) = settled().secure();
    let asked = network.ask_for(&mut phone, &[]);
    let log = network.select(&asked, Ok(selected(&["1"])));
    open_accept(&mut phone, &log);
    network.uplink(protected(&mut phone, RegistrationComplete));
    only(&mut network, &["1", "2"]).assert_silent();
    let command = command(&mut phone, &only(&mut network, &["2"]));
    assert_eq!((command.register, command.allowed_slices), (true, None));
}

/// The phone has to register again, and its sessions are gone (§5.4.4.2 and §5.4.4.4).
#[test]
fn a_phone_without_any_slice_registers_again() {
    let (mut network, mut phone) = registered(&["3"]);
    open(&mut network, &mut phone, 6, "3");
    let request = RegistrationRequest {
        requested_slices: Some(slices(&["3"])),
        ..changed(&network, None)
    };
    let log = only(&mut network, &["2"]);
    let expected = ConfigurationUpdateCommand {
        acknowledge: true,
        register: true,
        ..ConfigurationUpdateCommand::default()
    };
    assert_eq!(command(&mut phone, &log), expected);

    let log = confirm(&mut network, &mut phone);
    let expected = [changed_to(&network, &[]), given_up(6)];
    assert_eq!(log.reported, expected);
    assert_eq!(releases(&log.other_smf), (vec![SmContextRef(6)], &[][..]));
    assert_eq!(log.release_cause(), Cause::Nas(CauseNas::NormalRelease));
    network.disconnect();

    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let reject = RegistrationReject {
        cause: GmmCause::NoNetworkSlicesAvailable,
        refused_slices: vec![refused("3", SliceRefusal::NotInArea)],
        wait: None,
        extended_refusals: false,
    };
    assert_eq!(phone.open(log.nas()), Ok(reject.into()));
    network.assert_released();
}

/// An update asks for what the phone may use, not only for what it had.
#[test]
fn an_update_can_give_a_slice_back() {
    let (mut network, mut phone) = registered(&["2", "3"]);
    only(&mut network, &["3"]);
    confirm(&mut network, &mut phone);
    let request = RegistrationRequest {
        requested_slices: Some(slices(&["1", "2", "9"])),
        ..changed(&network, None)
    };
    network.leave();
    only(&mut network, &["1", "2", "3"]).assert_silent();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["1", "2"])));
    let expected = [refused("9", SliceRefusal::NotInNetwork)];
    assert_eq!(accept.refused_slices, expected);
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    log.assert_silent();
    // From now on, this is what the phone wants.
    let command = command(&mut phone, &only(&mut network, &["1", "3"]));
    assert_eq!(command.allowed_slices, Some(slices(&["1"])));
}

/// The phone updates its registration with these slices, and gets the answer.
fn update(network: &mut Network, phone: &mut SecurityContext, asks: &[&str]) -> RegistrationAccept {
    let request = RegistrationRequest {
        requested_slices: Some(slices(asks)),
        ..changed(network, None)
    };
    network.leave();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let accept = open_accept(phone, &log);
    network
        .uplink(protected(phone, RegistrationComplete))
        .assert_silent();
    accept
}

/// TS 24.501 §4.6.2.2: the phone may not ask for a slice that it was refused in this area. It still
/// wants it, and learns when it is back.
#[test]
fn a_phone_that_updates_while_a_slice_is_away_gets_it_back() {
    let (mut network, mut phone) = registered(&["2", "3"]);
    only(&mut network, &["1", "3"]);
    confirm(&mut network, &mut phone);
    for _ in 0..2 {
        let accept = update(&mut network, &mut phone, &["3"]);
        assert_eq!(accept.allowed_slices, Some(slices(&["3"])));
        assert_eq!(accept.refused_slices, [], "it did not ask for others");
    }
    let log = only(&mut network, &["1", "2", "3"]);
    let command = command(&mut phone, &log);
    assert_eq!(command.allowed_slices, Some(slices(&["2", "3"])));
    confirm(&mut network, &mut phone);

    // It has the slice now, so if it does not ask for it, it does not want it any more.
    let accept = update(&mut network, &mut phone, &["3"]);
    assert_eq!(accept.allowed_slices, Some(slices(&["3"])));
    only(&mut network, &["1", "3"]).assert_silent();
    only(&mut network, &["1", "2", "3"]).assert_silent();
}

/// The phone heard that a slice went away, but the AMF not that it heard that. The slice is back before
/// the phone updates its registration.
#[test]
fn a_phone_that_did_not_confirm_a_refusal_still_wants_the_slice() {
    let (mut network, mut phone) = registered(&["2", "3"]);
    command(&mut phone, &only(&mut network, &["1", "3"]));
    only(&mut network, &["1", "2", "3"]).assert_silent();
    let accept = update(&mut network, &mut phone, &["3"]);
    assert_eq!(accept.allowed_slices, Some(slices(&["2", "3"])));
    assert_eq!(accept.refused_slices, []);
}

/// A phone that registers again still may not ask for the slice. One that left knows nothing of the
/// refusal, so it does not want the slice.
#[test]
fn a_phone_that_registers_again_while_a_slice_is_away_gets_it_back() {
    for leaves in [false, true] {
        let (mut network, mut phone) = registered(&["2", "3"]);
        only(&mut network, &["1", "3"]);
        confirm(&mut network, &mut phone);
        let back = returning(&network);
        assert_eq!(back.requested_slices, Some(slices(&["3"])));
        if leaves {
            let request = deregistration::wish(&network, false);
            network.uplink(protected(&mut phone, request));
        }
        network.leave();

        let log = network.connect_in(1, phone.protect_initial(back).unwrap());
        assert!(is_recognized(&log));
        let log = network.answer_registration(&log, Ok(()));
        let asked = network.answer_access_data(&log);
        let log = network.select(&asked, Ok(selected(&["3"])));
        let accept = open_accept(&mut phone, &log);
        assert_eq!(accept.allowed_slices, Some(slices(&["3"])));
        network
            .uplink(protected(&mut phone, RegistrationComplete))
            .assert_silent();

        let log = only(&mut network, &["1", "2", "3"]);
        if leaves {
            log.assert_silent();
        } else {
            let command = command(&mut phone, &log);
            assert_eq!(command.allowed_slices, Some(slices(&["2", "3"])));
        }
    }
}

/// The AMF does not know the keys of the phone any more, for example because its messages came twice. It
/// still knows what the phone was refused, once that proves who it is.
#[test]
fn a_phone_that_is_authenticated_again_gets_its_slice_back() {
    type Before = fn(&mut Network, &mut SecurityContext);
    let connected: Before = |network, phone| {
        confirm(network, phone);
    };
    let gone: Before = |network, phone| {
        confirm(network, phone);
        network.leave();
    };
    // It got the command, but the AMF does not know that.
    let in_doubt: Before = |_, _| {};
    let left: Before = |network, phone| {
        confirm(network, phone);
        let request = deregistration::wish(network, false);
        network.uplink(protected(phone, request));
        network.leave();
    };
    // It could ask for the slice, and does not.
    let has_it: Before = |network, phone| {
        confirm(network, phone);
        command(phone, &only(network, &["1", "2", "3"]));
        confirm(network, phone);
    };
    let both = Some(&["2", "3"][..]);
    for (before, wanted, asks, given_back) in [
        (connected, &["2", "3"][..], "3", both),
        (gone, &["2", "3"], "3", both),
        (in_doubt, &["2", "3"], "3", both),
        (left, &["2", "3"], "3", None),
        (has_it, &["2", "3"], "3", None),
        // It wants its default slice, or only got that instead.
        (connected, &["1", "2"], "1", Some(&["1", "2"])),
        (gone, &["1", "2"], "1", Some(&["1", "2"])),
        (connected, &["2"], "1", Some(&["2"])),
        (gone, &["2"], "1", Some(&["2"])),
    ] {
        let (mut network, mut phone) = registered(wanted);
        command(&mut phone, &only(&mut network, &["1", "3"]));
        before(&mut network, &mut phone);

        let asked = network.connect(request());
        let mut log = network.authenticate(&asked);
        // Its old connection, if it still has one.
        let is_release = |sent: &_| matches!(sent, ngap::Message::UeContextReleaseCommand(_));
        log.n2.retain(|sent| !is_release(sent));
        phone = crate::network::phone(NasAlgorithm::Aes);
        phone.open(log.nas()).unwrap();
        let asked = network.ask_for(&mut phone, &[asks]);
        let log = network.select(&asked, Ok(selected(&[asks])));
        open_accept(&mut phone, &log);
        network
            .uplink(protected(&mut phone, RegistrationComplete))
            .assert_silent();
        assert_eq!(allowed(&network), slices(&[asks]));

        let log = only(&mut network, &["1", "2", "3"]);
        if let Some(given_back) = given_back {
            let command = command(&mut phone, &log);
            assert_eq!(command.allowed_slices, Some(slices(given_back)));
        } else {
            log.assert_silent();
        }
    }
}

/// TS 24.501 §8.2.6.5: a periodic update names no slices. The phone still wants the same.
#[test]
fn a_periodic_update_changes_no_slices() {
    let (mut network, mut phone) = registered(&["2", "3"]);
    let request = RegistrationRequest {
        kind: RegistrationKind::PeriodicUpdate,
        ..changed(&network, None)
    };
    network.disconnect();
    // Not even if one of them went away meanwhile.
    only(&mut network, &["1", "3"]).assert_silent();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["3"])));
    let expected = [refused("2", SliceRefusal::NotInArea)];
    assert_eq!(accept.refused_slices, expected);
}

/// A session in a slice that an update took from the phone ends too.
#[test]
fn an_update_ends_the_sessions_in_lost_slices() {
    let (mut network, mut phone) = registered(&["1", "3"]);
    open(&mut network, &mut phone, 5, "1");
    open(&mut network, &mut phone, 6, "3");
    let request = RegistrationRequest {
        requested_slices: Some(slices(&["1", "3"])),
        ..changed(&network, None)
    };
    network.leave();
    only(&mut network, &["3"]);
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    open_accept(&mut phone, &log);
    assert_eq!(log.smf, []);
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    assert_eq!(to_release(&log.smf), [SmContextRef(5)]);
    assert_eq!(log.other_smf, []);
}

#[test]
fn asks_a_silent_phone_five_times() {
    let (mut network, mut phone) = registered(&["1", "2", "3"]);
    open(&mut network, &mut phone, 5, "3");
    open(&mut network, &mut phone, 6, "1");
    let first = command(&mut phone, &only(&mut network, &["1", "2"]));
    for _ in 0..4 {
        let log = network.wait(PHONE_TIMEOUT);
        assert_eq!(command(&mut phone, &log), first);
        assert_eq!(log.reported, []);
    }
    // The slice is gone all the same (TS 23.501 §5.15.5.2.2).
    let log = network.wait(PHONE_TIMEOUT);
    assert_eq!(log.reported, [Event::SlicesNotConfirmed(network.id)]);
    assert_eq!(to_release(&sent_to_smfs(&log)), [SmContextRef(5)]);
    assert_eq!(log.n2, []);
    assert_eq!(allowed(&network), slices(&["1", "2"]));
    network.wait(PHONE_TIMEOUT).assert_silent();
    // The next change is another chance.
    let next = command(&mut phone, &only(&mut network, &["2"]));
    assert_eq!(next.allowed_slices, Some(slices(&["2"])));
    // An answer to one of several copies is enough.
    network.wait(PHONE_TIMEOUT);
    let log = confirm(&mut network, &mut phone);
    assert_eq!(log.reported, [changed_to(&network, &["2"])]);
    network.wait(PHONE_TIMEOUT * 9).assert_silent();
}

/// An answer does not say which command it means, so the AMF sends one after the other.
#[test]
fn a_change_waits_for_the_one_before() {
    let (mut network, mut phone) = registered(&["1", "2", "3"]);
    command(&mut phone, &only(&mut network, &["1", "2"]));
    only(&mut network, &["2", "3"]).assert_silent();
    let log = confirm(&mut network, &mut phone);
    assert_eq!(log.reported, [changed_to(&network, &["1", "2"])]);
    let next = command(&mut phone, &log);
    assert_eq!(next.allowed_slices, Some(slices(&["2", "3"])));
    let log = confirm(&mut network, &mut phone);
    assert_eq!(log.reported, [changed_to(&network, &["2", "3"])]);
    log.assert_silent();
}

/// What a phone is told once the network has accepted its request for a service.
fn told_after(log: &Log, phone: &mut SecurityContext) -> ConfigurationUpdateCommand {
    let [
        ngap::Message::InitialContextSetupRequest(setup),
        ngap::Message::DownlinkNasTransport(next),
    ] = &log.n2[..]
    else {
        panic!("unexpected {:?}", log.n2);
    };
    let accept = phone.open(&setup.nas.as_ref().unwrap().0).unwrap();
    assert!(matches!(accept, nas::Message::ServiceAccept(_)));
    let nas::Message::ConfigurationUpdateCommand(command) = phone.open(&next.nas.0).unwrap() else {
        panic!("not a command");
    };
    command
}

#[test]
fn a_phone_without_a_connection_learns_it_when_it_is_back() {
    let (mut network, mut phone) = registered(&["1", "2"]);
    let request = service::wish(&network, None);
    network.leave();
    only(&mut network, &["2"]).assert_silent();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let command = told_after(&log, &mut phone);
    assert_eq!(command.allowed_slices, Some(slices(&["2"])));
    let log = confirm(&mut network, &mut phone);
    assert_eq!(log.reported, [changed_to(&network, &["2"])]);
}

/// While it registers, the phone was promised a slice that is gone by now.
#[test]
fn a_change_during_a_registration_follows_it() {
    let (mut network, mut phone) = settled().secure();
    let asked = network.ask_for(&mut phone, &["1", "2"]);
    let log = network.select(&asked, Ok(selected(&["1", "2"])));
    open_accept(&mut phone, &log);
    only(&mut network, &["1"]).assert_silent();
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    let command = command(&mut phone, &log);
    assert_eq!(command.allowed_slices, Some(slices(&["1"])));
}

/// §5.4.4.6 b to d. No copy of the command follows.
#[test]
fn a_phone_that_does_something_else_does_not_have_to_answer() {
    type Act = fn(&mut Network, &mut SecurityContext) -> Log;
    let leaves: Act = |network, phone| {
        let request = deregistration::wish(network, false);
        network.uplink(protected(phone, request))
    };
    let updates: Act = |network, phone| {
        let request = RegistrationRequest {
            requested_slices: Some(slices(&["1", "2"])),
            ..changed(network, None)
        };
        let log = network.uplink(protected(phone, request));
        phone.open(log.nas()).unwrap();
        network.uplink(protected(phone, RegistrationComplete))
    };
    let is_lost: Act = |network, _| network.disconnect();
    for act in [leaves, updates, is_lost] {
        let (mut network, mut phone) = registered(&["1", "2"]);
        command(&mut phone, &only(&mut network, &["1"]));
        act(&mut network, &mut phone);
        if network.amf().connected_phones() > 0 {
            let log = confirm(&mut network, &mut phone);
            assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
        }
        network.disconnect();
        let log = network.wait(PHONE_TIMEOUT * 9);
        log.assert_silent();
        assert_eq!(log.reported, []);
    }
}

/// The SMF makes a context while the phone loses the slice.
#[test]
fn a_session_that_opens_in_a_lost_slice_ends_at_once() {
    let (mut network, mut phone) = registered(&["1", "3"]);
    let asked = say(&mut network, &mut phone, wish_in(5, "1"));
    let kept = say(&mut network, &mut phone, wish_in(6, "3"));
    command(&mut phone, &only(&mut network, &["3"]));
    let log = confirm(&mut network, &mut phone);
    assert_eq!(log.smf, []);
    let log = answer_creation(&mut network, SMF, creation(&asked.smf), Ok(FIRST));
    assert_eq!(to_release(&log.smf), [FIRST]);
    let request = creation(&kept.other_smf);
    let log = answer_creation(&mut network, OTHER_SMF, request, Ok(SECOND));
    log.assert_silent();
}

/// The phone answers before it gets new keys, or the command has to come again after that.
#[test]
fn new_keys_do_not_get_in_the_way() {
    for answers_first in [true, false] {
        let (mut network, mut phone) = registered(&["1", "2"]);
        command(&mut phone, &only(&mut network, &["1"]));
        age(&mut network, &mut phone, (1 << 24) - 1000);
        let asked = network.uplink(protected(&mut phone, RegistrationComplete));
        if answers_first {
            let log = confirm(&mut network, &mut phone);
            assert_eq!(log.reported, [changed_to(&network, &["1"])]);
            log.assert_silent();
        }
        let mut new = offer_new_keys(&mut network, &mut phone, &asked);
        // The phone would not understand another command now.
        let log = network.wait(PHONE_TIMEOUT);
        let repeated = new.open(log.nas());
        assert!(matches!(repeated, Ok(nas::Message::SecurityModeCommand(_))));
        let complete = nas::SecurityModeComplete::default();
        network
            .uplink(protected(&mut new, complete))
            .assert_silent();
        if !answers_first {
            let copy = command(&mut new, &network.wait(PHONE_TIMEOUT));
            assert_eq!(copy.allowed_slices, Some(slices(&["1"])));
            confirm(&mut network, &mut new);
        }
        assert_eq!(allowed(&network), slices(&["1"]));
        network.wait(PHONE_TIMEOUT * 9).assert_silent();
    }
}

/// What is left of the counts is for new keys.
#[test]
fn a_phone_that_needs_new_keys_gets_them_first() {
    let (mut network, mut phone) = registered(&["1", "2"]);
    age(&mut network, &mut phone, (1 << 24) - 500);
    only(&mut network, &["1"]).assert_silent();
}

/// Its answers can be lost as well as the commands. So it may have what the AMF believes, or not.
#[test]
fn a_phone_in_doubt_is_told_again() {
    let (mut network, mut phone) = registered(&["1", "2"]);
    only(&mut network, &["1"]);
    network.wait(PHONE_TIMEOUT * 5);
    // For the AMF, the phone has both already.
    let next = told_there(&only(&mut network, &["1", "2"]), &mut phone);
    assert_eq!(next.allowed_slices, Some(slices(&["1", "2"])));
    let log = confirm(&mut network, &mut phone);
    assert_eq!(log.reported, [changed_to(&network, &["1", "2"])]);
    assert_eq!(log.n2, []);
    let elsewhere = there(&[(1, &["1", "2"]), (2, &["2"])]);
    network.notify(elsewhere).assert_silent();
}

/// §5.4.4.6 b. The phone has the new slices or not, and nobody knows which.
#[test]
fn a_phone_that_goes_before_it_answers_is_told_again() {
    let (mut network, mut phone) = registered(&["1", "2"]);
    let request = service::wish(&network, None);
    command(&mut phone, &only(&mut network, &["1"]));
    network.leave();
    // For the AMF, the phone has both already.
    only(&mut network, &["1", "2"]).assert_silent();
    let log = network.connect_in(1, phone.protect_initial(request.clone()).unwrap());
    let told = told_after(&log, &mut phone);
    assert_eq!(told.allowed_slices, Some(slices(&["1", "2"])));
    let log = confirm(&mut network, &mut phone);
    assert_eq!(log.reported, [changed_to(&network, &["1", "2"])]);

    // Once is enough.
    network.leave();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    assert_eq!(log.n2.len(), 1, "{:?}", log.n2);
}

/// After a loss of its radio connection that nobody reported, the AMF still has the old one.
#[test]
fn a_phone_that_connects_again_before_it_answers_is_told_again() {
    let (mut network, mut phone) = registered(&["1", "2"]);
    let request = service::wish(&network, None);
    command(&mut phone, &only(&mut network, &["1"]));
    only(&mut network, &["1", "2"]).assert_silent();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let sent = log
        .n2
        .iter()
        .filter(|message| !matches!(message, ngap::Message::UeContextReleaseCommand(_)));
    let log = Log {
        n2: sent.cloned().collect(),
        ..log
    };
    let told = told_after(&log, &mut phone);
    assert_eq!(told.allowed_slices, Some(slices(&["1", "2"])));
}

/// The update says what the phone gets, so the command before it is not repeated.
#[test]
fn an_update_answers_a_change_too() {
    let (mut network, mut phone) = registered(&["1", "2"]);
    command(&mut phone, &only(&mut network, &["1"]));
    let request = RegistrationRequest {
        requested_slices: Some(slices(&["1", "2"])),
        ..changed(&network, None)
    };
    let log = network.uplink(protected(&mut phone, request));
    let Ok(nas::Message::RegistrationAccept(accept)) = phone.open(log.nas()) else {
        panic!("not accepted");
    };
    assert_eq!(accept.allowed_slices, Some(slices(&["1"])));
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    log.assert_silent();
    network.wait(PHONE_TIMEOUT * 9).assert_silent();
}

/// The answer to an update can be lost, and the phone may ask for a service before it tries again
/// (TS 24.501 §5.5.1.3.7).
#[test]
fn a_phone_that_does_not_confirm_an_update_is_told_again() {
    type Lose = fn(&mut Network);
    let ways: [Lose; 2] = [
        |network| {
            network.leave();
        },
        |network| {
            let log = network.wait(PHONE_TIMEOUT * 5);
            assert!(log.reported.contains(&Event::PhoneSilent(network.id)));
            network.leave();
        },
    ];
    for lose in ways {
        let (mut network, mut phone) = registered(&["1", "2"]);
        let service = service::wish(&network, None);
        command(&mut phone, &only(&mut network, &["1"]));
        only(&mut network, &["1", "2"]).assert_silent();
        let update = RegistrationRequest {
            requested_slices: Some(slices(&["1", "2"])),
            ..changed(&network, None)
        };
        network.uplink(protected(&mut phone, update));
        lose(&mut network);

        let log = network.connect_in(1, phone.protect_initial(service.clone()).unwrap());
        let told = told_after(&log, &mut phone);
        assert_eq!(told.allowed_slices, Some(slices(&["1", "2"])));
        // The phone may know another area.
        assert_eq!(told.tracking_areas, Some(vec![location(1).tai]));
        confirm(&mut network, &mut phone);

        network.leave();
        let log = network.connect_in(1, phone.protect_initial(service).unwrap());
        assert_eq!(log.n2.len(), 1, "{:?}", log.n2);
    }
}

/// Then there is nothing left that the network could do for it.
#[test]
fn a_silent_phone_without_any_slice_loses_its_connection() {
    let (mut network, mut phone) = registered(&["3"]);
    open(&mut network, &mut phone, 6, "3");
    only(&mut network, &["2"]);
    let log = network.wait(PHONE_TIMEOUT * 5);
    assert_eq!(log.release_cause(), Cause::Nas(CauseNas::NormalRelease));
    assert!(log.reported.contains(&given_up(6)));
}

/// The phone does not know yet that the slice is gone (TS 24.501 §5.4.5.2.5).
#[test]
fn no_new_session_goes_to_a_slice_that_is_away() {
    let (mut network, mut phone) = registered(&["1", "3"]);
    command(&mut phone, &only(&mut network, &["3"]));
    // Slice 1 is the default.
    for wish in [wish(5), wish_in(5, "1")] {
        let log = say(&mut network, &mut phone, wish.clone());
        assert_sent_back(&mut phone, &log, &wish);
    }
    open(&mut network, &mut phone, 6, "3");
}

/// Its session gets no user plane before it ends.
#[test]
fn a_phone_that_comes_back_does_not_use_a_slice_that_is_away() {
    let (mut network, mut phone) = registered(&["1", "2"]);
    open(&mut network, &mut phone, 5, "1");
    let sessions: BTreeSet<_> = [data_sessions::session(5)].into();
    let request = nas::ServiceRequest {
        kind: nas::ServiceType::Data,
        uplink_data: Some(sessions.clone()),
        ..service::wish(&network, Some(&[5]))
    };
    network.leave();
    only(&mut network, &["2"]).assert_silent();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    assert_eq!((&log.smf[..], &log.other_smf[..]), (&[][..], &[][..]));
    let [
        ngap::Message::InitialContextSetupRequest(setup),
        ngap::Message::DownlinkNasTransport(told),
    ] = &log.n2[..]
    else {
        panic!("unexpected {:?}", log.n2);
    };
    let accept = nas::ServiceAccept {
        sessions: Some(sessions.clone()),
        not_reactivated: Some(sessions),
    };
    assert_eq!(
        phone.open(&setup.nas.as_ref().unwrap().0),
        Ok(accept.into())
    );
    let told = phone.open(&told.nas.0);
    assert!(matches!(
        told,
        Ok(nas::Message::ConfigurationUpdateCommand(_))
    ));
    let log = confirm(&mut network, &mut phone);
    assert_eq!(to_release(&sent_to_smfs(&log)), [SmContextRef(5)]);
}

/// The NSSF says nothing about an area that the subscription does not have, whether the report, the
/// next subscription or the notice is late.
#[test]
fn a_notice_about_other_areas_takes_no_slice_from_a_phone() {
    let (mut network, mut phone) = registered(&["1", "2"]);
    let earlier = network.subscription;
    let elsewhere = there(&[(2, &["2"])]);
    let log = network.n2_from(OTHER_GNB, setup(2, "999-70"));
    let all = reported(&log).operation.supported.clone();
    network
        .notify_with(3, earlier, elsewhere.clone())
        .assert_silent();
    let subscribe = answer(&mut network, &log, all.clone());
    network
        .notify_with(4, earlier, elsewhere.clone())
        .assert_silent();
    answer(&mut network, &subscribe, all).assert_silent();
    network
        .notify_with(5, earlier, elsewhere.clone())
        .assert_silent();

    // If the subscription has the area, there really is no slice.
    let log = network.notify(elsewhere);
    assert!(command(&mut phone, &log).register);
}

/// A phone that can move, with two sessions in slice 1.
fn movable() -> (Network, SecurityContext) {
    let (mut network, mut phone) = registered(&["1", "2"]);
    for (number, context) in [(5, FIRST), (6, SECOND)] {
        data_sessions::open(&mut network, &mut phone, number, context);
        offer(&mut network, number);
    }
    gnb_set_up(&mut network, &[5, 6], &[]);
    (network, phone)
}

#[test]
fn a_change_follows_the_phone_to_another_gnb() {
    let (mut network, mut phone) = movable();
    let log = network.notify(there(&[(1, &["1"]), (2, &["1"])]));
    let first = command(&mut phone, &log);
    assert_eq!(first.tracking_areas, None);
    network.wait(PHONE_TIMEOUT / 2);
    let new = commanded(&mut network);
    network.n2_from(OTHER_GNB, arrived(new));
    network.disconnect();
    // It has the whole time to answer there.
    network.wait(PHONE_TIMEOUT / 2).assert_silent();
    let log = network.wait(PHONE_TIMEOUT / 2);
    let [ngap::Message::DownlinkNasTransport(copy)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(copy.amf_ue_id, new);
    assert_eq!(phone.open(&copy.nas.0), Ok(first.into()));
    let answer = ngap::UplinkNasTransport {
        amf_ue_id: new,
        ran_ue_id: copy.ran_ue_id,
        nas: ngap::NasPdu(protected(&mut phone, ConfigurationUpdateComplete)),
        location: Some(location(2)),
    };
    let log = network.n2_from(OTHER_GNB, answer);
    let changed = Event::SlicesChanged {
        phone: new,
        allowed: slices(&["1"]),
    };
    assert_eq!(log.reported, [changed]);
}

fn told_there(log: &Log, phone: &mut SecurityContext) -> ConfigurationUpdateCommand {
    let told = log.n2.iter().find_map(|message| match message {
        ngap::Message::DownlinkNasTransport(transport) => Some(&transport.nas.0),
        _ => None,
    });
    match phone.open(told.unwrap()) {
        Ok(nas::Message::ConfigurationUpdateCommand(command)) => command,
        other => panic!("unexpected {other:?}"),
    }
}

/// In a real network, a phone can take a while until it notices that it left its registration area.
#[test]
fn a_phone_that_moved_hears_of_the_slices_of_its_new_area() {
    let (mut network, mut phone) = movable();
    let mut setup = setup(2, "999-70");
    setup.tracking_areas[1].plmns[0].slices = slices(&["1", "2"]);
    let log = network.n2_from(OTHER_GNB, setup);
    settle(&mut network, &log);
    let areas = |second| there(&[(1, &["1", "2"]), (2, second)]);
    network.notify(areas(&["2"])).assert_silent();
    let new = commanded(&mut network);
    let log = network.n2_from(OTHER_GNB, arrived(new));
    let expected = ConfigurationUpdateCommand {
        acknowledge: true,
        register: false,
        tracking_areas: Some(vec![location(2).tai]),
        allowed_slices: Some(slices(&["2"])),
        refused_slices: vec![refused("1", SliceRefusal::NotInArea)],
        extended_refusals: false,
    };
    assert_eq!(told_there(&log, &mut phone), expected);
    let confirm = |network: &mut Network, phone: &mut SecurityContext| {
        let answer = ngap::UplinkNasTransport {
            amf_ue_id: new,
            ran_ue_id: arrived(new).ran_ue_id,
            nas: ngap::NasPdu(protected(phone, ConfigurationUpdateComplete)),
            location: Some(location(2)),
        };
        network.n2_from(OTHER_GNB, answer)
    };
    let log = confirm(&mut network, &mut phone);
    assert_eq!(to_release(&log.smf), [FIRST, SECOND]);

    // The phone knows the area now.
    let log = network.notify(areas(&["1", "2"]));
    let expected = ConfigurationUpdateCommand {
        tracking_areas: None,
        allowed_slices: Some(slices(&["1", "2"])),
        refused_slices: vec![],
        ..expected
    };
    assert_eq!(told_there(&log, &mut phone), expected);
}

#[test]
fn a_change_waits_for_the_end_of_a_handover() {
    for lets_go in [false, true] {
        let (mut network, mut phone) = movable();
        commanded(&mut network);
        only(&mut network, &["1"]).assert_silent();
        let ends = if lets_go {
            let_go(&network, items(&[5]))
        } else {
            let cancel = ngap::HandoverCancel {
                amf_ue_id: network.id,
                ran_ue_id: network.ran_id(),
                cause: Some(Cause::Nas(CauseNas::Unspecified)),
            };
            cancel.into()
        };
        let log = network.n2(ends);
        let told = log.n2.iter().find_map(|message| match message {
            ngap::Message::DownlinkNasTransport(transport) => Some(&transport.nas.0),
            _ => None,
        });
        let told = phone.open(told.unwrap());
        assert!(matches!(
            told,
            Ok(nas::Message::ConfigurationUpdateCommand(_))
        ));
    }
}

/// What the phone reads in the messages to its gNB, in this order.
fn read(phone: &mut SecurityContext, log: &Log) -> Vec<nas::Message> {
    let nas = log.n2.iter().filter_map(|message| match message {
        ngap::Message::DownlinkNasTransport(transport) => Some(&transport.nas.0),
        _ => None,
    });
    nas.map(|octets| phone.open(octets).unwrap()).collect()
}

/// The request ends the handover. The phone reads the answer first, also if that has to wait for
/// an SMF.
#[test]
fn a_change_follows_the_answer_to_a_service_request_during_a_handover() {
    for has_to_wait in [false, true] {
        for is_commanded in [false, true] {
            let (mut network, mut phone) = movable();
            data_sessions::open(&mut network, &mut phone, 7, SmContextRef(3));
            if is_commanded {
                commanded(&mut network);
            } else {
                prepare(&mut network);
            }
            only(&mut network, &["1"]).assert_silent();
            let request = nas::ServiceRequest {
                kind: nas::ServiceType::Data,
                uplink_data: has_to_wait.then(|| [data_sessions::session(7)].into()),
                ..service::wish(&network, Some(&[5, 6, 7]))
            };
            let mut log = network.uplink(protected(&mut phone, request));
            if has_to_wait {
                assert_eq!(read(&mut phone, &log), []);
                let asked = updates(&log.smf);
                log = answer_update(&mut network, asked.last().unwrap(), Ok(activated(7)));
            }
            let told = read(&mut phone, &log);
            let [
                nas::Message::ServiceAccept(_),
                nas::Message::ConfigurationUpdateCommand(command),
            ] = &told[..]
            else {
                panic!("unexpected {told:?}");
            };
            assert_eq!(command.allowed_slices, Some(slices(&["1"])));
            let log = confirm(&mut network, &mut phone);
            assert_eq!(log.reported, [changed_to(&network, &["1"])]);
            let log = network.wait(PHONE_TIMEOUT * 9);
            assert_eq!(read(&mut phone, &log), []);
        }
    }
}

/// The answer has the slices already, so there is nothing more to say.
#[test]
fn a_change_comes_with_the_answer_to_an_update_during_a_handover() {
    let (mut network, mut phone) = movable();
    prepare(&mut network);
    only(&mut network, &["1"]).assert_silent();
    let request = RegistrationRequest {
        requested_slices: Some(slices(&["1", "2"])),
        ..changed(&network, None)
    };
    let log = network.uplink(protected(&mut phone, request));
    let told = read(&mut phone, &log);
    let [nas::Message::RegistrationAccept(accept)] = &told[..] else {
        panic!("unexpected {told:?}");
    };
    assert_eq!(accept.allowed_slices, Some(slices(&["1"])));
    network
        .uplink(protected(&mut phone, RegistrationComplete))
        .assert_silent();
    network.wait(PHONE_TIMEOUT * 9).assert_silent();
    assert_eq!(allowed(&network), slices(&["1"]));
}

/// New keys wait for the end of a handover too, and for the answer to what ended it.
#[test]
fn new_keys_follow_a_request_during_a_handover() {
    for updates in [false, true] {
        let (mut network, mut phone) = movable();
        prepare(&mut network);
        age(&mut network, &mut phone, (1 << 24) - 1000);
        let log = network.uplink(protected(&mut phone, RegistrationComplete));
        log.assert_silent();
        let mut log = if updates {
            let log = network.uplink(protected(&mut phone, changed(&network, None)));
            let told = read(&mut phone, &log);
            assert!(matches!(told[..], [nas::Message::RegistrationAccept(_)]));
            network.uplink(protected(&mut phone, RegistrationComplete))
        } else {
            let wish = service::wish(&network, Some(&[5, 6]));
            let log = network.uplink(protected(&mut phone, wish));
            let told = read(&mut phone, &log);
            assert!(matches!(told[..], [nas::Message::ServiceAccept(_)]));
            log
        };
        log.n2.clear();
        offer_new_keys(&mut network, &mut phone, &log);
    }
}

/// It is the same if the gNBs arranged the move between them.
#[test]
fn a_change_waits_for_the_end_of_a_path_switch() {
    let (mut network, mut phone) = movable();
    let request = ngap::PathSwitchRequest {
        location: Some(location(1)),
        ..moved(&network, &[5, 6], &[])
    };
    let asked = network.n2_from(OTHER_GNB, request);
    only(&mut network, &["1"]).assert_silent();
    let log = answer_all(&mut network, &asked, [done(1), done(2)]);
    let [
        ngap::Message::PathSwitchRequestAcknowledge(_),
        ngap::Message::DownlinkNasTransport(transport),
    ] = &log.n2[..]
    else {
        panic!("unexpected {:?}", log.n2);
    };
    let told = phone.open(&transport.nas.0);
    assert!(matches!(
        told,
        Ok(nas::Message::ConfigurationUpdateCommand(_))
    ));
}

/// It can answer again, so it is asked again.
#[test]
fn a_phone_that_did_not_answer_is_asked_again_when_it_says_something() {
    let (mut network, mut phone) = registered(&["1", "2"]);
    let first = command(&mut phone, &only(&mut network, &["1"]));
    // While the AMF waits for the answer, nothing else makes it ask.
    let other = |network: &mut Network, phone: &mut SecurityContext| {
        let log = network.uplink(protected(phone, RegistrationComplete));
        assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
        log
    };
    other(&mut network, &mut phone).assert_silent();
    network.wait(PHONE_TIMEOUT * 5);

    // Nobody knows who sent this.
    network.uplink(vec![0; 3]).assert_silent();
    let log = other(&mut network, &mut phone);
    let again = command(&mut phone, &log);
    assert_eq!(again.allowed_slices, first.allowed_slices);
    let log = confirm(&mut network, &mut phone);
    assert_eq!(log.reported, [changed_to(&network, &["1"])]);
    log.assert_silent();
    other(&mut network, &mut phone).assert_silent();
}

/// The slices that the only message to the gNB names to it (TS 38.413 §9.2.5.2).
fn told_to_gnb(log: &Log) -> Option<Vec<rusty_core_types::Snssai>> {
    match &log.n2[..] {
        [ngap::Message::DownlinkNasTransport(transport)] => transport.allowed_slices.clone(),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn the_gnb_learns_the_slices_with_the_phone() {
    let (mut network, mut phone) = registered(&["1", "2"]);
    let log = only(&mut network, &["1"]);
    assert_eq!(told_to_gnb(&log), Some(slices(&["1"])));
    // The first message may not have reached the gNB.
    let copy = network.wait(PHONE_TIMEOUT);
    assert_eq!(told_to_gnb(&copy), Some(slices(&["1"])));
    // An answer to an update says it too.
    let request = RegistrationRequest {
        requested_slices: Some(slices(&["1", "2"])),
        ..changed(&network, None)
    };
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(told_to_gnb(&log), Some(slices(&["1"])));
    network.uplink(protected(&mut phone, RegistrationComplete));
    // The list cannot be empty (TS 38.413 §9.3.1.31).
    let log = only(&mut network, &["3"]);
    assert_eq!(told_to_gnb(&log), None);
}

/// Nothing else would tell the new gNB, if the phone confirms the change there.
#[test]
fn the_next_gnb_learns_the_slices_that_the_phone_was_told() {
    let (mut network, _) = movable();
    network.notify(there(&[(1, &["1"]), (2, &["1"])]));
    assert_eq!(allowed(&network), slices(&["1", "2"]));
    assert_eq!(prepare(&mut network).allowed_slices, slices(&["1"]));

    for (left, expected) in [(&["1"][..], &["1"][..]), (&["3"], &["1", "2"])] {
        let (mut network, _) = movable();
        network.notify(there(&[(1, left), (2, left)]));
        let request = moved(&network, &[5, 6], &[]);
        let asked = network.n2_from(OTHER_GNB, request);
        let log = answer_all(&mut network, &asked, [done(1), done(2)]);
        let ngap::Message::PathSwitchRequestAcknowledge(answer) = &log.n2[0] else {
            panic!("unexpected {:?}", log.n2);
        };
        assert_eq!(answer.allowed_slices, slices(expected));
    }
}
