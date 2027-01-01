//! The NSSF chooses the slices of a phone (TS 23.502 §4.2.2.2.3 and TS 29.531).

use std::time::Duration;

use rusty_core_amf::{Event, Failure, Message as Sent};
use rusty_core_codec::{
    nas::{
        GmmCause, RefusedSlice, RegistrationComplete, RegistrationReject, RegistrationRequest,
        SecurityContext, SecurityModeComplete, SliceRefusal,
    },
    ngap::{self, NgSetupRequest},
    sbi::{
        Request, RequestId, SubscribedSlices,
        nnssf::{
            self, AreaSlices, DeleteAvailability, Error, Notify, SelectSlices, SelectedSlices,
            Subscribe, UpdateAvailability,
        },
    },
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_types::AmfSet;

use crate::{network::*, recovery::protected, update::changed};

/// Longer than the AMF waits for another function.
const FOREVER: Duration = Duration::from_secs(120);
/// How long the NSSF may take to answer about all areas, and how long the AMF then waits.
const REPORT_TIMEOUT: Duration = Duration::from_secs(2);
const REPORT_PAUSE: Duration = Duration::from_secs(30);

pub(crate) fn network() -> Network {
    Network::with_nssf(NasAlgorithm::Aes, None, Some(NSSF))
}

/// The NSSF has answered what the AMF said about all areas. All slices are there.
pub(crate) fn settled() -> Network {
    let mut network = network();
    let log = network.n2(setup(1, "999-70"));
    settle(&mut network, &log);
    network
}

/// The NSSF answers this report, and the subscription after it. All slices are there.
pub(crate) fn settle(network: &mut Network, log: &Log) {
    let all = reported(log).operation.supported.clone();
    let log = answer(network, log, all.clone());
    answer(network, &log, all);
}

fn own_set() -> AmfSet {
    "999-70-01-001".parse().unwrap()
}

pub(crate) fn there(areas: &[(u32, &[&str])]) -> Vec<AreaSlices> {
    let areas = areas.iter().map(|(area, texts)| AreaSlices {
        area: location(*area).tai,
        slices: slices(texts),
    });
    areas.collect()
}

pub(crate) fn refused(slice: &str, reason: SliceRefusal) -> RefusedSlice {
    let slice = slice.parse().unwrap();
    RefusedSlice { slice, reason }
}

pub(crate) fn selected(allowed: &[&str]) -> SelectedSlices {
    SelectedSlices {
        allowed: slices(allowed),
        not_in_network: vec![],
        not_in_area: vec![],
        amf_set: Some(own_set()),
    }
}

impl Network {
    pub(crate) fn nssf_says(&mut self, message: nnssf::Message) -> Log {
        self.send(NSSF, Sent::Nnssf(message))
    }

    /// The NSSF says on its own what there is now.
    pub(crate) fn notify(&mut self, authorized: Vec<AreaSlices>) -> Log {
        self.notify_with(3, self.subscription, authorized)
    }

    /// The same, with the numbers of the notice and of its subscription. That is 99 if the AMF has none.
    pub(crate) fn notify_with(
        &mut self,
        number: u64,
        subscription: Option<RequestId>,
        authorized: Vec<AreaSlices>,
    ) -> Log {
        let operation = Notify {
            subscription: subscription.unwrap_or(RequestId(99)),
            authorized,
        };
        let id = RequestId(number);
        let mut log = self.nssf_says(nnssf::Message::Notify(Request { id, operation }));
        let answers = core::mem::take(&mut log.nssf);
        let [nnssf::Message::NotifyResponse(response)] = &answers[..] else {
            panic!("unexpected {answers:?}");
        };
        assert_eq!((response.id, &response.result), (id, &Ok(())));
        log
    }

    /// The phone has said that it uses its keys, and asked for these slices.
    pub(crate) fn ask_for(&mut self, phone: &mut SecurityContext, requested: &[&str]) -> Log {
        let complete = if requested.is_empty() {
            SecurityModeComplete::default()
        } else {
            whole_request(slices(requested))
        };
        self.finish(phone, complete)
    }

    pub(crate) fn select(&mut self, asked: &Log, result: Result<SelectedSlices, Error>) -> Log {
        self.nssf_says(nnssf::Message::SelectSlicesResponse(
            question(asked).respond(result),
        ))
    }
}

/// What the AMF asked about a phone, and nothing else.
fn question(asked: &Log) -> &Request<SelectSlices> {
    assert_eq!(asked.n2, []);
    match &asked.nssf[..] {
        [nnssf::Message::SelectSlices(question)] => question,
        other => panic!("unexpected {other:?}"),
    }
}

/// What the AMF says about itself once a gNB is there.
pub(crate) fn reported(log: &Log) -> &Request<UpdateAvailability> {
    match &log.nssf[..] {
        [nnssf::Message::UpdateAvailability(update)] => update,
        other => panic!("unexpected {other:?}"),
    }
}

fn subscribed(log: &Log) -> &Request<Subscribe> {
    match &log.nssf[..] {
        [nnssf::Message::Subscribe(subscribe)] => subscribe,
        other => panic!("unexpected {other:?}"),
    }
}

fn deleted(log: &Log) -> &Request<DeleteAvailability> {
    match &log.nssf[..] {
        [nnssf::Message::DeleteAvailability(delete)] => delete,
        other => panic!("unexpected {other:?}"),
    }
}

/// The NSSF answers what the AMF said with these slices.
pub(crate) fn answer(network: &mut Network, log: &Log, slices: Vec<AreaSlices>) -> Log {
    let answer = match &log.nssf[..] {
        [nnssf::Message::UpdateAvailability(update)] => {
            nnssf::Message::UpdateAvailabilityResponse(update.respond(Ok(slices)))
        }
        [nnssf::Message::Subscribe(subscribe)] => {
            nnssf::Message::SubscribeResponse(subscribe.respond(Ok(slices)))
        }
        [nnssf::Message::DeleteAvailability(delete)] => {
            nnssf::Message::DeleteAvailabilityResponse(delete.respond(Ok(())))
        }
        other => panic!("unexpected {other:?}"),
    };
    let log = network.nssf_says(answer);
    if let [nnssf::Message::Subscribe(subscribe)] = &log.nssf[..] {
        network.subscription = Some(subscribe.id);
    }
    log
}

/// A gNB that also has slice 9, which the AMF does not have, and that alone in area 3.
fn gnb() -> NgSetupRequest {
    let mut gnb = setup(1, "999-70");
    let mut third = gnb.tracking_areas[1].clone();
    third.tac = location(3).tai.tac;
    third.plmns[0].slices = slices(&["9"]);
    gnb.tracking_areas[1].plmns[0].slices = slices(&["2", "9"]);
    gnb.tracking_areas.push(third);
    gnb
}

#[test]
fn says_which_slices_there_are() {
    let mut network = network();
    let log = network.n2(gnb());
    let update = reported(&log);
    assert_eq!(update.operation.amf_set, own_set());
    // The other gNB has the first two areas too.
    let everywhere = there(&[(1, &["1", "2", "3"]), (2, &["2"])]);
    assert_eq!(update.operation.supported, everywhere.clone());
    let areas = [location(1).tai, location(2).tai];
    let next = answer(&mut network, &log, everywhere);
    let subscribe = subscribed(&next);
    assert_eq!(subscribe.operation.areas, areas);
    assert_ne!(update.id, subscribe.id);

    let log = Network::new().n2(gnb());
    assert_eq!(log.nssf, [], "without an NSSF");

    // There is nothing to say about gNBs whose slices the AMF does not have.
    let mut useless = gnb();
    useless.tracking_areas.drain(..2);
    let log = network.n2_from(OTHER_GNB, useless);
    assert_eq!(
        reported(&log).operation.supported,
        there(&[(1, &["1", "2", "3"]), (2, &["2"])])
    );
}

#[test]
fn asks_which_slices_a_phone_gets() {
    let (mut network, mut phone) = network().secure();
    let asked = network.ask_for(&mut phone, &["9", "4", "2"]);
    let expected = SelectSlices {
        requested: slices(&["9", "4", "2"]),
        subscribed: SubscribedSlices::new(slices(&["1"]), slices(&["2", "3", "4"])).unwrap(),
        area: location(1).tai,
    };
    assert_eq!(question(&asked).operation, expected);

    let answer = SelectedSlices {
        not_in_network: slices(&["9"]),
        not_in_area: slices(&["4"]),
        ..selected(&["2"])
    };
    let log = network.select(&asked, Ok(answer));
    let accept = open_accept(&mut phone, &log);
    let better = |event: &Event| matches!(event, Event::BetterServedBy { .. });
    assert!(!log.reported.iter().any(better));
    assert_eq!(accept.allowed_slices, Some(slices(&["2"])));
    let (here, network_wide) = (SliceRefusal::NotInArea, SliceRefusal::NotInNetwork);
    let expected = [refused("4", here), refused("9", network_wide)];
    assert_eq!(accept.refused_slices, expected);
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    assert!(matches!(log.reported[..], [Event::Registered { .. }]));
}

#[test]
fn only_its_own_nssf_chooses_slices() {
    let (mut network, mut phone) = network().secure();
    let asked = network.ask_for(&mut phone, &["2"]);
    let answer = question(&asked).respond(Ok(selected(&["1"])));
    let answer = nnssf::Message::SelectSlicesResponse(answer);
    let log = network.send(UDM, Sent::Nnssf(answer));
    log.assert_silent();
    assert_eq!(log.reported, [Event::Ignored]);
    let log = network.select(&asked, Ok(selected(&["2"])));
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["2"])));
}

/// The gNB has no slice 4, but another set of AMFs might.
#[test]
fn a_phone_gets_no_slice_that_the_gnb_does_not_have() {
    let (mut network, mut phone) = network().secure();
    let asked = network.ask_for(&mut phone, &["2", "4"]);
    let set = "999-70-01-002".parse().unwrap();
    let answer = SelectedSlices {
        amf_set: Some(set),
        ..selected(&["2", "4"])
    };
    let log = network.select(&asked, Ok(answer));
    let phone_id = network.id;
    let better = Event::BetterServedBy {
        phone: phone_id,
        set,
    };
    assert!(log.reported.contains(&better));
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["2"])));
    let expected = [refused("4", SliceRefusal::NotInArea)];
    assert_eq!(accept.refused_slices, expected);
}

/// The gNB has nothing of what the NSSF chose, so the phone gets its default slice, unless that
/// went away.
#[test]
fn a_phone_gets_its_default_slice_if_the_gnb_has_no_other() {
    for is_there in [true, false] {
        let (mut network, mut phone) = settled().secure();
        let available = if is_there { &["1", "2"][..] } else { &["2"] };
        network.notify(there(&[(1, available)]));
        let asked = network.ask_for(&mut phone, &["4"]);
        let log = network.select(&asked, Ok(selected(&["4"])));
        let refused_slices = vec![refused("4", SliceRefusal::NotInArea)];
        if is_there {
            let accept = open_accept(&mut phone, &log);
            assert_eq!(accept.allowed_slices, Some(slices(&["1"])));
            assert_eq!(accept.refused_slices, refused_slices);
        } else {
            let reject = RegistrationReject {
                cause: GmmCause::NoNetworkSlicesAvailable,
                refused_slices,
                wait: None,
                extended_refusals: false,
            };
            assert_eq!(phone.open(log.nas()), Ok(reject.into()));
        }
    }
}

/// The phone did not ask for the slice 4, so nobody tells it that it does not get it.
#[test]
fn only_what_the_phone_asked_for_is_refused() {
    let (mut network, mut phone) = network().secure();
    let asked = network.ask_for(&mut phone, &["9"]);
    let answer = SelectedSlices {
        not_in_network: slices(&["9"]),
        ..selected(&["1", "4"])
    };
    let log = network.select(&asked, Ok(answer));
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["1"])));
    let expected = [refused("9", SliceRefusal::NotInNetwork)];
    assert_eq!(accept.refused_slices, expected);
}

#[test]
fn a_phone_without_any_slice_is_rejected() {
    let none = GmmCause::NoNetworkSlicesAvailable;
    let refusals = [
        refused("2", SliceRefusal::NotInArea),
        refused("9", SliceRefusal::NotInNetwork),
    ];
    for (requested, error, cause, refused_slices) in [
        (
            &["2", "9"][..],
            Error::SnssaiNotSupported,
            none,
            &refusals[..],
        ),
        (
            &[],
            Error::SnssaiNotSupported,
            GmmCause::NoSuitableCells,
            &[],
        ),
        (
            &["2"],
            Error::MandatoryIeIncorrect,
            GmmCause::ProtocolErrorUnspecified,
            &[],
        ),
    ] {
        let (mut network, mut phone) = settled().secure();
        let asked = network.ask_for(&mut phone, requested);
        let log = network.select(&asked, Err(error));
        let reject = RegistrationReject {
            cause,
            refused_slices: refused_slices.to_vec(),
            wait: None,
            extended_refusals: false,
        };
        assert_eq!(phone.open(log.nas()), Ok(reject.into()));
        assert_eq!(log.failure(), Failure::Rejected(cause));
        network.assert_released();
    }
}

/// The report about the area is late, so the NSSF finds nothing there. Then the phone gets what there
/// is, also if the answer to the report comes first.
#[test]
fn a_phone_registers_before_the_nssf_knows_its_area() {
    for is_answered in [false, true] {
        let (mut network, mut phone) = network().secure();
        let asked = network.ask_for(&mut phone, &["2", "3", "9"]);
        let mut expected = vec![refused("9", SliceRefusal::NotInNetwork)];
        if is_answered {
            let mut log = network.wait(REPORT_TIMEOUT);
            // The question about the phone is repeated too. What counts is whether the NSSF knew
            // the area when it was asked for the first time, because this may be that answer.
            assert_eq!(log.nssf.pop(), asked.nssf.last().cloned());
            answer(&mut network, &log, there(&[(1, &["1", "2"])]));
            expected.insert(0, refused("3", SliceRefusal::NotInArea));
        }
        let log = network.select(&asked, Err(Error::SnssaiNotSupported));
        let accept = open_accept(&mut phone, &log);
        let allowed: &[&str] = if is_answered { &["2"] } else { &["2", "3"] };
        assert_eq!(accept.allowed_slices, Some(slices(allowed)));
        assert_eq!(accept.refused_slices, expected);
    }
}

#[test]
fn a_silent_nssf_ends_the_registration() {
    let (mut network, mut phone) = network().secure();
    let asked = network.ask_for(&mut phone, &["2"]);
    let log = network.wait(FOREVER);
    let reject = RegistrationReject::new(GmmCause::ProtocolErrorUnspecified);
    assert_eq!(phone.open(log.nas()), Ok(reject.into()));
    // Too late.
    let log = network.select(&asked, Ok(selected(&["2"])));
    assert_eq!(log.reported, [Event::Ignored]);
    log.assert_silent();
}

/// Once the NSSF took slice 2 away, an update takes it from the phone too.
#[test]
fn an_update_takes_slices_that_went_away() {
    let (mut network, mut phone) = settled().secure();
    let asked = network.ask_for(&mut phone, &["2", "3"]);
    let log = network.select(&asked, Ok(selected(&["2", "3"])));
    open_accept(&mut phone, &log);
    network.uplink(protected(&mut phone, RegistrationComplete));

    let left = there(&[(1, &["1", "3"])]);
    let log = network.notify(left.clone());
    assert_eq!(log.reported, [Event::SlicesAvailable(left.clone())]);
    assert_eq!(network.notify(left).reported, [], "nothing new");

    let request = RegistrationRequest {
        requested_slices: Some(slices(&["2", "3"])),
        ..changed(&network, None)
    };
    network.leave();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["3"])));
    let expected = [refused("2", SliceRefusal::NotInArea)];
    assert_eq!(accept.refused_slices, expected);
}

/// Also if its next setup fails. If no gNB is left, there is nothing to say.
#[test]
fn the_slices_of_a_lost_gnb_are_gone() {
    let refused = setup(1, "001-01");
    let mut unreadable = ngap::Message::from(gnb()).encode().unwrap();
    // The type of the first element, which is the identity of the gNB.
    unreadable[8] = 0xff;
    let losses: [&dyn Fn(&mut Network) -> Log; 3] = [
        &|network| network.send(GNB, Sent::N2Lost),
        &|network| network.n2(refused.clone()),
        &|network| network.send(GNB, Sent::N2(unreadable.clone())),
    ];
    for lose in losses {
        let mut network = network();
        let mut gnb = gnb();
        gnb.tracking_areas[1].plmns[0].slices = slices(&["3"]);
        let log = network.n2(gnb);
        let both = there(&[(1, &["1", "2", "3"]), (2, &["2", "3"])]);
        assert_eq!(reported(&log).operation.supported, both);

        let log = lose(&mut network);
        assert_eq!(network.amf().gnb(GNB), None);
        let left = there(&[(1, &["1", "2", "3"]), (2, &["2"])]);
        assert_eq!(reported(&log).operation.supported, left);

        assert_eq!(lose(&mut network).nssf, [], "it is gone already");
        // There is none left now.
        deleted(&network.send(OTHER_GNB, Sent::N2Lost));
    }
}

#[test]
fn only_the_last_answer_about_all_areas_counts() {
    let mut network = network();
    let first = network.n2(setup(1, "999-70"));
    let second = network.n2(gnb());
    let (all, some) = (there(&[(1, &["1"])]), there(&[(1, &["3"])]));

    let log = answer(&mut network, &first, some.clone());
    assert_eq!((&log.nssf[..], &log.reported[..]), (&[][..], &[][..]));
    let subscribe = answer(&mut network, &second, all.clone());
    assert_eq!(subscribe.reported, [Event::SlicesAvailable(all.clone())]);
    let log = answer(&mut network, &second, some.clone());
    assert_eq!((&log.nssf[..], &log.reported[..]), (&[][..], &[][..]));

    let log = answer(&mut network, &subscribe, some.clone());
    assert_eq!(log.reported, [Event::SlicesAvailable(some)]);
    // A copy of the answer, which was on its way for longer.
    let log = answer(&mut network, &subscribe, all);
    assert_eq!(log.reported, []);
    network.wait(FOREVER).assert_silent();
}

/// The NSSF gets nothing that it would refuse again.
#[test]
fn a_refused_request_is_not_repeated() {
    let mut network = network();
    let first = network.n2(gnb());
    let refused = Err(Error::SnssaiNotSupported);
    let answer_to_report =
        nnssf::Message::UpdateAvailabilityResponse(reported(&first).respond(refused));
    let log = network.nssf_says(answer_to_report);
    assert_eq!(log.reported, [Event::Ignored]);
    log.assert_silent();
    network.wait(FOREVER).assert_silent();

    let first = network.n2(gnb());
    let next = answer(&mut network, &first, vec![]);
    let refused = Err(Error::MandatoryIeIncorrect);
    let log = network.nssf_says(nnssf::Message::SubscribeResponse(
        subscribed(&next).respond(refused),
    ));
    assert_eq!(log.reported, [Event::Ignored]);
    network.wait(FOREVER).assert_silent();
}

/// The gNB at [`GNB`] is the last one with slices that the AMF has.
fn alone() -> (Network, Log) {
    let mut network = network();
    network.send(OTHER_GNB, Sent::N2Lost);
    let log = network.n2(gnb());
    (network, log)
}

/// TS 29.531 §5.3.2.2, §5.3.2.3 and §5.3.2.6. The request or the answer is lost.
#[test]
fn repeats_what_the_nssf_does_not_answer() {
    let some = there(&[(1, &["1"])]);
    let (mut network, first) = alone();
    let again = network.wait(REPORT_TIMEOUT);
    assert_eq!(again.nssf, first.nssf);
    reported(&again);

    let first = answer(&mut network, &again, some.clone());
    let again = network.wait(REPORT_TIMEOUT);
    assert_eq!(again.nssf, first.nssf);
    subscribed(&again);
    answer(&mut network, &again, some);
    network.wait(FOREVER).assert_silent();

    let first = network.send(GNB, Sent::N2Lost);
    let again = network.wait(REPORT_TIMEOUT);
    assert_eq!(again.nssf, first.nssf);
    deleted(&again);
    answer(&mut network, &again, vec![]);
    network.wait(FOREVER).assert_silent();
}

/// TS 29.500 §5.2.8 limits how often a request is repeated.
#[test]
fn begins_again_later_if_the_nssf_stays_silent() {
    let (mut network, first) = alone();
    let log = network.wait(REPORT_TIMEOUT * 5);
    assert_eq!(log.nssf, [&first.nssf[..]; 4].concat());
    assert_eq!(log.reported, [Event::NssfSilent]);
    network
        .wait(REPORT_PAUSE.saturating_sub(Duration::from_millis(1)))
        .assert_silent();
    let next = network.wait(Duration::from_millis(1));
    let (old, new) = (reported(&first), reported(&next));
    assert_eq!(old.operation.supported, new.operation.supported);
    assert!(old.id < new.id);
    assert!(old.operation.originated < new.operation.originated);
    // It is repeated like the first one.
    assert_eq!(network.wait(REPORT_TIMEOUT).nssf, next.nssf);
}

/// TS 29.531 §5.3.2.6.
#[test]
fn deletes_its_report_when_the_last_gnb_is_gone() {
    let (mut network, _) = alone();
    // The report has no answer yet, so the NSSF may have it.
    deleted(&network.send(GNB, Sent::N2Lost));

    // A gNB that comes back meanwhile counts, and the deletion is not repeated.
    let log = network.n2(gnb());
    reported(&log);
    assert_eq!(network.wait(REPORT_TIMEOUT).nssf, log.nssf);

    // One without any slice of the AMF is as good as none.
    let mut useless = gnb();
    useless.tracking_areas.drain(..2);
    let log = network.n2(useless.clone());
    deleted(&log);
    answer(&mut network, &log, vec![]).assert_silent();
    // There is nothing more to delete.
    assert_eq!(network.n2(useless).nssf, []);
    // This is about a gNB that is gone.
    let log = network.notify(there(&[(1, &["1"])]));
    assert_eq!(log.reported, []);
}

/// TS 29.531 §6.2.6.2.10: a notice names its subscription. The AMF only hears of its new area with
/// the next one.
#[test]
fn a_notice_of_an_earlier_subscription_does_not_count() {
    let mut network = settled();
    let earlier = network.subscription;
    let (old, new) = (there(&[(1, &["1"])]), there(&[(1, &["1"]), (2, &["2"])]));

    let log = network.n2(gnb());
    let late = network.notify_with(3, earlier, old.clone());
    assert_eq!(late.reported, [], "before the answer to the report");
    let log = answer(&mut network, &log, new.clone());
    subscribed(&log);
    assert_eq!(log.reported, [Event::SlicesAvailable(new.clone())]);
    let late = network.notify_with(4, earlier, old.clone());
    assert_eq!(late.reported, [], "before the answer to the subscription");
    assert_eq!(network.wait(REPORT_TIMEOUT).nssf, log.nssf);
    answer(&mut network, &log, new.clone()).assert_silent();
    let late = network.notify_with(5, earlier, old);
    assert_eq!(late.reported, [], "after it");

    // The numbers of notices that do not count do not matter.
    let log = network.notify_with(3, network.subscription, vec![]);
    assert_eq!(log.reported, [Event::SlicesAvailable(vec![])]);
}

/// The answer is lost or slower.
#[test]
fn a_notice_answers_its_subscription() {
    let mut network = network();
    let (all, some) = (there(&[(1, &["1", "2"])]), there(&[(1, &["1"])]));
    let log = network.n2(gnb());
    let subscribe = answer(&mut network, &log, all.clone());
    let log = network.notify(some.clone());
    assert_eq!(log.reported, [Event::SlicesAvailable(some)]);
    assert_eq!(answer(&mut network, &subscribe, all).reported, []);
    network.wait(FOREVER).assert_silent();
}

#[test]
fn an_older_notice_does_not_replace_a_newer_one() {
    let mut network = settled();
    let subscription = network.subscription;
    let (new, old) = (there(&[(1, &["1"])]), there(&[(1, &["2"])]));
    let log = network.notify_with(6, subscription, new.clone());
    assert_eq!(log.reported, [Event::SlicesAvailable(new)]);
    let log = network.notify_with(5, subscription, old.clone());
    assert_eq!(log.reported, []);
    let log = network.notify_with(7, subscription, old.clone());
    assert_eq!(log.reported, [Event::SlicesAvailable(old)]);
}

#[test]
fn does_not_answer_what_only_an_nssf_can() {
    let mut network = network();
    let areas = vec![location(1).tai];
    let id = RequestId(1);
    let originated = Duration::ZERO;
    let operation = Subscribe { areas, originated };
    let log = network.nssf_says(nnssf::Message::Subscribe(Request { id, operation }));
    assert_eq!(log.reported, [Event::Ignored]);
    log.assert_silent();
}
