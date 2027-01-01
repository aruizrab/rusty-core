//! A phone against a scripted network.

#![expect(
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
    AccessType, Algorithm, AuthenticationFailure, AuthenticationReject, AuthenticationRequest,
    AuthenticationResponse, DecodeError, GmmCause, GmmStatus, IdentityRequest, IdentityResponse,
    IdentityType, KeySet, Message as Nas, MobileIdentity, NasContainer,
    NetworkDeregistrationRequest, RegistrationAccept, RegistrationComplete, RegistrationKind,
    RegistrationReject, RegistrationRequest, SecurityModeCommand, SecurityModeComplete,
    SecurityModeReject, UeSecurityCapability,
};
use rusty_core_codec::ngap::RrcEstablishmentCause;
use rusty_core_crypto::{
    NasAlgorithm,
    key::{K, Opc},
};
use rusty_core_sim::Sim;
use rusty_core_types::Imeisv;
use rusty_core_ue::{
    Command, Config, Departure, Downlink, Event, Failure, Message, Phone, WrongNetwork,
};

/// T3510 and T3520.
const TIMER: Duration = Duration::from_secs(15);
/// A [`MOMENT`] before [`TIMER`].
const ALMOST: Duration = Duration::from_nanos(14_999_999_999);
/// T3511.
const SHORT_PAUSE: Duration = Duration::from_secs(10);
/// T3502.
const LONG_PAUSE: Duration = Duration::from_mins(12);
/// Longer than any timer of the phone.
const FOREVER: Duration = Duration::from_hours(1);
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

fn will_retry(after: Duration) -> Did {
    Did::Reported(Event::WillRetry { after })
}

/// The phone gives up, but doubts the reason. Returns how long T3247 still runs.
#[track_caller]
fn doubts(did: &[Did], failure: Failure) -> Duration {
    let [first, Did::Reported(Event::WillRetry { after })] = did else {
        panic!("{did:?}")
    };
    assert_eq!(*first, failed(failure));
    assert!(*after <= FOREVER);
    *after
}

/// The phone gives up for now, and will try again soon.
fn gives_up(failure: Failure) -> [Did; 3] {
    [Did::Left, failed(failure), will_retry(SHORT_PAUSE)]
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
        Did::Said(AuthenticationResponse::ResStar(res_star).into()),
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
            reads_extended_refusals: false,
            sessions: None,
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
            device: "imeisv-0020893000000101".parse().unwrap(),
            k: K::from_bytes(0x8baf_473f_2f8f_d094_87cc_cbd7_097c_6862_u128.to_be_bytes()),
            opc: Opc::from_bytes(0x8e27_b6af_0e69_2e75_0f32_667a_3b14_605d_u128.to_be_bytes()),
            concealment_key: None,
            slices: Vec::new(),
            knows_full_slices: false,
            movement: None,
            enforces_rates: false,
            traffic: None,
            habits: None,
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
    let did = bench.plain(AuthenticationReject::default());
    doubts(&did, Failure::AuthenticationRejected);
    assert!(!bench.phone().is_registered());
}

#[test]
fn refuses_a_challenge_that_is_not_for_5g() {
    let mut bench = Bench::registering();
    let (challenge, _) = challenge_with(1, 1, [0x7F, 0xFF]);
    let cause = GmmCause::Non5gAuthenticationUnacceptable;
    assert_eq!(bench.plain(challenge), refused(cause));
}

#[test]
fn refuses_an_old_challenge_and_says_where_to_go_on() {
    let mut bench = Bench::registering();
    let (first, expected) = challenge(5);
    assert_eq!(bench.plain(first.clone()), answered(expected.res_star));
    bench.plain(challenge_with(9, 1, [0x80, 0]).0);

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
    let (forged, _) = challenge_with(9, 7, [0x80, 0]);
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
    assert_eq!(bench.wait(MOMENT), gives_up(Failure::NoAnswer));
}

/// TS 24.501 §5.4.1.3.3. The SIM would refuse the second one as old.
#[test]
fn answers_the_same_challenge_again() {
    let mut bench = Bench::registering();
    let (first, expected) = challenge(1);
    assert_eq!(bench.plain(first.clone()), answered(expected.res_star));
    let res_star = expected.res_star;
    let again = [Did::Said(AuthenticationResponse::ResStar(res_star).into())];
    for _ in 0..4 {
        bench.wait(Duration::from_secs(2));
        assert_eq!(bench.plain(first.clone()), again);
    }
    // The keys are still good.
    bench.network = Some(expected.security(AES));
    let did = bench.protected(command(AES));
    assert_eq!(did[1..], [SECURED]);
}

/// The first keys go with the last number that the network gave them.
#[test]
fn the_same_challenge_can_come_with_another_key_set() {
    let (mut bench, expected) = Bench::challenged();
    let key_set = KeySet::native(5).unwrap();
    let (first, _) = challenge(1);
    let did = bench.plain(AuthenticationRequest { key_set, ..first });
    assert!(matches!(did[..], [Did::Said(_)]));
    bench.network = Some(expected.security(AES));
    let command = SecurityModeCommand {
        key_set,
        ..command(AES)
    };
    assert_eq!(bench.protected(command)[1..], [SECURED]);
}

/// T3516.
#[test]
fn forgets_its_answer_after_a_while() {
    let old = GmmCause::SynchronizationFailure;
    let is_forgotten = |bench: &mut Bench, first: AuthenticationRequest| {
        let did = bench.plain(first);
        did.last() == Some(&Did::Reported(Event::ChallengeRefused(old)))
    };
    let other_key_set = |key_set, challenge| AuthenticationRequest {
        key_set: KeySet::native(key_set).unwrap(),
        ..challenge
    };
    // Other challenges keep T3510 from expiring, and replace the answer.
    let (mut bench, _) = Bench::challenged();
    bench.plain(challenge(2).0);
    assert!(is_forgotten(&mut bench, challenge(1).0));

    let mut bench = Bench::secured();
    bench.protected(accept());
    let (challenge, _) = challenge(2);
    let challenge = other_key_set(3, challenge);
    bench.protected(challenge.clone());
    bench.wait(Duration::from_secs(29));
    assert_eq!(bench.protected(challenge.clone()).len(), 1);
    bench.wait(Duration::from_secs(1));
    let did = bench.protected(challenge);
    assert_eq!(did[1..], [Did::Reported(Event::ChallengeRefused(old))]);
}

#[test]
fn gives_up_on_a_network_that_fails_three_times() {
    let mut bench = Bench::registering();
    let (forged, _) = challenge_with(9, 1, [0x80, 0]);
    bench.plain(forged.clone());
    bench.plain(forged.clone());

    let did = bench.plain(forged);

    assert_eq!(did[..2], refused(GmmCause::MacFailure));
    let gives_up = [Did::Left, failed(Failure::NetworkNotGenuine)];
    assert_eq!(did[2..], gives_up);
    // It does not go back to a cell that it does not trust.
    assert_eq!(bench.wait(FOREVER), []);
}

#[test]
fn gives_up_on_a_network_that_stays_silent() {
    let mut bench = Bench::registering();
    assert_eq!(bench.wait(ALMOST), []);
    assert_eq!(bench.wait(MOMENT), gives_up(Failure::NoAnswer));

    let mut bench = Bench::registering();
    bench.wait(ALMOST);
    bench.plain(challenge_with(9, 1, [0x80, 0]).0);
    assert_eq!(bench.wait(ALMOST), []);
    let gives_up = [Did::Left, failed(Failure::NetworkNotGenuine)];
    assert_eq!(bench.wait(MOMENT), gives_up);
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
    let reject = |cause| Nas::from(RegistrationReject::new(cause));
    let cause = GmmCause::ProtocolErrorUnspecified;
    for message in [
        accept().into(),
        guti.into(),
        command(AES).into(),
        AuthenticationReject::default().into(),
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
    let did = Bench::registering().plain(reject(cause));
    doubts(&did, Failure::Rejected(cause));
    let (mut challenged, _) = Bench::challenged();
    let did = challenged.plain(AuthenticationReject::default());
    doubts(&did, Failure::AuthenticationRejected);

    // Not even those once the connection is protected.
    for message in [
        suci_request.into(),
        challenge(2).0.into(),
        AuthenticationReject::default().into(),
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
    // The second is an abnormal case for a phone that is no IAB-node (TS 24.501 §5.5.1.2.5).
    for cause in [
        GmmCause::PlmnNotAllowedAtLocation,
        GmmCause::IabNodeNotAuthorized,
    ] {
        let did = Bench::secured().protected(RegistrationReject::new(cause));
        let retry = will_retry(SHORT_PAUSE);
        assert_eq!(did, [failed(Failure::Rejected(cause)), retry]);
    }
    let did = Bench::secured().protected(AuthenticationReject::default());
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
    assert_eq!(bench.protected(RegistrationComplete), incompatible());

    // Otherwise two sides could answer each other forever.
    let cause = GmmCause::MessageNotCompatible;
    let reported = Did::Reported(Event::ReportedByCore(cause));
    assert_eq!(bench.protected(GmmStatus { cause }), [reported]);
}

fn device() -> Imeisv {
    common::config().device
}

#[test]
fn says_who_it_is_when_registered() {
    let mut bench = Bench::secured();
    bench.protected(accept());
    for (identity, answer) in [
        (IdentityType::Suci, Some(suci())),
        (IdentityType::Guti, Some(MobileIdentity::Guti(guti()))),
        (
            IdentityType::Imei,
            Some(MobileIdentity::Imei(device().imei())),
        ),
        (IdentityType::Imeisv, Some(MobileIdentity::Imeisv(device()))),
        (IdentityType::MacAddress, None),
    ] {
        let answer = Did::Said(IdentityResponse { identity: answer }.into());
        assert_eq!(bench.protected(IdentityRequest { identity }), [answer]);
    }
}

#[test]
fn notices_when_the_radio_fails() {
    for (downlink, failure) in [
        (Downlink::Reject { wait: None }, Failure::NoConnection),
        (Downlink::Release, Failure::ConnectionLost),
    ] {
        let mut bench = Bench::registering();
        let expected = [failed(failure), will_retry(SHORT_PAUSE)];
        assert_eq!(bench.radio(downlink), expected);
        assert_eq!(bench.wait(SHORT_PAUSE.checked_sub(MOMENT).unwrap()), []);
        assert!(matches!(bench.wait(MOMENT)[..], [Did::Connected(..)]));
    }
}

#[test]
fn ignores_what_does_not_belong_to_the_moment() {
    let mut bench = Bench::new();
    assert_eq!(bench.radio(Downlink::Release), []);
    assert_eq!(bench.plain(challenge(1).0), [unexpected()]);

    bench.register();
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
        reads_extended_refusals: false,
        sessions: None,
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
        assert_eq!(network.open_initial(first), Ok(second_request().into()));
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
    assert_eq!(bench.plain(RegistrationReject::new(cause)), DROPPED);
    bench.protected(accept());
    assert!(bench.phone().is_registered());
}

#[test]
fn starts_without_keys_when_no_count_is_left() {
    let mut bench = Bench::idle();
    bench.leave_counts(0);
    assert_eq!(request_in(&bench.register()), without_keys());
}

/// The request in the open, which has to be the last thing that the phone did.
fn request_in(did: &[Did]) -> RegistrationRequest {
    match did.last() {
        Some(Did::Connected(_, _, first)) => match Nas::decode(first) {
            Ok(Nas::RegistrationRequest(request)) => request,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

/// What a phone says that only has its temporary identity.
fn without_keys() -> RegistrationRequest {
    RegistrationRequest {
        key_set: None,
        ..second_request()
    }
}

/// What a phone says that has nothing.
fn first_request() -> RegistrationRequest {
    RegistrationRequest {
        identity: suci(),
        ..without_keys()
    }
}

/// TS 24.501 §4.4.3.5.
#[test]
fn ends_the_connection_when_no_count_is_left() {
    let mut bench = Bench::secured();
    bench.protected(accept());
    bench.leave_counts(1);
    let identity = IdentityType::Suci;
    assert_eq!(bench.protected(IdentityRequest { identity }).len(), 1);
    let did = bench.protected(IdentityRequest { identity });
    let failure = Failure::ConnectionLost;
    assert!(matches!(did[0], Did::Reported(Event::NotSent(_))));
    let left = [Did::Left, Did::Reported(Event::Disconnected(failure))];
    assert_eq!(did[1..], left);
    assert!(bench.phone().is_registered());
    assert_eq!(request_in(&bench.register()), without_keys());
}

/// TS 24.501 §5.5.1.2.7.
#[test]
fn tries_five_times_and_then_makes_a_long_pause() {
    let mut bench = Bench::idle();
    bench.register();
    for _ in 0..2 {
        for _ in 1..5 {
            assert_eq!(bench.wait(TIMER), gives_up(Failure::NoAnswer));
            assert_eq!(bench.wait(SHORT_PAUSE.checked_sub(MOMENT).unwrap()), []);
            assert!(matches!(bench.wait(MOMENT)[..], [Did::Connected(..)]));
        }
        assert_eq!(
            bench.wait(TIMER),
            [Did::Left, failed(Failure::NoAnswer), will_retry(LONG_PAUSE)]
        );
        assert_eq!(bench.wait(LONG_PAUSE.checked_sub(MOMENT).unwrap()), []);
        // It forgot what it had.
        assert_eq!(request_in(&bench.wait(MOMENT)), first_request());
    }
}

/// Success starts the count of attempts again.
#[test]
fn counts_only_failures_in_a_row() {
    let mut bench = Bench::idle();
    for _ in 0..3 {
        bench.register();
        for _ in 0..4 {
            assert_eq!(bench.wait(TIMER), gives_up(Failure::NoAnswer));
            bench.wait(SHORT_PAUSE);
        }
        bench.protected(accept());
        assert!(bench.phone().is_registered());
        bench.radio(Downlink::Release);
    }
}

/// The network may have got the request, so the next one needs a higher count.
#[test]
fn tries_again_with_its_keys() {
    let mut bench = Bench::idle();
    let first = bench.register();
    bench.wait(TIMER);
    let second = bench.wait(SHORT_PAUSE);
    let network = bench.network.as_mut().unwrap();
    for did in [first, second] {
        let [Did::Connected(_, Some(_), octets)] = &did[..] else {
            panic!("{did:?}")
        };
        assert_eq!(network.open_initial(octets), Ok(second_request().into()));
    }
}

/// TS 24.501 §5.5.1.2.5 and §5.5.1.2.7.
#[test]
fn what_follows_a_reject_depends_on_the_cause() {
    let rejected = |cause| {
        let mut bench = Bench::idle();
        bench.register();
        let mut did = bench.protected(RegistrationReject::new(cause));
        assert_eq!(did.remove(0), SECURED);
        assert_eq!(did.remove(0), failed(Failure::Rejected(cause)));
        bench.radio(Downlink::Release);
        (bench, did)
    };
    for cause in [
        GmmCause::IllegalUe,
        GmmCause::ServicesNotAllowed,
        GmmCause::NoSuitableCells,
        GmmCause::ServingNetworkNotAuthorized,
    ] {
        let (mut bench, did) = rejected(cause);
        assert_eq!(did, []);
        assert_eq!(bench.wait(FOREVER), []);
        assert_eq!(request_in(&bench.register()), first_request());
    }

    let has_keys = |bench: &mut Bench, did: &[Did]| {
        let [Did::Connected(_, _, octets)] = did else {
            panic!("{did:?}")
        };
        let network = bench.network.as_mut().unwrap();
        assert_eq!(network.open_initial(octets), Ok(second_request().into()));
    };
    let (mut bench, did) = rejected(GmmCause::NoNetworkSlicesAvailable);
    assert_eq!(did, []);
    assert_eq!(bench.wait(FOREVER), []);
    let did = bench.register();
    has_keys(&mut bench, &did);

    let (mut bench, did) = rejected(GmmCause::Congestion);
    assert_eq!(did, [will_retry(SHORT_PAUSE)]);
    let did = bench.wait(SHORT_PAUSE);
    has_keys(&mut bench, &did);

    let (mut bench, did) = rejected(GmmCause::ProtocolErrorUnspecified);
    assert_eq!(did, [will_retry(LONG_PAUSE)]);
    assert_eq!(request_in(&bench.wait(LONG_PAUSE)), first_request());
}

/// The causes of TS 24.501 §5.3.20.2 that stop a phone. The first ones are about its SIM.
const DOUBTED: [GmmCause; 10] = [
    GmmCause::IllegalUe,
    GmmCause::IllegalMe,
    GmmCause::ServicesNotAllowed,
    GmmCause::N1ModeNotAllowed,
    GmmCause::PlmnNotAllowed,
    GmmCause::TrackingAreaNotAllowed,
    GmmCause::RoamingNotAllowed,
    GmmCause::NoSuitableCells,
    GmmCause::ServingNetworkNotAuthorized,
    GmmCause::NoNetworkSlicesAvailable,
];

#[test]
fn tries_again_after_a_reject_that_anyone_can_send() {
    for cause in DOUBTED {
        let mut bench = Bench::registering();
        let did = bench.plain(RegistrationReject::new(cause));
        let after = doubts(&did, Failure::Rejected(cause));
        assert!(after >= FOREVER / 2, "{cause:?}: {after:?}");
        bench.radio(Downlink::Release);
        assert_eq!(bench.wait(after.saturating_sub(MOMENT)), []);
        assert_eq!(request_in(&bench.wait(MOMENT)), first_request());
        assert_eq!(bench.wait(ALMOST), [], "only once");
    }
    // These do not stop it. T3247 runs, but the phone does not wait for it.
    for cause in [
        GmmCause::RedirectionToEpcRequired,
        GmmCause::Non3gppAccessNotAllowed,
    ] {
        let mut bench = Bench::registering();
        let did = bench.plain(RegistrationReject::new(cause));
        assert_eq!(did, gives_up(Failure::Rejected(cause))[1..]);
        // A refusal just before it can end finds it running. If it started anew, it would
        // hardly ever be over so soon.
        bench.wait((FOREVER / 2).saturating_sub(MOMENT));
        bench.register();
        let did = bench.plain(RegistrationReject::new(GmmCause::IllegalUe));
        let after = doubts(&did, Failure::Rejected(GmmCause::IllegalUe));
        assert!(after <= FOREVER / 2 + MOMENT, "{cause:?}: {after:?}");
    }
}

/// The phone tries again soon anyway, so the end of T3247 changes nothing.
#[test]
fn t3247_does_not_shorten_other_pauses() {
    let cause = GmmCause::RedirectionToEpcRequired;
    let mut bench = Bench::registering();
    let mut passed = Duration::ZERO;
    while passed < FOREVER * 3 / 2 {
        let did = bench.plain(RegistrationReject::new(cause));
        let after = doubts(&did, Failure::Rejected(cause));
        bench.radio(Downlink::Release);
        assert_eq!(bench.wait(after.saturating_sub(MOMENT)), []);
        assert_eq!(request_in(&bench.wait(MOMENT)), first_request());
        passed += after;
    }
}

#[test]
fn starts_to_count_anew_after_t3247() {
    let mut bench = Bench::registering();
    for _ in 0..4 {
        assert_eq!(bench.wait(TIMER), gives_up(Failure::NoAnswer));
        bench.wait(SHORT_PAUSE);
    }
    let cause = GmmCause::NoNetworkSlicesAvailable;
    let did = bench.plain(RegistrationReject::new(cause));
    bench.wait(doubts(&did, Failure::Rejected(cause)));
    // The fifth failure in a row would bring a long pause.
    assert_eq!(bench.wait(TIMER), gives_up(Failure::NoAnswer));
}

#[test]
fn t3247_is_different_each_time() {
    let mut bench = Bench::new();
    let cause = GmmCause::NoSuitableCells;
    let mut all = Vec::new();
    bench.register();
    for _ in 0..30 {
        let did = bench.plain(RegistrationReject::new(cause));
        let after = doubts(&did, Failure::Rejected(cause));
        all.push(after);
        bench.wait(after);
    }
    let in_first_half = all.iter().filter(|after| **after < FOREVER * 3 / 4).count();
    assert!((5..=25).contains(&in_first_half), "{all:?}");
}

/// How often the phone is refused without protection until it does not try again.
fn refusals_until_it_stops(bench: &mut Bench, cause: GmmCause) -> u32 {
    for number in 1..=20 {
        let did = bench.plain(RegistrationReject::new(cause));
        bench.radio(Downlink::Release);
        if did == [failed(Failure::Rejected(cause))] {
            assert_eq!(bench.wait(FOREVER * 2), []);
            return number;
        }
        let after = doubts(&did, Failure::Rejected(cause));
        assert_eq!(request_in(&bench.wait(after)), first_request());
    }
    20
}

#[test]
fn believes_a_refusal_that_comes_too_often() {
    for (cause, expected) in [
        (GmmCause::IllegalUe, 11),
        (GmmCause::ServicesNotAllowed, 11),
        (GmmCause::N1ModeNotAllowed, 10),
        (GmmCause::NoSuitableCells, 20),
    ] {
        let mut bench = Bench::registering();
        assert_eq!(refusals_until_it_stops(&mut bench, cause), expected);
    }
    // To be told to register does not reset the counters, nor does switching it off.
    let cause = GmmCause::IllegalUe;
    let mut bench = Bench::registering();
    refusals_until_it_stops(&mut bench, cause);
    bench.send(USER, Message::Command(Command::SwitchOff));
    bench.register();
    assert_eq!(refusals_until_it_stops(&mut bench, cause), 1);
    // Both kinds have their own.
    let cause = GmmCause::N1ModeNotAllowed;
    bench.register();
    assert_eq!(refusals_until_it_stops(&mut bench, cause), 10);

    // A registration does.
    bench.register();
    let (challenge, expected) = challenge(1);
    bench.plain(challenge);
    bench.network = Some(expected.security(AES));
    bench.protected(command(AES));
    bench.protected(accept());
    assert!(bench.phone().is_registered());
    // It leaves without its keys, so that nothing is protected.
    bench.network = None;
    bench.radio(Downlink::Release);
    bench.register();
    for _ in 0..10 {
        let cause = GmmCause::IllegalUe;
        let did = bench.plain(RegistrationReject::new(cause));
        let after = doubts(&did, Failure::Rejected(cause));
        assert_eq!(request_in(&bench.wait(after)), first_request());
    }
    let cause = GmmCause::N1ModeNotAllowed;
    assert_eq!(refusals_until_it_stops(&mut bench, cause), 10);
}

/// After that, a refusal without protection has its full effect too.
#[test]
fn believes_a_protected_refusal() {
    for cause in [GmmCause::IllegalUe, GmmCause::N1ModeNotAllowed] {
        let refusal = RegistrationReject::new(cause);
        let mut bench = Bench::secured();
        let expected = [failed(Failure::Rejected(cause))];
        assert_eq!(bench.protected(refusal.clone()), expected);
        bench.radio(Downlink::Release);
        assert_eq!(bench.wait(FOREVER), []);
        bench.network = None;
        bench.register();
        assert_eq!(bench.plain(refusal), expected);
        bench.radio(Downlink::Release);
        assert_eq!(bench.wait(FOREVER), []);
    }
}

/// TS 24.501 §5.4.1.3.5.
#[test]
fn an_authentication_reject_is_about_the_sim() {
    let mut bench = Bench::registering();
    for number in 1..=10 {
        // The phone only expects a reject after a challenge.
        bench.plain(challenge(number).0);
        let did = bench.plain(AuthenticationReject::default());
        bench.radio(Downlink::Release);
        let after = doubts(&did, Failure::AuthenticationRejected);
        assert_eq!(request_in(&bench.wait(after)), first_request());
    }
    // It counts together with the causes that are about the SIM.
    let cause = GmmCause::IllegalUe;
    assert_eq!(refusals_until_it_stops(&mut bench, cause), 1);

    // A protected one counts fully, also if the phone is registered or wants to leave.
    let leave = |mut bench: Bench| {
        bench.send(USER, Message::Command(Command::Deregister));
        bench
    };
    for mut bench in [
        Bench::secured(),
        Bench::registered(),
        leave(Bench::registered()),
    ] {
        bench.protected(AuthenticationReject::default());
        bench.network = None;
        bench.register();
        assert_eq!(refusals_until_it_stops(&mut bench, cause), 1);
    }
    // One without protection counts once, also if the phone wants to leave.
    let mut bench = leave(Bench::idle());
    bench.network = None;
    bench.plain(challenge(2).0);
    let rejected = Event::Deregistered(Departure::AuthenticationRejected);
    assert_eq!(
        bench.plain(AuthenticationReject::default()),
        [Did::Reported(rejected)]
    );
    bench.register();
    assert_eq!(refusals_until_it_stops(&mut bench, cause), 10);
}

/// The network removed it, but did not refuse a registration (TS 24.501 §5.5.2.3.2).
#[test]
fn a_removed_phone_doubts_as_before() {
    let cause = GmmCause::IllegalUe;
    let mut bench = Bench::registered();
    bench.protected(NetworkDeregistrationRequest {
        register_again: false,
        access: AccessType::ThreeGpp,
        cause: Some(cause),
        wait: None,
    });
    bench.network = None;
    bench.radio(Downlink::Release);
    bench.send(USER, Message::Command(Command::SwitchOff));
    bench.register();
    assert_eq!(refusals_until_it_stops(&mut bench, cause), 11);
}

/// TS 24.008 §11.2.
#[test]
fn t3247_stops_when_the_phone_is_switched_off() {
    let refusal = RegistrationReject::new(GmmCause::IllegalUe);
    let failure = Failure::Rejected(refusal.cause);
    let mut bench = Bench::registering();
    let after = doubts(&bench.plain(refusal.clone()), failure);
    bench.radio(Downlink::Release);
    bench.wait(after.saturating_sub(MOMENT));
    bench.send(USER, Message::Command(Command::SwitchOff));
    bench.register();
    // It starts anew.
    assert!(doubts(&bench.plain(refusal), failure) >= FOREVER / 2);
    bench.radio(Downlink::Release);
    // The old one does not end the new one.
    assert_eq!(bench.wait((FOREVER / 2).saturating_sub(MOMENT)), []);
}

#[test]
fn does_not_try_again_when_it_should_not() {
    let refused = || {
        let mut bench = Bench::registering();
        let cause = GmmCause::IllegalUe;
        bench.plain(RegistrationReject::new(cause));
        bench.radio(Downlink::Release);
        bench
    };
    // Because it is told to leave.
    for command in [Command::Deregister, Command::SwitchOff] {
        let mut bench = refused();
        bench.send(USER, Message::Command(command));
        assert_eq!(bench.wait(FOREVER), []);
    }
    // Because it is registering.
    let mut bench = refused();
    assert_eq!(request_in(&bench.register()), first_request());
    let (challenge, expected) = challenge(1);
    bench.plain(challenge);
    bench.network = Some(expected.security(AES));
    bench.protected(command(AES));
    bench.protected(accept());
    assert_eq!(bench.wait(FOREVER), []);
    assert!(bench.phone().is_registered());
}

#[test]
fn starts_again_at_any_time_when_it_is_told_to() {
    let mut bench = Bench::registering();
    let did = bench.register();
    assert_eq!(did[0], Did::Left);
    assert_eq!(request_in(&did), first_request());
    // Only the timer of the second one runs.
    bench.wait(ALMOST);
    assert_eq!(bench.wait(MOMENT), gives_up(Failure::NoAnswer));
    // Not one more for the pause that it cuts short.
    bench.register();
    assert_eq!(bench.wait(ALMOST), []);

    let mut bench = Bench::secured();
    bench.protected(accept());
    let did = bench.register();
    let [Did::Left, Did::Connected(_, _, first)] = &did[..] else {
        panic!("{did:?}")
    };
    let network = bench.network.as_mut().unwrap();
    assert_eq!(network.open_initial(first), Ok(second_request().into()));
    assert!(!bench.phone().is_registered());
}

/// TS 24.501 §5.5.1.2.8 c: the network did not get the first answer.
#[test]
fn confirms_a_repeated_accept_again() {
    let mut bench = Bench::secured();
    bench.protected(accept());
    let complete = || Did::Said(RegistrationComplete.into());
    assert_eq!(bench.protected(accept()), [complete()]);
    let guti = "5g-guti-9997001004100000002".parse().ok();
    let new = RegistrationAccept { guti, ..accept() };
    let registered = Did::Reported(Event::Registered { guti });
    assert_eq!(bench.protected(new), [complete(), registered]);
}

/// TS 24.501 §4.4.3.5.
#[test]
fn takes_new_keys_while_it_is_registered() {
    let mut bench = Bench::secured();
    bench.protected(accept());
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
    // There is no request to repeat.
    let complete = Did::Said(SecurityModeComplete { container: None }.into());
    assert_eq!(bench.protected(command), [complete, SECURED]);
    assert!(bench.phone().is_registered());
    assert_eq!(bench.wait(FOREVER), []);

    bench.radio(Downlink::Release);
    let did = bench.register();
    let [Did::Connected(_, _, first)] = &did[..] else {
        panic!("{did:?}")
    };
    let request = RegistrationRequest {
        key_set: Some(key_set),
        ..second_request()
    };
    let network = bench.network.as_mut().unwrap();
    assert_eq!(network.open_initial(first), Ok(request.into()));
}

/// TS 24.501 §5.4.1.3.5 and §5.4.1.3.7.
#[test]
fn a_registered_phone_does_not_trust_every_challenge() {
    let forged = || AuthenticationRequest {
        key_set: KeySet::native(3).unwrap(),
        ..challenge_with(9, 1, [0x80, 0]).0
    };
    let distrusts = || {
        let failure = Failure::NetworkNotGenuine;
        [Did::Left, Did::Reported(Event::Disconnected(failure))]
    };
    let registered = || {
        let mut bench = Bench::secured();
        bench.protected(accept());
        assert_eq!(bench.protected(forged()), refused(GmmCause::MacFailure));
        bench
    };
    let mut bench = registered();
    bench.protected(forged());
    assert_eq!(bench.protected(forged())[2..], distrusts());
    assert!(bench.phone().is_registered());

    let mut bench = registered();
    assert_eq!(bench.wait(ALMOST), []);
    assert_eq!(bench.wait(MOMENT), distrusts());
    assert!(bench.phone().is_registered());

    let mut bench = registered();
    let rejected = Event::Deregistered(Departure::AuthenticationRejected);
    let did = bench.protected(AuthenticationReject::default());
    assert_eq!(did, [Did::Reported(rejected)]);
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(FOREVER), []);
    assert_eq!(request_in(&bench.register()), first_request());
}

#[test]
fn a_saved_phone_continues_as_if_nothing_happened() {
    let copy = |bench: &Bench| {
        let saved = serde_json::to_string(&bench.sim).unwrap();
        let sim: Sim<Phone> = serde_json::from_str(&saved).unwrap();
        let network = bench.network.clone();
        (
            saved,
            Bench {
                sim,
                network,
                listens: None,
                rests_at: None,
                sent: None,
            },
        )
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

/// It may still hear what the gNB sent before (TS 38.300 §9.2.6).
#[test]
fn ignores_what_belongs_to_a_connection_that_it_dropped() {
    let mut bench = Bench::registering();
    bench
        .sim
        .send(USER, PHONE, Message::Command(Command::Register), &mut ());
    bench.sim.run_until(bench.sim.now(), &mut ());
    let nothing: [Did; 0] = [];
    assert_eq!(bench.plain(challenge(1).0), nothing);
    assert_eq!(bench.radio(Downlink::Release), nothing);
    assert_eq!(bench.radio(Downlink::Reject { wait: None }), nothing);
    // Another attempt was the first one.
    assert_eq!(bench.radio(Downlink::Heard(0)), nothing);
    assert_eq!(bench.plain(challenge(1).0), nothing);

    assert_eq!(bench.radio(Downlink::Heard(1)), nothing);
    let (challenge, expected) = challenge(2);
    let response = AuthenticationResponse::ResStar(expected.res_star);
    assert_eq!(bench.plain(challenge)[0], Did::Said(response.into()));
}
