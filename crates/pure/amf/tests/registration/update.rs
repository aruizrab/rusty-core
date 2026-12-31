//! A registered phone updates its registration (TS 24.501 §5.5.1.3).

use std::collections::BTreeSet;

use rusty_core_codec::{
    nas::{
        self, GmmCause, NasContainer, RefusedSlice, RegistrationAccept, RegistrationComplete,
        RegistrationKind, RegistrationReject, RegistrationRequest, SecurityContext, SliceRefusal,
        UeSecurityCapability,
    },
    ngap::{self, Transfer},
    sbi::{
        namf,
        nsmf::{ToGnb, Updated},
    },
};
use rusty_core_types::PduSessionId;

use crate::{
    data_sessions::{
        FIRST, SECOND, answer, answer_update, later, releases, say, session, transfer, transferred,
        update, with_sessions,
    },
    network::*,
    recovery::{PHONE_TIMEOUT, protected},
};

fn set(numbers: &[u8]) -> BTreeSet<PduSessionId> {
    numbers.iter().copied().map(session).collect()
}

/// What the phone says that has these sessions.
pub(crate) fn changed(
    network: &Network,
    sessions: Option<BTreeSet<PduSessionId>>,
) -> RegistrationRequest {
    RegistrationRequest {
        kind: RegistrationKind::MobilityUpdate,
        requested_slices: None,
        sessions,
        ..returning(network)
    }
}

/// The accept that a connected phone got.
pub(crate) fn accept(phone: &mut SecurityContext, log: &Log) -> RegistrationAccept {
    match answer(phone, log) {
        nas::Message::RegistrationAccept(accept) => accept,
        other => panic!("unexpected {other:?}"),
    }
}

/// The phone has dropped the session 6. Nobody but its SMF has to know.
#[test]
fn ends_the_sessions_that_the_phone_does_not_have() {
    for is_connected in [true, false] {
        let (mut network, mut phone) = with_sessions();
        let before = network.amf().registration(supi()).unwrap().clone();
        let request = changed(&network, Some(set(&[5, 7])));
        let (log, accept) = if is_connected {
            let log = network.uplink(protected(&mut phone, request));
            let accept = accept(&mut phone, &log);
            (log, accept)
        } else {
            network.leave();
            let log = network.connect_in(1, phone.protect_initial(request).unwrap());
            let accept = open_accept(&mut phone, &log);
            (log, accept)
        };
        let (ended, others) = releases(&log.smf);
        assert_eq!((ended, others), (vec![SECOND], &[][..]));
        assert_eq!((&log.ausf[..], &log.udm[..]), (&[][..], &[][..]));
        assert_eq!(accept.sessions, Some(set(&[5, 7])));
        assert_eq!(accept.allowed_slices.as_ref(), Some(&before.allowed_slices));

        // The others can be used before the phone has confirmed its new identity, and after.
        let log = say(&mut network, &mut phone, later(5, 0xD1));
        assert_eq!(update(&log.smf).operation.context, FIRST);
        network.uplink(protected(&mut phone, RegistrationComplete));
        let log = say(&mut network, &mut phone, later(5, 0xD1));
        assert_eq!(update(&log.smf).operation.context, FIRST);
        assert_eq!(network.amf().registered_phones(), 1);
        let after = network.amf().registration(supi()).unwrap();
        assert_eq!(Some(after.guti), accept.guti);
        assert_ne!(after.guti, before.guti);
    }
}

/// What an SMF answers the phone waits until the phone has confirmed the update. Nobody would send
/// it again.
#[test]
fn an_answer_of_an_smf_waits_for_the_update() {
    let (mut network, mut phone) = with_sessions();
    let asked = say(&mut network, &mut phone, later(5, 0xD1));
    let request = changed(&network, None);
    let log = network.uplink(protected(&mut phone, request));
    accept(&mut phone, &log);
    let answer = Updated {
        nas: Some(NasContainer(vec![0x2E, 0xD3])),
        gnb: None,
    };
    answer_update(&mut network, update(&asked.smf), Ok(answer)).assert_silent();
    // It would send this one again (TS 29.518 §5.2.2.3.1.2).
    let log = transfer(&mut network, SMF, 6, ToGnb::SetUp(Transfer(vec![1])));
    let refused = transferred(Err(namf::Error::RegistrationOngoing));
    assert_eq!(log.smf, refused);
    assert_eq!(log.n2, []);
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    assert_eq!(log.n2.len(), 1, "{:?}", log.n2);
}

#[test]
fn keeps_all_sessions_if_the_phone_does_not_name_any() {
    let (mut network, mut phone) = with_sessions();
    let request = changed(&network, None);
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(log.smf, []);
    assert_eq!(accept(&mut phone, &log).sessions, None);
}

/// A slice that the phone never got is not named, because the AMF does not know why any more.
#[test]
fn says_which_slices_are_not_there_any_more() {
    let (mut network, mut phone) = with_sessions();
    let before = network.amf().registration(supi()).unwrap();
    let [gone, kept @ ..] = &before.allowed_slices.clone()[..] else {
        panic!("the phone has no slices");
    };
    assert_ne!(kept, []);
    let request = RegistrationRequest {
        requested_slices: Some([&[*gone], kept, &slices(&["9"])].concat()),
        ..changed(&network, None)
    };
    network.leave();
    let mut gnb = setup(1, "999-70");
    for area in &mut gnb.tracking_areas {
        area.plmns[0].slices = kept.to_vec();
    }
    network.n2(gnb);
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices.as_deref(), Some(kept));
    let refused = RefusedSlice {
        slice: *gone,
        reason: SliceRefusal::NotInArea,
    };
    assert_eq!(accept.refused_slices, [refused]);
}

/// §5.5.1.3.8: the accept is lost, and the request or T3550 brings it back.
#[test]
fn says_it_again_if_the_accept_is_lost() {
    let (mut network, mut phone) = with_sessions();
    let request = changed(&network, Some(set(&[5])));
    let log = network.uplink(protected(&mut phone, request.clone()));
    let first = accept(&mut phone, &log);
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(log.smf, []);
    assert_eq!(accept(&mut phone, &log), first);
    let log = network.wait(PHONE_TIMEOUT);
    assert_eq!(accept(&mut phone, &log), first);
}

#[test]
fn a_phone_that_cannot_be_served_any_more_registers_from_the_start() {
    let refused = |log: &Log, phone: &mut SecurityContext, cause| {
        let reject = RegistrationReject::new(cause).into();
        assert_eq!(phone.open(log.nas()), Ok(reject));
        log.release_cause();
    };
    // It supports no algorithm that the AMF wants.
    let (mut network, mut phone) = with_sessions();
    let request = RegistrationRequest {
        security_capability: Some(UeSecurityCapability::nr(0x80, 0x80)),
        ..changed(&network, None)
    };
    let log = network.uplink(protected(&mut phone, request));
    refused(&log, &mut phone, GmmCause::UeSecurityCapabilitiesMismatch);
    assert_eq!(network.amf().registered_phones(), 0);

    // Its slices are not there where it is now.
    let (mut network, mut phone) = Network::registered();
    let request = changed(&network, None);
    network.leave();
    let mut gnb = setup(1, "999-70");
    for area in &mut gnb.tracking_areas {
        area.plmns[0].slices = slices(&["9"]);
    }
    let log = network.n2(gnb);
    assert!(matches!(log.n2[..], [ngap::Message::NgSetupResponse(_)]));
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    refused(&log, &mut phone, GmmCause::UeIdentityCannotBeDerived);
}
