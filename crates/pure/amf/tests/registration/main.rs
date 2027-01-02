//! The AMF registers a phone, between a scripted phone, AUSF and UDM.
//!
//! The keys are made up, because only the AUSF and the SIM can tell. The whole core
//! with real keys is tested in the setup crate.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod admission;
mod congestion;
mod counted;
mod data_sessions;
mod deregistration;
mod eap;
mod equipment;
mod handover;
mod limits;
mod network;
mod paging;
mod path_switch;
mod policy;
mod reachability;
mod recovery;
mod repeating;
mod reset;
mod rest;
mod restart;
mod service;
mod sessions;
mod slice_changes;
mod slice_selection;
mod tunnel_move;
mod update;

use rusty_core_amf::{Amf, Event, Failure, Message as Sent, Registration};
use rusty_core_codec::{
    nas::{
        self, Algorithm, AuthenticationChallenge, AuthenticationFailure, AuthenticationReject,
        AuthenticationResponse, GmmCause, GmmStatus, IdentityRequest, IdentityResponse,
        IdentityType, KeySet, MobileIdentity, NasContainer, RefusedSlice, RegistrationComplete,
        RegistrationKind, RegistrationReject, RegistrationRequest, SecurityContext, SecurityHeader,
        SecurityModeCommand, SecurityModeComplete, SecurityModeReject, Side, SliceRefusal,
        UeSecurityCapability,
    },
    ngap::{
        self, Cause, CauseNas, CauseRadioNetwork, ErrorIndication, InitialContextSetupFailure,
        InitialContextSetupRequest, InitialContextSetupResponse, NasPdu, RanUeNgapId, UeNgapIds,
        UeSecurityCapabilities, UplinkNasTransport,
    },
    sbi::{
        RequestId, Response, SupiOrSuci,
        nausf::{self, Answer, Confirmation},
        nudm::{self, AccessData, AuthData, HomeVector, SubscribedSlices, Vector},
    },
    session::{Ambr, BitRate, SliceRate, SliceRates},
};
use rusty_core_crypto::{
    NasAlgorithm,
    key::{KAmf, KAusf, KGnb, KSeaf, ResStar},
};
use rusty_core_node::HideKeys;
use rusty_core_sim::Sim;

use rusty_core_types::Snssai;

use data_sessions::answer;
use network::*;
use recovery::PHONE_TIMEOUT;

#[test]
fn registers_a_phone() {
    for ciphering in [NasAlgorithm::Aes, NasAlgorithm::Null] {
        let mut network = Network::with(ciphering);

        let log = network.connect(request());
        assert_eq!(log.n2, []);
        let [nausf::Message::Authenticate(question)] = &log.ausf[..] else {
            panic!("unexpected {:?}", log.ausf);
        };
        let MobileIdentity::Suci(suci) = suci() else {
            panic!()
        };
        assert_eq!(question.operation.identity, SupiOrSuci::Suci(suci));
        assert_eq!(
            question.operation.serving_network.to_string(),
            "5G:mnc070.mcc999.3gppnetwork.org"
        );

        let log = network.give_challenge(&log);
        let nas::Message::AuthenticationRequest(challenge) = log.plain() else {
            panic!("no challenge");
        };
        let expected = AuthenticationChallenge::FiveGAka(CHALLENGE);
        assert_eq!(challenge.challenge, expected);
        assert_eq!(challenge.abba, [0, 0]);

        let log = network.respond();
        let [nausf::Message::Confirm(question)] = &log.ausf[..] else {
            panic!("unexpected {:?}", log.ausf);
        };
        assert_eq!(question.operation.context, CONTEXT);
        let answer = Answer::ResStar(ResStar::from_bytes(RES_STAR));
        assert_eq!(question.operation.answer, answer);

        let log = network.confirm(&log, Ok(genuine()));
        let mut phone = phone(ciphering);
        let command = SecurityModeCommand {
            ciphering: ciphering.into(),
            integrity: Algorithm::Aes,
            key_set: challenge.key_set,
            replayed_capability: capability(),
            resend_request: false,
            eap: None,
        };
        assert_eq!(phone.open(log.nas()), Ok(command.into()));

        let log = network.finish(&mut phone, whole_request(slices(&["2", "3"])));
        let accept = open_accept(&mut phone, &log);
        let allowed = slices(&["2", "3"]);
        assert_eq!(accept.allowed_slices.as_ref(), Some(&allowed));
        assert_eq!(
            accept.tracking_areas,
            Some(vec!["999-70-000001".parse().unwrap()])
        );
        let guti = accept.guti.unwrap();
        assert_eq!(guti.guami, "999-70-010041".parse().unwrap());
        let [ngap::Message::InitialContextSetupRequest(setup)] = &log.n2[..] else {
            panic!("unexpected {:?}", log.n2);
        };
        assert_eq!(setup.guami, guti.guami);
        assert_eq!(setup.allowed_slices, allowed);
        assert_eq!(setup.security_capabilities, (&capability()).into());
        // The Security Mode Complete had the count 0.
        assert_eq!(setup.key.as_bytes(), KGnb::derive(&k_amf(), 0).as_bytes());
        // Registered only once the phone says so.
        assert_eq!(network.amf().registration(supi()), None);

        let (amf_ue_id, ran_ue_id) = (network.id, RAN_ID);
        let log = network.n2(InitialContextSetupResponse {
            amf_ue_id,
            ran_ue_id,
            diagnostics: None,
        });
        log.assert_silent();
        let log = network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
        log.assert_silent();
        let phone = network.id;
        assert_eq!(log.reported, [Event::Registered { phone, guti }]);
        let registration = Registration {
            guti,
            default_slice: allowed[0],
            allowed_slices: allowed,
        };
        assert_eq!(network.amf().registration(supi()), Some(&registration));
    }
}

#[test]
fn asks_a_phone_with_a_temporary_identity_who_it_is() {
    let mut network = Network::new();
    let log = network.connect(RegistrationRequest {
        identity: guti(),
        ..request()
    });
    let identity = IdentityType::Suci;
    assert_eq!(log.plain(), IdentityRequest { identity }.into());
    assert_eq!(log.ausf, []);

    let identity = Some(suci());
    let asked = network.say(IdentityResponse { identity });
    let log = network.authenticate(&asked);
    assert!(phone(NasAlgorithm::Aes).open(log.nas()).is_ok());
}

#[test]
fn refuses_a_phone_that_does_not_say_who_it_is() {
    for identity in [None, Some(guti())] {
        let mut network = Network::new();
        network.connect(RegistrationRequest {
            identity: guti(),
            ..request()
        });
        let log = network.say(IdentityResponse { identity });
        let cause = GmmCause::UeIdentityCannotBeDerived;
        assert_eq!(log.plain(), RegistrationReject::new(cause).into());
        network.assert_released();
    }
}

/// A request that was protected with keys that the AMF does not have.
#[test]
fn a_request_that_cannot_be_checked_has_to_be_sent_again() {
    let unverified = |request: RegistrationRequest| {
        nas::protect(SecurityHeader::Integrity, 7, &encoded(request), |_| [9; 4])
    };
    let old = RegistrationRequest {
        key_set: KeySet::native(6),
        ..request()
    };
    let begin = || {
        let mut network = Network::new();
        let asked = network.connect_in(1, unverified(old.clone()));
        let log = network.authenticate(&asked);
        let mut phone = phone(NasAlgorithm::Aes);
        let Ok(nas::Message::SecurityModeCommand(command)) = phone.open(log.nas()) else {
            panic!("no command");
        };
        assert!(command.resend_request);
        // Not the number of the old keys.
        assert_eq!(command.key_set, KeySet::native(0).unwrap());
        (network, phone)
    };

    let (mut network, mut phone) = begin();
    let log = network.finish(&mut phone, whole_request(slices(&["3"])));
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["3"])));

    let (mut network, mut phone) = begin();
    let complete = SecurityModeComplete::default().into();
    let log = network.uplink(phone.protect(&complete).unwrap());
    let cause = GmmCause::InvalidMandatoryInformation;
    assert_eq!(
        phone.open(log.nas()),
        Ok(RegistrationReject::new(cause).into())
    );
    network.assert_released();
}

#[test]
fn a_wrong_answer_gets_an_authentication_reject() {
    let failure = |cause, auts| AuthenticationFailure { cause, auts }.into();
    let wrong = AuthenticationResponse::ResStar([0; 16]);
    for answer in [
        nas::Message::from(wrong),
        failure(GmmCause::MacFailure, None),
        failure(GmmCause::Non5gAuthenticationUnacceptable, None),
    ] {
        let mut network = Network::new();
        let asked = network.connect(request());
        network.give_challenge(&asked);

        let log = network.say(answer);

        assert_eq!(log.plain(), AuthenticationReject::default().into());
        assert_eq!(log.failure(), Failure::Authentication);
        let cause = Cause::Nas(CauseNas::AuthenticationFailure);
        assert_eq!(log.release_cause(), cause);
        // The home network learns about it, and its verdict changes nothing.
        let [nausf::Message::Confirm(question)] = &log.ausf[..] else {
            panic!("unexpected {:?}", log.ausf);
        };
        assert_eq!(question.operation.answer, Answer::None);
        let late = network.confirm(&log, Ok(genuine()));
        late.assert_silent();
        assert_eq!(late.reported, []);
        network.assert_released();
    }
}

#[test]
fn the_home_network_has_the_last_word() {
    let mut network = Network::new();
    let asked = network.connect(request());
    network.give_challenge(&asked);
    let asked = network.respond();
    let log = network.confirm(&asked, Ok(Confirmation::Failure));
    assert_eq!(log.plain(), AuthenticationReject::default().into());
    assert_eq!(log.failure(), Failure::Authentication);
    network.assert_released();
}

#[test]
fn a_phone_that_cannot_be_authenticated_is_rejected_with_the_cause() {
    for (error, cause) in [
        (nausf::Error::UserNotFound, GmmCause::IllegalUe),
        (
            nausf::Error::UnsupportedProtectionScheme,
            GmmCause::IllegalUe,
        ),
        (nausf::Error::InvalidPublicKeyId, GmmCause::IllegalUe),
        (nausf::Error::InvalidSchemeOutput, GmmCause::IllegalUe),
        (
            nausf::Error::ServingNetworkNotAuthorized,
            GmmCause::ServingNetworkNotAuthorized,
        ),
        (
            nausf::Error::UpstreamServerError,
            GmmCause::ProtocolErrorUnspecified,
        ),
    ] {
        let mut network = Network::new();
        let asked = network.connect(request());
        let [nausf::Message::Authenticate(question)] = &asked.ausf[..] else {
            panic!("unexpected {:?}", asked.ausf);
        };
        let answer = nausf::Message::AuthenticateResponse(question.respond(Err(error)));
        let log = network.send(AUSF, Sent::Nausf(answer));
        assert_eq!(log.plain(), RegistrationReject::new(cause).into());
        assert_eq!(log.failure(), Failure::Rejected(cause));
        assert_eq!(log.release_cause(), Cause::Nas(CauseNas::NormalRelease));
        network.assert_released();
    }

    let mut network = Network::new();
    let asked = network.connect(request());
    network.give_challenge(&asked);
    let asked = network.respond();
    let log = network.confirm(&asked, Err(nausf::Error::UpstreamServerError));
    let cause = GmmCause::ProtocolErrorUnspecified;
    assert_eq!(log.plain(), RegistrationReject::new(cause).into());
}

/// The AUSF has restarted since the challenge.
#[test]
fn a_phone_gets_another_challenge_once_if_the_ausf_forgot_it() {
    for works in [true, false] {
        let mut network = Network::new();
        let first = network.connect(request());
        network.give_challenge(&first);
        let asked = network.respond();
        let again = network.confirm(&asked, Err(nausf::Error::ContextNotFound));
        assert_eq!((&again.n2[..], &again.reported[..]), (&[][..], &[][..]));
        let questions = [&first, &again].map(|log| match &log.ausf[..] {
            [nausf::Message::Authenticate(question)] => question.operation.clone(),
            other => panic!("unexpected {other:?}"),
        });
        assert_eq!(questions[0], questions[1]);

        if works {
            let log = network.authenticate(&again);
            let mut phone = phone(NasAlgorithm::Aes);
            phone.open(log.nas()).unwrap();
            let log = network.finish(&mut phone, SecurityModeComplete::default());
            open_accept(&mut phone, &log);
        } else {
            network.give_challenge(&again);
            let asked = network.respond();
            let log = network.confirm(&asked, Err(nausf::Error::ContextNotFound));
            let cause = GmmCause::ProtocolErrorUnspecified;
            assert_eq!(log.failure(), Failure::Rejected(cause));
            network.assert_released();
        }
    }
}

#[test]
fn refuses_requests_that_it_cannot_serve() {
    let mismatch = GmmCause::UeSecurityCapabilitiesMismatch;
    let capable = |encryption, integrity| {
        let capability = UeSecurityCapability::nr(encryption, integrity);
        RegistrationRequest {
            security_capability: Some(capability),
            ..request()
        }
    };
    let kind = |kind| RegistrationRequest { kind, ..request() };
    let without_capability = RegistrationRequest {
        security_capability: None,
        ..request()
    };
    for (request, cause) in [
        (without_capability, mismatch),
        // Without 128-NEA2, and without 128-NIA2.
        (capable(0xD0, 0xFF), mismatch),
        (capable(0xFF, 0xD0), mismatch),
        (
            kind(RegistrationKind::PeriodicUpdate),
            GmmCause::UeIdentityCannotBeDerived,
        ),
        (
            kind(RegistrationKind::MobilityUpdate),
            GmmCause::UeIdentityCannotBeDerived,
        ),
        (
            kind(RegistrationKind::Emergency),
            GmmCause::ProtocolErrorUnspecified,
        ),
    ] {
        let mut network = Network::new();
        let log = network.connect(request);
        assert_eq!(log.plain(), RegistrationReject::new(cause).into());
        assert_eq!(log.ausf, []);
        network.assert_released();
    }
}

#[test]
fn refuses_a_first_message_that_is_no_valid_request() {
    let rejected = |cause| Some(nas::Message::from(RegistrationReject::new(cause)));
    let status = |cause| Some(nas::Message::from(GmmStatus { cause }));
    let mut broken = encoded(request());
    broken.truncate(6);
    for (octets, answer) in [
        (broken, rejected(GmmCause::InvalidMandatoryInformation)),
        (
            UNKNOWN_TYPE.to_vec(),
            status(GmmCause::MessageTypeNotImplemented),
        ),
        (
            encoded(RegistrationComplete),
            status(GmmCause::MessageTypeNotCompatible),
        ),
        (vec![], None),
        (vec![0xFF; 40], None),
    ] {
        let mut network = Network::new();
        let log = network.connect_in(1, octets);
        match answer {
            Some(answer) => assert_eq!(log.plain(), answer),
            None => assert_eq!(log.n2.len(), 1),
        }
        log.release_cause();
        network.assert_released();
    }
}

#[test]
fn a_phone_can_refuse_the_security_mode() {
    let (mut network, _) = Network::secured();
    let cause = GmmCause::UeSecurityCapabilitiesMismatch;
    let log = network.say(SecurityModeReject { cause });
    assert_eq!(log.failure(), Failure::SecurityModeRefused(cause));
    assert_eq!(log.release_cause(), Cause::Nas(CauseNas::Unspecified));
    network.assert_released();
}

#[test]
fn needs_protection_once_the_phone_is_authenticated() {
    let (mut network, mut phone) = Network::secured();
    let complete = SecurityModeComplete::default();
    let mut forged =
        SecurityContext::new(Side::Phone, &KAmf::from_bytes([0; 32]), NasAlgorithm::Aes);
    for octets in [
        encoded(complete.clone()),
        forged.protect(&complete.clone().into()).unwrap(),
    ] {
        let log = network.uplink(octets);
        log.assert_silent();
        assert!(matches!(log.reported[..], [Event::UnreadableNas { .. }]));
    }
    // It goes on waiting for the real one.
    let log = network.finish(&mut phone, complete);
    open_accept(&mut phone, &log);
    let log = network.say(RegistrationComplete);
    log.assert_silent();
    assert_eq!(network.amf().registration(supi()), None);
}

#[test]
fn a_whole_request_that_is_not_valid_is_refused() {
    let invalid = GmmCause::InvalidMandatoryInformation;
    let update = RegistrationRequest {
        kind: RegistrationKind::PeriodicUpdate,
        ..request()
    };
    for (octets, cause) in [
        (vec![0xFF; 5], invalid),
        (encoded(RegistrationComplete), invalid),
        (encoded(update), GmmCause::UeIdentityCannotBeDerived),
    ] {
        let (mut network, mut phone) = Network::secured();
        let container = Some(NasContainer(octets));
        let complete = SecurityModeComplete { container }.into();
        let log = network.uplink(phone.protect(&complete).unwrap());
        assert_eq!(
            phone.open(log.nas()),
            Ok(RegistrationReject::new(cause).into())
        );
        assert_eq!(log.udm, []);
        network.assert_released();
    }
}

#[test]
fn a_phone_that_the_udm_does_not_serve_is_rejected() {
    let error = nudm::Error::UserNotFound;
    for at_once in [true, false] {
        let (mut network, mut phone) = Network::secured();
        let complete = SecurityModeComplete::default().into();
        let asked = network.uplink(phone.protect(&complete).unwrap());
        let log = if at_once {
            network.answer_registration(&asked, Err(error))
        } else {
            let asked = network.answer_registration(&asked, Ok(()));
            network.answer_access_data_with(&asked, Err(error))
        };
        let cause = GmmCause::IllegalUe;
        assert_eq!(
            phone.open(log.nas()),
            Ok(RegistrationReject::new(cause).into())
        );
        network.assert_released();
    }
}

#[test]
fn a_phone_only_gets_slices_that_the_area_has() {
    // In area 2 the gNB supports only slice 2, which is not a default slice.
    let none = GmmCause::NoNetworkSlicesAvailable;
    let (network_wide, here) = (SliceRefusal::NotInNetwork, SliceRefusal::NotInArea);
    for (area, asked_for, expected, refused) in [
        (1, &["4", "3"][..], Ok(&["3"][..]), &[("4", here)][..]),
        (1, &["4"], Ok(&["1"]), &[("4", here)]),
        (1, &["9"], Ok(&["1"]), &[("9", network_wide)]),
        (2, &["2"], Ok(&["2"]), &[]),
        (2, &["2", "3"], Ok(&["2"]), &[("3", here)]),
        (
            2,
            &["3", "9"],
            Err(none),
            &[("3", here), ("9", network_wide)],
        ),
        (2, &[], Err(GmmCause::NoSuitableCells), &[]),
        (3, &["1"], Err(none), &[("1", here)]),
    ] {
        let refused_slices = refused.iter().map(|(slice, reason)| RefusedSlice {
            slice: slice.parse().unwrap(),
            reason: *reason,
        });
        let refused_slices: Vec<_> = refused_slices.collect();
        let mut network = Network::new();
        let asked = network.connect_in(area, encoded(request()));
        let log = network.authenticate(&asked);
        let mut phone = phone(NasAlgorithm::Aes);
        phone.open(log.nas()).unwrap();
        let complete = if asked_for.is_empty() {
            SecurityModeComplete::default()
        } else {
            whole_request(slices(asked_for))
        };
        let log = network.finish(&mut phone, complete);
        match expected {
            Ok(allowed) => {
                let accept = open_accept(&mut phone, &log);
                assert_eq!(accept.allowed_slices, Some(slices(allowed)));
                assert_eq!(accept.refused_slices, refused_slices);
                // The phone does not answer, so the AMF says it again.
                let log = network.wait(PHONE_TIMEOUT);
                assert_eq!(answer(&mut phone, &log), accept.into());
            }
            Err(cause) => {
                let reject = RegistrationReject {
                    cause,
                    refused_slices,
                    wait: None,
                    extended_refusals: false,
                };
                assert_eq!(phone.open(log.nas()), Ok(reject.into()));
                network.assert_released();
            }
        }
    }
}

/// The gNB learns how much the phone may use in each slice (TS 23.501 §5.15.13), also in those that it may not use yet.
#[test]
fn the_gnb_learns_the_rates_of_slices() {
    let rate = |slice: u8| SliceRate {
        slice: Snssai::new(slice, None),
        most: Ambr {
            downlink: BitRate::new(slice.into()).unwrap(),
            uplink: BitRate::MAX,
        },
    };
    for (known, told) in [
        (vec![], None),
        (vec![1, 2], Some(vec![1, 2])),
        // As many as fit into a message (TS 38.413 §9.3.1.231).
        (
            vec![8, 7, 6, 5, 4, 3, 2, 1],
            Some(vec![8, 7, 6, 5, 4, 3, 2, 1]),
        ),
    ] {
        let (mut network, mut phone) = Network::secured();
        let complete = whole_request(slices(&["1"]));
        let asked = network.uplink(phone.protect(&complete.into()).unwrap());
        let asked = network.answer_registration(&asked, Ok(()));
        let data = AccessData {
            slices: SubscribedSlices::new([Snssai::new(1, None)], []).unwrap(),
            ue_ambr: None,
            slice_rates: SliceRates::new(known.into_iter().map(rate)),
        };
        let log = network.answer_access_data_with(&asked, Ok(data));
        let expected = told.and_then(|told| SliceRates::new(told.into_iter().map(rate)));
        let setup = log.n2.iter().find_map(|message| match message {
            ngap::Message::InitialContextSetupRequest(setup) => Some(&setup.slice_rates),
            _ => None,
        });
        assert_eq!(setup, Some(&expected));
    }
}

/// A subscription can have slices that this AMF does not have at all.
#[test]
fn a_slice_that_the_amf_does_not_have_is_not_in_the_network() {
    let (mut network, mut phone) = Network::secured();
    let complete = whole_request(slices(&["1", "7"]));
    let asked = network.uplink(phone.protect(&complete.into()).unwrap());
    let asked = network.answer_registration(&asked, Ok(()));
    let subscribed = SubscribedSlices::new(slices(&["1"]), slices(&["7"])).unwrap();
    let data = AccessData {
        slices: subscribed,
        ue_ambr: None,
        slice_rates: None,
    };
    let log = network.answer_access_data_with(&asked, Ok(data));
    let refused = RefusedSlice {
        slice: "7".parse().unwrap(),
        reason: SliceRefusal::NotInNetwork,
    };
    assert_eq!(open_accept(&mut phone, &log).refused_slices, [refused]);
}

#[test]
fn a_phone_that_the_gnb_cannot_serve_is_released() {
    let (mut network, mut phone) = Network::secured();
    network.finish(&mut phone, SecurityModeComplete::default());
    let cause = Some(Cause::RadioNetwork(CauseRadioNetwork::Unspecified));
    let log = network.n2(InitialContextSetupFailure {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        cause,
        diagnostics: None,
    });
    assert_eq!(log.failure(), Failure::ContextNotSetUp(cause));
    log.release_cause();
    network.assert_released();
}

#[test]
fn a_phone_that_registers_from_the_start_replaces_its_older_connection() {
    let (mut network, _) = Network::registered();
    let old = network.id;
    let first = network.amf().registration(supi()).unwrap().guti;

    let asked = network.connect(request());
    assert_ne!(network.id, old);
    network.give_challenge(&asked);
    // Whoever only claims to be the phone does no harm to it.
    assert!(network.amf().registration(supi()).is_some());
    let asked = network.respond();
    let log = network.confirm(&asked, Ok(genuine()));

    let commands = log.n2.iter().filter_map(|message| match message {
        ngap::Message::UeContextReleaseCommand(command) => Some(command.ue_ids),
        _ => None,
    });
    let ids = UeNgapIds::Pair {
        amf: old,
        ran: RAN_ID,
    };
    assert_eq!(commands.collect::<Vec<_>>(), [ids]);
    // The gNB does not know the old number any more.
    let log = network.n2(ErrorIndication {
        amf_ue_id: Some(old),
        ran_ue_id: Some(RAN_ID),
        cause: Some(Cause::RadioNetwork(
            CauseRadioNetwork::InconsistentRemoteUeNgapId,
        )),
        diagnostics: None,
        s_tmsi: None,
    });
    let cause = Cause::RadioNetwork(CauseRadioNetwork::InconsistentRemoteUeNgapId);
    let event = Event::ReportedByGnb {
        gnb: GNB,
        cause: Some(cause),
    };
    assert_eq!(log.reported, [event, Event::PhoneReleased(old)]);

    let mut phone = phone(NasAlgorithm::Aes);
    let log = network.finish(&mut phone, SecurityModeComplete::default());
    let [ngap::Message::InitialContextSetupRequest(_)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
    assert_ne!(network.amf().registration(supi()).unwrap().guti, first);
    assert_eq!(network.amf().connected_phones(), 1);
}

#[test]
fn a_gnb_can_only_speak_for_its_own_phones() {
    let (mut network, _) = Network::registered();
    let message = |ran_ue_id| UplinkNasTransport {
        amf_ue_id: 1.try_into().unwrap(),
        ran_ue_id,
        nas: NasPdu(encoded(RegistrationComplete)),
        location: Some(location(1)),
    };
    let reported = |cause| Cause::RadioNetwork(cause);

    let log = network.n2_from(OTHER_GNB, message(RAN_ID));
    let cause = reported(CauseRadioNetwork::UnknownLocalUeNgapId);
    assert_eq!(log.reported, [Event::WrongPhone(cause)]);
    let [ngap::Message::ErrorIndication(error)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!((error.cause, error.ran_ue_id), (Some(cause), Some(RAN_ID)));
    // Nor can it make the AMF forget the phone.
    let log = network.n2_from(OTHER_GNB, error.clone());
    let event = Event::ReportedByGnb {
        gnb: OTHER_GNB,
        cause: Some(cause),
    };
    assert_eq!(log.reported, [event]);
    assert!(network.amf().registration(supi()).is_some());

    // The gNB of the phone itself mixes its numbers up.
    let log = network.n2(message(RanUeNgapId(6)));
    let cause = reported(CauseRadioNetwork::InconsistentRemoteUeNgapId);
    let released = Event::PhoneReleased(network.id);
    assert_eq!(log.reported, [Event::WrongPhone(cause), released]);
    assert_eq!(network.amf().connected_phones(), 0);
}

#[test]
fn a_gnb_that_sets_up_again_has_no_phones_left() {
    let accepted = setup(1, "999-70").into();
    let refused = setup(1, "001-01").into();
    let undecodable = {
        let mut octets = ngap::Message::encode(&accepted).unwrap();
        // The tracking areas become an unknown element 999 that must be understood.
        let areas = [0x00, 102, 0x00];
        let at = octets.windows(3).position(|part| part == areas).unwrap();
        octets[at..at + 3].copy_from_slice(&[0x03, 0xE7, 0x00]);
        octets
    };
    let encoded = |message: &ngap::Message| message.encode().unwrap();
    for octets in [encoded(&accepted), encoded(&refused), undecodable] {
        let (mut network, _) = Network::registered();
        let registered = network.id;
        let asked = network.connect(request());
        let waiting = network.id;

        // Another gNB only loses its own phones.
        let log = network.n2_from(OTHER_GNB, setup(2, "999-70"));
        assert!(matches!(log.reported[..], [Event::GnbAccepted(_)]));
        assert_eq!(network.amf().connected_phones(), 2);

        let log = network.send(GNB, Sent::N2(octets));

        let [first, _, second] = &log.reported[..3] else {
            panic!()
        };
        assert_eq!(*first, Event::PhoneReleased(registered));
        assert_eq!(log.failure(), Failure::ConnectionLost(None));
        assert_eq!(*second, Event::PhoneReleased(waiting));
        // Only the answer to the setup, as the gNB has no phone to release.
        assert_eq!(log.n2.len(), 1);
        assert_eq!(network.amf().connected_phones(), 0);
        assert_eq!(network.amf().registration(supi()), None);
        // An answer for a phone that is gone changes nothing.
        network.give_challenge(&asked).assert_silent();
    }
}

#[test]
fn only_believes_the_ausf_and_the_udm_and_only_once() {
    let mut network = Network::new();
    let asked = network.connect(request());
    let [nausf::Message::Authenticate(question)] = &asked.ausf[..] else {
        panic!("unexpected {:?}", asked.ausf);
    };
    let refusal =
        nausf::Message::AuthenticateResponse(question.respond(Err(nausf::Error::UserNotFound)));
    // From someone else, and about another question.
    let other = nausf::Message::AuthenticateResponse(Response {
        overload: None,
        id: RequestId(77),
        result: Err(nausf::Error::UserNotFound),
    });
    for (from, message) in [(UDM, refusal), (AUSF, other)] {
        let log = network.send(from, Sent::Nausf(message));
        log.assert_silent();
        assert_eq!(log.reported, [Event::Ignored]);
    }
    let log = network.give_challenge(&asked);
    assert!(matches!(
        log.plain(),
        nas::Message::AuthenticationRequest(_)
    ));
    let log = network.give_challenge(&asked);
    log.assert_silent();
    assert_eq!(log.reported, [Event::Ignored]);
}

#[test]
fn drops_what_it_does_not_wait_for() {
    let mut network = Network::new();
    let asked = network.connect(request());
    // While the AUSF is asked.
    let log = network.respond();
    log.assert_silent();
    assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
    // While the phone is asked for something else.
    network.give_challenge(&asked);
    let log = network.say(RegistrationComplete);
    log.assert_silent();
    assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
    let log = network.respond();
    assert!(matches!(log.ausf[..], [nausf::Message::Confirm(_)]));
}

#[test]
fn drops_what_a_registered_phone_says() {
    let (mut network, mut phone) = Network::registered();
    let log = network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
    log.assert_silent();
    assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
    assert!(network.amf().registration(supi()).is_some());
}

/// TS 24.501 §4.4.2.5 and §4.4.6.
#[test]
fn a_phone_that_comes_back_needs_no_authentication() {
    for left in [true, false] {
        let (mut network, mut phone) = Network::registered();
        let old = network.id;
        let request = returning(&network);
        if left {
            network.leave();
            assert_eq!(network.amf().registration(supi()), None);
        }

        let asked = network.connect_in(1, phone.protect_initial(request.clone()).unwrap());

        assert!(is_recognized(&asked));
        assert_eq!(asked.ausf, []);
        // The AMF did not know that the phone had left, so it ends that connection.
        match &asked.n2[..] {
            [] => assert!(left),
            [ngap::Message::UeContextReleaseCommand(command)] => {
                assert!(!left);
                let ran = RAN_ID;
                assert_eq!(command.ue_ids, UeNgapIds::Pair { amf: old, ran });
                let new = std::mem::replace(&mut network.id, old);
                network.leave();
                network.id = new;
            }
            other => panic!("unexpected {other:?}"),
        }
        let asked = network.answer_registration(&asked, Ok(()));
        let log = network.answer_access_data(&asked);
        let accept = open_accept(&mut phone, &log);
        // Only the container says which slices the phone wants.
        assert_eq!(accept.allowed_slices, Some(slices(&["3"])));
        let guti = accept.guti.unwrap();
        assert_ne!(MobileIdentity::Guti(guti), request.identity);
        let [ngap::Message::InitialContextSetupRequest(setup)] = &log.n2[..] else {
            panic!("unexpected {:?}", log.n2);
        };
        // The request had the count 2, after two messages on the first connection.
        assert_eq!(setup.key.as_bytes(), KGnb::derive(&k_amf(), 2).as_bytes());
        network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
        assert_eq!(network.amf().registration(supi()).unwrap().guti, guti);
        assert_eq!(network.amf().connected_phones(), 1);

        // The old temporary identity belongs to nobody any more.
        let log = network.connect_in(1, phone.protect_initial(request.clone()).unwrap());
        assert!(!is_recognized(&log));
    }
}

#[test]
fn a_phone_that_does_not_prove_who_it_is_does_no_harm() {
    let (mut network, mut phone) = Network::registered();
    let genuine = returning(&network);
    network.leave();
    let MobileIdentity::Guti(guti) = genuine.identity else {
        panic!("no temporary identity");
    };
    let mut elsewhere = guti;
    elsewhere.guami = "999-70-010042".parse().unwrap();
    let mut nobody = guti;
    nobody.tmsi.0 ^= 1;
    let with = |identity| RegistrationRequest {
        identity: MobileIdentity::Guti(identity),
        ..genuine.clone()
    };
    let other_keys = RegistrationRequest {
        key_set: KeySet::native(1),
        ..genuine.clone()
    };
    let no_keys = RegistrationRequest {
        key_set: None,
        ..genuine.clone()
    };
    let mut stranger =
        SecurityContext::new(Side::Phone, &KAmf::from_bytes([0; 32]), NasAlgorithm::Aes);
    let forged = stranger.protect_initial(genuine.clone()).unwrap();
    // Only these get as far as a check that fails.
    for (octets, checked) in [
        (forged, true),
        (encoded(genuine.clone()), true),
        (phone.protect_initial(with(elsewhere)).unwrap(), false),
        (phone.protect_initial(with(nobody)).unwrap(), false),
        (phone.protect_initial(other_keys.clone()).unwrap(), false),
        (phone.protect_initial(no_keys.clone()).unwrap(), false),
    ] {
        let log = network.connect_in(1, octets);
        assert!(!is_recognized(&log));
        let failed = matches!(log.reported.last(), Some(Event::UnreadableNas { .. }));
        assert_eq!(failed, checked);
    }

    let octets = phone.protect_initial(genuine.clone()).unwrap();
    assert!(is_recognized(&network.connect_in(1, octets.clone())));
    // Nobody can use a copy.
    assert!(!is_recognized(&network.connect_in(1, octets)));
}

/// The AMF reads the request, authenticates the phone and asks for the whole request.
#[test]
fn a_phone_whose_request_was_changed_can_still_register() {
    let (mut network, mut phone) = Network::registered();
    let request = returning(&network);
    network.leave();
    let mut octets = phone.protect_initial(request.clone()).unwrap();
    *octets.last_mut().unwrap() ^= 1;
    assert!(!is_recognized(&network.connect_in(1, octets)));
    let identity = Some(suci());
    let asked = network.say(IdentityResponse { identity });
    let log = network.authenticate(&asked);

    let mut new = self::phone(NasAlgorithm::Aes);
    let Ok(nas::Message::SecurityModeCommand(command)) = new.open(log.nas()) else {
        panic!("no command");
    };
    assert!(command.resend_request);
    assert_eq!(command.key_set, KeySet::native(1).unwrap());
    let container = Some(NasContainer(encoded(request)));
    let log = network.finish(&mut new, SecurityModeComplete { container });
    let accept = open_accept(&mut new, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["3"])));
}

#[test]
fn a_phone_can_come_back_after_its_registration_was_cut_off() {
    let (mut network, mut phone) = Network::registered();
    let request = returning(&network);
    network.leave();
    // While the UDM is asked.
    for _ in 0..2 {
        let log = network.connect_in(1, phone.protect_initial(request.clone()).unwrap());
        assert!(is_recognized(&log));
        network.n2(setup(1, "999-70"));
        assert_eq!(network.amf().connected_phones(), 0);
    }
}

#[test]
fn a_new_authentication_replaces_the_keys_of_a_phone_that_left() {
    let (mut network, mut phone) = Network::registered();
    let old = returning(&network);
    network.leave();
    let asked = network.connect(request());
    network.give_challenge(&asked);
    let asked = network.respond();
    network.confirm(&asked, Ok(genuine()));
    let log = network.connect_in(1, phone.protect_initial(old.clone()).unwrap());
    assert!(!is_recognized(&log));
}

#[test]
fn a_known_phone_is_rejected_under_protection() {
    let (mut network, mut phone) = Network::registered();
    let request = returning(&network);
    network.leave();
    let faulty = RegistrationRequest {
        kind: RegistrationKind::Emergency,
        ..request.clone()
    };
    let log = network.connect_in(1, phone.protect_initial(faulty.clone()).unwrap());
    let cause = GmmCause::ProtocolErrorUnspecified;
    let reject = RegistrationReject::new(cause).into();
    assert_eq!(phone.open(log.nas()), Ok(reject));
    network.assert_released();
    // It has to start from the beginning.
    let log = network.connect_in(1, phone.protect_initial(request.clone()).unwrap());
    assert!(!is_recognized(&log));
}

/// At every point of a registration.
#[test]
fn a_saved_amf_goes_on_like_the_original() {
    let mut network = Network::new();
    let mut phone = phone(NasAlgorithm::Aes);
    let save = |network: &mut Network| {
        let saved = serde_json::to_string(&network.sim).unwrap();
        let restored: Sim<Amf> = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.node(AMF).unwrap(), network.amf());
        network.sim = restored;
    };
    let log = network.connect(RegistrationRequest {
        identity: guti(),
        ..request()
    });
    assert_eq!(log.ausf, []);
    save(&mut network);
    let identity = Some(suci());
    let asked = network.say(IdentityResponse { identity });
    save(&mut network);
    network.give_challenge(&asked);
    save(&mut network);
    let asked = network.respond();
    save(&mut network);
    let log = network.confirm(&asked, Ok(genuine()));
    phone.open(log.nas()).unwrap();
    save(&mut network);
    let complete = SecurityModeComplete::default().into();
    let asked = network.uplink(phone.protect(&complete).unwrap());
    save(&mut network);
    let asked = network.answer_registration(&asked, Ok(()));
    save(&mut network);
    let log = network.answer_access_data(&asked);
    open_accept(&mut phone, &log);
    save(&mut network);
    network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
    save(&mut network);
    assert!(network.amf().registration(supi()).is_some());

    let request = returning(&network);
    network.leave();
    save(&mut network);
    let log = network.connect_in(1, phone.protect_initial(request.clone()).unwrap());
    assert!(is_recognized(&log));
}

#[test]
fn every_message_can_leave_its_keys_out() {
    let confirmed = |k_seaf| {
        let result = Ok(Confirmation::Success { k_seaf, supi: None });
        let id = RequestId(0);
        Sent::Nausf(nausf::Message::ConfirmResponse(Response {
            overload: None,
            id,
            result,
        }))
    };
    let data = |xres_star, k_ausf| {
        let vector = Vector::FiveGAka(HomeVector {
            challenge: CHALLENGE,
            xres_star,
            k_ausf,
        });
        let result = Ok(AuthData { vector, supi: None });
        let id = RequestId(0);
        Sent::Nudm(nudm::Message::GenerateAuthDataResponse(Response {
            overload: None,
            id,
            result,
        }))
    };
    let setup = |key| {
        let request = InitialContextSetupRequest {
            assistance: None,
            reports: None,
            amf_ue_id: 1.try_into().unwrap(),
            ran_ue_id: RAN_ID,
            guami: "999-70-010041".parse().unwrap(),
            allowed_slices: slices(&["1"]),
            security_capabilities: UeSecurityCapabilities {
                nr_encryption: 0,
                nr_integrity: 0,
                eutra_encryption: 0,
                eutra_integrity: 0,
            },
            key: ngap::KGnb::from_bytes(key),
            nas: None,
            slice_rates: None,
        };
        Sent::N2(ngap::Message::from(request).encode().unwrap())
    };
    assert_eq!(setup([6; 32]).without_keys(), setup([0; 32]));
    assert_eq!(
        confirmed(KSeaf::from_bytes([3; 32])).without_keys(),
        confirmed(KSeaf::left_out())
    );
    assert_eq!(
        data(ResStar::from_bytes([4; 16]), KAusf::from_bytes([5; 32])).without_keys(),
        data(ResStar::left_out(), KAusf::left_out())
    );
}
