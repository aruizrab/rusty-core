//! A phone against a scripted network.

#![allow(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::time::Duration;

use common::{
    Bench, CAPABILITY, Did, GNB, KEY_SET, PHONE, USER, accept, challenge, challenge_with, command,
    config, guti, milenage, rand,
};
use rusty_core_codec::nas::{
    Algorithm, AuthenticationFailure, AuthenticationReject, AuthenticationRequest,
    AuthenticationResponse, DecodeError, GmmCause, GmmStatus, IdentityRequest, IdentityResponse,
    IdentityType, KeySet, Message as Nas, MobileIdentity, NasContainer, RegistrationAccept,
    RegistrationComplete, RegistrationKind, RegistrationReject, RegistrationRequest,
    SecurityModeCommand, SecurityModeComplete, SecurityModeReject, UeSecurityCapability,
};
use rusty_core_codec::ngap::RrcEstablishmentCause;
use rusty_core_crypto::{
    NasAlgorithm,
    key::{K, Opc},
};
use rusty_core_sim::Sim;
use rusty_core_ue::{Config, Downlink, Event, Failure, Message, Phone, WrongNetwork};

/// T3510 and T3520.
const TIMER: Duration = Duration::from_secs(15);
/// A [`MOMENT`] before [`TIMER`].
const ALMOST: Duration = Duration::from_nanos(14_999_999_999);
const MOMENT: Duration = Duration::from_nanos(1);
const AES: NasAlgorithm = NasAlgorithm::Aes;
const UNSPECIFIED: GmmCause = GmmCause::SecurityModeRejectedUnspecified;

const DROPPED: [Did; 1] = [Did::Reported(Event::Untrusted)];

fn suci() -> MobileIdentity {
    MobileIdentity::Suci("suci-0-999-70-0-0-0-0000000001".parse().unwrap())
}

fn failed(failure: Failure) -> Did {
    Did::Reported(Event::RegistrationFailed(failure))
}

/// The phone refused a challenge.
fn refused(cause: GmmCause) -> [Did; 2] {
    [
        Did::Said(AuthenticationFailure { cause, auts: None }.into()),
        Did::Reported(Event::ChallengeRefused(cause)),
    ]
}

/// The phone refused a Security Mode Command.
fn insecure(cause: GmmCause) -> [Did; 2] {
    [
        Did::Said(SecurityModeReject { cause }.into()),
        Did::Reported(Event::SecurityRefused(cause)),
    ]
}

/// The phone answered a challenge.
fn answered(res_star: [u8; 16]) -> [Did; 2] {
    [
        Did::Said(AuthenticationResponse { res_star }.into()),
        Did::Reported(Event::NetworkAuthenticated),
    ]
}

fn unexpected() -> Did {
    Did::Reported(Event::Unexpected { from: GNB })
}

#[test]
fn registers_with_a_genuine_network() {
    for ciphering in [AES, NasAlgorithm::Null] {
        let mut bench = Bench::new();

        let did = bench.register();
        let [Did::Connected(cause, None, first)] = &did[..] else {
            panic!("{did:?}")
        };
        assert_eq!(*cause, RrcEstablishmentCause::MoSignalling);
        let request = RegistrationRequest {
            kind: RegistrationKind::Initial,
            follow_on: false,
            key_set: None,
            identity: suci(),
            security_capability: Some(CAPABILITY),
            requested_slices: None,
            container: None,
        };
        assert_eq!(Nas::decode(first), Ok(request.into()));

        let (challenge, expected) = challenge(1);
        assert_eq!(bench.plain(challenge), answered(expected.res_star));

        bench.network = Some(expected.security(ciphering));
        let container = Some(NasContainer(first.clone()));
        assert_eq!(
            bench.protected(command(ciphering)),
            [
                Did::Said(SecurityModeComplete { container }.into()),
                Did::Reported(Event::Secured { ciphering }),
            ]
        );

        assert!(!bench.phone().is_registered());
        assert_eq!(
            bench.protected(accept()),
            [
                Did::Said(RegistrationComplete.into()),
                Did::Reported(Event::Registered { guti: Some(guti()) }),
            ]
        );
        assert!(bench.phone().is_registered());
        assert_eq!(bench.wait(4 * TIMER), [], "no timer is left");
        assert_eq!(bench.radio(Downlink::Release), []);
        assert!(bench.phone().is_registered(), "idle, but registered");
    }
}

#[test]
fn does_not_confirm_an_accept_without_a_new_identity() {
    let accept = RegistrationAccept {
        guti: None,
        ..accept()
    };
    let registered = Did::Reported(Event::Registered { guti: None });
    assert_eq!(Bench::secured().protected(accept), [registered]);
}

/// What free5GC v4.2.3 and `Open5GS` v2.8.0 sent to the phone that `PacketRusher`
/// played: a challenge and a Security Mode Command. `tests/security.rs` of the
/// codec crate says where this comes from.
///
/// The phone cannot go on, because the cores send back the capability of the other
/// phone. That it says so shows that it derived the right keys. Otherwise it would
/// call the command a forgery.
#[test]
fn derives_the_same_keys_as_other_cores() {
    for (supi, challenge, command) in [
        (
            "imsi-208930000000001",
            "7e00560002000021cd5c5af5444d91e369196d063119dbe820105fc2be10849080001296434701604095",
            "7e03cfac058a007e005d2200022020e1360102",
        ),
        (
            "imsi-208930000000004",
            "7e0056040200002175133de9fd02619bde7d955213102bef2010b5fe4f1a35b28000e2fbc62b0e7d9795",
            "7e03f467c48c007e005d2204022020e1360102",
        ),
    ] {
        let mut bench = Bench::with(Config {
            gnb: GNB,
            supi: supi.parse().unwrap(),
            network: "208-93".parse().unwrap(),
            k: K::from_bytes(0x8baf_473f_2f8f_d094_87cc_cbd7_097c_6862_u128.to_be_bytes()),
            opc: Opc::from_bytes(0x8e27_b6af_0e69_2e75_0f32_667a_3b14_605d_u128.to_be_bytes()),
        });
        bench.register();

        let did = bench.octets(octets(challenge));
        assert_eq!(did[1..], [Did::Reported(Event::NetworkAuthenticated)]);

        let mismatch = insecure(GmmCause::UeSecurityCapabilitiesMismatch);
        assert_eq!(bench.octets(octets(command)), mismatch);
        let mut forged = octets(command);
        forged[2] ^= 1;
        assert_eq!(bench.octets(forged), insecure(UNSPECIFIED));
    }
}

fn octets(hex: &str) -> Vec<u8> {
    let digits = hex.as_bytes().chunks(2);
    digits
        .map(|pair| u8::from_str_radix(str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn refuses_a_network_with_a_wrong_key() {
    let mut bench = Bench::registering();
    let (forged, _) = challenge_with(9, 1, [0x80, 0]);
    assert_eq!(bench.plain(forged), refused(GmmCause::MacFailure));

    // The network gives up. This needs no protection while the phone waits.
    let rejected = [failed(Failure::AuthenticationRejected)];
    assert_eq!(bench.plain(AuthenticationReject), rejected);
    assert!(!bench.phone().is_registered());
    assert_eq!(bench.wait(4 * TIMER), []);
}

#[test]
fn refuses_a_challenge_that_is_not_for_5g() {
    let mut bench = Bench::registering();
    let (challenge, _) = challenge_with(1, 1, [0x7F, 0xFF]);
    let cause = GmmCause::Non5gAuthenticationUnacceptable;
    assert_eq!(bench.plain(challenge), refused(cause));
}

#[test]
fn refuses_a_challenge_it_has_seen_and_says_where_to_go_on() {
    let mut bench = Bench::registering();
    let (first, expected) = challenge(5);
    assert_eq!(bench.plain(first.clone()), answered(expected.res_star));

    let did = bench.plain(first);

    let [Did::Said(Nas::AuthenticationFailure(failure)), report] = &did[..] else {
        panic!("{did:?}")
    };
    let cause = GmmCause::SynchronizationFailure;
    assert_eq!(failure.cause, cause);
    assert_eq!(*report, Did::Reported(Event::ChallengeRefused(cause)));
    let (hidden, code) = failure.auts.as_ref().unwrap().split_at(6);
    let sqn = milenage(1)
        .f5_star(&rand(5))
        .mask(hidden.try_into().unwrap());
    assert_eq!(sqn, common::sqn(5).to_be_bytes()[2..]);
    let expected_code = milenage(1).f1_star(&rand(5), sqn, [0, 0]);
    assert_eq!(code, expected_code.as_bytes());
}

#[test]
fn a_good_challenge_makes_up_for_refused_ones() {
    let mut bench = Bench::registering();
    let (forged, _) = challenge_with(9, 1, [0x80, 0]);
    for counter in [1, 2] {
        for _ in 0..2 {
            bench.wait(ALMOST);
            let refused = refused(GmmCause::MacFailure);
            assert_eq!(bench.plain(forged.clone()), refused);
        }
        let (good, expected) = challenge(counter);
        assert_eq!(bench.plain(good), answered(expected.res_star));
    }
    // T3510 runs again from then on.
    assert_eq!(bench.wait(ALMOST), []);
    assert_eq!(bench.wait(MOMENT), [failed(Failure::NoAnswer)]);
}

#[test]
fn gives_up_on_a_network_that_fails_three_times() {
    let mut bench = Bench::registering();
    let (forged, _) = challenge_with(9, 1, [0x80, 0]);
    bench.plain(forged.clone());
    bench.plain(forged.clone());

    let did = bench.plain(forged);

    assert_eq!(did[..2], refused(GmmCause::MacFailure));
    assert_eq!(did[2..], [failed(Failure::NetworkNotGenuine)]);
}

#[test]
fn gives_up_on_a_network_that_stays_silent() {
    let mut bench = Bench::registering();
    assert_eq!(bench.wait(ALMOST), []);
    assert_eq!(bench.wait(MOMENT), [failed(Failure::NoAnswer)]);

    let mut bench = Bench::registering();
    bench.wait(ALMOST);
    bench.plain(challenge_with(9, 1, [0x80, 0]).0);
    assert_eq!(bench.wait(ALMOST), []);
    assert_eq!(bench.wait(MOMENT), [failed(Failure::NetworkNotGenuine)]);
}

#[test]
fn refuses_a_command_that_is_not_as_it_should_be() {
    let good = command(AES);
    let other_keys = KeySet::native(3).unwrap();
    let more = UeSecurityCapability::nr(0xA0, 0xA0);
    let mismatch = GmmCause::UeSecurityCapabilitiesMismatch;
    #[rustfmt::skip]
    let cases = [
        (SecurityModeCommand { integrity: Algorithm::Null, ..good.clone() }, UNSPECIFIED),
        (SecurityModeCommand { integrity: Algorithm::Snow3g, ..good.clone() }, UNSPECIFIED),
        (SecurityModeCommand { ciphering: Algorithm::Zuc, ..good.clone() }, UNSPECIFIED),
        (SecurityModeCommand { key_set: other_keys, ..good.clone() }, UNSPECIFIED),
        (SecurityModeCommand { replayed_capability: more, ..good.clone() }, mismatch),
        (SecurityModeCommand { replayed_capability: CAPABILITY.with_eutra(0, 0), ..good.clone() }, mismatch),
    ];
    for (command, cause) in cases {
        let (mut bench, expected) = Bench::challenged();
        let octets = expected.security(AES).protect(&command.clone().into());
        assert_eq!(
            bench.octets(octets.unwrap()),
            insecure(cause),
            "{command:?}"
        );

        // A good one is still welcome.
        bench.network = Some(expected.security(AES));
        let did = bench.protected(good.clone());
        assert_eq!(did[1..], [Did::Reported(Event::Secured { ciphering: AES })]);
    }
}

#[test]
fn refuses_a_forged_command_and_one_before_any_challenge() {
    let (mut bench, expected) = Bench::challenged();
    let good = expected
        .security(AES)
        .protect(&command(AES).into())
        .unwrap();
    for i in 0..good.len() {
        let mut forged = good.clone();
        forged[i] ^= 1;
        let did = bench.octets(forged);
        let said_no = did == insecure(UNSPECIFIED);
        // A change can turn it into another message, or into another protocol.
        let other = Did::Reported(Event::Undecodable(DecodeError::WrongEnvelope));
        assert!(
            said_no || did == DROPPED || did == [other],
            "octet {i}: {did:?}"
        );
    }

    let mut bench = Bench::registering();
    assert_eq!(bench.octets(good), insecure(UNSPECIFIED));
}

/// Its answer to a command that it gets twice must not repeat a count.
#[test]
fn keeps_counting_when_the_command_is_repeated() {
    let mut bench = Bench::secured();
    let did = bench.protected(command(AES));
    assert_eq!(did[1..], [Did::Reported(Event::Secured { ciphering: AES })]);
    let changed = bench.protected(command(NasAlgorithm::Null));
    assert_eq!(changed, insecure(UNSPECIFIED));
}

#[test]
fn takes_new_keys_on_a_protected_connection() {
    let mut bench = Bench::secured();
    let (in_use, _) = challenge(2);
    let cause = GmmCause::NgksiAlreadyInUse;
    assert_eq!(bench.protected(in_use.clone()), refused(cause));

    let key_set = KeySet::native(3).unwrap();
    let (challenge, expected) = challenge(2);
    let challenge = AuthenticationRequest {
        key_set,
        ..challenge
    };
    assert_eq!(bench.protected(challenge), answered(expected.res_star));

    bench.network = Some(expected.security(AES));
    let command = SecurityModeCommand {
        key_set,
        ..command(AES)
    };
    let did = bench.protected(command);
    assert_eq!(did[1..], [Did::Reported(Event::Secured { ciphering: AES })]);
    bench.protected(accept());
    assert!(bench.phone().is_registered());
}

#[test]
fn a_repeated_command_for_the_old_keys_leaves_the_new_ones() {
    let mut bench = Bench::secured();
    let key_set = KeySet::native(3).unwrap();
    let (challenge, expected) = challenge(2);
    bench.protected(AuthenticationRequest {
        key_set,
        ..challenge
    });
    let secured = [Did::Reported(Event::Secured { ciphering: AES })];
    assert_eq!(bench.protected(command(AES))[1..], secured);

    bench.network = Some(expected.security(AES));
    let command = SecurityModeCommand {
        key_set,
        ..command(AES)
    };
    assert_eq!(bench.protected(command)[1..], secured);
}

/// TS 24.501 §4.4.4.2.
#[test]
fn trusts_few_messages_without_protection() {
    let guti = IdentityRequest {
        identity: IdentityType::Guti,
    };
    let reject = |cause| Nas::from(RegistrationReject { cause });
    let cause = GmmCause::ProtocolErrorUnspecified;
    for message in [
        accept().into(),
        guti.into(),
        command(AES).into(),
        AuthenticationReject.into(),
        GmmStatus { cause }.into(),
        reject(GmmCause::NotAuthorizedForCag),
        reject(GmmCause::PlmnNotAllowedAtLocation),
    ] {
        let mut bench = Bench::registering();
        assert_eq!(bench.plain(message.clone()), DROPPED, "{message:?}");
    }

    let suci_request = IdentityRequest {
        identity: IdentityType::Suci,
    };
    let identity = Some(suci());
    let response = Did::Said(IdentityResponse { identity }.into());
    assert_eq!(Bench::registering().plain(suci_request), [response]);

    let cause = GmmCause::IllegalUe;
    let rejected = [failed(Failure::Rejected(cause))];
    assert_eq!(Bench::registering().plain(reject(cause)), rejected);
    let (mut challenged, _) = Bench::challenged();
    let rejected = [failed(Failure::AuthenticationRejected)];
    assert_eq!(challenged.plain(AuthenticationReject), rejected);

    // Not even those once the connection is protected.
    for message in [
        suci_request.into(),
        challenge(2).0.into(),
        AuthenticationReject.into(),
        reject(cause),
        accept().into(),
    ] {
        let mut bench = Bench::secured();
        assert_eq!(bench.plain(message.clone()), DROPPED, "{message:?}");
        bench.protected(accept());
        assert_eq!(bench.plain(message.clone()), DROPPED, "{message:?}");
        assert!(bench.phone().is_registered());
    }
}

#[test]
fn a_protected_reject_ends_the_registration() {
    let cause = GmmCause::PlmnNotAllowedAtLocation;
    let did = Bench::secured().protected(RegistrationReject { cause });
    assert_eq!(did, [failed(Failure::Rejected(cause))]);
    let did = Bench::secured().protected(AuthenticationReject);
    assert_eq!(did, [failed(Failure::AuthenticationRejected)]);
}

#[test]
fn answers_what_it_cannot_use_with_a_status() {
    let status = |cause| Did::Said(GmmStatus { cause }.into());
    let mut bench = Bench::registering();
    // Type 0xFF does not exist.
    let error = DecodeError::UnknownType(0xFF);
    let unknown = [
        status(GmmCause::MessageTypeNotImplemented),
        Did::Reported(Event::Undecodable(error)),
    ];
    assert_eq!(bench.octets(vec![0x7E, 0, 0xFF]), unknown);
    let short = Did::Reported(Event::Undecodable(DecodeError::TooShort));
    assert_eq!(bench.octets(vec![0x7E]), [short]);

    let incompatible = || [status(GmmCause::MessageTypeNotCompatible), unexpected()];
    let mut bench = Bench::secured();
    assert_eq!(bench.protected(RegistrationComplete), incompatible());
    bench.protected(accept());
    assert_eq!(bench.protected(accept()), incompatible());

    // Otherwise two sides could answer each other forever.
    let cause = GmmCause::MessageNotCompatible;
    let reported = Did::Reported(Event::ReportedByCore(cause));
    assert_eq!(bench.protected(GmmStatus { cause }), [reported]);
}

#[test]
fn says_who_it_is_when_registered() {
    let mut bench = Bench::secured();
    bench.protected(accept());
    for (identity, answer) in [
        (IdentityType::Suci, Some(suci())),
        (IdentityType::Guti, Some(MobileIdentity::Guti(guti()))),
        (IdentityType::Imei, None),
    ] {
        let answer = Did::Said(IdentityResponse { identity: answer }.into());
        assert_eq!(bench.protected(IdentityRequest { identity }), [answer]);
    }
}

#[test]
fn notices_when_the_radio_fails() {
    for (downlink, failure) in [
        (Downlink::Reject, Failure::NoConnection),
        (Downlink::Release, Failure::ConnectionLost),
    ] {
        let mut bench = Bench::registering();
        assert_eq!(bench.radio(downlink), [failed(failure)]);
        assert_eq!(bench.wait(4 * TIMER), []);
        // It can try again.
        assert!(matches!(bench.register()[..], [Did::Connected(..)]));
    }
}

#[test]
fn ignores_what_does_not_belong_to_the_moment() {
    let mut bench = Bench::new();
    assert_eq!(bench.radio(Downlink::Release), []);
    assert_eq!(bench.plain(challenge(1).0), [unexpected()]);

    bench.register();
    let by_user = Did::Reported(Event::Unexpected { from: USER });
    assert_eq!(bench.register(), [by_user]);

    // Only the gNB of the phone speaks for the network.
    let by_other = Did::Reported(Event::Unexpected { from: PHONE });
    let release = Message::Downlink(Downlink::Release);
    assert_eq!(bench.send(PHONE, release), [by_other]);

    let mut idle = Bench::idle();
    let identity = IdentityType::Suci;
    let late = idle.protected(IdentityRequest { identity });
    assert_eq!(late, [unexpected()]);
}

/// What a phone with keys says when it comes back.
fn second_request() -> RegistrationRequest {
    RegistrationRequest {
        kind: RegistrationKind::Initial,
        follow_on: false,
        key_set: KeySet::native(KEY_SET),
        identity: MobileIdentity::Guti(guti()),
        security_capability: Some(CAPABILITY),
        requested_slices: None,
        container: None,
    }
}

const SECURED: Did = Did::Reported(Event::Secured { ciphering: AES });

/// TS 24.501 §4.4.2.5 and §4.4.6.
#[test]
fn comes_back_with_its_keys() {
    let mut bench = Bench::idle();
    for new_guti in [None, Some(guti())] {
        let did = bench.register();
        let [Did::Connected(_, s_tmsi, first)] = &did[..] else {
            panic!("{did:?}")
        };
        assert_eq!(*s_tmsi, Some(guti().s_tmsi()));
        let network = bench.network.as_mut().unwrap();
        assert_eq!(network.open_initial(first), Ok(second_request()));
        assert!(!bench.phone().is_registered());

        let did = bench.protected(RegistrationAccept {
            guti: new_guti,
            ..accept()
        });
        assert_eq!(did[0], SECURED);
        let registered = Did::Reported(Event::Registered { guti: new_guti });
        assert_eq!(did.last(), Some(&registered));
        assert!(bench.phone().is_registered());
        assert_eq!(bench.wait(4 * TIMER), []);
        bench.radio(Downlink::Release);
    }
}

#[test]
fn a_network_that_lost_the_keys_can_make_new_ones() {
    let mut bench = Bench::idle();
    bench.register();
    let old = bench.network.take();
    // Without protection, although the phone has keys.
    let (in_use, _) = challenge(2);
    let cause = GmmCause::NgksiAlreadyInUse;
    assert_eq!(bench.plain(in_use), refused(cause));
    let key_set = KeySet::native(3).unwrap();
    let (challenge, expected) = challenge(2);
    let challenge = AuthenticationRequest {
        key_set,
        ..challenge
    };
    assert_eq!(bench.plain(challenge), answered(expected.res_star));

    bench.network = Some(expected.security(AES));
    let container = Some(NasContainer(Nas::from(second_request()).encode().unwrap()));
    let did = bench.protected(SecurityModeCommand {
        key_set,
        resend_request: true,
        ..command(AES)
    });
    let complete = Did::Said(SecurityModeComplete { container }.into());
    assert_eq!(did, [complete, SECURED]);

    // The old keys are of no use any more.
    let new = core::mem::replace(&mut bench.network, old);
    assert_eq!(bench.protected(accept()), DROPPED);
    bench.network = new;
    bench.protected(accept());
    assert!(bench.phone().is_registered());
}

#[test]
fn a_network_can_go_on_with_the_old_keys_by_a_command() {
    let mut bench = Bench::idle();
    bench.register();
    let did = bench.protected(command(AES));
    assert!(matches!(
        did[..],
        [Did::Said(Nas::SecurityModeComplete(_)), SECURED]
    ));
    assert_eq!(
        bench.protected(accept())[0],
        Did::Said(RegistrationComplete.into())
    );
}

#[test]
fn a_forged_answer_does_not_cost_a_phone_its_old_keys() {
    let mut bench = Bench::idle();
    bench.register();
    let mut forged = (bench.network.clone().unwrap())
        .protect(&accept().into())
        .unwrap();
    *forged.last_mut().unwrap() ^= 1;
    assert_eq!(bench.octets(forged), DROPPED);
    assert_eq!(bench.plain(accept()), DROPPED);

    // An authentic one that cannot be used secures the connection too.
    let did = bench.protected(RegistrationComplete);
    let cause = GmmCause::MessageTypeNotCompatible;
    let status = Did::Said(GmmStatus { cause }.into());
    assert_eq!(did, [SECURED, status, unexpected()]);
    let cause = GmmCause::IllegalUe;
    assert_eq!(bench.plain(RegistrationReject { cause }), DROPPED);
    bench.protected(accept());
    assert!(bench.phone().is_registered());
}

#[test]
fn starts_without_keys_after_a_failure_or_when_no_count_is_left() {
    let connects_as_new = |bench: &mut Bench| {
        let did = bench.register();
        let [Did::Connected(_, None, first)] = &did[..] else {
            panic!("{did:?}")
        };
        let request = RegistrationRequest {
            key_set: None,
            identity: suci(),
            ..second_request()
        };
        assert_eq!(Nas::decode(first), Ok(request.into()));
    };
    let mut bench = Bench::idle();
    bench.register();
    bench.radio(Downlink::Reject);
    connects_as_new(&mut bench);

    let mut bench = Bench::idle();
    let saved = serde_json::to_string(&bench.sim).unwrap();
    // It has sent a Security Mode Complete and a Registration Complete.
    let used_up = saved.replace("\"next_sent\":2", "\"next_sent\":16777216");
    assert_ne!(used_up, saved);
    bench.sim = serde_json::from_str(&used_up).unwrap();
    connects_as_new(&mut bench);
}

#[test]
fn a_connected_phone_does_not_start_again() {
    let mut bench = Bench::secured();
    bench.protected(accept());
    let by_user = Did::Reported(Event::Unexpected { from: USER });
    assert_eq!(bench.register(), [by_user]);
    assert!(bench.phone().is_registered());
}

#[test]
fn a_saved_phone_continues_as_if_nothing_happened() {
    let copy = |bench: &Bench| {
        let saved = serde_json::to_string(&bench.sim).unwrap();
        let sim: Sim<Phone> = serde_json::from_str(&saved).unwrap();
        let network = bench.network.clone();
        (saved, Bench { sim, network })
    };
    let (mut challenged, expected) = Bench::challenged();
    let (_, mut restored) = copy(&challenged);
    for bench in [&mut challenged, &mut restored] {
        bench.network = Some(expected.security(AES));
    }
    for message in [Nas::from(command(AES)), accept().into()] {
        assert_eq!(
            restored.protected(message.clone()),
            challenged.protected(message)
        );
        assert_eq!(copy(&restored).0, copy(&challenged).0);
        restored = copy(&restored).1;
    }
    assert!(restored.phone().is_registered());
}

#[test]
fn debug_output_hides_the_keys_and_the_identity() {
    let (bench, _) = Bench::challenged();
    let text = format!("{:?} {:?}", bench.phone(), config());
    for secret in ["1, 1, 1", "2, 2, 2", "0000000001"] {
        assert!(!text.contains(secret), "{text}");
    }
}

#[test]
fn belongs_to_its_network() {
    let config = Config {
        network: "001-01".parse().unwrap(),
        ..config()
    };
    assert_eq!(Phone::new(config).err(), Some(WrongNetwork));
}
