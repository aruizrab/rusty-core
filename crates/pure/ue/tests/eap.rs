//! A phone answers EAP-AKA' (TS 24.501 §5.4.1.2).

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::time::Duration;

use common::{Bench, Did, Expected, KEY_SET, accept, command, milenage, rand, sqn};
use rusty_core_codec::{
    eap::{self, ChallengeRequest, Message, Packet},
    nas::{
        AuthenticationChallenge, AuthenticationFailure, AuthenticationReject,
        AuthenticationRequest, AuthenticationResponse, EapSuccess, GmmCause, KeySet,
        SecurityModeCommand,
    },
};
use rusty_core_crypto::{
    EapKeys, NasAlgorithm,
    key::{CkPrime, KAmf, KAut, KSeaf, Res},
};
use rusty_core_ue::{EapRefusal, Event, Failure};

const NETWORK: &str = "5G:mnc070.mcc999.3gppnetwork.org";
const AES: NasAlgorithm = NasAlgorithm::Aes;
/// T3520.
const CHALLENGE_TIMEOUT: Duration = Duration::from_secs(15);

/// What the home network makes for a counter.
struct Home {
    request: ChallengeRequest,
    k_aut: KAut,
    res: Res,
    expected: Expected,
}

impl Home {
    fn new(counter: u64) -> Self {
        Self::with(1, counter, [0x80, 0], NETWORK)
    }

    fn with(k: u8, counter: u64, amf: [u8; 2], network: &str) -> Self {
        let milenage = milenage(k);
        let rand = rand(counter);
        let sqn = *sqn(counter).to_be_bytes().last_chunk().unwrap();
        let hidden = milenage.f5(&rand).mask(sqn);
        let code = milenage.f1(&rand, sqn, amf);
        let autn = [&hidden[..], &amf, code.as_bytes()].concat();
        let (ck, ik) = (milenage.f3(&rand), milenage.f4(&rand));
        let (ck, ik) = CkPrime::derive(&ck, &ik, network, hidden).unwrap();
        let EapKeys { k_aut, k_ausf } = EapKeys::derive(&ck, &ik, "999700000000001");
        let k_seaf = KSeaf::derive(&k_ausf, network).unwrap();
        Self {
            request: ChallengeRequest {
                rand,
                autn: autn.try_into().unwrap(),
                kdfs: vec![eap::KDF],
                network: network.into(),
            },
            k_aut,
            res: milenage.f2(&rand),
            expected: Expected {
                res_star: [0; 16],
                k_amf: KAmf::derive(&k_seaf, "999700000000001", &[0, 0]).unwrap(),
            },
        }
    }

    fn packet(&self) -> Packet {
        self.request.packet(7, &self.k_aut)
    }

    fn response(&self) -> Packet {
        eap::challenge_response(7, &self.res, &self.k_aut)
    }
}

fn carry(packet: Packet) -> AuthenticationRequest {
    carry_with(KEY_SET, packet)
}

fn carry_with(key_set: u8, packet: Packet) -> AuthenticationRequest {
    AuthenticationRequest {
        key_set: KeySet::native(key_set).unwrap(),
        abba: vec![0, 0],
        challenge: AuthenticationChallenge::Eap(packet),
    }
}

fn says(packet: Packet) -> Did {
    Did::Said(AuthenticationResponse::Eap(packet).into())
}

fn answered(home: &Home) -> [Did; 2] {
    let authenticated = Did::Reported(Event::NetworkAuthenticated);
    [says(home.response()), authenticated]
}

fn refused(packet: Packet, reason: EapRefusal) -> [Did; 2] {
    let event = Event::EapChallengeRefused(reason);
    [says(packet), Did::Reported(event)]
}

fn success(key_set: u8) -> SecurityModeCommand {
    SecurityModeCommand {
        key_set: KeySet::native(key_set).unwrap(),
        eap: Some(EapSuccess {
            packet: eap::success(7),
            abba: vec![0, 0],
        }),
        ..command(AES)
    }
}

#[test]
fn registers_with_a_genuine_network() {
    let mut bench = Bench::registering();
    let home = Home::new(1);
    assert_eq!(bench.plain(carry(home.packet())), answered(&home));
    bench.network = Some(home.expected.security(AES));
    let did = bench.protected(success(KEY_SET));
    let secured = Did::Reported(Event::Secured { ciphering: AES });
    assert_eq!(did[1..], [secured]);
    bench.protected(accept());
    assert!(bench.phone().is_registered());
}

/// RFC 5448 §3.2.
#[test]
fn takes_the_first_function_that_the_network_offers() {
    let mut home = Home::new(1);
    home.request.kdfs = vec![eap::KDF, 2, 3];
    let mut bench = Bench::registering();
    assert_eq!(bench.plain(carry(home.packet())), answered(&home));
}

/// RFC 5448 §3.2.
#[test]
fn refuses_another_offer_in_the_same_authentication() {
    let offer = |counter, kdfs: &[u16]| {
        let mut home = Home::new(counter);
        home.request.kdfs = kdfs.to_vec();
        home
    };
    let unusable = refused(eap::client_error(7), EapRefusal::Unusable);
    let is_synchronizing = |did: &[Did]| {
        let refusal = Event::EapChallengeRefused(EapRefusal::WrongSequenceNumber);
        did.contains(&Did::Reported(refusal))
    };

    // After an answer.
    let mut bench = Bench::registering();
    let first = offer(1, &[1, 2]);
    assert_eq!(bench.plain(carry(first.packet())), answered(&first));
    assert_eq!(bench.plain(carry(offer(2, &[1, 3]).packet())), unusable);
    assert_eq!(bench.plain(carry(offer(2, &[1]).packet())), unusable);

    // After a wrong number, which is as good as an answer.
    let mut bench = Bench::registering();
    bench.plain(common::challenge(5).0);
    let did = bench.plain(carry(offer(4, &[1, 2]).packet()));
    assert!(is_synchronizing(&did), "{did:?}");
    assert_eq!(bench.plain(carry(offer(6, &[1, 3]).packet())), unusable);
    let same = offer(6, &[1, 2]);
    assert_eq!(bench.plain(carry(same.packet())), answered(&same));

    // The next authentication can have another offer: after this one succeeded,
    bench.network = Some(same.expected.security(AES));
    bench.protected(success(KEY_SET));
    bench.protected(accept());
    let next = offer(7, &[1, 3]);
    let did = bench.protected(carry_with(KEY_SET + 1, next.packet()));
    assert_eq!(did, answered(&next));
    bench.network = Some(next.expected.security(AES));
    bench.protected(success(KEY_SET + 1));
    let next = offer(8, &[1, 4]);
    let did = bench.protected(carry_with(KEY_SET, next.packet()));
    assert_eq!(did, answered(&next));
    // after it failed,
    bench.protected(carry_with(KEY_SET, eap::failure_notification(8)));
    let next = offer(9, &[1]);
    let did = bench.protected(carry_with(KEY_SET, next.packet()));
    assert_eq!(did, answered(&next));

    // and after one with 5G-AKA in between.
    let mut bench = Bench::registering();
    bench.plain(carry(offer(1, &[1, 2]).packet()));
    bench.plain(common::challenge(2).0);
    let next = offer(3, &[1, 3]);
    assert_eq!(bench.plain(carry(next.packet())), answered(&next));
}

#[test]
fn refuses_what_its_home_network_did_not_make() {
    let other_name = |name: &str| Home::with(1, 1, [0x80, 0], name);
    let other_kdfs = |kdfs| {
        let mut home = Home::new(1);
        home.request.kdfs = kdfs;
        home
    };
    for home in [
        // Another key.
        Home::with(9, 1, [0x80, 0], NETWORK),
        // Not for 5G (TS 33.501 §6.1.3.1).
        Home::with(1, 1, [0x7F, 0xFF], NETWORK),
        // For another network, or almost for this one.
        other_name("5G:mnc001.mcc001.3gppnetwork.org"),
        other_name(&NETWORK[..NETWORK.len() - 1]),
        other_name(&format!("{NETWORK}:000001")),
        // Another function, another one first, one twice, or none.
        other_kdfs(vec![2]),
        other_kdfs(vec![2, 1]),
        other_kdfs(vec![1, 1]),
        other_kdfs(vec![1, 2, 2]),
        other_kdfs(vec![]),
    ] {
        let mut bench = Bench::registering();
        let rejected = refused(eap::authentication_reject(7), EapRefusal::NotAccepted);
        assert_eq!(bench.plain(carry(home.packet())), rejected);

        // The network gives up. This needs no protection while the phone waits.
        let eap = Some(eap::failure(7));
        let did = bench.plain(AuthenticationReject { eap });
        let failed = Event::RegistrationFailed(Failure::AuthenticationRejected);
        assert_eq!(did[0], Did::Reported(failed));
    }
}

#[test]
fn refuses_what_it_cannot_use() {
    let home = Home::new(1);
    let mut forged = Vec::from(home.packet());
    *forged.last_mut().unwrap() ^= 1;
    let packet = |octets: &[u8]| Packet::try_from(octets.to_vec()).unwrap();
    for request in [
        forged.try_into().unwrap(),
        // A challenge without anything, a request for an identity, and one for any method.
        packet(&[1, 7, 0, 8, 50, 1, 0, 0]),
        packet(&[1, 7, 0, 12, 50, 5, 0, 0, 10, 1, 0, 0]),
        packet(&[1, 7, 0, 5, 1]),
    ] {
        let mut bench = Bench::registering();
        let expected = refused(eap::client_error(7), EapRefusal::Unusable);
        assert_eq!(bench.plain(carry(request)), expected);
    }
}

#[test]
fn asks_for_eap_aka_prime_instead_of_another_method() {
    let mut bench = Bench::registering();
    let tls = Packet::try_from(vec![1, 7, 0, 6, 13, 0x20]).unwrap();
    assert_eq!(bench.plain(carry(tls)), [says(eap::nak(7))]);
    let home = Home::new(1);
    assert_eq!(bench.plain(carry(home.packet())), answered(&home));
}

#[test]
fn does_not_answer_what_is_no_request() {
    let mut bench = Bench::registering();
    // Of EAP-TLS, and without content.
    let tls = Packet::try_from(vec![2, 7, 0, 6, 13, 0]).unwrap();
    let broken = Packet::try_from(vec![2, 7, 0, 4]).unwrap();
    let genuine = Home::new(1).response();
    for packet in [eap::success(7), eap::failure(7), genuine, tls, broken] {
        let did = bench.plain(carry(packet));
        assert_eq!(did, [Did::Reported(Event::Untrusted)]);
    }
}

#[test]
fn says_where_to_go_on_if_the_number_is_old() {
    let mut bench = Bench::registering();
    let first = Home::new(5);
    assert_eq!(bench.plain(carry(first.packet())), answered(&first));
    let did = bench.plain(carry(Home::new(4).packet()));

    let [Did::Said(message), report] = &did[..] else {
        panic!("{did:?}")
    };
    let refusal = Event::EapChallengeRefused(EapRefusal::WrongSequenceNumber);
    assert_eq!(*report, Did::Reported(refusal));
    let rusty_core_codec::nas::Message::AuthenticationResponse(AuthenticationResponse::Eap(packet)) =
        message
    else {
        panic!("{message:?}")
    };
    let Ok(Message::SynchronizationFailure { auts, kdfs }) = Message::read(packet) else {
        panic!("{packet:?}")
    };
    assert_eq!(kdfs, [eap::KDF]);
    let (hidden, code) = auts.split_first_chunk().unwrap();
    let number = milenage(1).f5_star(&rand(4)).mask(*hidden);
    assert_eq!(number, sqn(5).to_be_bytes()[2..]);
    let expected = milenage(1).f1_star(&rand(4), number, [0, 0]);
    assert_eq!(code, expected.as_bytes());
}

#[test]
fn answers_the_same_request_again() {
    let mut bench = Bench::registering();
    let home = Home::new(1);
    assert_eq!(bench.plain(carry(home.packet())), answered(&home));
    let again = [says(home.response())];
    assert_eq!(bench.plain(carry(home.packet())), again);
    // Also with another number for the keys.
    assert_eq!(bench.plain(carry_with(5, home.packet())), again);
    bench.network = Some(home.expected.security(AES));
    let did = bench.protected(success(5));
    assert!(did.contains(&Did::Reported(Event::Secured { ciphering: AES })));

    // T3516. The SIM takes no number twice.
    let mut bench = Bench::registering();
    bench.plain(carry(home.packet()));
    let newer = Home::new(2);
    assert_eq!(bench.plain(carry(newer.packet())), answered(&newer));
    let did = bench.plain(carry(home.packet()));
    let refusal = Event::EapChallengeRefused(EapRefusal::WrongSequenceNumber);
    assert_eq!(did[1..], [Did::Reported(refusal)]);
}

/// TS 24.501 §5.4.1.2.4.5 a.
#[test]
fn keeps_keys_that_are_in_use() {
    let mut bench = Bench::registered();
    let home = Home::new(2);
    let cause = GmmCause::NgksiAlreadyInUse;
    let in_use = [
        Did::Said(AuthenticationFailure { cause, auts: None }.into()),
        Did::Reported(Event::ChallengeRefused(cause)),
    ];
    assert_eq!(bench.protected(carry(home.packet())), in_use);
    let did = bench.protected(carry_with(KEY_SET + 1, home.packet()));
    assert_eq!(did, answered(&home));
    bench.network = Some(home.expected.security(AES));
    let did = bench.protected(success(KEY_SET + 1));
    assert!(did.contains(&Did::Reported(Event::Secured { ciphering: AES })));
    assert_eq!(bench.wait(4 * CHALLENGE_TIMEOUT), []);
    assert!(bench.phone().is_registered());
}

/// TS 24.501 §5.4.1.2.4.5 e. It does not matter why, or with which method.
#[test]
fn gives_up_on_a_network_that_fails_three_times() {
    let mut bench = Bench::registering();
    bench.plain(carry(Home::with(9, 1, [0x80, 0], NETWORK).packet()));
    bench.plain(common::challenge_with(9, 1, [0x80, 0]).0);
    let mut forged = Vec::from(Home::new(1).packet());
    *forged.last_mut().unwrap() ^= 1;
    let did = bench.plain(carry(forged.try_into().unwrap()));
    let failed = Event::RegistrationFailed(Failure::NetworkNotGenuine);
    assert!(did.contains(&Did::Reported(failed)), "{did:?}");
}

#[test]
fn gives_up_on_a_network_that_goes_silent() {
    let mut bench = Bench::registering();
    bench.plain(carry(Home::with(9, 1, [0x80, 0], NETWORK).packet()));
    assert_eq!(
        bench.wait(Duration::from_millis(1).abs_diff(CHALLENGE_TIMEOUT)),
        []
    );
    let did = bench.wait(Duration::from_millis(1));
    let failed = Event::RegistrationFailed(Failure::NetworkNotGenuine);
    assert!(did.contains(&Did::Reported(failed)), "{did:?}");
}

/// The home network does not believe the phone, says so, and ends it.
#[test]
fn reads_a_notification_and_believes_what_follows() {
    for home in [Home::new(1), Home::with(9, 1, [0x80, 0], NETWORK)] {
        let mut bench = Bench::registering();
        bench.plain(carry(home.packet()));
        let did = bench.plain(carry(eap::failure_notification(8)));
        assert_eq!(did, [says(eap::notification_response(8))]);
        let eap = Some(eap::failure(8));
        let did = bench.plain(AuthenticationReject { eap });
        let failed = Event::RegistrationFailed(Failure::AuthenticationRejected);
        assert_eq!(did[0], Did::Reported(failed));
    }
}
