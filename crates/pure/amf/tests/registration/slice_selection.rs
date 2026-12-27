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
            self, AreaSlices, Error, Notify, SelectSlices, SelectedSlices, Subscribe,
            UpdateAvailability,
        },
    },
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_types::AmfSet;

use crate::{network::*, recovery::protected, update::changed};

/// Longer than the AMF waits for another function.
const FOREVER: Duration = Duration::from_secs(120);

pub(crate) fn network() -> Network {
    Network::with_nssf(NasAlgorithm::Aes, None, Some(NSSF))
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
        let operation = Notify { authorized };
        let id = RequestId(3);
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
pub(crate) fn reported(log: &Log) -> (&Request<UpdateAvailability>, &Request<Subscribe>) {
    match &log.nssf[..] {
        [
            nnssf::Message::UpdateAvailability(update),
            nnssf::Message::Subscribe(subscribe),
        ] => (update, subscribe),
        other => panic!("unexpected {other:?}"),
    }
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
    let (update, subscribe) = reported(&log);
    assert_eq!(update.operation.amf_set, own_set());
    // The other gNB has the first two areas too.
    let everywhere = there(&[(1, &["1", "2", "3"]), (2, &["2"])]);
    assert_eq!(update.operation.supported, everywhere);
    let areas = [location(1).tai, location(2).tai];
    assert_eq!(subscribe.operation.areas, areas);
    assert_ne!(update.id, subscribe.id);

    let log = Network::new().n2(gnb());
    assert_eq!(log.nssf, [], "without an NSSF");

    // There is nothing to say about gNBs whose slices the AMF does not have.
    let mut useless = gnb();
    useless.tracking_areas.drain(..2);
    network.n2_from(OTHER_GNB, useless.clone());
    assert_eq!(network.n2(useless).nssf, []);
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
        let (mut network, mut phone) = network().secure();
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
        let (mut network, mut phone) = network().secure();
        let asked = network.ask_for(&mut phone, requested);
        let log = network.select(&asked, Err(error));
        let reject = RegistrationReject {
            cause,
            refused_slices: refused_slices.to_vec(),
        };
        assert_eq!(phone.open(log.nas()), Ok(reject.into()));
        assert_eq!(log.failure(), Failure::Rejected(cause));
        network.assert_released();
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
    let (mut network, mut phone) = network().secure();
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
        assert_eq!(reported(&log).0.operation.supported, both);

        let log = lose(&mut network);
        assert_eq!(network.amf().gnb(GNB), None);
        let (update, subscribe) = reported(&log);
        let left = there(&[(1, &["1", "2", "3"]), (2, &["2"])]);
        assert_eq!(update.operation.supported, left);
        assert_eq!(subscribe.operation.areas.len(), 2);

        assert_eq!(lose(&mut network).nssf, [], "it is gone already");
        network.send(OTHER_GNB, Sent::N2Lost).assert_silent();
    }
}

#[test]
fn only_the_last_answer_about_all_areas_counts() {
    let mut network = network();
    let first = network.n2(setup(1, "999-70"));
    let second = network.n2(gnb());
    let ((old_update, old_subscribe), (update, subscribe)) = (reported(&first), reported(&second));
    let (all, some) = (there(&[(1, &["1"])]), there(&[(1, &["3"])]));

    let late = nnssf::Message::UpdateAvailabilityResponse(old_update.respond(Ok(all.clone())));
    assert_eq!(network.nssf_says(late).reported, []);
    let late = nnssf::Message::SubscribeResponse(old_subscribe.respond(Ok(all.clone())));
    assert_eq!(network.nssf_says(late).reported, []);

    let answer = nnssf::Message::UpdateAvailabilityResponse(update.respond(Ok(all.clone())));
    let expected = [Event::SlicesAvailable(all)];
    assert_eq!(network.nssf_says(answer).reported, expected);
    let answer = nnssf::Message::SubscribeResponse(subscribe.respond(Ok(some.clone())));
    let expected = [Event::SlicesAvailable(some)];
    assert_eq!(network.nssf_says(answer).reported, expected);
    let refusal = Err(Error::MandatoryIeIncorrect);
    let answer = nnssf::Message::SubscribeResponse(subscribe.respond(refusal));
    assert_eq!(network.nssf_says(answer).reported, [Event::Ignored]);
}

#[test]
fn does_not_answer_what_only_an_nssf_can() {
    let mut network = network();
    let areas = vec![location(1).tai];
    let id = RequestId(1);
    let operation = Subscribe { areas };
    let log = network.nssf_says(nnssf::Message::Subscribe(Request { id, operation }));
    assert_eq!(log.reported, [Event::Ignored]);
    log.assert_silent();
}
