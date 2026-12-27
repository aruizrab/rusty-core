//! When a phone conceals its permanent identity anew, and with what.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::{num::NonZeroU8, time::Duration};

use common::{Bench, Did, USER, accept, challenge, command, config};
use rusty_core_codec::nas::{
    AuthenticationReject, DeregistrationAccept, IdentityRequest, IdentityResponse, IdentityType,
    Message as Nas, MobileIdentity,
};
use rusty_core_crypto::{HomeNetworkPublicKey, NasAlgorithm, Profile, key::HomeNetworkPrivateKey};
use rusty_core_types::{Msin, SchemeOutput, Suci};
use rusty_core_ue::{Command, ConcealmentKey, Config, Message, ReservedKeyId};

/// The highest one.
const KEY_ID: NonZeroU8 = NonZeroU8::new(254).unwrap();
const AES: NasAlgorithm = NasAlgorithm::Aes;
const ASKS: IdentityRequest = IdentityRequest {
    identity: IdentityType::Suci,
};

fn private_key() -> HomeNetworkPrivateKey {
    HomeNetworkPrivateKey::from_bytes([5; 32])
}

fn public_key(profile: Profile) -> HomeNetworkPublicKey {
    private_key().public_key(profile).unwrap()
}

/// A phone with a key for this profile, and the SUCI with which it asks to register.
fn registering(profile: Profile) -> (Bench, Suci) {
    let mut bench = Bench::with(Config {
        concealment_key: Some(ConcealmentKey::new(KEY_ID, public_key(profile)).unwrap()),
        ..config()
    });
    let did = bench.register();
    let suci = suci(&did);
    (bench, suci)
}

/// The same phone after its messages are protected.
fn secured() -> (Bench, Suci) {
    let (mut bench, suci) = registering(Profile::A);
    let (challenge, expected) = challenge(1);
    bench.plain(challenge);
    bench.network = Some(expected.security(AES));
    bench.protected(command(AES));
    (bench, suci)
}

/// The SUCI in the only message that the phone sent.
fn suci(did: &[Did]) -> Suci {
    let mut messages = did.iter().filter_map(|did| match did {
        Did::Connected(_, _, octets) => Some(Nas::decode(octets).unwrap()),
        Did::Said(message) => Some(message.clone()),
        _ => None,
    });
    let message = messages.next().unwrap();
    assert_eq!(messages.next(), None);
    let identity = match message {
        Nas::RegistrationRequest(request) => request.identity,
        Nas::DeregistrationRequest(request) => request.identity,
        Nas::IdentityResponse(IdentityResponse { identity }) => identity.unwrap(),
        other => panic!("unexpected {other:?}"),
    };
    match identity {
        MobileIdentity::Suci(suci) => suci,
        other => panic!("unexpected {other:?}"),
    }
}

fn tell(bench: &mut Bench, command: Command) -> Vec<Did> {
    bench.send(USER, Message::Command(command))
}

#[test]
fn the_home_network_can_reveal_the_identity() {
    for (profile, scheme) in [(Profile::A, 1), (Profile::B, 2)] {
        let (_, suci) = registering(profile);
        assert_eq!(suci.home(), config().network);
        assert_eq!(suci.routing_indicator().to_string(), "0");
        let SchemeOutput::Concealed(concealed) = suci.output() else {
            panic!("{suci} is not concealed");
        };
        assert_eq!(concealed.scheme().number(), scheme);
        assert_eq!(concealed.key_id(), KEY_ID);
        let input = private_key().reveal(profile, concealed.output()).unwrap();
        let msin = Msin::from_packed(&input).unwrap();
        assert_eq!(msin.to_string(), "0000000001");
    }
}

#[test]
fn a_reserved_number_cannot_stand_for_a_key() {
    let result = ConcealmentKey::new(NonZeroU8::MAX, public_key(Profile::A));
    assert_eq!(result, Err(ReservedKeyId));

    let key = ConcealmentKey::new(KEY_ID, public_key(Profile::A)).unwrap();
    let mut saved = serde_json::to_value(&key).unwrap();
    assert_eq!(serde_json::from_value(saved.clone()).ok(), Some(key));
    saved["id"] = 255.into();
    assert!(serde_json::from_value::<ConcealmentKey>(saved).is_err());
}

/// T3519 runs for a minute, over several attempts.
#[test]
fn uses_the_same_suci_for_a_minute() {
    let (mut bench, first) = registering(Profile::A);
    assert_eq!(suci(&bench.plain(ASKS)), first);
    // The network does not answer. An attempt starts every 25 seconds.
    let attempt = Duration::from_secs(25);
    assert_eq!(suci(&bench.wait(attempt)), first);
    assert_eq!(suci(&bench.wait(attempt)), first);
    let second = suci(&bench.wait(attempt));
    assert_ne!(second, first);
    assert_eq!(suci(&bench.plain(ASKS)), second);
}

#[test]
fn a_phone_that_leaves_before_it_is_registered_says_the_same() {
    let (mut bench, first) = secured();
    assert_eq!(suci(&tell(&mut bench, Command::Deregister)), first);
    // This ends the use of the SUCI.
    bench.protected(DeregistrationAccept);
    assert_ne!(suci(&bench.register()), first);
}

#[test]
fn conceals_its_identity_anew_after_a_registration() {
    let (mut bench, first) = secured();
    assert_eq!(suci(&bench.protected(ASKS)), first);
    bench.protected(accept());
    let second = suci(&bench.protected(ASKS));
    assert_ne!(second, first);
    // It comes with a new temporary identity again.
    bench.protected(accept());
    assert_ne!(suci(&bench.protected(ASKS)), second);
}

#[test]
fn conceals_its_identity_anew_when_it_starts_over() {
    let (mut bench, first) = registering(Profile::A);
    assert_ne!(suci(&bench.register()[1..]), first);

    let (mut bench, _) = secured();
    bench.protected(accept());
    let second = suci(&bench.protected(ASKS));
    bench.protected(AuthenticationReject::default());
    assert_ne!(suci(&bench.register()), second);
}

#[test]
fn a_saved_phone_goes_on_with_its_suci() {
    let (mut bench, first) = registering(Profile::B);
    let saved = serde_json::to_string(&bench.sim).unwrap();
    bench.sim = serde_json::from_str(&saved).unwrap();
    assert_eq!(suci(&bench.plain(ASKS)), first);
}
