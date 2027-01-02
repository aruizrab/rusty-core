//! Authentication with EAP-AKA'. The AMF only passes the packets on.

use std::time::Duration;

use rusty_core_amf::{Event, Failure, Message as Sent};
use rusty_core_codec::{
    eap::{self, Packet},
    nas::{
        self, AuthenticationChallenge, AuthenticationFailure, AuthenticationReject,
        AuthenticationResponse, EapSuccess, GmmCause, KeySet, RegistrationReject,
        SecurityModeCommand, SecurityModeComplete,
    },
    ngap::{Cause, CauseNas},
    sbi::nausf::{self, Authentication, ContinueEap, EapStep, Method},
};
use rusty_core_crypto::{NasAlgorithm, key::KSeaf};

use crate::network::{
    AUSF, CONTEXT, K_SEAF, Log, Network, RES_STAR, open_accept, phone, request, supi, whole_request,
};

/// T3560.
const PHONE_TIMEOUT: Duration = Duration::from_secs(6);

/// The AMF does not read what is in it.
fn first() -> Packet {
    vec![1, 200, 0, 6, 99, 1].try_into().unwrap()
}

/// The phone answers the request with this number.
fn response(id: u8) -> Packet {
    vec![2, id, 0, 6, 99, 2].try_into().unwrap()
}

impl Network {
    /// Until the phone has the first request.
    fn started() -> (Self, Log) {
        let mut network = Self::new();
        let asked = network.connect(request());
        let [nausf::Message::Authenticate(question)] = &asked.ausf[..] else {
            panic!("unexpected {:?}", asked.ausf);
        };
        let result = Ok(Authentication {
            context: CONTEXT,
            method: Method::Eap(first()),
        });
        let answer = nausf::Message::AuthenticateResponse(question.respond(result));
        let log = network.send(AUSF, Sent::Nausf(answer));
        (network, log)
    }

    fn say_eap(&mut self, packet: Packet) -> Log {
        self.say(AuthenticationResponse::Eap(packet))
    }

    fn go_on(&mut self, asked: &Log, result: Result<EapStep, nausf::Error>) -> Log {
        let [nausf::Message::ContinueEap(question)] = &asked.ausf[..] else {
            panic!("unexpected {:?}", asked.ausf);
        };
        let answer = nausf::Message::ContinueEapResponse(question.respond(result));
        self.send(AUSF, Sent::Nausf(answer))
    }
}

fn saved<T: serde::Serialize + serde::de::DeserializeOwned>(sim: &T) -> T {
    serde_json::from_str(&serde_json::to_string(sim).unwrap()).unwrap()
}

#[track_caller]
fn assert_asks_ausf(log: &Log, packet: Option<Packet>) {
    let [nausf::Message::ContinueEap(question)] = &log.ausf[..] else {
        panic!("unexpected {:?}", log.ausf);
    };
    let context = CONTEXT;
    assert_eq!(question.operation, ContinueEap { context, packet });
}

/// The request that the phone got, and the number of its keys.
#[track_caller]
fn asked_with(log: &Log) -> (Packet, KeySet) {
    let nas::Message::AuthenticationRequest(request) = log.plain() else {
        panic!("no request");
    };
    assert_eq!(request.abba, [0, 0]);
    match request.challenge {
        AuthenticationChallenge::Eap(packet) => (packet, request.key_set),
        AuthenticationChallenge::FiveGAka(challenge) => panic!("5G-AKA: {challenge:?}"),
    }
}

fn success() -> EapStep {
    EapStep::Success {
        packet: eap::success(200),
        k_seaf: KSeaf::from_bytes(K_SEAF),
        supi: Some(supi()),
    }
}

#[test]
fn registers_a_phone_with_eap() {
    let (mut network, log) = Network::started();
    let (packet, key_set) = asked_with(&log);
    assert_eq!(packet, first());

    let log = network.say_eap(response(200));
    assert_eq!(log.n2, []);
    assert_asks_ausf(&log, Some(response(200)));

    let log = network.go_on(&log, Ok(success()));
    let mut phone = phone(NasAlgorithm::Aes);
    let command = SecurityModeCommand {
        ciphering: NasAlgorithm::Aes.into(),
        integrity: nas::Algorithm::Aes,
        key_set,
        replayed_capability: request().security_capability.unwrap(),
        resend_request: false,
        eap: Some(EapSuccess {
            packet: eap::success(200),
            abba: vec![0, 0],
        }),
    };
    let command = nas::Message::from(command);
    assert_eq!(phone.open(log.nas()).as_ref(), Ok(&command));
    // The phone may have lost it, so it is said again.
    let log = network.wait(PHONE_TIMEOUT);
    assert_eq!(phone.open(log.nas()), Ok(command));

    let log = network.finish(&mut phone, SecurityModeComplete::default());
    open_accept(&mut phone, &log);
}

#[test]
fn passes_on_as_many_requests_as_the_home_network_has() {
    let (mut network, log) = Network::started();
    let (_, key_set) = asked_with(&log);
    let mut last = 200;
    for next in [201, 202, 203] {
        let log = network.say_eap(response(last));
        let request: Packet = vec![1, next, 0, 5, 99].try_into().unwrap();
        let log = network.go_on(&log, Ok(EapStep::Request(request.clone())));
        assert_eq!(asked_with(&log), (request.clone(), key_set));
        // Each gets its own time.
        let log = network.wait(PHONE_TIMEOUT);
        assert_eq!(asked_with(&log).0, request);
        last = next;
    }
    let log = network.say_eap(response(last));
    let log = network.go_on(&log, Ok(success()));
    assert!(phone(NasAlgorithm::Aes).open(log.nas()).is_ok());
}

#[test]
fn rejects_a_phone_with_the_words_of_the_home_network() {
    for eap in [Some(eap::failure(200)), None] {
        let (mut network, _) = Network::started();
        let log = network.say_eap(response(200));
        let log = network.go_on(&log, Ok(EapStep::Failure(eap.clone())));
        assert_eq!(log.plain(), AuthenticationReject { eap }.into());
        assert_eq!(log.failure(), Failure::Authentication);
        let cause = Cause::Nas(CauseNas::AuthenticationFailure);
        assert_eq!(log.release_cause(), cause);
        network.assert_released();
    }
}

#[test]
fn rejects_a_phone_if_the_home_network_cannot_go_on() {
    let (mut network, _) = Network::started();
    let log = network.say_eap(response(200));
    let log = network.go_on(&log, Err(nausf::Error::UpstreamServerError));
    let cause = GmmCause::ProtocolErrorUnspecified;
    assert_eq!(
        log.plain(),
        RegistrationReject {
            extended_refusals: false,
            cause,
            refused_slices: vec![],
            wait: None
        }
        .into()
    );
    network.assert_released();
}

/// The AUSF has restarted since it asked.
#[test]
fn starts_again_once_if_the_home_network_forgot() {
    let forgotten = || Err(nausf::Error::ContextNotFound);
    let (mut network, _) = Network::started();
    let log = network.say_eap(response(200));
    let log = network.go_on(&log, forgotten());
    assert_eq!((&log.n2[..], &log.reported[..]), (&[][..], &[][..]));
    let [nausf::Message::Authenticate(question)] = &log.ausf[..] else {
        panic!("unexpected {:?}", log.ausf);
    };
    assert_eq!(question.operation.resynchronization, None);
    let method = Method::Eap(vec![1, 7, 0, 5, 99].try_into().unwrap());
    let context = CONTEXT;
    let again = question.respond(Ok(Authentication { context, method }));
    let log = network.send(
        AUSF,
        Sent::Nausf(nausf::Message::AuthenticateResponse(again)),
    );
    let (packet, _) = asked_with(&log);
    assert_eq!(packet, vec![1, 7, 0, 5, 99].try_into().unwrap());

    let log = network.say_eap(response(7));
    let log = network.go_on(&log, forgotten());
    let cause = GmmCause::ProtocolErrorUnspecified;
    assert_eq!(log.failure(), Failure::Rejected(cause));
    network.assert_released();
}

/// The AUSF has restarted and gives another challenge the number of the old one.
#[test]
fn waits_for_another_answer_than_the_one_to_an_old_request_with_the_same_number() {
    let (mut network, _) = Network::started();
    let old = response(200);
    let log = network.say_eap(old.clone());
    let log = network.go_on(&log, Err(nausf::Error::ContextNotFound));
    let [nausf::Message::Authenticate(question)] = &log.ausf[..] else {
        panic!("unexpected {:?}", log.ausf);
    };
    let method = Method::Eap(vec![1, 200, 0, 5, 99].try_into().unwrap());
    let context = CONTEXT;
    let again = question.respond(Ok(Authentication { context, method }));
    let again = nausf::Message::AuthenticateResponse(again);
    network.send(AUSF, Sent::Nausf(again));

    let log = network.say_eap(old.clone());
    log.assert_silent();
    assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
    let new = eap::Packet::try_from(vec![2, 200, 0, 5, 99]).unwrap();
    assert_ne!(new, old);
    assert_asks_ausf(&network.say_eap(new.clone()), Some(new));
}

/// Such as one to an older request that was sent twice.
#[test]
fn waits_for_the_answer_that_fits() {
    let (mut network, _) = Network::started();
    for other in [
        AuthenticationResponse::Eap(response(199)),
        AuthenticationResponse::Eap(first()),
        AuthenticationResponse::ResStar(RES_STAR),
    ] {
        let log = network.say(other);
        assert_eq!(log.ausf, []);
        assert_eq!(log.n2, []);
        assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
    }
    assert_asks_ausf(&network.say_eap(response(200)), Some(response(200)));

    let mut network = Network::new();
    let asked = network.connect(request());
    network.give_challenge(&asked);
    let log = network.say_eap(response(200));
    assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
    assert!(matches!(
        network.respond().ausf[..],
        [nausf::Message::Confirm(_)]
    ));
}

/// TS 24.501 §5.4.1.2.4.4 a.
#[test]
fn tells_the_home_network_that_the_phone_is_silent() {
    let (mut network, _) = Network::started();
    for _ in 0..4 {
        let log = network.wait(PHONE_TIMEOUT);
        assert_eq!(asked_with(&log).0, first());
    }
    let log = network.wait(PHONE_TIMEOUT);
    assert_asks_ausf(&log, None);
    assert_eq!(log.failure(), Failure::NoAnswer);
    let late = network.go_on(&log, Ok(EapStep::Failure(None)));
    late.assert_silent();
    network.assert_released();
}

/// TS 24.501 §5.4.1.2.4.5 a.
#[test]
fn gives_the_same_request_another_key_set_once() {
    let failure = |cause| AuthenticationFailure { cause, auts: None };
    let (mut network, log) = Network::started();
    let (_, old) = asked_with(&log);
    let log = network.say(failure(GmmCause::NgksiAlreadyInUse));
    let (packet, new) = asked_with(&log);
    assert_eq!(packet, first());
    assert_ne!(new, old);
    let log = network.say(failure(GmmCause::NgksiAlreadyInUse));
    assert_asks_ausf(&log, None);
    assert_eq!(log.plain(), AuthenticationReject::default().into());

    // With EAP, a phone says this to the home network and not to the AMF.
    let (mut network, _) = Network::started();
    let log = network.say(AuthenticationFailure {
        cause: GmmCause::SynchronizationFailure,
        auts: Some([1; 14]),
    });
    assert_asks_ausf(&log, None);
    assert_eq!(log.plain(), AuthenticationReject::default().into());
    network.assert_released();
}

#[test]
fn a_saved_core_goes_on_with_eap() {
    let (mut network, _) = Network::started();
    let asked = network.say_eap(response(200));
    network.sim = saved(&network.sim);
    let log = network.go_on(&asked, Ok(success()));
    let mut phone = phone(NasAlgorithm::Aes);
    phone.open(log.nas()).unwrap();
    network.sim = saved(&network.sim);
    let log = network.wait(PHONE_TIMEOUT);
    phone.open(log.nas()).unwrap();
    let slices = crate::network::slices(&["2"]);
    let log = network.finish(&mut phone, whole_request(slices));
    open_accept(&mut phone, &log);
}
