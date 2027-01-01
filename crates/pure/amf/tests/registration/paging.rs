//! Calls to a phone without a connection (TS 23.502 §4.2.3.3, TS 24.501 §5.6.2).

use std::time::Duration;

use rusty_core_amf::{Event, Message as Sent};
use rusty_core_codec::{
    nas::{self, RegistrationComplete, ServiceAccept, ServiceType},
    ngap::{self, Paging, PagingAreas, PagingIdentity, Transfer},
    sbi::{
        RecoveryTime, Request, Response,
        namf::{self, N1N2MessageTransfer, NotifyTransferFailure, Transferred},
        nsmf::{SmContextRef, ToGnb},
    },
};
use rusty_core_types::STmsi;

use crate::{
    data_sessions::{
        FIRST, SECOND, activated, activations, answer_update, assert_set_up_again, session,
        transferred, wants_to_send, with_sessions,
    },
    network::*,
    recovery::protected,
    service,
    slice_changes::to_release,
    update::changed,
};

const T3513: Duration = Duration::from_secs(4);

/// Packets wait in one of the first two sessions.
pub(crate) fn packets_wait(network: &mut Network, number: u8) -> Log {
    let notify = if number == 5 { FIRST } else { SECOND };
    let operation = N1N2MessageTransfer {
        supi: supi(),
        session: session(number),
        context: CURRENT,
        slice: "1".parse().unwrap(),
        nas: None,
        gnb: Some(ToGnb::SetUp(Transfer(vec![number]))),
        skip_if_idle: false,
        notify: Some(notify),
        recovery_time: RecoveryTime::ZERO,
    };
    network.transfer(SMF, operation)
}

/// Both gNBs of the tracking area have to call the phone.
fn assert_paged(log: &Log, identity: STmsi, attempt: u8) {
    let page = ngap::Message::from(Paging {
        identity: PagingIdentity(identity),
        drx: None,
        tracking_areas: PagingAreas(vec!["999-70-000001".parse().unwrap()]),
    });
    assert_eq!(log.n2, [page.clone(), page]);
    let supi = supi();
    assert_eq!(log.reported, [Event::Paged { supi, attempt }]);
}

/// The SMFs that hear that the phone did not answer.
fn failures(log: &Log) -> Vec<Sent> {
    let mut sent = log.smf.clone();
    sent.retain(|sent| matches!(sent, Sent::Namf(_)));
    sent
}

#[test]
fn a_phone_answers_and_gets_its_user_plane() {
    let (mut network, mut phone) = with_sessions();
    let request = nas::ServiceRequest {
        kind: ServiceType::MobileTerminated,
        ..service::wish(&network, None)
    };
    let identity = request.identity;
    network.disconnect();
    let log = packets_wait(&mut network, 5);
    assert_eq!(log.smf, transferred(Ok(Transferred::Attempting)));
    assert_paged(&log, identity, 1);
    // The phone is called for one thing at a time.
    let log = packets_wait(&mut network, 6);
    assert_eq!(log.smf, transferred(Err(namf::Error::AlreadyPaging)));
    assert_eq!(log.n2, []);

    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let asked = activations(&log.smf);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].operation.context, FIRST);
    let log = answer_update(&mut network, &asked[0], Ok(activated(5)));
    let [set_up, ngap::Message::DownlinkNasTransport(answer)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_set_up_again(set_up, 5);
    // The phone did not ask for a user plane, so nothing says that one is missing.
    let accept = phone.open(&answer.nas.0).unwrap();
    assert_eq!(accept, ServiceAccept::default().into());
    // Nobody calls it any more, and what comes now goes to the gNB (TS 23.502 §4.2.3.3, step 4a).
    let log = network.wait(T3513 * 4);
    assert_eq!((&log.n2[..], failures(&log)), (&[][..], vec![]));
    let log = packets_wait(&mut network, 6);
    assert_eq!(log.smf, transferred(Ok(Transferred::Initiated)));
    assert_set_up_again(&log.n2[0], 6);
}

/// The phone comes back by itself just when packets wait for it, so the SMF hears of both and says
/// twice what the gNB needs. The gNB must not let go of the session in between, or it loses what the
/// phone sends at once.
#[test]
fn a_user_plane_that_two_sides_want_is_set_up_once() {
    // What the SMF says the second time, and after how many seconds.
    for (second, after, is_same) in [(5, 0, true), (7, 0, false), (5, 5, false)] {
        let (mut network, mut phone) = with_sessions();
        let request = wants_to_send(&network);
        network.disconnect();
        let log = network.connect_in(1, phone.protect_initial(request).unwrap());
        let asked = activations(&log.smf);
        let log = packets_wait(&mut network, 5);
        assert_eq!(log.smf, transferred(Ok(Transferred::Initiated)));
        assert_set_up_again(&log.n2[0], 5);
        // The answer is late.
        network.smfs.are_silent = true;
        network.wait(Duration::from_secs(after));
        let log = answer_update(&mut network, &asked[0], Ok(activated(second)));
        assert_eq!(log.n2.is_empty(), is_same, "{:?}", log.n2);
        // The other way round.
        if is_same {
            answer_update(&mut network, &asked[1], Ok(activated(6)));
            let log = packets_wait(&mut network, 6);
            assert_eq!(log.smf, transferred(Ok(Transferred::Initiated)));
            assert_eq!(log.n2, []);
        }
    }
}

#[test]
fn a_phone_that_does_not_answer_is_given_up() {
    let (mut network, _) = with_sessions();
    let identity = service::wish(&network, None).identity;
    network.disconnect();
    for _ in 0..2 {
        assert_paged(&packets_wait(&mut network, 5), identity, 1);
        assert_paged(&network.wait(T3513), identity, 2);
        assert_paged(&network.wait(T3513), identity, 3);
        let log = network.wait(T3513);
        assert_eq!(log.n2, []);
        assert_eq!(log.reported, [Event::NotReached(supi())]);
        let [Sent::Namf(namf::Message::NotifyTransferFailure(Request { id, operation }))] =
            &log.smf[..]
        else {
            panic!("unexpected {:?}", log.smf);
        };
        assert_eq!(*operation, NotifyTransferFailure { context: FIRST });
        let response = Response {
            overload: None,
            id: *id,
            result: Ok(()),
        };
        let response = namf::Message::NotifyTransferFailureResponse(response);
        let log = network.send(SMF, Sent::Namf(response));
        log.assert_silent();
        assert_eq!(log.reported, []);
        network.wait(T3513 * 4).assert_silent();
    }
}

/// Its sessions are gone, so nothing waits for it.
#[test]
fn a_phone_that_registers_anew_is_not_called_any_more() {
    let (mut network, mut phone) = with_sessions();
    let request = returning(&network);
    network.disconnect();
    packets_wait(&mut network, 5);
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let log = network.answer_registration(&log, Ok(()));
    network.answer_access_data(&log);
    let log = network.wait(T3513);
    assert!(!(log.reported.iter()).any(|event| matches!(event, Event::Paged { .. })));
    assert_eq!(failures(&log), []);
}

/// An update of the registration is an answer as well (TS 24.501 §5.6.2.2.1). The packets go on
/// waiting until the phone has its user plane.
#[test]
fn a_phone_can_answer_with_an_update_of_its_registration() {
    let (mut network, mut phone) = with_sessions();
    let request = changed(&network, None);
    let update = phone.protect_initial(request.clone()).unwrap();
    network.disconnect();
    packets_wait(&mut network, 5);
    let log = network.connect_in(1, update);
    assert_eq!(log.smf, []);
    let accept = open_accept(&mut phone, &log);

    // It loses its connection before it has its new identity, so both identities are called.
    let log = network.disconnect();
    assert_eq!(failures(&log), []);
    let pages = |log: &Log| {
        let is_page = |message: &&ngap::Message| matches!(message, ngap::Message::Paging(_));
        log.n2.iter().filter(is_page).count()
    };
    assert_eq!(pages(&log), 4);

    let request = nas::RegistrationRequest {
        identity: nas::MobileIdentity::Guti(accept.guti.unwrap()),
        ..request
    };
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    open_accept(&mut phone, &log);
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    let asked = activations(&log.smf);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].operation.context, FIRST);
    let log = answer_update(&mut network, &asked[0], Ok(activated(5)));
    // It did not ask for a service, so it gets no answer.
    assert_eq!(log.n2.len(), 1);
    assert_set_up_again(&log.n2[0], 5);
    let log = network.wait(T3513 * 4);
    assert_eq!((pages(&log), failures(&log)), (0, vec![]));
}

/// The gNB there has only another slice (TS 23.501 §5.15.5.2.2), and there is no NSSF. A session
/// that ends gets no user plane.
#[test]
fn an_update_elsewhere_ends_the_sessions_that_the_gnb_cannot_have() {
    let (mut network, mut phone) = with_sessions();
    let update = phone.protect_initial(changed(&network, None)).unwrap();
    network.disconnect();
    packets_wait(&mut network, 5);
    let log = network.connect_in(2, update);
    assert_eq!(log.smf, []);
    open_accept(&mut phone, &log);
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    assert_eq!(to_release(&log.smf), [FIRST, SECOND, SmContextRef(3)]);
}
