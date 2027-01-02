//! An SMF does not answer, or its answer is lost.

use std::time::Duration;

use rusty_core_amf::{Event, Message as Sent};
use rusty_core_codec::{
    nas::{self, GmmCause, SecurityContext, ServiceRequest, UlNasTransport},
    ngap::NasPdu,
    sbi::nsmf::{self, Updated},
};
use rusty_core_types::collections::BTreeSet;

use crate::{data_sessions::*, network::*, service};

const SECOND_LONG: Duration = Duration::from_secs(1);

fn registered() -> (Network, SecurityContext) {
    let (mut network, phone) = Network::registered();
    network.smfs.are_silent = true;
    (network, phone)
}

/// After so many seconds, the AMF takes an SMF for silent.
pub(crate) const GIVES_UP: u64 = 75;

/// Lets time pass, and returns the seconds in which the SMF gets the question, and what else
/// happens in the last one.
#[track_caller]
fn asked_again(network: &mut Network, question: &Sent, seconds: u64) -> (Vec<u64>, Log) {
    let mut times = Vec::new();
    let mut last = Log::default();
    for second in 1..=seconds {
        last = network.wait(SECOND_LONG);
        if last.smf.contains(question) {
            times.push(second);
            assert_eq!(last.smf.len(), 1);
        }
    }
    (times, last)
}

fn silent(number: u8) -> Event {
    Event::SmfSilent {
        supi: supi(),
        session: session(number),
    }
}

/// The phone gets its message back.
#[track_caller]
fn assert_returned(phone: &mut SecurityContext, log: &Log, message: &UlNasTransport) {
    let returned = read(phone, &NasPdu(log.nas().to_vec()));
    assert_eq!(returned.session, message.session);
    assert_eq!(returned.payload, message.payload);
    assert_eq!(returned.cause, Some(GmmCause::PayloadWasNotForwarded));
}

fn is_known(network: &Network) -> bool {
    network.amf().data_sessions().next().is_some()
}

#[test]
fn a_repeated_question_needs_only_one_answer() {
    let (mut network, mut phone) = registered();
    let asked = say(&mut network, &mut phone, wish(5));
    let (times, _) = asked_again(&mut network, &asked.smf[0], 7);
    assert_eq!(times, [2, 6]);
    answer_creation(&mut network, SMF, creation(&asked.smf), Ok(FIRST));
    assert!(is_known(&network));
    let log = network.wait(Duration::from_secs(60));
    log.assert_silent();
    // The same answer to the copy.
    let log = answer_creation(&mut network, SMF, creation(&asked.smf), Ok(FIRST));
    log.assert_silent();
    assert_eq!(log.reported, [Event::Ignored]);
    assert!(is_known(&network));
}

/// The phone gets its request back. A session that the SMF opened nevertheless has to go.
#[test]
fn a_session_does_not_open_without_an_answer() {
    let (mut network, mut phone) = registered();
    let asked = say(&mut network, &mut phone, wish(5));
    let (times, last) = asked_again(&mut network, &asked.smf[0], GIVES_UP);
    assert_eq!(times, [2, 6, 14]);
    assert_eq!(last.reported[0], silent(5));
    assert_returned(&mut phone, &last, &wish(5));
    assert!(!is_known(&network));
    network.wait(Duration::from_secs(60)).assert_silent();

    let log = answer_creation(&mut network, SMF, creation(&asked.smf), Ok(FIRST));
    assert_eq!(releases(&log.smf), (vec![FIRST], &[][..]));
}

/// The phone wanted another session since, so that nothing is said about the first.
#[test]
fn nobody_hears_of_a_session_that_is_not_wanted_any_more() {
    let (mut network, mut phone) = registered();
    let first = say(&mut network, &mut phone, wish(5));
    let second = say(&mut network, &mut phone, wish(5));
    answer_creation(&mut network, SMF, creation(&second.smf), Ok(SECOND));
    let (times, last) = asked_again(&mut network, &first.smf[0], GIVES_UP);
    assert_eq!(times, [2, 6, 14]);
    last.assert_silent();
    assert_eq!(last.reported, []);
    assert!(is_known(&network));
}

/// Nobody knows what the SMF did, so the session ends on both sides.
#[test]
fn a_session_ends_if_its_smf_does_not_answer() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    offer(&mut network, 5);
    let asked = gnb_set_up(&mut network, &[5], &[]);
    let (times, last) = asked_again(&mut network, &asked.smf[0], GIVES_UP);
    assert_eq!(times, [2, 6, 14]);
    assert_eq!(releases(&last.smf), (vec![FIRST], &[][..]));
    assert_eq!(last.n2, [own_release(&network, 5)]);
    assert_eq!(last.reported[0], silent(5));
    assert!(!is_known(&network));

    // A late answer changes nothing.
    let log = answer_update(&mut network, update(&asked.smf), Ok(Updated::default()));
    log.assert_silent();
    assert_eq!(log.reported, [Event::Ignored]);
}

/// The SMF has the session, although it never got one of the questions.
#[test]
fn a_session_stays_if_its_smf_answers_a_later_question() {
    // Before the first copy of the other question, and after the last one.
    for seconds in [1, 20] {
        stays_after_a_later_answer(Duration::from_secs(seconds));
    }
}

#[track_caller]
fn stays_after_a_later_answer(pause: Duration) {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    let lost = say(&mut network, &mut phone, later(5, 0xD1));
    network.wait(pause);
    let answered = say(&mut network, &mut phone, later(5, 0xC1));
    let done = answer_update(&mut network, update(&answered.smf), Ok(Updated::default()));
    done.assert_silent();
    let mut log = network.wait(Duration::from_secs(GIVES_UP));
    log.smf.retain(|message| *message != lost.smf[0]);
    log.assert_silent();
    assert_eq!(log.reported, []);
    assert!(is_known(&network));
    // Its late answer is not needed any more.
    let log = answer_update(&mut network, update(&lost.smf), Ok(Updated::default()));
    assert_eq!(log.reported, [Event::Ignored]);

    // An answer to an earlier question says nothing about a later one.
    let earlier = say(&mut network, &mut phone, later(5, 0xD1));
    network.wait(Duration::from_secs(5));
    say(&mut network, &mut phone, later(5, 0xC1));
    network.wait(Duration::from_secs(5));
    answer_update(&mut network, update(&earlier.smf), Ok(Updated::default()));
    let log = network.wait(Duration::from_secs(GIVES_UP));
    assert_eq!(log.reported[0], silent(5));
    assert!(!is_known(&network));
}

/// The SMF may have forgotten one session and know the other, whichever it got first.
#[test]
fn an_answer_about_one_session_says_nothing_about_another() {
    for (silent_one, other) in [(5, 6), (6, 5)] {
        let (mut network, mut phone) = registered();
        open(&mut network, &mut phone, 5, FIRST);
        open(&mut network, &mut phone, 6, SECOND);
        say(&mut network, &mut phone, later(silent_one, 0xD1));
        network.wait(Duration::from_secs(5));
        let answered = say(&mut network, &mut phone, later(other, 0xC1));
        answer_update(&mut network, update(&answered.smf), Ok(Updated::default()));
        let log = network.wait(Duration::from_secs(GIVES_UP - 5));
        assert_eq!(log.reported[0], silent(silent_one));
        assert_eq!(network.amf().data_sessions().count(), 1);
    }
}

/// Such as the wish to release it. The phone forgets the session then (TS 24.501 §6.4.3.5).
#[test]
fn a_phone_gets_its_message_back() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    let message = later(5, 0xD1);
    say(&mut network, &mut phone, message.clone());
    let last = network.wait(Duration::from_secs(GIVES_UP));
    assert_returned(&mut phone, &last, &message);
    assert!(!is_known(&network));
}

#[test]
fn the_end_of_a_session_is_repeated_for_minutes() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    let log = say(&mut network, &mut phone, wish(5));
    let question = &log.smf[0];
    answer_creation(&mut network, SMF, creation(&log.smf[1..]), Ok(SECOND));
    let (times, _) = asked_again(&mut network, question, 1200);
    assert_eq!(times, [2, 6, 14, 30, 62, 126, 254]);
    assert!(is_known(&network));
}

/// A phone asks for one session after the other, and uses another one. The AMF gives up all that
/// it asks because of that: to open a session, to change one and to end one.
#[test]
fn nothing_adds_up_if_an_smf_never_answers() {
    let (mut network, mut phone) = registered();
    let mut states = Vec::new();
    for _ in 0..10 {
        say(&mut network, &mut phone, wish(5));
        // It says that a session is gone that it has not named yet.
        let unknown = Err(nsmf::Error::ContextNotFound);
        assert_eq!(notify(&mut network, SMF, 5, SECOND), unknown);
        open(&mut network, &mut phone, 6, FIRST);
        offer(&mut network, 6);
        gnb_set_up(&mut network, &[6], &[]);

        let sessions =
            |network: &Network| serde_json::to_value(network.amf()).unwrap()["sessions"].take();
        let of = sessions(&network);
        assert_eq!(of["questions"].as_object().unwrap().len(), 2);
        assert_eq!(of["gone"].as_object().unwrap().len(), 1);
        // The end of the second session is repeated once the AMF has given it up.
        network.wait(Duration::from_secs(GIVES_UP + 509));
        let of = sessions(&network);
        assert_eq!(of["questions"].as_object().unwrap().len(), 1);
        network.wait(SECOND_LONG);
        let of = sessions(&network);
        assert_eq!(of["questions"], serde_json::json!({}));
        assert_eq!(of["updates"], serde_json::json!([]));
        assert_eq!(of["gone"], serde_json::json!({}));
        let mut saved = of.to_string();
        // Without the counters.
        saved.retain(|character| !character.is_ascii_digit());
        states.push(saved);
    }
    states.dedup();
    assert_eq!(states.len(), 1, "{states:?}");
}

/// Otherwise the AMF would wait for the first answer as long as the phone is connected.
#[test]
fn a_phone_that_wants_its_session_hears_that_it_is_gone() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    let request = ServiceRequest {
        uplink_data: Some(BTreeSet::from([session(5)])),
        ..service::wish(&network, Some(&[5]))
    };
    network.disconnect();
    network.connect_in(1, phone.protect_initial(request).unwrap());
    let log = network.wait(Duration::from_secs(GIVES_UP));
    let nas::Message::ServiceAccept(accept) = answer(&mut phone, &log) else {
        panic!("not accepted");
    };
    assert_eq!(accept.sessions, Some(BTreeSet::new()));
}
