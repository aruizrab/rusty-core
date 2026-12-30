//! A phone whose contract leaves out areas (TS 23.501 §5.3.4.1): it is registered there, and gets no
//! service.

use rusty_core_amf::{Event, Message as Sent};
use rusty_core_codec::{
    nas::{
        self, DlNasTransport, GmmCause, RegistrationComplete, RequestType, SecurityContext,
        ServiceAccept, ServiceReject, ServiceType, UlNasTransport,
    },
    ngap::{self, Cause, CauseRadioNetwork, MobilityRestrictions, NasPdu, Transfer},
    sbi::{
        namf::{Error, Transferred},
        nsmf::{SmContextRef, ToGnb},
    },
};
use rusty_core_types::ServiceArea;

use crate::{
    data_sessions::{
        FIRST, later, open, read, releases, say, session, transfer, transferred, update, wish,
    },
    deregistration, handover,
    network::*,
    paging::packets_wait,
    recovery::protected,
    service,
    update::changed,
};

/// A network in which both areas have the slice 1, and that serves the phone not in area 2.
fn network() -> Network {
    let mut network = Network::new();
    for (gnb, number) in [(GNB, 1), (OTHER_GNB, 2)] {
        let mut setup = setup(number, "999-70");
        setup.tracking_areas[1].plmns[0].slices = slices(&["1", "2", "3"]);
        network.n2_from(gnb, setup);
    }
    network.service_area = Some(ServiceArea::NotIn(vec![location(2).tai]));
    network
}

fn restrictions() -> MobilityRestrictions {
    let area = ServiceArea::NotIn(vec![location(2).tai]);
    MobilityRestrictions::new(location(1).tai.plmn, &area)
}

/// A phone that has opened the sessions 5 and 6 where it is served.
fn served() -> (Network, SecurityContext) {
    let (mut network, mut phone) = network().register();
    for (number, context) in [(5, 1), (6, 2)] {
        open(&mut network, &mut phone, number, SmContextRef(context));
    }
    (network, phone)
}

/// The same after it came to the other area and said so there. It is connected.
fn left_out() -> (Network, SecurityContext) {
    let (mut network, mut phone) = served();
    let request = changed(&network, None);
    network.disconnect();
    let log = network.connect_in(2, phone.protect_initial(request).unwrap());
    let accept = open_accept(&mut phone, &log);
    assert_eq!(
        accept.service_area.as_deref(),
        network.service_area.as_ref()
    );
    let done = network.uplink(protected(&mut phone, RegistrationComplete));
    // Nobody had called it.
    let mut reported = log.reported.iter().chain(&done.reported);
    assert!(!reported.any(|event| matches!(event, Event::TransferRefused(_))));
    (network, phone)
}

/// What the phone says for this reason, in a first message or with a connection.
fn ask(network: &Network, kind: ServiceType) -> nas::ServiceRequest {
    nas::ServiceRequest {
        kind,
        uplink_data: (kind == ServiceType::Data).then(|| [session(5)].into()),
        ..service::wish(network, None)
    }
}

fn assert_refused(phone: &mut SecurityContext, log: &Log) {
    let answer = phone.open(log.nas()).unwrap();
    let nas::Message::ServiceReject(ServiceReject { cause, .. }) = answer else {
        panic!("unexpected {answer:?}");
    };
    assert_eq!(cause, GmmCause::RestrictedServiceArea);
    assert_eq!(log.smf, []);
}

#[test]
fn the_phone_and_its_gnb_learn_where_it_is_served() {
    for area in [None, network().service_area] {
        let mut network = network();
        network.service_area.clone_from(&area);
        let (mut network, mut phone) = network.secure();
        let log = network.finish(&mut phone, nas::SecurityModeComplete::default());
        let [ngap::Message::InitialContextSetupRequest(setup)] = &log.n2[..] else {
            panic!("unexpected {:?}", log.n2);
        };
        let told = area.is_some().then(restrictions);
        assert_eq!(setup.restrictions.as_deref(), told.as_ref());
        let accept = open_accept(&mut phone, &log);
        assert_eq!(accept.service_area.as_deref(), area.as_ref());
    }
}

/// Also the next gNB, and the old one after an update of a phone with a connection.
#[test]
fn every_gnb_learns_it() {
    let (mut network, mut phone) = served();
    let request = changed(&network, None);
    let log = network.uplink(protected(&mut phone, request));
    let [ngap::Message::DownlinkNasTransport(accept)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(accept.restrictions.as_deref(), Some(&restrictions()));
    phone.open(&accept.nas.0).unwrap();
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    assert!(
        log.reported
            .iter()
            .any(|event| matches!(event, Event::Registered { .. }))
    );

    // A phone that arrives from another gNB brings the rule there.
    let request = handover::prepare_to(&mut network, 1);
    assert_eq!(request.restrictions.as_deref(), Some(&restrictions()));
}

/// Also if the phone lost its connection, or has one. It stays registered (TS 24.501 §5.6.1.5).
#[test]
fn the_phone_gets_no_service_that_it_asks_for() {
    for kind in [ServiceType::Signalling, ServiceType::Data] {
        let (mut network, mut phone) = left_out();
        let request = ask(&network, kind);
        let log = network.uplink(protected(&mut phone, request));
        assert_refused(&mut phone, &log);
        assert!(network.amf().is_registered(supi()));

        let (mut network, mut phone) = left_out();
        let request = ask(&network, kind);
        network.disconnect();
        let log = network.connect_in(2, phone.protect_initial(request).unwrap());
        assert_refused(&mut phone, &log);
        assert!(network.amf().is_registered(supi()));

        // Where it is served, it gets the service.
        let (mut network, mut phone) = served();
        let request = ask(&network, kind);
        network.disconnect();
        let log = network.connect_in(1, phone.protect_initial(request).unwrap());
        assert_eq!(log.smf.len(), usize::from(kind == ServiceType::Data));
        if kind == ServiceType::Signalling {
            service::open_accept(&mut phone, &log);
        }
    }
}

/// A call reaches a phone that is somewhere else since, but nothing comes of the data for which it was
/// called.
#[test]
fn a_called_phone_gets_no_user_plane() {
    let (mut network, mut phone) = served();
    let request = ask(&network, ServiceType::MobileTerminated);
    network.disconnect();
    let log = packets_wait(&mut network, 5);
    assert_eq!(log.smf, transferred(Ok(Transferred::Attempting)));

    let log = network.connect_in(2, phone.protect_initial(request).unwrap());
    let answer = service::open_accept(&mut phone, &log);
    assert_eq!(answer, ServiceAccept::default());
    let refused = Event::TransferRefused(Error::UeInNonAllowedArea);
    assert!(log.reported.contains(&refused), "{:?}", log.reported);
    // Its SMF learns that nothing came of it.
    let failure = |sent: &Sent| matches!(sent, Sent::Namf(_));
    assert_eq!(log.smf.iter().filter(|sent| failure(sent)).count(), 1);
    assert_eq!(log.smf.len(), 1);
}

/// The same with an update of its registration.
#[test]
fn a_called_phone_that_updates_gets_no_user_plane() {
    let (mut network, mut phone) = served();
    let request = changed(&network, None);
    network.disconnect();
    packets_wait(&mut network, 5);
    let log = network.connect_in(2, phone.protect_initial(request).unwrap());
    open_accept(&mut phone, &log);
    let done = network.uplink(protected(&mut phone, RegistrationComplete));
    let all: Vec<_> = log.smf.into_iter().chain(done.smf).collect();
    assert!(matches!(all[..], [Sent::Namf(_)]), "{all:?}");
}

/// An answer to a call that comes when the phone has a connection again is none for itself either.
#[test]
fn a_late_answer_to_a_call_is_accepted() {
    let (mut network, mut phone) = left_out();
    let request = ask(&network, ServiceType::MobileTerminated);
    let log = network.uplink(protected(&mut phone, request));
    let accept = ServiceAccept::default().into();
    assert_eq!(phone.open(log.nas()), Ok(accept));
}

/// Nor if it says that it has something to send, which it should not (TS 24.501 §5.3.5.2).
#[test]
fn a_called_phone_cannot_send_either() {
    let (mut network, mut phone) = served();
    let request = nas::ServiceRequest {
        uplink_data: Some([session(5)].into()),
        ..ask(&network, ServiceType::MobileTerminated)
    };
    network.disconnect();
    packets_wait(&mut network, 6);
    let log = network.connect_in(2, phone.protect_initial(request).unwrap());
    service::open_accept(&mut phone, &log);
    assert!(matches!(log.smf[..], [Sent::Namf(_)]), "{:?}", log.smf);
}

/// The phone gets back what it wants of a session, but may say what is no request (TS 24.501
/// §5.4.5.2.5 a) 15).
#[test]
fn what_a_phone_wants_of_a_session_comes_back() {
    for request in [
        RequestType::Initial,
        RequestType::Existing,
        RequestType::Modification,
    ] {
        for number in [5, 7] {
            let (mut network, mut phone) = left_out();
            let message = UlNasTransport {
                request: Some(request),
                ..wish(number)
            };
            let log = say(&mut network, &mut phone, message.clone());
            let expected = DlNasTransport {
                session: message.session,
                payload: message.payload,
                cause: Some(GmmCause::RestrictedServiceArea),
                back_off: None,
            };
            assert_eq!(read(&mut phone, &NasPdu(log.nas().to_vec())), expected);
            // The gNB knows the rule already.
            let is_repeated = |message: &ngap::Message| match message {
                ngap::Message::DownlinkNasTransport(sent) => sent.restrictions.is_some(),
                _ => false,
            };
            assert!(!log.n2.iter().any(is_repeated));
            // A session with the number of a new one is gone in any case (TS 24.501 §5.4.5.2.5 a) 12).
            let (ended, others) = releases(&log.smf);
            let is_new = request == RequestType::Initial && number == 5;
            assert_eq!((ended.len(), others), (usize::from(is_new), &[][..]));
            let event = Event::NotServedHere {
                phone: network.id,
                session: session(number),
            };
            assert_eq!(log.reported.last(), Some(&event));
        }
    }
    let (mut network, mut phone) = left_out();
    let log = say(&mut network, &mut phone, later(5, 0xD1));
    assert_eq!(update(&log.smf).operation.context, FIRST);
}

/// An SMF cannot start anything there (TS 23.502 §4.2.3.3), but change and end what there is.
#[test]
fn an_smf_can_only_change_and_end_sessions() {
    let (mut network, _) = left_out();
    let error = Error::UeInNonAllowedArea;
    let log = transfer(&mut network, SMF, 5, ToGnb::SetUp(Transfer(vec![1])));
    assert_eq!(log.smf, transferred(Err(error)));
    assert_eq!(log.reported, [Event::TransferRefused(error)]);
    assert_eq!(log.n2, []);
    for command in [ToGnb::Modify, ToGnb::Release] {
        let log = transfer(&mut network, SMF, 5, command(Transfer(vec![1])));
        assert_eq!(log.smf, transferred(Ok(Transferred::Initiated)));
        assert_eq!(log.n2.len(), 1);
    }
}

/// An SMF learns it also if the phone is not even called.
#[test]
fn a_phone_that_is_idle_there_is_called_only_for_messages() {
    let (mut network, _) = left_out();
    network.disconnect();
    let log = transfer(&mut network, SMF, 5, ToGnb::SetUp(Transfer(vec![1])));
    assert_eq!(log.smf, transferred(Err(Error::UeInNonAllowedArea)));
    assert_eq!(log.n2, []);
}

/// A gNB that does not know the rule asks for it. The phone stays where it is.
#[test]
fn the_amf_arranges_no_handover_there() {
    let (mut network, _) = handover::with_sessions_in(network());
    let log = network.n2(handover::required(&network));
    let cause = Cause::RadioNetwork(CauseRadioNetwork::HoTargetNotAllowed);
    handover::assert_refused(&log, &network, cause);
    assert_eq!(log.smf, []);
    // The same gNB has another area.
    handover::commanded_to(&mut network, 1);
}

/// The phone can still arrive in another area of its new gNB than the old one said. What waited until
/// then sets nothing up.
#[test]
fn nothing_is_set_up_after_a_handover() {
    let is_set_up = |log: &Log| {
        let sets_up =
            |message| matches!(message, &ngap::Message::PduSessionResourceSetupRequest(_));
        log.n2.iter().any(sets_up)
    };
    // The SMF has data for the phone.
    let (mut network, _) = handover::with_sessions_in(network());
    let id = handover::commanded_to(&mut network, 1);
    let log = transfer(&mut network, SMF, 5, ToGnb::SetUp(Transfer(vec![1])));
    log.assert_silent();
    let log = network.n2_from(OTHER_GNB, handover::arrived(id));
    assert!(!is_set_up(&log));
    let refused = transferred(Err(Error::UeInNonAllowedArea));
    let answers = log.smf.iter().filter(|sent| matches!(sent, Sent::Namf(_)));
    assert!(answers.eq(&refused));
}

/// Once the phone is gone, or its contract says nothing any more, there is no rule.
#[test]
fn a_new_registration_brings_the_newest_rule() {
    let (mut network, _) = left_out();
    network.service_area = None;
    network.disconnect();
    let asked = network.connect_in(2, encoded(request()));
    let log = network.authenticate(&asked);
    let mut phone = phone(rusty_core_crypto::NasAlgorithm::Aes);
    phone.open(log.nas()).unwrap();
    let log = network.finish(&mut phone, nas::SecurityModeComplete::default());
    let accept = log.n2.iter().find_map(|message| match message {
        ngap::Message::InitialContextSetupRequest(setup) => Some(setup),
        _ => None,
    });
    assert_eq!(accept.unwrap().restrictions, None);
}

#[test]
fn the_amf_forgets_the_rule_of_a_phone_that_leaves() {
    let knows = |network: &Network| {
        let saved = serde_json::to_value(network.amf()).unwrap();
        !saved["service_areas"].as_object().unwrap().is_empty()
    };
    let (mut network, mut phone) = left_out();
    assert!(knows(&network));
    let request = deregistration::wish(&network, true);
    network.uplink(protected(&mut phone, request));
    assert!(!network.amf().is_registered(supi()));
    assert!(!knows(&network));
}
