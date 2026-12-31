//! Lost notices, and lost answers to them.

use super::*;

const SECOND: Duration = Duration::from_secs(1);

/// The ids of what the PCF sent.
fn ids(log: &Log) -> Vec<RequestId> {
    let ids = log.sent.iter().map(|(_, message)| match message {
        npcf::Message::UpdateNotify(request) => request.id,
        npcf::Message::UpdateAmPolicy(request) => request.id,
        other => panic!("{other:?}"),
    });
    ids.collect()
}

fn waiting(network: &Network) -> usize {
    let state = serde_json::to_value(network.0.node(PCF).unwrap()).unwrap();
    state["notices"]["waiting"].as_object().unwrap().len()
}

/// A notice is repeated as it was, until somebody answers.
#[test]
fn a_notice_is_repeated_until_it_is_answered() {
    let mut network = Network::new();
    network.create(1, 5, 1);
    let first = network.change(1, SLOW);
    assert_eq!(told(network.wait(SECOND)), []);
    assert_eq!(told(network.wait(SECOND)), first);
    assert_eq!(told(network.wait(SECOND * 4)), first);
    assert_eq!(network.answer(SMF, first[0].1.id, Ok(())), []);
    assert_eq!(waiting(&network), 0);
    // Not even a timer stays.
    assert_eq!(network.0.waiting(), 0);
    assert_eq!(network.wait(SECOND * 1000).sent, []);
    // It repeats a refused one just as little.
    let next = network.revert(1);
    let error = Error::RulePermanentError;
    assert_eq!(network.answer(SMF, next[0].1.id, Err(error)).len(), 1);
    assert_eq!(network.wait(SECOND * 1000).sent, []);
}

/// Only the newest one is repeated, so nobody goes back to what counted before.
#[test]
fn a_newer_notice_replaces_the_one_before() {
    let mut network = Network::new();
    network.create(1, 5, 1);
    network.change(1, SLOW);
    network.wait(SECOND);
    let newer = network.revert(1);
    assert_eq!(waiting(&network), 1);
    assert_eq!(
        told(network.wait(SECOND * 6)),
        [newer.clone(), newer].concat()
    );
}

/// Nobody has to hear of a session or phone that is gone.
#[test]
fn what_is_gone_is_not_repeated() {
    let mut network = Network::new();
    let policy = network.create(1, 5, 1).reference;
    network.change(1, SLOW);
    network.delete(policy).unwrap();
    assert_eq!(waiting(&network), 0);
    let log = network.wait(SECOND * 1000);
    assert_eq!((log.sent, log.reported), (vec![], vec![]));
}

/// The SMF or AMF has gone on with the first answer, so it ignores the one to a late copy of its question.
#[test]
fn a_late_copy_of_the_question_does_not_end_a_notice() {
    let mut network = Network::new();
    let about = (SMF, 1, 5, 1);
    let ask = |network: &mut Network| network.ask_with(RequestId(40), RecoveryTime::ZERO, about, 0);
    ask(&mut network).0.unwrap();
    let first = network.change(1, SLOW);
    let again = ask(&mut network).0.unwrap();
    assert_eq!(again.decision, first[0].1.operation.decision);
    assert_eq!(waiting(&network), 1);
    assert_eq!(told(network.wait(SECOND * 2)), first);
    assert_eq!(network.answer(SMF, first[0].1.id, Ok(())), []);
    assert_eq!(network.wait(SECOND * 1000).sent, []);
}

/// The same for a session that may do nothing any more.
#[test]
fn a_late_copy_of_the_question_does_not_end_a_stop() {
    let allowance = rusty_core_pcf::Allowance {
        included: 1000,
        used_before: 0,
        renews_every: None,
        first_renewal: None,
        then: rusty_core_pcf::Then::Stop,
    };
    let mut network = Network::with(Pcf::with_allowances([(supi(1), allowance)]));
    let about = (SMF, 1, 5, 1);
    let ask = |network: &mut Network| network.ask_with(RequestId(40), RecoveryTime::ZERO, about, 0);
    assert!(!ask(&mut network).0.unwrap().is_stopped);
    let command = Command::UseUpData {
        supi: supi(1),
        amount: None,
    };
    let first = told(network.send(OPERATOR, command));
    assert!(first[0].1.operation.is_stopped);
    assert!(ask(&mut network).0.unwrap().is_stopped);
    let again = told(network.wait(SECOND * 2));
    assert_eq!((again.len(), again[0].1.id), (1, first[0].1.id));
    assert!(again[0].1.operation.is_stopped);
}

/// The same for a phone.
#[test]
fn a_late_copy_from_the_amf_does_not_end_a_notice() {
    let mut network = Network::new();
    let about = (2, Some(subscribed().ambr));
    let ask = |network: &mut Network| {
        super::phones::ask_with(network, RequestId(50), 0, SMF, about, 0)
            .0
            .unwrap()
    };
    let policy = ask(&mut network);
    let limit = Limit {
        uplink: BitRate::new(1),
        downlink: None,
    };
    let first = ids(&network.send(OPERATOR, Command::LimitPhones(limit)));
    assert_eq!(first.len(), 1);
    assert_eq!(ask(&mut network).reference, policy.reference);
    assert_eq!(waiting(&network), 1);
    assert_eq!(ids(&network.wait(SECOND * 2)), first);
}

/// After 7 copies in four minutes and another four without an answer, the PCF says that it does not know
/// whether the session or phone changed.
#[test]
fn the_pcf_gives_up_and_says_so() {
    let mut network = Network::new();
    network.create(1, 5, 1);
    let about = (2, Some(subscribed().ambr));
    super::phones::ask_with(&mut network, RequestId(50), 0, SMF, about, 0)
        .0
        .unwrap();
    let limit = Limit {
        uplink: BitRate::new(1),
        downlink: None,
    };
    let mut sent = ids(&network.send(OPERATOR, Command::LimitPhones(limit)));
    sent.extend(network.change(1, SLOW).iter().map(|(_, notice)| notice.id));
    assert_eq!(sent.len(), 2);
    let log = network.wait(SECOND * 509);
    assert_eq!(ids(&log), sent.repeat(7));
    assert_eq!(log.reported, []);
    let log = network.wait(SECOND * 1000);
    assert_eq!(log.sent, []);
    let unanswered = [
        Event::LimitUnanswered { supi: supi(2) },
        Event::ChangeUnanswered {
            supi: supi(1),
            session: session(5),
        },
    ];
    assert_eq!(log.reported, unanswered);
    assert_eq!(waiting(&network), 0);
    // The next change reaches them again.
    assert_eq!(network.revert(1).len(), 1);
}

/// A restart ends the timers, but what is not answered is on the disk.
#[test]
fn a_restarted_pcf_tells_again() {
    let mut network = Network::new();
    network.create(1, 5, 1);
    let first = network.change(1, SLOW);
    let (mut network, log) = network.restarted_after(SECOND * 5);
    assert_eq!(told(log), first);
    assert_eq!(told(network.wait(SECOND * 2)), first);
}
