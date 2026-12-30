//! What the SMF says about the protection of user traffic on the radio, and what a gNB makes of it
//! (TS 33.501 §6.6.1).

#![expect(clippy::unwrap_used, reason = "a failed test may panic")]

mod common;

use common::{
    Bench, Did, OTHER_GNB, PHONE, config, connect, downlink_nas, handover_request, item, session,
    set_up, wanted,
    xn::{
        BETTER, arrive, connected_as, guest_request, guest_session, request_of_amf, switched,
        with_key, xn,
    },
};
use rusty_core_codec::{
    ngap::{
        self, Cause, CauseRadioNetwork, HandoverAcceptedTransfer, Message as Ngap,
        PathNotSwitchedTransfer, PathSwitchTransfer, PathSwitchedTransfer, ReleaseCommandTransfer,
        SetupFailureTransfer, SetupRequestTransfer, SetupResponseTransfer,
    },
    session::{
        CheckedRates, Protected,
        Protection::{self, NotNeeded, Preferred, Required},
        SecurityPolicy, TrafficProtection,
    },
    xnap::{self, Message as Xnap, SessionToAdd},
};
use rusty_core_gnb::{Config, Event};

const ALL: Protected = can(true, true);
const NO_INTEGRITY: Cause =
    Cause::RadioNetwork(CauseRadioNetwork::UpIntegrityProtectionNotPossible);
const NO_CIPHERING: Cause =
    Cause::RadioNetwork(CauseRadioNetwork::UpConfidentialityProtectionNotPossible);

const fn can(integrity: bool, ciphering: bool) -> Protected {
    Protected {
        integrity,
        ciphering,
    }
}

const fn policy(integrity: Protection, ciphering: Protection) -> SecurityPolicy {
    SecurityPolicy {
        wanted: TrafficProtection {
            integrity,
            ciphering,
        },
        rates: None,
    }
}

const STRICT: SecurityPolicy = policy(Required, Required);
const LOOSE: SecurityPolicy = policy(Preferred, Preferred);

/// A gNB that can do this, with two others next to it.
fn gnb(protects: Protected) -> Bench {
    connected_as(Config {
        protects,
        ..config()
    })
}

fn transfer(security: SecurityPolicy) -> SetupRequestTransfer {
    SetupRequestTransfer {
        security: Some(security),
        ..wanted()
    }
}

fn is_up(policy: SecurityPolicy, protected: Protected) -> Did {
    Did::Reported(Event::SessionSetUp {
        phone: PHONE,
        session: session(5),
        wanted: Some(policy.wanted),
        protected: Some(protected),
    })
}

/// The policy that the gNB keeps for the session, and what it does.
fn kept(bench: &Bench) -> Option<(SecurityPolicy, Protected)> {
    let mut sessions = bench.gnb().data_sessions(PHONE);
    sessions.next().and_then(|(_, data)| data.security)
}

/// TS 38.413 §8.2.1.2. The gNB has to say what it does only if something is preferred.
#[test]
fn a_gnb_follows_the_policy_or_refuses_the_session() {
    for (policy, protects, outcome) in [
        (STRICT, ALL, Ok((ALL, false))),
        (STRICT, can(false, true), Err(NO_INTEGRITY)),
        (STRICT, can(true, false), Err(NO_CIPHERING)),
        (LOOSE, ALL, Ok((ALL, true))),
        (LOOSE, can(false, true), Ok((can(false, true), true))),
        (LOOSE, can(true, false), Ok((can(true, false), true))),
        (
            policy(NotNeeded, Required),
            ALL,
            Ok((can(false, true), false)),
        ),
        (
            policy(Required, NotNeeded),
            can(true, false),
            Ok((can(true, false), false)),
        ),
        (
            policy(NotNeeded, NotNeeded),
            ALL,
            Ok((can(false, false), false)),
        ),
        (
            policy(Required, Preferred),
            can(true, false),
            Ok((can(true, false), true)),
        ),
        (policy(Preferred, Required), ALL, Ok((ALL, true))),
    ] {
        let mut bench = gnb(protects);
        bench.phone(PHONE, connect());
        bench.amf(downlink_nas(7, 0));
        let encoded = transfer(policy).encode().unwrap();
        let mut done = bench.amf(set_up(vec![item(5, encoded)]));
        let Some(Did::ToAmf(Ngap::PduSessionResourceSetupResponse(answer))) = done.pop() else {
            panic!("{done:?}");
        };
        match outcome {
            Ok((protected, is_told)) => {
                assert_eq!(done[0], is_up(policy, protected));
                assert_eq!(kept(&bench), Some((policy, protected)));
                let answer = &answer.set_up.unwrap()[0].transfer;
                let answer = SetupResponseTransfer::decode(&answer.0).unwrap();
                assert_eq!(answer.protected, is_told.then_some(protected), "{policy:?}");
            }
            Err(cause) => {
                let (phone, session) = (PHONE, session(5));
                let event = Event::SessionNotSetUp {
                    phone,
                    session,
                    cause,
                };
                assert_eq!(done, [Did::Reported(event)]);
                assert_eq!(bench.gnb().data_sessions(PHONE).count(), 0);
                let answer = &answer.failed.unwrap()[0].transfer;
                let answer = SetupFailureTransfer::decode(&answer.0).unwrap();
                assert_eq!(answer.cause, cause);
            }
        }
    }
}

/// TS 38.413 §8.4.2.2.
#[test]
fn a_phone_that_comes_through_the_amf_brings_the_policy() {
    let ask = |protects, policy| {
        let request = ngap::SessionToTakeOver {
            session: session(5),
            slice: config().slices[0],
            transfer: transfer(policy).encode().unwrap(),
        };
        // One that works, so that there is an answer about the other.
        let other = ngap::SessionToTakeOver {
            session: session(6),
            transfer: wanted().encode().unwrap(),
            ..request.clone()
        };
        let mut bench = gnb(protects);
        let done = bench.amf(request_of_amf(vec![request, other]));
        let Did::ToAmf(Ngap::HandoverRequestAcknowledge(answer)) = &done[0] else {
            panic!("{done:?}");
        };
        answer.clone()
    };
    for (policy, protected) in [(STRICT, None), (LOOSE, Some(ALL))] {
        let admitted = ask(ALL, policy).admitted.unwrap();
        let accepted = HandoverAcceptedTransfer::decode(&admitted[0].transfer.0).unwrap();
        assert_eq!(accepted.protected, protected);
    }
    let failed = ask(can(false, true), STRICT).failed.unwrap();
    let refused = SetupFailureTransfer::decode(&failed[0].transfer.0).unwrap();
    assert_eq!(
        (failed[0].session, refused.cause),
        (session(5), NO_INTEGRITY)
    );
}

/// The gNB with a phone that came over Xn, with what the old gNB said.
fn arrived(protects: Protected, security: Option<SecurityPolicy>) -> (Bench, Vec<Did>) {
    let mut bench = gnb(protects);
    let mut request = handover_request();
    request.context.sessions[0].security = security;
    let done = xn(&mut bench, OTHER_GNB, request);
    assert!(
        matches!(done[0], Did::ToGnb(_, Xnap::HandoverRequestAcknowledge(_))),
        "{done:?}"
    );
    let done = bench.phone(PHONE, arrive(1));
    bench.save_and_load();
    (bench, done)
}

/// TS 33.501 §6.6.1: the new gNB tells the SMF the policy that it got from the old one.
#[test]
fn a_phone_that_comes_over_xn_brings_the_policy() {
    let rates = Some(CheckedRates::default());
    let strict = SecurityPolicy { rates, ..STRICT };
    for security in [None, Some((strict, ALL)), Some((LOOSE, ALL))] {
        let (_, done) = arrived(ALL, security.map(|(policy, _)| policy));
        let Did::ToAmf(Ngap::PathSwitchRequest(request)) = &done[1] else {
            panic!("{done:?}");
        };
        let switch = PathSwitchTransfer::decode(&request.sessions[0].transfer.0).unwrap();
        assert_eq!(switch.security, security);
        if let Some((policy, protected)) = security {
            assert_eq!(done[3], is_up(policy, protected));
        }
    }
}

#[test]
fn a_session_that_cannot_be_protected_does_not_come_over_xn() {
    for (protects, on_xn, cause) in [
        (
            can(false, true),
            xnap::CauseRadioNetwork::UpIntegrityProtectionNotPossible,
            NO_INTEGRITY,
        ),
        (
            can(true, false),
            xnap::CauseRadioNetwork::UpConfidentialityProtectionNotPossible,
            NO_CIPHERING,
        ),
    ] {
        let mut bench = gnb(protects);
        let mut request = handover_request();
        let mut other = request.context.sessions[0].clone();
        other.session = session(6);
        other.security = Some(STRICT);
        request.context.sessions.push(other);
        let done = xn(&mut bench, OTHER_GNB, request);
        let Did::ToGnb(_, Xnap::HandoverRequestAcknowledge(answer)) = &done[0] else {
            panic!("{done:?}");
        };
        let refused = &answer.not_admitted.as_ref().unwrap()[0];
        let on_xn = Some(xnap::Cause::RadioNetwork(on_xn));
        assert_eq!((refused.session, refused.cause), (session(6), on_xn));
        // The SMF learns it too.
        let done = bench.phone(PHONE, arrive(1));
        let Did::ToAmf(Ngap::PathSwitchRequest(request)) = &done[1] else {
            panic!("{done:?}");
        };
        let failed = &request.failed.as_ref().unwrap()[0];
        let why = PathNotSwitchedTransfer::decode(&failed.transfer.0).unwrap();
        assert_eq!((failed.session, why.cause), (session(6), cause));
    }
}

/// The SMF has the last word (TS 33.501 §6.6.1).
fn corrected(bench: &mut Bench, security: SecurityPolicy) -> Vec<Did> {
    let mut answer = switched();
    let transfer = PathSwitchedTransfer {
        uplink: None,
        security: Some(security),
    };
    answer.switched.as_mut().unwrap()[0].transfer = transfer.encode().unwrap();
    bench.amf(answer)
}

fn changed(policy: SecurityPolicy, protected: Option<Protected>) -> Did {
    Did::Reported(Event::ProtectionChanged {
        phone: PHONE,
        session: session(5),
        wanted: policy.wanted,
        protected,
    })
}

#[test]
fn the_smf_corrects_what_the_old_gnb_said() {
    let weak = policy(NotNeeded, NotNeeded);
    for security in [None, Some(weak)] {
        let (mut bench, _) = arrived(ALL, security);
        let done = corrected(&mut bench, STRICT);
        assert_eq!(done[0], changed(STRICT, Some(ALL)));
        assert_eq!(
            done.last(),
            Some(&Did::Reported(Event::PathSwitched { phone: PHONE }))
        );
        assert_eq!(kept(&bench), Some((STRICT, ALL)));
        // The next gNB hears the right one.
        let done = bench.phone(PHONE, BETTER);
        let Did::ToGnb(OTHER_GNB, Xnap::HandoverRequest(request)) = &done[0] else {
            panic!("{done:?}");
        };
        assert_eq!(request.context.sessions[0].security, Some(STRICT));
    }
}

/// Nothing may go on unprotected if the SMF does not want that.
#[test]
fn a_session_ends_if_the_gnb_cannot_do_what_the_smf_wants() {
    let (mut bench, _) = arrived(can(true, false), Some(LOOSE));
    let mut done = corrected(&mut bench, STRICT);
    assert_eq!(done[0], changed(STRICT, None));
    let Some(Did::ToAmf(Ngap::PduSessionResourceNotify(notify))) = done.pop() else {
        panic!("{done:?}");
    };
    let released = &notify.released.unwrap()[0];
    let why = ReleaseCommandTransfer::decode(&released.transfer.0).unwrap();
    assert_eq!((released.session, why.cause), (session(5), NO_CIPHERING));
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 0);
}

#[test]
fn a_phone_that_leaves_takes_the_policy_along() {
    let mut bench = with_key(gnb(ALL));
    let encoded = transfer(LOOSE).encode().unwrap();
    bench.amf(set_up(vec![item(5, encoded)]));
    let done = bench.phone(PHONE, BETTER);
    let Did::ToGnb(OTHER_GNB, Xnap::HandoverRequest(request)) = &done[0] else {
        panic!("{done:?}");
    };
    assert_eq!(request.context.sessions[0].security, Some(LOOSE));
}

/// TS 38.423 §8.3.1.2.
#[test]
fn a_second_gnb_follows_the_policy_too() {
    let with = |number, security| {
        let SessionToAdd(mut session) = guest_session(number);
        session.security = Some(security);
        SessionToAdd(session)
    };
    let mut bench = gnb(can(false, true));
    let request = guest_request(vec![
        with(5, LOOSE),
        with(6, STRICT),
        with(7, policy(NotNeeded, Required)),
    ]);
    let done = xn(&mut bench, OTHER_GNB, request);
    let Did::ToGnb(_, Xnap::SNodeAdditionRequestAcknowledge(answer)) = &done[0] else {
        panic!("{done:?}");
    };
    let added = answer.added.iter().flatten();
    let added: Vec<_> = added.map(|it| (it.session, it.protected)).collect();
    let expected = [(session(5), Some(can(false, true))), (session(7), None)];
    assert_eq!(added, expected);
    let refused = &answer.not_added.as_ref().unwrap().0[0];
    let cause = xnap::CauseRadioNetwork::UpIntegrityProtectionNotPossible;
    let cause = xnap::Cause::RadioNetwork(cause);
    assert_eq!((refused.session, refused.cause), (session(6), Some(cause)));

    // The same again, when it was asked twice.
    let change = xnap::PhoneChange {
        to_add: vec![with(5, LOOSE)],
        ..xnap::PhoneChange::default()
    };
    let request = xnap::SNodeModificationRequest {
        first_id: answer.first_id,
        second_id: answer.second_id,
        cause: Some(cause),
        change: Some(change),
    };
    let done = xn(&mut bench, OTHER_GNB, request);
    let Did::ToGnb(_, Xnap::SNodeModificationRequestAcknowledge(answer)) = &done[0] else {
        panic!("{done:?}");
    };
    let added = &answer.changed.as_ref().unwrap().added[0];
    assert_eq!(added.protected, Some(can(false, true)));
}
