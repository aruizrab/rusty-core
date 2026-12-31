//! What the AMF does when a message is lost, repeated or out of order, or when nobody
//! answers.

use std::{iter, time::Duration};

use rusty_core_amf::{Amf, Event, Failure};
use rusty_core_codec::{
    nas::{
        self, AuthenticationFailure, AuthenticationReject, AuthenticationRequest, GmmCause,
        IdentityRequest, IdentityType, KeySet, MobileIdentity, RegistrationComplete,
        RegistrationReject, RegistrationRequest, SecurityContext, SecurityModeComplete,
    },
    ngap::{self, Cause, CauseNas, CauseRadioNetwork, ErrorIndication, UeContextReleaseRequest},
    sbi::{
        Resynchronization, SupiOrSuci,
        nausf::{self, Answer, Confirmation},
        nudm,
    },
};
use rusty_core_crypto::{NasAlgorithm, key::KGnb};
use rusty_core_sim::Sim;
use rusty_core_types::Guti;

use crate::network::*;

/// T3550, T3560 and T3570.
pub(crate) const PHONE_TIMEOUT: Duration = Duration::from_secs(6);
/// A [`MOMENT`] before [`PHONE_TIMEOUT`].
const ALMOST: Duration = Duration::from_millis(5999);
const MOMENT: Duration = Duration::from_millis(1);
/// Longer than the AMF waits for anything.
const FOREVER: Duration = Duration::from_secs(120);
const AUTS: [u8; 14] = [8; 14];
/// What the phone would say to another challenge.
const OTHER_AUTS: [u8; 14] = [9; 14];

const GAVE_UP: Cause = Cause::Nas(CauseNas::Unspecified);
const REPLACED: Cause = Cause::Nas(CauseNas::NormalRelease);

/// Nobody answers, and the AMF repeats its message four times. Returns what it does at
/// the fifth expiry.
fn wait_in_vain(network: &mut Network, mut check: impl FnMut(&Log)) -> Log {
    for _ in 0..4 {
        network.wait(ALMOST).assert_silent();
        let log = network.wait(MOMENT);
        assert_eq!(log.n2.len(), 1);
        assert_eq!(log.reported, []);
        check(&log);
    }
    let log = network.wait(PHONE_TIMEOUT);
    assert_eq!(log.release_cause(), GAVE_UP);
    assert_eq!(log.n2.len(), 1);
    assert_eq!(log.reported.last(), Some(&Event::PhoneSilent(network.id)));
    log
}

pub(crate) fn protected(phone: &mut SecurityContext, message: impl Into<nas::Message>) -> Vec<u8> {
    phone.protect(&message.into()).unwrap()
}

fn key_set_in(log: &Log) -> KeySet {
    match log.plain() {
        nas::Message::AuthenticationRequest(challenge) => challenge.key_set,
        other => panic!("no challenge but {other:?}"),
    }
}

fn failure(cause: GmmCause, auts: Option<[u8; 14]>) -> AuthenticationFailure {
    AuthenticationFailure { cause, auts }
}

/// Not the same as [`request`].
fn other_request() -> RegistrationRequest {
    RegistrationRequest {
        follow_on: true,
        ..request()
    }
}

/// Until the phone was accepted, and has not said yet that it knows.
fn accepted() -> (Network, SecurityContext, Guti) {
    let (mut network, mut phone) = Network::secured();
    let log = network.finish(&mut phone, SecurityModeComplete::default());
    let guti = open_accept(&mut phone, &log).guti.unwrap();
    (network, phone, guti)
}

/// Whether the AMF has the keys of any phone, connected or not.
fn has_keys(network: &Network) -> bool {
    let saved = serde_json::to_string(network.amf()).unwrap();
    saved.contains("next_received")
}

/// Moves the message counters of the AMF and the phone close to their end.
pub(crate) fn age(network: &mut Network, phone: &mut SecurityContext, count: u32) {
    fn change(value: &mut serde_json::Value, count: u32) -> usize {
        match value {
            serde_json::Value::Object(fields) => (fields.iter_mut())
                .map(|(name, value)| {
                    if name == "next_sent" || name == "next_received" {
                        *value = count.into();
                        1
                    } else {
                        change(value, count)
                    }
                })
                .sum(),
            serde_json::Value::Array(values) => {
                values.iter_mut().map(|value| change(value, count)).sum()
            }
            _ => 0,
        }
    }
    let mut saved = serde_json::to_value(&network.sim).unwrap();
    assert_eq!(change(&mut saved, count), 2);
    // Through text, because the state has maps with numbers as keys.
    network.sim = serde_json::from_str::<Sim<Amf>>(&saved.to_string()).unwrap();
    let mut saved = serde_json::to_value(&*phone).unwrap();
    assert_eq!(change(&mut saved, count), 2);
    *phone = serde_json::from_value(saved).unwrap();
}

/// The command or the answer may be lost, so the AMF tells the gNB five times to let a phone
/// go, and then forgets it.
#[test]
fn stops_to_wait_for_a_silent_gnb() {
    let (mut network, _) = Network::registered();
    let cause = Cause::RadioNetwork(CauseRadioNetwork::RadioConnectionWithUeLost);
    let request = UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: RAN_ID,
        sessions: None,
        cause: Some(cause),
    };
    let first = network.n2(request.clone());
    assert_eq!(first.release_cause(), cause);
    // The gNB asks again while the AMF waits for its answer.
    network.n2(request).assert_silent();
    for _ in 1..5 {
        let almost = Duration::from_millis(4999);
        network.wait(almost).assert_silent();
        let log = network.wait(MOMENT);
        assert_eq!(log.n2, first.n2);
        assert_eq!(log.reported, []);
        assert_eq!(network.amf().connected_phones(), 1);
    }
    let log = network.wait(Duration::from_secs(5));
    log.assert_silent();
    assert_eq!(log.reported, [Event::PhoneReleased(network.id)]);
    assert_eq!(network.amf().connected_phones(), 0);
    network.wait(FOREVER).assert_silent();
}

/// TS 38.413 §10.6. The gNB let the phone go, but its answer was lost.
#[test]
fn forgets_a_phone_that_the_gnb_has_forgotten() {
    let (mut network, _) = Network::registered();
    let unknown = CauseRadioNetwork::UnknownLocalUeNgapId;
    network.n2(UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: RAN_ID,
        sessions: None,
        cause: Some(GAVE_UP),
    });
    assert_eq!(network.wait(Duration::from_secs(5)).n2.len(), 1);
    let log = network.n2(ErrorIndication {
        amf_ue_id: Some(network.id),
        ran_ue_id: Some(RAN_ID),
        cause: Some(Cause::RadioNetwork(unknown)),
        diagnostics: None,
        s_tmsi: None,
    });
    let reported = Event::ReportedByGnb {
        gnb: GNB,
        cause: Some(Cause::RadioNetwork(unknown)),
    };
    assert_eq!(log.reported, [reported, Event::PhoneReleased(network.id)]);
    network.wait(FOREVER).assert_silent();
}

/// TS 24.501 §5.4.3.6 b.
#[test]
fn asks_a_silent_phone_four_more_times_who_it_is() {
    let mut network = Network::new();
    network.connect(RegistrationRequest {
        identity: guti(),
        ..request()
    });
    let log = wait_in_vain(&mut network, |log| {
        let identity = IdentityType::Suci;
        assert_eq!(log.plain(), IdentityRequest { identity }.into());
    });
    assert_eq!(log.failure(), Failure::NoAnswer);
    network.assert_released();
}

/// TS 24.501 §5.4.1.3.7 b. The AUSF learns that there is no answer.
#[test]
fn sends_a_challenge_four_more_times() {
    let mut network = Network::new();
    let asked = network.connect(request());
    let first = network.give_challenge(&asked).plain();
    let log = wait_in_vain(&mut network, |log| assert_eq!(log.plain(), first));
    assert_eq!(log.failure(), Failure::NoAnswer);
    let [nausf::Message::Confirm(question)] = &log.ausf[..] else {
        panic!("unexpected {:?}", log.ausf);
    };
    assert_eq!(question.operation.answer, Answer::None);
    network.assert_released();
}

/// TS 24.501 §5.4.2.7 b.
#[test]
fn sends_a_security_mode_command_four_more_times() {
    let (mut network, mut phone) = Network::secured();
    let log = wait_in_vain(&mut network, |log| {
        // Each has a new count, so none is taken for a copy.
        let command = phone.open(log.nas()).unwrap();
        assert!(matches!(command, nas::Message::SecurityModeCommand(_)));
    });
    assert_eq!(log.failure(), Failure::NoAnswer);
    network.assert_released();
}

/// TS 24.501 §5.5.1.2.8 c. The phone is registered from then on.
#[test]
fn sends_an_accept_four_more_times_and_then_takes_it_as_confirmed() {
    let (mut network, mut phone, guti) = accepted();
    let log = wait_in_vain(&mut network, |log| match phone.open(log.nas()) {
        Ok(nas::Message::RegistrationAccept(accept)) => assert_eq!(accept.guti, Some(guti)),
        other => panic!("unexpected {other:?}"),
    });
    assert_eq!(log.reported, [Event::PhoneSilent(network.id)]);
    network.leave();

    let back = RegistrationRequest {
        key_set: KeySet::native(0),
        identity: MobileIdentity::Guti(guti),
        ..request()
    };
    let log = network.connect_in(1, phone.protect_initial(back.clone()).unwrap());
    assert!(is_recognized(&log));
}

#[test]
fn an_answer_ends_the_repetition() {
    let (mut network, mut phone) = Network::secured();
    let log = network.wait(PHONE_TIMEOUT);
    phone.open(log.nas()).unwrap();
    let log = network.finish(&mut phone, SecurityModeComplete::default());
    open_accept(&mut phone, &log);
    let log = network.wait(PHONE_TIMEOUT);
    phone.open(log.nas()).unwrap();
    network.uplink(protected(&mut phone, RegistrationComplete));
    assert!(network.amf().registration(supi()).is_some());
    network.wait(FOREVER).assert_silent();
}

/// Each step starts its own count.
#[test]
fn a_slow_phone_can_register() {
    let mut network = Network::new();
    let mut phone = phone(NasAlgorithm::Aes);
    let asked = network.connect(request());
    network.give_challenge(&asked);
    network.wait(4 * PHONE_TIMEOUT);
    let asked = network.respond();
    network.confirm(&asked, Ok(genuine()));
    let log = network.wait(4 * PHONE_TIMEOUT);
    for message in &log.n2 {
        let rusty_core_codec::ngap::Message::DownlinkNasTransport(message) = message else {
            panic!("unexpected {message:?}");
        };
        phone.open(&message.nas.0).unwrap();
    }
    let log = network.finish(&mut phone, SecurityModeComplete::default());
    open_accept(&mut phone, &log);
    network.wait(4 * PHONE_TIMEOUT);
    network.uplink(protected(&mut phone, RegistrationComplete));
    assert!(network.amf().registration(supi()).is_some());
}

/// The question or the answer may be lost, so the AMF repeats the question every 2 s, and gives
/// up after 10 s.
#[test]
fn asks_another_function_four_more_times() {
    let mut network = Network::new();
    let asked = network.connect(request());
    for _ in 0..4 {
        network.wait(Duration::from_millis(1999)).assert_silent();
        let log = network.wait(MOMENT);
        assert_eq!(log.ausf, asked.ausf);
        assert_eq!(log.n2, []);
        assert_eq!(log.reported, []);
    }
    network.wait(Duration::from_millis(1999)).assert_silent();
    let log = network.wait(MOMENT);
    assert_eq!(log.ausf, []);
    assert_eq!(log.release_cause(), REPLACED);
}

/// Each question is repeated with its own number, and the first answer to it counts.
#[test]
fn a_repeated_question_needs_one_answer() {
    let mut network = Network::new();
    let first = network.connect(request());
    let again = network.wait(Duration::from_secs(4));
    assert_eq!(again.ausf, [&first.ausf[..], &first.ausf[..]].concat());
    network.give_challenge(&first);
    let first = network.respond();
    let again = network.wait(Duration::from_secs(2));
    assert!(matches!(first.ausf[..], [nausf::Message::Confirm(_)]));
    assert_eq!(again.ausf, first.ausf);

    let (mut network, mut phone) = Network::secured();
    let asked = network.uplink(protected(&mut phone, SecurityModeComplete::default()));
    let again = network.wait(Duration::from_secs(2));
    assert!(matches!(asked.udm[..], [nudm::Message::RegisterAmf(_)]));
    assert_eq!(again.udm, asked.udm);
    let next = network.answer_registration(&asked, Ok(()));
    let late = network.answer_registration(&asked, Ok(()));
    assert_eq!(late.reported, [Event::Ignored]);
    let again = network.wait(Duration::from_secs(2));
    assert!(matches!(next.udm[..], [nudm::Message::GetAccessData(_)]));
    assert_eq!(again.udm, next.udm);
    let log = network.answer_access_data(&next);
    open_accept(&mut phone, &log);
}

#[test]
fn rejects_a_phone_if_another_function_does_not_answer() {
    let cause = GmmCause::ProtocolErrorUnspecified;
    let mut network = Network::new();
    network.connect(request());
    let log = network.wait(FOREVER);
    assert_eq!(log.plain(), RegistrationReject::new(cause).into());
    assert_eq!(log.failure(), Failure::Rejected(cause));

    let mut network = Network::new();
    let asked = network.connect(request());
    network.give_challenge(&asked);
    network.respond();
    let log = network.wait(FOREVER);
    assert_eq!(log.plain(), RegistrationReject::new(cause).into());

    let (mut network, mut phone) = Network::secured();
    let complete = protected(&mut phone, SecurityModeComplete::default());
    let asked = network.uplink(complete);
    let log = network.wait(FOREVER);
    let reject = RegistrationReject::new(cause);
    assert_eq!(phone.open(log.nas()), Ok(reject.into()));
    // Too late.
    let log = network.answer_registration(&asked, Ok(()));
    assert_eq!(log.reported, [Event::Ignored]);
    log.assert_silent();
}

/// A phone that is told to go is forgotten, even if the gNB never says that it did.
#[test]
fn silent_phones_and_gnbs_leave_nothing_behind() {
    let mut network = Network::new();
    for _ in 0..20 {
        let asked = network.connect(request());
        network.give_challenge(&asked);
    }
    assert_eq!(network.amf().connected_phones(), 20);
    network.wait(FOREVER);
    assert_eq!(network.amf().connected_phones(), 0);
    network.wait(FOREVER).assert_silent();
}

/// TS 33.501 §6.1.3.3.2.
#[test]
fn a_sequence_number_that_does_not_fit_is_repaired_once() {
    for works in [true, false] {
        let mut network = Network::new();
        let asked = network.connect(request());
        let Some(nausf::Message::Authenticate(first)) = asked.ausf.first() else {
            panic!("no question");
        };
        assert_eq!(first.operation.resynchronization, None);
        network.give_challenge(&asked);

        let refusal = failure(GmmCause::SynchronizationFailure, Some(AUTS));
        let asked = network.say(refusal);
        assert_eq!(asked.n2, []);
        let [nausf::Message::Authenticate(second)] = &asked.ausf[..] else {
            panic!("unexpected {:?}", asked.ausf);
        };
        assert_eq!(second.operation.identity, first.operation.identity);
        let rand = CHALLENGE.rand;
        let expected = Some(Resynchronization { rand, auts: AUTS });
        assert_eq!(second.operation.resynchronization, expected);

        if works {
            let log = network.authenticate(&asked);
            let mut phone = phone(NasAlgorithm::Aes);
            phone.open(log.nas()).unwrap();
            let log = network.finish(&mut phone, SecurityModeComplete::default());
            open_accept(&mut phone, &log);
        } else {
            network.give_challenge(&asked);
            // A copy of what it said to the first challenge.
            let log = network.say(refusal);
            assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
            log.assert_silent();
            let refusal = failure(GmmCause::SynchronizationFailure, Some(OTHER_AUTS));
            let log = network.say(refusal);
            assert_eq!(log.plain(), AuthenticationReject::default().into());
            assert_eq!(log.failure(), Failure::Authentication);
            network.assert_released();
        }
    }
}

/// TS 24.501 §5.4.1.3.7 e.
#[test]
fn a_phone_that_still_has_keys_with_the_same_number_gets_another_number() {
    let mut network = Network::new();
    let asked = network.connect(request());
    let log = network.give_challenge(&asked);
    assert_eq!(Some(key_set_in(&log)), KeySet::native(0));
    let log = network.say(failure(GmmCause::NgksiAlreadyInUse, None));
    assert_eq!(log.ausf, []);
    assert_eq!(Some(key_set_in(&log)), KeySet::native(1));
    let asked = network.respond();
    let log = network.confirm(&asked, Ok(genuine()));
    match phone(NasAlgorithm::Aes).open(log.nas()) {
        Ok(nas::Message::SecurityModeCommand(command)) => {
            assert_eq!(Some(command.key_set), KeySet::native(1));
        }
        other => panic!("unexpected {other:?}"),
    }
}

/// A phone looks at the number of the keys first, so both can be wrong one after the
/// other. A second failure of either kind ends it.
#[test]
fn the_key_set_and_the_sequence_number_are_repaired_apart() {
    let in_use = failure(GmmCause::NgksiAlreadyInUse, None);
    let not_in_step = failure(GmmCause::SynchronizationFailure, Some(AUTS));
    for (first, second) in [(in_use, not_in_step), (not_in_step, in_use)] {
        for again in [first, second] {
            let mut network = Network::new();
            let asked = network.connect(request());
            network.give_challenge(&asked);
            for refusal in [first, second] {
                let log = network.say(refusal);
                assert_eq!(log.reported, []);
                if refusal == not_in_step {
                    network.give_challenge(&log);
                }
            }
            let auts = again.auts.map(|_| OTHER_AUTS);
            let log = network.say(failure(again.cause, auts));
            assert_eq!(log.failure(), Failure::Authentication);
        }
    }
}

/// TS 24.501 §5.4.3.6 c and d, §5.5.1.2.8 e.
#[test]
fn a_second_request_replaces_the_first_unless_it_is_the_same() {
    let mut network = Network::new();
    let first = network.connect(request());
    let log = network.say(request());
    log.assert_silent();
    assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);

    let second = network.say(other_request());
    assert!(matches!(second.ausf[..], [nausf::Message::Authenticate(_)]));
    let late = network.give_challenge(&first);
    assert_eq!(late.reported, [Event::Ignored]);
    late.assert_silent();

    // While the challenge is under way.
    network.give_challenge(&second);
    network.say(other_request()).assert_silent();
    let third = network.say(request());
    network.authenticate(&third);
    assert_eq!(network.amf().connected_phones(), 1);
}

/// TS 24.501 §5.4.2.7 c. The phone does not use the new keys yet, so the request has
/// no protection.
#[test]
fn a_request_can_replace_one_that_waits_for_the_security_mode() {
    let (mut network, _) = Network::secured();
    network.say(request()).assert_silent();
    let asked = network.say(other_request());
    let log = network.authenticate(&asked);
    let mut phone = phone(NasAlgorithm::Aes);
    phone.open(log.nas()).unwrap();
    let log = network.finish(&mut phone, SecurityModeComplete::default());
    open_accept(&mut phone, &log);
    network.uplink(protected(&mut phone, RegistrationComplete));
    assert!(network.amf().registration(supi()).is_some());
}

/// TS 24.501 §5.5.1.2.8 d.
#[test]
fn a_repeated_request_gets_the_accept_again() {
    let (mut network, mut phone, guti) = accepted();
    network.wait(3 * PHONE_TIMEOUT + Duration::from_secs(5));
    let log = network.uplink(protected(&mut phone, request()));
    // The three that were lost do not matter.
    match phone.open(log.nas()) {
        Ok(nas::Message::RegistrationAccept(accept)) => assert_eq!(accept.guti, Some(guti)),
        other => panic!("unexpected {other:?}"),
    }
    // T3550 started again, and this did not count as an expiry.
    network.wait(Duration::from_secs(5)).assert_silent();
    let log = network.wait(Duration::from_secs(1));
    assert!(matches!(
        phone.open(log.nas()),
        Ok(nas::Message::RegistrationAccept(_))
    ));
    let log = network.wait(PHONE_TIMEOUT);
    assert_eq!(log.reported, [Event::PhoneSilent(network.id)]);
}

/// TS 24.501 §5.5.1.2.8 d and f. The gNB has what it needs already.
#[test]
fn a_phone_can_register_again_on_the_same_connection() {
    let (accepted, mut phone_accepted, _) = accepted();
    let (registered, phone_registered) = Network::registered();
    phone_accepted
        .protect(&RegistrationComplete.into())
        .unwrap();
    let (repeated, phone_repeated) = Network::registered();
    for (mut network, mut phone, request) in [
        (accepted, phone_accepted, other_request()),
        (registered, phone_registered, other_request()),
        // Once a registration is complete, the same request starts another one.
        (repeated, phone_repeated, request()),
    ] {
        let asked = network.uplink(protected(&mut phone, request));
        assert_eq!(asked.ausf, []);
        let asked = network.answer_registration(&asked, Ok(()));
        let log = network.answer_access_data(&asked);
        let accept = phone.open(log.nas()).unwrap();
        assert!(matches!(accept, nas::Message::RegistrationAccept(_)));
        let log = network.uplink(protected(&mut phone, RegistrationComplete));
        assert!(matches!(log.reported[..], [Event::Registered { .. }]));
    }
}

/// TS 24.501 §5.5.1.2.8 f: such a request can come from anyone.
#[test]
fn an_unprotected_request_does_not_disturb_a_registered_phone() {
    let (mut network, mut phone) = Network::registered();
    let before = network.amf().registration(supi()).cloned();
    network.say(other_request()).assert_silent();
    assert_eq!(network.amf().registration(supi()), before.as_ref());
    network.leave();
    let guti = before.unwrap().guti;
    let back = RegistrationRequest {
        key_set: KeySet::native(0),
        identity: MobileIdentity::Guti(guti),
        ..request()
    };
    let log = network.connect_in(1, phone.protect_initial(back.clone()).unwrap());
    assert!(is_recognized(&log));
}

/// TS 24.501 §5.5.1.2.8 a: the phone may or may not have got the accept.
#[test]
fn the_old_and_the_new_identity_work_after_a_lost_accept() {
    for knows_new in [false, true] {
        let (mut network, mut phone) = Network::registered();
        let old = network.amf().registration(supi()).unwrap().guti;
        let request = returning(&network);
        network.leave();
        let asked = network.connect_in(1, phone.protect_initial(request.clone()).unwrap());
        let asked = network.answer_registration(&asked, Ok(()));
        let log = network.answer_access_data(&asked);
        let new = open_accept(&mut phone, &log).guti.unwrap();
        assert_ne!(old, new);
        let cause = CauseRadioNetwork::RadioConnectionWithUeLost;
        let log = lose(&mut network, cause);
        // Not a failure: the phone counts as registered.
        assert_eq!(log.reported, []);
        network.leave();

        let back = |guti| RegistrationRequest {
            identity: MobileIdentity::Guti(guti),
            ..request.clone()
        };
        let (used, unused) = if knows_new { (new, old) } else { (old, new) };
        let log = network.connect_in(1, phone.protect_initial(back(used)).unwrap());
        assert!(is_recognized(&log));
        // Now it is clear which one the phone has.
        let log = network.connect_in(1, phone.protect_initial(back(unused)).unwrap());
        assert!(!is_recognized(&log));
    }
}

fn lose(network: &mut Network, cause: CauseRadioNetwork) -> Log {
    let cause = Cause::RadioNetwork(cause);
    let log = network.n2(UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: None,
        cause: Some(cause),
    });
    assert_eq!(log.release_cause(), cause);
    log
}

/// TS 38.413 §8.3.2.2.
#[test]
fn a_gnb_can_ask_to_let_a_phone_go() {
    let cause = CauseRadioNetwork::RadioConnectionWithUeLost;
    let mut network = Network::new();
    let asked = network.connect(request());
    let log = lose(&mut network, cause);
    let reason = Failure::ConnectionLost(Some(Cause::RadioNetwork(cause)));
    assert_eq!(log.failure(), reason);
    network.give_challenge(&asked).assert_silent();
    network.assert_released();

    let (mut network, mut phone) = Network::registered();
    let request = returning(&network);
    let log = lose(&mut network, CauseRadioNetwork::UserInactivity);
    assert_eq!(log.reported, []);
    network.leave();
    let log = network.connect_in(1, phone.protect_initial(request.clone()).unwrap());
    assert!(is_recognized(&log));
}

/// Plays the phone from a new challenge to the use of the new keys, which follow from
/// [`new_k_amf`] and have new counters.
fn renew(network: &mut Network, old: &mut SecurityContext, asked: &Log) -> (SecurityContext, Log) {
    let mut new = offer_new_keys(network, old, asked);
    let complete = protected(&mut new, SecurityModeComplete::default());
    let log = network.uplink(complete);
    (new, log)
}

fn times_still_registered(log: &Log) -> usize {
    let still = |event: &&Event| matches!(event, Event::StillRegistered(_));
    log.reported.iter().filter(still).count()
}

/// Like [`renew`], until the phone was told to use the new keys. Returns those.
pub(crate) fn offer_new_keys(
    network: &mut Network,
    old: &mut SecurityContext,
    asked: &Log,
) -> SecurityContext {
    let [nausf::Message::Authenticate(question)] = &asked.ausf[..] else {
        panic!("unexpected {:?}", asked.ausf);
    };
    assert_eq!(question.operation.identity, SupiOrSuci::Supi(supi()));
    let log = network.give_challenge(asked);
    match old.open(log.nas()) {
        Ok(nas::Message::AuthenticationRequest(AuthenticationRequest { key_set, .. })) => {
            assert_eq!(Some(key_set), KeySet::native(1));
        }
        other => panic!("unexpected {other:?}"),
    }
    let answer = nas::AuthenticationResponse::ResStar(RES_STAR);
    let asked = network.uplink(protected(old, answer));
    let log = network.confirm(&asked, Ok(genuine_again()));
    // It proved who it is with its old keys already.
    assert_eq!(times_still_registered(&log), 0);
    let mut new = phone_with(&new_k_amf(), NasAlgorithm::Aes);
    new.open(log.nas()).unwrap();
    new
}

/// TS 24.501 §4.4.3.5.
#[test]
fn a_connected_phone_gets_new_keys_before_its_counters_wrap_around() {
    let (mut network, mut old) = Network::registered();
    let registration = network.amf().registration(supi()).cloned();
    age(&mut network, &mut old, (1 << 24) - 2000);
    let log = network.uplink(protected(&mut old, RegistrationComplete));
    log.assert_silent();
    age(&mut network, &mut old, (1 << 24) - 1000);
    let asked = network.uplink(protected(&mut old, RegistrationComplete));
    assert_eq!(network.amf().registration(supi()), registration.as_ref());

    let (mut new, log) = renew(&mut network, &mut old, &asked);
    log.assert_silent();
    assert_eq!(network.amf().registration(supi()), registration.as_ref());
    network.wait(FOREVER).assert_silent();

    // The old keys are of no use any more.
    let log = network.uplink(protected(&mut old, RegistrationComplete));
    assert!(matches!(log.reported[..], [Event::UnreadableNas { .. }]));
    let log = network.uplink(protected(&mut new, RegistrationComplete));
    assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
}

/// The phone keeps the old keys if it does not get new ones.
#[test]
fn a_phone_stays_registered_if_it_gets_no_new_keys() {
    let (mut network, mut phone) = Network::registered();
    age(&mut network, &mut phone, (1 << 24) - 1000);
    network.uplink(protected(&mut phone, RegistrationComplete));
    let log = network.wait(FOREVER);
    assert_eq!(log.ausf.len(), 4, "the AUSF is asked again");
    assert_eq!(log.n2, []);
    assert_eq!(log.reported, []);
    assert!(network.amf().registration(supi()).is_some());
}

#[test]
fn a_returning_phone_gets_new_keys_before_its_counters_wrap_around() {
    let (mut network, mut old) = Network::registered();
    let request = returning(&network);
    network.leave();
    age(&mut network, &mut old, (1 << 24) - 1000);
    let asked = network.connect_in(1, old.protect_initial(request.clone()).unwrap());
    assert_eq!(times_still_registered(&asked), 1);
    let (mut new, asked) = renew(&mut network, &mut old, &asked);
    assert!(matches!(asked.udm[..], [nudm::Message::RegisterAmf(_)]));
    let asked = network.answer_registration(&asked, Ok(()));
    let log = network.answer_access_data(&asked);
    open_accept(&mut new, &log);
    let [ngap::Message::InitialContextSetupRequest(setup)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    // The new Security Mode Complete had the count 0.
    let k_gnb = KGnb::derive(&new_k_amf(), 0);
    assert_eq!(setup.key.as_bytes(), k_gnb.as_bytes());
}

/// TS 24.501 §4.4.3.5: nothing can be sent any more, so the connection ends and the
/// phone starts from the beginning.
#[test]
fn a_phone_without_counts_left_has_to_start_from_the_beginning() {
    let (mut network, mut phone) = Network::registered();
    let request = returning(&network);
    age(&mut network, &mut phone, (1 << 24) - 1);
    let mut asked = network.uplink(protected(&mut phone, RegistrationComplete));
    // The last count.
    network.give_challenge(&asked);
    asked = network.wait(PHONE_TIMEOUT);
    assert!(matches!(asked.reported[..], [Event::NasNotSent { .. }]));
    assert_eq!(asked.release_cause(), GAVE_UP);
    network.assert_released();
    assert!(!has_keys(&network));
    let mut fresh = self::phone(NasAlgorithm::Aes);
    let log = network.connect_in(1, fresh.protect_initial(request.clone()).unwrap());
    assert!(!is_recognized(&log));
}

/// TS 24.501 §5.4.1.3.5: the phone deletes its temporary identity and the number of its
/// keys, so the AMF has no use for them either.
#[test]
fn a_phone_that_fails_to_get_new_keys_loses_its_old_ones() {
    let (mut network, mut phone) = Network::registered();
    let request = returning(&network);
    age(&mut network, &mut phone, (1 << 24) - 1000);
    let asked = network.uplink(protected(&mut phone, RegistrationComplete));
    network.give_challenge(&asked);
    let answer = nas::AuthenticationResponse::ResStar(RES_STAR);
    let asked = network.uplink(protected(&mut phone, answer));
    let log = network.confirm(&asked, Ok(Confirmation::Failure));
    assert_eq!(log.failure(), Failure::Authentication);
    network.assert_released();
    assert!(!has_keys(&network));
    // Its counters go on where they were, so only the missing keys can stop it.
    let log = network.connect_in(1, phone.protect_initial(request.clone()).unwrap());
    assert!(!is_recognized(&log));
}

#[test]
fn a_phone_that_left_keeps_its_keys() {
    let (mut network, _) = Network::registered();
    network.leave();
    assert!(has_keys(&network));
}

/// A phone that connects elsewhere while the AMF still waits on the old connection.
#[test]
fn a_registration_on_a_new_connection_wins_over_an_unfinished_one() {
    let (mut network, _) = Network::secured();
    let first = network.id;
    let asked = network.connect(request());
    let log = network.authenticate(&asked);
    assert_ne!(network.id, first);
    let released = log.n2.iter().any(|message| {
        matches!(message, rusty_core_codec::ngap::Message::UeContextReleaseCommand(command)
            if command.cause == Some(REPLACED))
    });
    assert!(released);
}

/// The AMF can be saved while a timer runs, and expiries so far still count.
#[test]
fn a_saved_amf_still_gives_up() {
    let mut network = Network::new();
    let asked = network.connect(request());
    network.give_challenge(&asked);
    for expiry in iter::repeat_n(false, 4).chain([true]) {
        let saved = serde_json::to_string(&network.sim).unwrap();
        network.sim = serde_json::from_str(&saved).unwrap();
        let log = network.wait(PHONE_TIMEOUT);
        let gave_up = log.reported.contains(&Event::PhoneSilent(network.id));
        assert_eq!(gave_up, expiry);
    }
}
