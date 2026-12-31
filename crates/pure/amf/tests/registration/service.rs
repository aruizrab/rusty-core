//! A registered phone that lost its connection asks for a service (TS 24.501 §5.6.1).

use std::collections::BTreeSet;

use rusty_core_amf::{Command, Event, Message as Sent};
use rusty_core_codec::{
    nas::{
        self, GmmCause, KeySet, SecurityContext, ServiceAccept, ServiceReject, ServiceRequest,
        ServiceType, Side,
    },
    ngap::{self, Cause, CauseNas, InitialUeMessage, UeNgapIds},
    sbi::nudm,
};
use rusty_core_crypto::{
    NasAlgorithm,
    key::{KAmf, KGnb},
};
use rusty_core_sim::Sim;
use rusty_core_types::PduSessionId;

use crate::{
    Amf,
    data_sessions::{FIRST, SECOND, open, releases, session},
    deregistration::OPERATOR,
    network::*,
    recovery::{age, offer_new_keys, protected},
};

fn set(numbers: &[u8]) -> BTreeSet<PduSessionId> {
    numbers.iter().copied().map(session).collect()
}

/// What the registered phone says that has these sessions.
pub(crate) fn wish(network: &Network, sessions: Option<&[u8]>) -> ServiceRequest {
    let guti = network.amf().registration(supi()).unwrap().guti;
    ServiceRequest {
        key_set: KeySet::native(0),
        kind: ServiceType::Signalling,
        identity: guti.s_tmsi(),
        uplink_data: None,
        sessions: sessions.map(set),
        container: None,
    }
}

const fn accept(sessions: Option<BTreeSet<PduSessionId>>) -> ServiceAccept {
    ServiceAccept {
        sessions,
        not_reactivated: None,
    }
}

/// What the phone reads in the message that came with the new keys of the gNB.
pub(crate) fn open_accept(phone: &mut SecurityContext, log: &Log) -> ServiceAccept {
    let Some(ngap::Message::InitialContextSetupRequest(setup)) = log.n2.last() else {
        panic!("unexpected {:?}", log.n2);
    };
    match phone.open(&setup.nas.as_ref().unwrap().0) {
        Ok(nas::Message::ServiceAccept(accept)) => accept,
        other => panic!("unexpected {other:?}"),
    }
}

/// Checks that the AMF refused the request and ended the connection.
fn assert_refused(log: &Log, network: &Network, answer: &nas::Message, cause: GmmCause) {
    let nas::Message::ServiceReject(reject) = answer else {
        panic!("unexpected {answer:?}");
    };
    assert_eq!(reject.cause, cause);
    let phone = network.id;
    let refused = Event::ServiceRefused { phone, cause };
    assert_eq!(log.reported.last(), Some(&refused));
    assert_eq!(log.release_cause(), Cause::Nas(CauseNas::NormalRelease));
}

#[test]
fn serves_a_registered_phone_that_lost_its_connection() {
    let (mut network, mut phone) = Network::registered();
    let registration = network.amf().registration(supi()).unwrap().clone();
    // Also more than once.
    for _ in 0..3 {
        let request = wish(&network, None);
        network.leave();
        assert_eq!(network.amf().connected_phones(), 0);
        let request = phone.protect_initial(request).unwrap();
        // The count of the request is what the key of the gNB depends on (TS 33.501 §A.9).
        let count = u32::from(request[6]);

        let log = network.connect_in(1, request);

        let id = network.id;
        let kind = ServiceType::Signalling;
        let events = [
            Event::ServiceRequested { phone: id, kind },
            Event::Recognized(id),
            Event::ServiceAccepted(id),
        ];
        assert_eq!(log.reported[1..], events);
        assert_eq!(open_accept(&mut phone, &log), accept(None));
        let [ngap::Message::InitialContextSetupRequest(setup)] = &log.n2[..] else {
            panic!("unexpected {:?}", log.n2);
        };
        assert_eq!(
            setup.key.as_bytes(),
            KGnb::derive(&k_amf(), count).as_bytes()
        );
        assert_eq!(setup.allowed_slices, registration.allowed_slices);
        // Nobody else has to know.
        assert_eq!((&log.ausf[..], &log.udm[..]), (&[][..], &[][..]));
        assert_eq!(network.amf().registration(supi()), Some(&registration));
        assert_eq!(network.amf().connected_phones(), 1);
    }
}

/// The phone stays registered, and only this attempt fails.
#[test]
fn the_gnb_can_fail_to_serve_the_phone() {
    let (mut network, mut phone) = Network::registered();
    let request = wish(&network, None);
    network.leave();
    for _ in 0..2 {
        let request = phone.protect_initial(request.clone()).unwrap();
        let log = network.connect_in(1, request);
        assert_eq!(open_accept(&mut phone, &log), accept(None));
        let cause = Some(Cause::Nas(CauseNas::Unspecified));
        let log = network.n2(ngap::InitialContextSetupFailure {
            amf_ue_id: network.id,
            ran_ue_id: network.ran_id(),
            cause,
            diagnostics: None,
        });
        let phone = network.id;
        assert_eq!(log.reported, [Event::ServiceFailed { phone, cause }]);
        log.release_cause();
        network.leave();
        assert_eq!(network.amf().registered_phones(), 1);
    }
}

/// It counts as registered until it is accepted or rejected, so it can still be served.
/// Its sessions ended when it started anew.
#[test]
fn a_phone_that_was_cut_off_while_it_registered_again_is_served() {
    let (mut network, mut phone) = Network::registered();
    open(&mut network, &mut phone, 5, FIRST);
    let request = wish(&network, Some(&[5]));
    let anew = returning(&network);
    let log = network.uplink(protected(&mut phone, anew));
    assert!(matches!(log.udm[..], [nudm::Message::RegisterAmf(_)]));
    network.disconnect();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    assert_eq!(open_accept(&mut phone, &log), accept(Some(set(&[]))));
}

/// TS 24.501 §5.6.1.4.1.
#[test]
fn agrees_with_the_phone_on_its_sessions() {
    for (of_phone, left, released) in [
        (None, None, vec![]),
        (Some(&[5, 6][..]), Some(&[5, 6][..]), vec![]),
        // The phone lost a session, and says that it has one which the AMF does not know.
        (Some(&[6, 7]), Some(&[6]), vec![FIRST]),
        (Some(&[]), Some(&[]), vec![FIRST, SECOND]),
    ] {
        let (mut network, mut phone) = Network::registered();
        open(&mut network, &mut phone, 5, FIRST);
        open(&mut network, &mut phone, 6, SECOND);
        let request = wish(&network, of_phone);
        network.leave();
        let log = network.connect_in(1, phone.protect_initial(request).unwrap());
        assert_eq!(open_accept(&mut phone, &log), accept(left.map(set)));
        assert_eq!(releases(&log.smf), (released, &[][..]));
    }
}

/// It cannot tell who that is, so the phone has to register from the start (§5.6.1.5).
#[test]
fn a_request_that_the_amf_cannot_check_changes_nothing() {
    let (mut network, mut phone) = Network::registered();
    open(&mut network, &mut phone, 5, FIRST);
    let genuine = wish(&network, Some(&[]));
    let guti = network.amf().registration(supi()).unwrap().guti;
    network.leave();
    let mut nobody = guti;
    nobody.tmsi.0 ^= 1;
    let nobody = ServiceRequest {
        identity: nobody.s_tmsi(),
        ..genuine.clone()
    };
    // The same number at an AMF with another pointer.
    let mut elsewhere = guti;
    elsewhere.guami = "999-70-010042".parse().unwrap();
    let elsewhere = ServiceRequest {
        identity: elsewhere.s_tmsi(),
        ..genuine.clone()
    };
    let other_keys = ServiceRequest {
        key_set: KeySet::native(1),
        ..genuine.clone()
    };
    let wrong_keys = KAmf::from_bytes([0; 32]);
    let mut stranger = SecurityContext::new(Side::Phone, &wrong_keys, NasAlgorithm::Aes);
    for octets in [
        encoded(genuine.clone()),
        stranger.protect_initial(genuine.clone()).unwrap(),
        phone.protect_initial(nobody).unwrap(),
        phone.protect_initial(elsewhere).unwrap(),
        phone.protect_initial(other_keys).unwrap(),
    ] {
        let log = network.connect_in(1, octets);
        let cause = GmmCause::UeIdentityCannotBeDerived;
        assert_refused(&log, &network, &log.plain(), cause);
        assert_eq!(log.smf, []);
        network.disconnect();
    }
    // The genuine phone is still served.
    let log = network.connect_in(1, phone.protect_initial(genuine).unwrap());
    assert_eq!(open_accept(&mut phone, &log), accept(Some(set(&[]))));
}

#[test]
fn a_phone_that_is_not_registered_any_more_has_to_register() {
    let (mut network, mut phone) = Network::registered();
    open(&mut network, &mut phone, 5, FIRST);
    let request = wish(&network, Some(&[5]));
    network.leave();
    let cause = GmmCause::ServicesNotAllowed;
    let supi = supi();
    let command = Command::Deregister { supi, cause };
    network.send(OPERATOR, Sent::Command(command));

    let log = network.connect_in(1, phone.protect_initial(request).unwrap());

    let answer = phone.open(log.nas()).unwrap();
    let cause = GmmCause::ImplicitlyDeregistered;
    assert_refused(&log, &network, &answer, cause);
    let nothing_left = ServiceReject {
        cause,
        sessions: Some(set(&[])),
        wait: None,
    };
    assert_eq!(answer, nothing_left.into());
    network.assert_released();
}

/// The AMF says what is wrong (§5.6.1.8).
#[test]
fn refuses_a_request_that_it_cannot_read() {
    let mut network = Network::new();
    let log = network.connect_in(1, vec![0x7E, 0, 0x4C, 0]);
    let cause = GmmCause::InvalidMandatoryInformation;
    assert_refused(&log, &network, &log.plain(), cause);
}

/// The AMF did not notice that the phone lost its connection.
#[test]
fn the_new_connection_replaces_the_old_one() {
    let (mut network, mut phone) = Network::registered();
    let old = network.id;
    let request = wish(&network, None);
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let Some(ngap::Message::UeContextReleaseCommand(command)) = log.n2.first() else {
        panic!("unexpected {:?}", log.n2);
    };
    let ran = RAN_ID;
    assert_eq!(command.ue_ids, UeNgapIds::Pair { amf: old, ran });
    assert_eq!(open_accept(&mut phone, &log), accept(None));
    let new = std::mem::replace(&mut network.id, old);
    network.disconnect();
    network.id = new;
    assert!(network.amf().registration(supi()).is_some());
    assert_eq!(network.amf().connected_phones(), 1);
}

/// The second message of a gNB with the same number, as a copy or because it gave it again.
#[test]
fn a_copy_of_the_first_message_changes_nothing() {
    let (mut network, mut phone) = Network::registered();
    let first = wish(&network, None);
    network.leave();
    let first = phone.protect_initial(first).unwrap();
    let log = network.connect_in(1, first.clone());
    assert_eq!(open_accept(&mut phone, &log), accept(None));
    let (id, ran_ue_id) = (network.id, network.ran_id());
    let again = |nas| InitialUeMessage {
        ran_ue_id,
        ..first_message(1, nas)
    };

    let log = network.n2(again(first));
    assert_eq!(log.reported, [Event::UnexpectedNas(id)]);
    assert_eq!(log.n2, []);
    assert_eq!(network.amf().connected_phones(), 1);

    // The phone really connects again.
    let request = wish(&network, None);
    let log = network.n2(again(phone.protect_initial(request).unwrap()));
    let is_new =
        |event: &Event| matches!(event, Event::PhoneConnected { phone, .. } if *phone != id);
    assert!(log.reported.iter().any(is_new), "{:?}", log.reported);
    assert_eq!(open_accept(&mut phone, &log), accept(None));
    assert_eq!(network.amf().connected_phones(), 1);
}

#[test]
fn a_connected_phone_can_ask_too() {
    let (mut network, mut phone) = Network::registered();
    open(&mut network, &mut phone, 5, FIRST);
    let request = wish(&network, Some(&[]));
    let log = network.uplink(protected(&mut phone, request));
    let answer = phone.open(log.nas()).unwrap();
    assert_eq!(answer, accept(Some(set(&[]))).into());
    assert_eq!(log.n2.len(), 1);
    assert_eq!(releases(&log.smf), (vec![FIRST], &[][..]));

    // Not before it said that it knows of its registration.
    let (mut other, mut phone) = Network::secured();
    let log = other.finish(&mut phone, nas::SecurityModeComplete::default());
    crate::network::open_accept(&mut phone, &log);
    let log = other.uplink(protected(&mut phone, wish(&network, None)));
    log.assert_silent();
    assert_eq!(log.reported, [Event::UnexpectedNas(other.id)]);
}

/// The new connection counts on, so it can need new keys right away.
#[test]
fn a_phone_that_comes_back_can_get_new_keys() {
    let (mut network, mut phone) = Network::registered();
    age(&mut network, &mut phone, (1 << 24) - 1000);
    let request = wish(&network, None);
    network.leave();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    assert_eq!(open_accept(&mut phone, &log), accept(None));
    offer_new_keys(&mut network, &mut phone, &log);
}

#[test]
fn a_saved_amf_still_serves_the_phone() {
    let (mut network, mut phone) = Network::registered();
    let request = wish(&network, None);
    network.leave();
    let saved = serde_json::to_string(&network.sim).unwrap();
    let restored: Sim<Amf> = serde_json::from_str(&saved).unwrap();
    assert_eq!(restored.node(AMF).unwrap(), network.amf());
    network.sim = restored;
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    assert_eq!(open_accept(&mut phone, &log), accept(None));
}
