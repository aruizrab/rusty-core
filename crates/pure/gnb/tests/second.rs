//! What the first gNB of a phone does about a second one. The test plays the second one, the phone
//! and the AMF. The other side is in `guests.rs`, and where the packets go in `paths.rs`: here, the
//! core sends them at once where the gNB wants them.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use core::time::Duration;

use common::{
    Bench, Did, GNB, OTHER_GNB, OTHER_PHONE, PHONE, THIRD_GNB, UPF, amf_id, config, connect, flow,
    good, release, session, set_up, wanted,
    xn::{
        BETTER, CAPABILITIES, FIRST_KEY, HERE, NEXT_HOP, THERE, about, after, arrive, arrived,
        confirm_all, connected, connected_as, connected_with, from_phone, not_connected, radio,
        ready, sent_away_from, switched, unexpected, unknown_tunnel, with_key, with_session,
    },
};
use rusty_core_codec::{
    ngap::{self, KGnb, ModifyRequestTransfer, SessionToModify, Transfer, Tunnel, TunnelAddress},
    rrc::{self, SecondGnbCommand},
    session::{Ambr, BitRate},
    xnap::{
        self, Activity, ActivityNotification, AddedSession, Algorithms, Bearers, Cause,
        CauseProtocol, CauseRadioNetwork, Changed, NotAdded, NotChanged, Outcome, PhoneChange,
        RefusedSession, ReleasedSessions, SNodeAdditionRequest, SNodeAdditionRequestAcknowledge,
        SNodeAdditionRequestReject, SNodeChangeConfirm, SNodeChangeRefuse, SNodeChangeRequired,
        SNodeModificationConfirm, SNodeModificationRefuse, SNodeModificationRequest,
        SNodeModificationRequestAcknowledge, SNodeModificationRequestReject,
        SNodeModificationRequired, SNodeReconfigurationComplete, SNodeReleaseConfirm,
        SNodeReleaseRequest, SNodeReleaseRequestAcknowledge, SNodeReleaseRequired, Sender,
        SessionToAdd, SessionToChange, SessionToSetUp, UeContextRelease, UeXnapId, XnSetupRequest,
    },
};
use rusty_core_crypto::key;
use rusty_core_gnb::{Command, Config, Downlink, Event, Message, ReleaseReason, Uplink};
use rusty_core_node::{NodeId, Time};
use rusty_core_types::{PduSessionId, Teid};

/// The identity of the phone at its second gNB.
const IDENTITY: u16 = 9;
const WRONG_STATE: Cause = Cause::Protocol(CauseProtocol::MessageNotCompatibleWithReceiverState);

const fn id(number: u32) -> UeXnapId {
    UeXnapId(number)
}

fn some(sessions: &[u8]) -> Vec<PduSessionId> {
    sessions.iter().map(|number| session(*number)).collect()
}

/// A phone with the sessions 5 and 6.
fn with_sessions() -> Bench {
    let mut bench = with_session();
    amf(&mut bench, set_up(vec![good(6)]));
    bench
}

/// The core answers what the gNB says about tunnels, and the rest is returned.
fn with_core(bench: &mut Bench, done: Vec<Did>) -> Vec<Did> {
    let mut rest = Vec::new();
    for mut did in done {
        match &mut did {
            Did::ToAmf(ngap::Message::PduSessionResourceModifyIndication(request)) => {
                let answer = bench.amf(confirm_all(request));
                rest.extend(with_core(bench, answer));
                continue;
            }
            Did::Reported(Event::PathMoved { .. } | Event::TunnelNotEnded(_))
            | Did::ToGnb(_, xnap::Message::XnUAddressIndication(_)) => continue,
            Did::ToGnb(_, xnap::Message::SNodeModificationConfirm(confirm)) => {
                confirm.released = None;
            }
            Did::ToGnb(_, xnap::Message::SNodeReleaseConfirm(confirm)) => confirm.released = None,
            Did::ToGnb(_, xnap::Message::SNodeChangeConfirm(confirm)) => confirm.moved = None,
            _ => {}
        }
        rest.push(did);
    }
    rest
}

fn xn(bench: &mut Bench, from: NodeId, message: impl Into<xnap::Message>) -> Vec<Did> {
    let done = common::xn::xn(bench, from, message);
    with_core(bench, done)
}

fn amf(bench: &mut Bench, message: impl Into<ngap::Message>) -> Vec<Did> {
    let done = bench.amf(message);
    with_core(bench, done)
}

fn says(bench: &mut Bench, uplink: Uplink) -> Vec<Did> {
    let done = bench.phone(PHONE, uplink);
    with_core(bench, done)
}

fn run_until(bench: &mut Bench, end: Time) -> Vec<Did> {
    let done = bench.run_until(end);
    with_core(bench, done)
}

fn operator(bench: &mut Bench, command: Command) -> Vec<Did> {
    let done = bench.send(GNB, Message::Command(command));
    with_core(bench, done)
}

/// The operator wants this second gNB for these sessions, or for all.
fn add(bench: &mut Bench, gnb: NodeId, sessions: &[u8]) -> Vec<Did> {
    let command = Command::AddSecond {
        phone: PHONE,
        gnb,
        sessions: some(sessions),
        hears: true,
    };
    operator(bench, command)
}

fn move_sessions(bench: &mut Bench, to_second: &[u8], to_first: &[u8]) -> Vec<Did> {
    let command = Command::MoveSessions {
        phone: PHONE,
        to_second: some(to_second),
        to_first: some(to_first),
    };
    operator(bench, command)
}

fn leave_second(bench: &mut Bench) -> Vec<Did> {
    operator(bench, Command::ReleaseSecond { phone: PHONE })
}

fn to_phone(downlink: Downlink) -> Did {
    Did::ToPhone(PHONE, downlink)
}

fn to_gnb(gnb: NodeId, message: impl Into<xnap::Message>) -> Did {
    Did::ToGnb(gnb, message.into())
}

const fn ignored() -> Did {
    Did::Reported(Event::CommandIgnored { phone: PHONE })
}

const fn requested(gnb: NodeId) -> Did {
    let phone = PHONE;
    Did::Reported(Event::SecondGnbRequested { phone, gnb })
}

const fn not_added(gnb: NodeId, cause: Option<Cause>) -> Did {
    let phone = PHONE;
    Did::Reported(Event::SecondGnbNotAdded { phone, gnb, cause })
}

const fn changed(gnb: NodeId) -> Did {
    let phone = PHONE;
    Did::Reported(Event::SecondGnbChanged { phone, gnb })
}

const fn released(gnb: NodeId) -> Did {
    let phone = PHONE;
    Did::Reported(Event::SecondGnbReleased { phone, gnb })
}

/// The key for a second gNB, made with this counter.
fn second_key(counter: u16) -> KGnb {
    let key = key::KGnb::from_bytes(FIRST_KEY).for_second_gnb(counter);
    KGnb::from_bytes(*key.as_bytes())
}

fn to_set_up(number: u8) -> SessionToAdd {
    let wanted = wanted();
    SessionToAdd(SessionToSetUp {
        security: None,
        session: session(number),
        slice: "1".parse().unwrap(),
        ambr: wanted.ambr,
        uplink: wanted.uplink,
        session_type: wanted.session_type,
        flows: wanted.flows,
        forwarding: vec![flow(1, 9).id],
    })
}

fn request(first_id: u32, counter: u16, sessions: &[u8]) -> SNodeAdditionRequest {
    SNodeAdditionRequest {
        first_id: id(first_id),
        algorithms: Algorithms(CAPABILITIES),
        key: second_key(counter),
        ambr: Ambr {
            downlink: BitRate::MAX,
            uplink: BitRate::MAX,
        },
        sessions: sessions.iter().map(|number| to_set_up(*number)).collect(),
        container: Transfer(rrc::SECOND_GNB_REQUEST.to_vec()),
        bearers: Bearers((1..=32).collect()),
    }
}

fn added_session(number: u8) -> AddedSession {
    AddedSession {
        protected: None,
        session: session(number),
        downlink: Tunnel {
            address: TunnelAddress::V4([192, 0, 2, 2].into()),
            teid: Teid(number.into()),
        },
        forwarding: None,
        failed_flows: vec![],
    }
}

/// The second gNB has the session, but cannot serve one of its flows.
fn without_flow(number: u8) -> AddedSession {
    AddedSession {
        failed_flows: vec![(common::flow(1, 9).id, None)],
        ..added_session(number)
    }
}

fn command() -> Transfer {
    let command = SecondGnbCommand { identity: IDENTITY };
    Transfer(command.encode().to_vec())
}

fn accept(first_id: u32, sessions: &[u8]) -> SNodeAdditionRequestAcknowledge {
    let added: Vec<_> = sessions.iter().map(|it| added_session(*it)).collect();
    SNodeAdditionRequestAcknowledge {
        first_id: id(first_id),
        second_id: THERE,
        added: (!added.is_empty()).then_some(added),
        not_added: None,
        container: command(),
        diagnostics: None,
    }
}

fn refuse(first_id: u32) -> SNodeAdditionRequestReject {
    SNodeAdditionRequestReject {
        first_id: id(first_id),
        second_id: THERE,
        cause: Some(radio(CauseRadioNetwork::NoRadioResourcesAvailable)),
        diagnostics: None,
    }
}

fn use_second(gnb: NodeId, counter: u16, sessions: &[u8]) -> Did {
    to_phone(Downlink::UseSecond {
        gnb,
        command: SecondGnbCommand { identity: IDENTITY },
        counter,
        sessions: some(sessions),
    })
}

fn complete(first_id: u32) -> SNodeReconfigurationComplete {
    let container = Transfer(rrc::SECOND_GNB_COMPLETE.to_vec());
    SNodeReconfigurationComplete {
        first_id: id(first_id),
        second_id: THERE,
        outcome: Some(Outcome::Applied(Some(container))),
    }
}

const USES: Uplink = Uplink::UsesSecond { identity: IDENTITY };
const LOST: Uplink = Uplink::LostSecond { identity: IDENTITY };

/// The other gNB has these sessions of a phone that has 5 and 6.
fn shared(sessions: &[u8]) -> Bench {
    share(with_sessions(), sessions)
}

fn share(mut bench: Bench, sessions: &[u8]) -> Bench {
    let done = add(&mut bench, OTHER_GNB, sessions);
    let expected = to_gnb(OTHER_GNB, request(1, 0, sessions));
    assert_eq!(done, [expected, requested(OTHER_GNB)]);
    let done = xn(&mut bench, OTHER_GNB, accept(1, sessions));
    assert_eq!(done, [use_second(OTHER_GNB, 0, sessions)]);
    bench.save_and_load();
    let (phone, gnb) = (PHONE, OTHER_GNB);
    assert_eq!(second(&bench), None);
    assert_eq!(
        says(&mut bench, USES),
        [
            to_gnb(OTHER_GNB, complete(1)),
            Did::Reported(Event::SecondGnbAdded { phone, gnb })
        ]
    );
    assert_shared(&bench, OTHER_GNB, sessions);
    bench
}

/// The second gNB of the phone, with its sessions.
fn second(bench: &Bench) -> Option<(NodeId, Vec<PduSessionId>)> {
    let (gnb, sessions) = bench.gnb().second_of(PHONE)?;
    Some((gnb, sessions.collect()))
}

#[track_caller]
fn assert_shared(bench: &Bench, gnb: NodeId, sessions: &[u8]) {
    assert_eq!(second(bench), Some((gnb, some(sessions))));
    assert!(bench.gnb().is_settled());
}

fn release_request(first_id: u32, knows: bool, cause: CauseRadioNetwork) -> SNodeReleaseRequest {
    SNodeReleaseRequest {
        first_id: id(first_id),
        second_id: knows.then_some(THERE),
        cause: Some(radio(cause)),
    }
}

fn is_released(first_id: u32, second_id: Option<UeXnapId>) -> SNodeReleaseRequestAcknowledge {
    SNodeReleaseRequestAcknowledge {
        first_id: id(first_id),
        second_id,
        diagnostics: None,
    }
}

const fn may_forget(first_id: u32) -> UeContextRelease {
    UeContextRelease {
        source_id: THERE,
        target_id: id(first_id),
    }
}

/// What the gNB does when it ends the use of the second gNB.
fn ends(cause: CauseRadioNetwork) -> [Did; 3] {
    [
        to_phone(Downlink::LeaveSecond),
        released(OTHER_GNB),
        to_gnb(OTHER_GNB, release_request(1, true, cause)),
    ]
}

/// TS 38.423 §8.3.1.2, §8.3.2.2 and TS 37.340 §10.2.2.
#[test]
fn a_phone_gets_a_second_gnb() {
    let bench = shared(&[5, 6]);
    // The first gNB still has the sessions, because the core knows only that one.
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 2);

    // Without names, it is all sessions.
    let mut bench = with_sessions();
    let done = add(&mut bench, OTHER_GNB, &[]);
    assert_eq!(done[0], to_gnb(OTHER_GNB, request(1, 0, &[5, 6])));
}

/// A second gNB may take only some of the sessions (TS 38.423 §8.3.1.2).
#[test]
fn the_first_gnb_keeps_what_the_second_one_does_not_take() {
    let mut bench = with_sessions();
    add(&mut bench, OTHER_GNB, &[5, 6]);
    let refused = vec![RefusedSession {
        session: session(5),
        cause: None,
    }];
    let answer = SNodeAdditionRequestAcknowledge {
        not_added: Some(NotAdded(refused)),
        ..accept(1, &[6])
    };
    let done = xn(&mut bench, OTHER_GNB, answer);
    assert_eq!(done, [use_second(OTHER_GNB, 0, &[6])]);
    says(&mut bench, USES);
    assert_shared(&bench, OTHER_GNB, &[6]);
}

#[test]
fn a_command_that_makes_no_sense_changes_nothing() {
    let not_allowed = Some(radio(CauseRadioNetwork::TargetNotAllowed));
    let unknown = Some(radio(CauseRadioNetwork::UnknownPduSessionId));

    let mut bench = with_sessions();
    let done = add(&mut bench, THERE_IS_NONE, &[5]);
    assert_eq!(done, [not_added(THERE_IS_NONE, not_allowed)]);
    let done = add(&mut bench, OTHER_GNB, &[5, 7]);
    assert_eq!(done, [not_added(OTHER_GNB, unknown)]);
    assert_eq!(move_sessions(&mut bench, &[5], &[]), [ignored()]);
    assert_eq!(leave_second(&mut bench), [ignored()]);
    let command = Command::ReplaceSecond {
        phone: PHONE,
        gnb: OTHER_GNB,
    };
    assert_eq!(operator(&mut bench, command), [ignored()]);

    // This phone has no session.
    let mut bench = with_key(connected());
    let done = add(&mut bench, OTHER_GNB, &[]);
    assert_eq!(done, [not_added(OTHER_GNB, unknown)]);
    // This one has no key, and that one is not here.
    let mut bench = connected();
    says(&mut bench, connect());
    amf(&mut bench, common::downlink_nas(7, 0));
    amf(&mut bench, set_up(vec![good(5)]));
    let done = add(&mut bench, OTHER_GNB, &[]);
    assert_eq!(done, [not_added(OTHER_GNB, Some(WRONG_STATE))]);
    let command = Command::AddSecond {
        phone: OTHER_PHONE,
        gnb: OTHER_GNB,
        sessions: vec![],
        hears: true,
    };
    let refusal = Event::SecondGnbNotAdded {
        phone: OTHER_PHONE,
        gnb: OTHER_GNB,
        cause: Some(WRONG_STATE),
    };
    assert_eq!(operator(&mut bench, command), [Did::Reported(refusal)]);

    // The two gNBs are not connected.
    let mut bench = common::xn::with_session_on(not_connected(None));
    let done = add(&mut bench, OTHER_GNB, &[5]);
    assert_eq!(done, [not_added(OTHER_GNB, not_allowed)]);
    // It is the second one already.
    let mut bench = shared(&[5]);
    let done = add(&mut bench, OTHER_GNB, &[6]);
    assert_eq!(done, [not_added(OTHER_GNB, not_allowed)]);
}

const THERE_IS_NONE: NodeId = NodeId::new(1, 9);

/// Only one procedure at a time.
#[test]
fn a_command_during_another_procedure_is_refused() {
    let busy = |bench: &mut Bench| {
        assert!(!bench.gnb().is_settled());
        let done = add(bench, THIRD_GNB, &[]);
        assert_eq!(done, [not_added(THIRD_GNB, Some(WRONG_STATE))]);
        assert_eq!(move_sessions(bench, &[6], &[]), [ignored()]);
    };
    let mut bench = with_sessions();
    add(&mut bench, OTHER_GNB, &[5]);
    busy(&mut bench);
    xn(&mut bench, OTHER_GNB, accept(1, &[5]));
    busy(&mut bench);
    says(&mut bench, USES);
    assert_ne!(move_sessions(&mut bench, &[6], &[]), [ignored()]);
    busy(&mut bench);
}

/// TS 38.423 §8.3.1.3.
#[test]
fn a_gnb_that_cannot_serve_a_phone_too_says_so() {
    let mut bench = with_sessions();
    add(&mut bench, OTHER_GNB, &[5]);
    let done = xn(&mut bench, OTHER_GNB, refuse(1));
    let cause = Some(radio(CauseRadioNetwork::NoRadioResourcesAvailable));
    assert_eq!(done, [not_added(OTHER_GNB, cause)]);
    assert!(bench.gnb().is_settled());
    let done = xn(&mut bench, OTHER_GNB, refuse(1));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    // The next key has another counter (TS 33.501 §6.10.3.1).
    let done = add(&mut bench, THIRD_GNB, &[5]);
    assert_eq!(done[0], to_gnb(THIRD_GNB, request(2, 1, &[5])));
    // An answer only counts from the gNB that was asked, and to the last try.
    for (gnb, number) in [(OTHER_GNB, 2), (THIRD_GNB, 1)] {
        let done = xn(&mut bench, gnb, refuse(number));
        assert_eq!(done, [unexpected(gnb)]);
    }
    let done = xn(&mut bench, OTHER_GNB, accept(2, &[5]));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    let done = xn(&mut bench, THIRD_GNB, accept(2, &[5]));
    assert_eq!(done, [use_second(THIRD_GNB, 1, &[5])]);
}

/// What the phone says about gNBs that it could use too.
fn hears(others: &[NodeId], is_weak: bool) -> Uplink {
    let others = others.to_vec();
    Uplink::HearsSecond { others, is_weak }
}

/// The best gNB that can do it gets all sessions (TS 37.340 §10.2.2).
#[test]
fn a_phone_gets_the_second_gnb_that_it_hears_well() {
    let mut bench = with_sessions();
    let done = says(&mut bench, hears(&[THIRD_GNB, OTHER_GNB], false));
    let expected = to_gnb(THIRD_GNB, request(1, 0, &[5, 6]));
    assert_eq!(done, [expected, requested(THIRD_GNB)]);
    // It says so again before there is an answer.
    let again = hears(&[THIRD_GNB, OTHER_GNB], false);
    assert_eq!(says(&mut bench, again.clone()), []);
    // The best one refuses, so it is the turn of the next one.
    xn(&mut bench, THIRD_GNB, refuse(1));
    let done = says(&mut bench, again);
    let expected = to_gnb(OTHER_GNB, request(2, 1, &[5, 6]));
    assert_eq!(done, [expected, requested(OTHER_GNB)]);
}

/// The first gNB waits longer each time.
#[test]
fn a_gnb_that_refuses_a_phone_is_not_asked_again_at_once() {
    let mut bench = with_sessions();
    let mut number = 0;
    let mut asks = |bench: &mut Bench| {
        let is_asked = !says(bench, hears(&[OTHER_GNB], false)).is_empty();
        if is_asked {
            number += 1;
            xn(bench, OTHER_GNB, refuse(number));
        }
        is_asked
    };
    let seconds = 0..=20;
    let asked = seconds.filter(|second| {
        run_until(&mut bench, after(*second));
        bench.save_and_load();
        asks(&mut bench)
    });
    assert_eq!(asked.collect::<Vec<_>>(), [0, 1, 3, 7, 15]);
}

#[test]
fn a_gnb_that_does_not_answer_or_loses_the_phone_is_not_asked_at_once() {
    let mut bench = with_sessions();
    says(&mut bench, hears(&[OTHER_GNB], false));
    xn(&mut bench, OTHER_GNB, accept(1, &[5, 6]));
    // The phone does not reach it.
    says(&mut bench, LOST);
    assert_eq!(says(&mut bench, hears(&[OTHER_GNB], false)), []);

    let mut bench = shared(&[5, 6]);
    xn(&mut bench, OTHER_GNB, stops());
    assert_eq!(says(&mut bench, hears(&[OTHER_GNB], false)), []);

    // It works, so what was before does not count any more.
    let mut bench = with_sessions();
    add(&mut bench, OTHER_GNB, &[]);
    xn(&mut bench, OTHER_GNB, refuse(1));
    add(&mut bench, OTHER_GNB, &[]);
    xn(&mut bench, OTHER_GNB, accept(2, &[5, 6]));
    says(&mut bench, USES);
    leave_second(&mut bench);
    xn(&mut bench, OTHER_GNB, is_released(2, Some(THERE)));
    assert_ne!(says(&mut bench, hears(&[OTHER_GNB], false)), []);
}

/// TS 37.340 §10.4.2 and §10.5.2.
#[test]
fn a_phone_does_not_keep_a_second_gnb_that_it_hears_badly() {
    let mut bench = shared(&[5, 6]);
    assert_eq!(says(&mut bench, hears(&[], false)), []);
    let done = says(&mut bench, hears(&[], true));
    let cause = CauseRadioNetwork::HandoverDesirableForRadioReasons;
    assert_eq!(done, ends(cause));

    // Another one is better, and gets what the present one has.
    for is_weak in [false, true] {
        let mut bench = shared(&[5]);
        let done = says(&mut bench, hears(&[THIRD_GNB], is_weak));
        let expected = to_gnb(THIRD_GNB, request(2, 1, &[5]));
        assert_eq!(done, [expected, requested(THIRD_GNB)]);
        assert_eq!(second(&bench).map(|(gnb, _)| gnb), Some(OTHER_GNB));
        // It does not take the phone, so the present one has to go only if it is weak.
        xn(&mut bench, THIRD_GNB, refuse(2));
        let done = says(&mut bench, hears(&[THIRD_GNB], is_weak));
        assert_eq!(
            done,
            if is_weak {
                Vec::from(ends(cause))
            } else {
                vec![]
            }
        );
    }
}

#[test]
fn a_phone_that_nobody_knows_has_no_connection() {
    let mut bench = connected();
    let done = says(&mut bench, hears(&[OTHER_GNB], true));
    let expected = [to_phone(Downlink::NoConnection), unexpected(PHONE)];
    assert_eq!(done, expected);
}

/// The phone would never reach it.
#[test]
fn a_gnb_that_the_phone_cannot_hear_is_not_asked() {
    let mut bench = with_sessions();
    let command = Command::AddSecond {
        phone: PHONE,
        gnb: OTHER_GNB,
        sessions: vec![],
        hears: false,
    };
    let cause = Some(radio(CauseRadioNetwork::TargetNotAllowed));
    let done = operator(&mut bench, command);
    assert_eq!(done, [not_added(OTHER_GNB, cause)]);
}

/// TS 38.423 §8.3.1.4 names some of these.
#[test]
fn an_answer_that_makes_no_sense_ends_the_attempt() {
    let twice = SNodeAdditionRequestAcknowledge {
        added: Some(vec![added_session(5), added_session(5)]),
        ..accept(1, &[])
    };
    let both = SNodeAdditionRequestAcknowledge {
        not_added: Some(NotAdded(vec![RefusedSession {
            session: session(5),
            cause: None,
        }])),
        ..accept(1, &[5])
    };
    let without_flow = SNodeAdditionRequestAcknowledge {
        added: Some(vec![without_flow(5)]),
        ..accept(1, &[])
    };
    let unreadable = SNodeAdditionRequestAcknowledge {
        container: Transfer(vec![0xFF]),
        ..accept(1, &[5])
    };
    let encoded = |answer| xnap::Message::from(answer).encode().unwrap();
    // The list of sessions, which a receiver may ignore, gets a number that nobody knows.
    let mut without = encoded(accept(1, &[5]));
    let at = without.windows(3).position(|it| it == [0, 34, 0x40]);
    without[at.unwrap()] = 0x7F;
    let answers = [accept(1, &[5, 6]), twice, both, without_flow, unreadable].map(encoded);
    for answer in answers.into_iter().chain([without]) {
        let mut bench = with_sessions();
        add(&mut bench, OTHER_GNB, &[5]);
        let release = release_request(1, true, CauseRadioNetwork::Unspecified);
        let cause = Cause::Protocol(CauseProtocol::SemanticError);
        let expected = [
            to_gnb(OTHER_GNB, release),
            not_added(OTHER_GNB, Some(cause)),
        ];
        assert_eq!(bench.send(OTHER_GNB, Message::Xn(answer)), expected);
        assert_eq!(second(&bench), None);
        xn(&mut bench, OTHER_GNB, is_released(1, Some(THERE)));
        assert!(bench.gnb().is_settled());
    }
}

/// `TXnDCprep` (TS 38.423 §8.3.1.2).
#[test]
fn the_gnb_does_not_wait_for_ever() {
    let mut bench = with_sessions();
    add(&mut bench, OTHER_GNB, &[5]);
    assert_eq!(run_until(&mut bench, after(4)), []);
    let expiry = CauseRadioNetwork::TxnDcPrepExpiry;
    // It does not know the number of the other gNB.
    let ask = || to_gnb(OTHER_GNB, release_request(1, false, expiry));
    let done = run_until(&mut bench, after(5));
    assert_eq!(done, [ask(), not_added(OTHER_GNB, Some(radio(expiry)))]);
    // The late answer says it.
    let done = xn(&mut bench, OTHER_GNB, accept(1, &[5]));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    bench.save_and_load();
    let ask = || to_gnb(OTHER_GNB, release_request(1, true, expiry));
    assert_eq!(run_until(&mut bench, after(10)), [ask()]);
    assert_eq!(run_until(&mut bench, after(15)), [ask()]);
    assert!(!bench.gnb().is_settled());
    let gnb = OTHER_GNB;
    assert_eq!(
        run_until(&mut bench, after(20)),
        [Did::Reported(Event::SecondGnbNotAnswered { gnb })]
    );
    assert!(bench.gnb().is_settled());
    assert_eq!(run_until(&mut bench, after(60)), []);
}

/// A gNB that serves a phone without need is told to stop, however late it says so.
#[test]
fn an_answer_that_nobody_waits_for_ends_it() {
    let mut bench = with_sessions();
    let cancelled = CauseRadioNetwork::ProcedureCancelled;
    let done = xn(&mut bench, OTHER_GNB, accept(77, &[5]));
    let release = to_gnb(OTHER_GNB, release_request(77, true, cancelled));
    assert_eq!(done, [unexpected(OTHER_GNB), release]);
    // The number of the second gNB in the answer counts less than what this one knows.
    let done = xn(&mut bench, THIRD_GNB, is_released(77, Some(THERE)));
    assert_eq!(done, [unexpected(THIRD_GNB)]);
    let done = xn(&mut bench, OTHER_GNB, is_released(77, None));
    assert_eq!(done, [to_gnb(OTHER_GNB, may_forget(77))]);

    // A copy of the right answer changes nothing.
    let mut bench = shared(&[5]);
    let done = xn(&mut bench, OTHER_GNB, accept(1, &[5]));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    assert_shared(&bench, OTHER_GNB, &[5]);
    // While this gNB ends it, only the right gNB can say its number.
    leave_second(&mut bench);
    let other = SNodeAdditionRequestAcknowledge {
        second_id: id(41),
        ..accept(1, &[5])
    };
    xn(&mut bench, THIRD_GNB, other);
    let normal = CauseRadioNetwork::NormalRelease;
    let again = to_gnb(OTHER_GNB, release_request(1, true, normal));
    assert_eq!(run_until(&mut bench, after(5)), [again]);
}

/// TS 38.423 §8.3.6.2, TS 37.340 §10.4.2.
#[test]
fn a_phone_stops_using_its_second_gnb() {
    let mut bench = shared(&[5]);
    let done = leave_second(&mut bench);
    assert_eq!(done, ends(CauseRadioNetwork::NormalRelease));
    assert_eq!(second(&bench), None);
    let done = xn(&mut bench, OTHER_GNB, is_released(1, Some(THERE)));
    assert_eq!(done, [to_gnb(OTHER_GNB, may_forget(1))]);
    let done = xn(&mut bench, OTHER_GNB, is_released(1, Some(THERE)));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    assert!(bench.gnb().is_settled());
    assert_eq!(run_until(&mut bench, after(60)), []);

    // The operator can also stop an attempt. The other gNB may not have heard of it.
    let mut bench = with_sessions();
    add(&mut bench, OTHER_GNB, &[5]);
    let cause = CauseRadioNetwork::NormalRelease;
    let release = to_gnb(OTHER_GNB, release_request(1, false, cause));
    let done = leave_second(&mut bench);
    assert_eq!(done, [release, not_added(OTHER_GNB, Some(radio(cause)))]);
    assert_eq!(xn(&mut bench, OTHER_GNB, is_released(1, None)), []);
    assert!(bench.gnb().is_settled());
}

/// TS 38.331 §5.7.3.
#[test]
fn a_phone_that_cannot_use_the_second_gnb_goes_on_with_the_first() {
    let lost = CauseRadioNetwork::RadioConnectionWithUeLost;
    // Before it has said that it uses it, and after that.
    let mut bench = with_sessions();
    add(&mut bench, OTHER_GNB, &[5]);
    assert_eq!(says(&mut bench, LOST), [unexpected(PHONE)]);
    assert_eq!(says(&mut bench, USES), [unexpected(PHONE)]);
    xn(&mut bench, OTHER_GNB, accept(1, &[5]));
    assert_eq!(says(&mut bench, LOST), ends(lost));
    let mut bench = shared(&[5]);
    // Twice, or with another identity, it does not count.
    assert_eq!(says(&mut bench, USES), [unexpected(PHONE)]);
    let identity = 1;
    let other = Uplink::LostSecond { identity };
    assert_eq!(says(&mut bench, other), [unexpected(PHONE)]);
    assert_eq!(bench.phone(OTHER_PHONE, LOST), [unexpected(OTHER_PHONE)]);
    assert_eq!(says(&mut bench, LOST), ends(lost));

    let mut bench = with_sessions();
    add(&mut bench, OTHER_GNB, &[5]);
    xn(&mut bench, OTHER_GNB, accept(1, &[5]));
    let other = Uplink::UsesSecond { identity };
    assert_eq!(says(&mut bench, other), [unexpected(PHONE)]);
    // It says nothing.
    let done = run_until(&mut bench, after(5));
    assert_eq!(done, ends(CauseRadioNetwork::TxnDcPrepExpiry));
}

fn change(change: PhoneChange) -> Did {
    let request = SNodeModificationRequest {
        first_id: id(1),
        second_id: THERE,
        cause: Some(radio(CauseRadioNetwork::Unspecified)),
        change: Some(change),
    };
    to_gnb(OTHER_GNB, request)
}

fn to_release(sessions: &[u8]) -> Vec<RefusedSession> {
    let all = sessions.iter().map(|number| RefusedSession {
        session: session(*number),
        cause: Some(radio(CauseRadioNetwork::NormalRelease)),
    });
    all.collect()
}

fn is_changed(
    added: &[u8],
    released: &[u8],
    refused: &[u8],
) -> SNodeModificationRequestAcknowledge {
    SNodeModificationRequestAcknowledge {
        first_id: id(1),
        second_id: THERE,
        changed: Some(Changed {
            added: added.iter().map(|it| added_session(*it)).collect(),
            changed: vec![],
            released: some(released),
        }),
        not_changed: (!refused.is_empty()).then_some(NotChanged(some(refused))),
        container: None,
        diagnostics: None,
    }
}

const NO_SLICE: Cause = Cause::RadioNetwork(CauseRadioNetwork::SliceNotSupportedByNgRan);

fn is_not_changed() -> SNodeModificationRequestReject {
    SNodeModificationRequestReject {
        first_id: id(1),
        second_id: THERE,
        cause: Some(NO_SLICE),
        diagnostics: None,
    }
}

fn serves(sessions: &[u8]) -> Did {
    to_phone(Downlink::SecondServes(some(sessions)))
}

/// TS 38.423 §8.3.3.2.
#[test]
fn sessions_move_between_the_two_gnbs() {
    let mut bench = shared(&[5]);
    let expected = PhoneChange {
        to_add: vec![to_set_up(6)],
        to_release: to_release(&[5]),
        ..PhoneChange::default()
    };
    let done = move_sessions(&mut bench, &[6], &[5]);
    assert_eq!(done, [change(expected)]);
    bench.save_and_load();
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[6], &[5], &[]));
    assert_eq!(done, [serves(&[6]), changed(OTHER_GNB)]);
    assert_shared(&bench, OTHER_GNB, &[6]);
    assert_eq!(run_until(&mut bench, after(60)), []);

    // Without a session, there is nothing left to do for the second gNB.
    let done = move_sessions(&mut bench, &[], &[6]);
    assert_eq!(done, ends(CauseRadioNetwork::NormalRelease));
}

#[test]
fn only_sessions_that_are_there_can_move() {
    let mut bench = shared(&[5]);
    // To the second gNB: none, one that it has, one that does not exist. Then from there.
    for (to_second, to_first) in [
        (&[][..], &[][..]),
        (&[5], &[]),
        (&[7], &[]),
        (&[], &[6]),
        (&[6], &[6]),
        (&[6, 7], &[5]),
    ] {
        let done = move_sessions(&mut bench, to_second, to_first);
        assert_eq!(done, [ignored()], "{to_second:?} {to_first:?}");
    }
}

fn in_doubt() -> Vec<Did> {
    let mut all = vec![unexpected(OTHER_GNB)];
    all.extend(ends(CauseRadioNetwork::Unspecified));
    all
}

/// The messages do not say to which request they belong, so nobody knows any more which sessions the
/// other gNB has.
#[test]
fn an_answer_to_another_request_ends_it() {
    let wrong = [
        is_changed(&[], &[5], &[]),
        is_changed(&[6], &[], &[]),
        is_changed(&[6], &[5, 6], &[]),
        is_changed(&[6, 7], &[5], &[]),
        SNodeModificationRequestAcknowledge {
            container: Some(command()),
            ..is_changed(&[6], &[5], &[])
        },
    ];
    for answer in wrong {
        let mut bench = shared(&[5]);
        move_sessions(&mut bench, &[6], &[5]);
        let right = is_changed(&[6], &[5], &[]);
        assert_eq!(
            xn(&mut bench, THIRD_GNB, right.clone()),
            [unexpected(THIRD_GNB)]
        );
        // This is about another phone.
        let other = SNodeModificationRequestAcknowledge {
            second_id: id(41),
            ..right
        };
        assert_eq!(xn(&mut bench, OTHER_GNB, other), [unexpected(OTHER_GNB)]);
        assert_eq!(xn(&mut bench, OTHER_GNB, answer), in_doubt());
    }
}

/// TS 38.423 §8.3.3.2, §8.3.3.3.
#[test]
fn a_second_gnb_that_takes_no_more_keeps_what_it_has() {
    let (phone, gnb) = (PHONE, OTHER_GNB);
    let mut bench = shared(&[5]);
    move_sessions(&mut bench, &[6], &[]);
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[], &[], &[6]));
    let not_changed = |cause| Did::Reported(Event::SecondGnbNotChanged { phone, gnb, cause });
    assert_eq!(done, [changed(OTHER_GNB), not_changed(None)]);
    assert_shared(&bench, OTHER_GNB, &[5]);

    move_sessions(&mut bench, &[6], &[]);
    let done = xn(&mut bench, OTHER_GNB, is_not_changed());
    assert_eq!(done, [not_changed(Some(NO_SLICE))]);
    assert_shared(&bench, OTHER_GNB, &[5]);
    // Nothing waits for an answer any more.
    assert_eq!(run_until(&mut bench, after(60)), []);

    // This one does not serve the phone at all.
    move_sessions(&mut bench, &[6], &[]);
    let refusal = SNodeModificationRequestReject {
        cause: Some(WRONG_STATE),
        ..is_not_changed()
    };
    let done = xn(&mut bench, OTHER_GNB, refusal);
    assert_eq!(done[0], not_changed(Some(WRONG_STATE)));
    assert_eq!(done[1..], ends(CauseRadioNetwork::Unspecified));
}

fn modify(number: u8) -> ngap::PduSessionResourceModifyRequest {
    let transfer = ModifyRequestTransfer {
        ambr: None,
        flows: vec![common::flow(1, 8)],
        released: vec![],
    };
    ngap::PduSessionResourceModifyRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        sessions: vec![SessionToModify {
            session: session(number),
            nas: None,
            transfer: transfer.encode().unwrap(),
        }],
    }
}

fn to_change(number: u8) -> SessionToChange {
    SessionToChange {
        session: session(number),
        ambr: wanted().ambr,
        uplink: Some(wanted().uplink),
        flows: vec![common::flow(1, 8)],
        released: vec![],
    }
}

/// What the gNB says to others on Xn.
fn on_xn(done: Vec<Did>) -> Vec<Did> {
    let mut done = done;
    done.retain(|did| matches!(did, Did::ToGnb(..)));
    done
}

/// TS 37.340 §10.3.1.
#[test]
fn the_second_gnb_hears_what_the_core_changes() {
    let mut bench = shared(&[5]);
    // This session is not there.
    assert_eq!(on_xn(amf(&mut bench, modify(6))), []);
    let expected = || PhoneChange {
        to_change: vec![to_change(5)],
        ..PhoneChange::default()
    };
    assert_eq!(on_xn(amf(&mut bench, modify(5))), [change(expected())]);
    // The next change waits.
    assert_eq!(on_xn(amf(&mut bench, modify(5))), []);
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[], &[], &[]));
    assert_eq!(done, [changed(OTHER_GNB), change(expected())]);
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[], &[], &[]));
    assert_eq!(done, [changed(OTHER_GNB)]);
    assert_shared(&bench, OTHER_GNB, &[5]);

    // A second gNB that does not follow the core cannot stay.
    amf(&mut bench, modify(5));
    let (phone, gnb, cause) = (PHONE, OTHER_GNB, Some(NO_SLICE));
    let done = xn(&mut bench, OTHER_GNB, is_not_changed());
    let not_changed = Did::Reported(Event::SecondGnbNotChanged { phone, gnb, cause });
    assert_eq!(done[0], not_changed);
    assert_eq!(done[1..], ends(CauseRadioNetwork::Unspecified));
}

/// How a procedure ends.
type End<'a> = &'a dyn Fn(&mut Bench) -> Vec<Did>;

/// Whichever way the other procedure ends.
#[test]
fn what_the_core_changes_during_another_procedure_comes_after_it() {
    let expected = || {
        change(PhoneChange {
            to_change: vec![to_change(5)],
            ..PhoneChange::default()
        })
    };
    let check = |bench: &mut Bench, end: End<'_>| {
        assert_eq!(on_xn(amf(bench, modify(5))), []);
        let done = on_xn(end(bench));
        assert_eq!(done.last(), Some(&expected()), "{done:?}");
    };
    // The second gNB is new.
    let mut bench = with_sessions();
    add(&mut bench, OTHER_GNB, &[5]);
    xn(&mut bench, OTHER_GNB, accept(1, &[5]));
    check(&mut bench, &|bench| says(bench, USES));
    // It refuses to take more.
    let mut bench = shared(&[5]);
    move_sessions(&mut bench, &[6], &[]);
    let refuse_more = |bench: &mut Bench| xn(bench, OTHER_GNB, is_not_changed());
    check(&mut bench, &refuse_more);
    // Another one does not take its place, for each reason.
    let no_sense = SNodeAdditionRequestAcknowledge {
        container: Transfer(vec![]),
        ..accept(2, &[5])
    };
    let ends: [End<'_>; 4] = [
        &|bench| xn(bench, THIRD_GNB, refuse(2)),
        &|bench| xn(bench, THIRD_GNB, no_sense.clone()),
        &|bench| run_until(bench, after(5)),
        &|bench| starts_anew(bench, THIRD_GNB),
    ];
    for end in ends {
        let mut bench = shared(&[5]);
        add(&mut bench, THIRD_GNB, &[]);
        check(&mut bench, end);
    }
}

/// It would go on with the old session.
#[test]
fn a_second_gnb_that_cannot_follow_the_core_has_to_stop() {
    let mut bench = shared(&[5, 6]);
    bench.amf(modify(5));
    bench.amf(release(&[6]));
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[], &[], &[5]));
    let unspecified = CauseRadioNetwork::Unspecified;
    let expected = || to_gnb(OTHER_GNB, release_request(1, true, unspecified));
    assert_eq!(on_xn(done), [expected()]);
    assert_eq!(second(&bench), None);

    // It takes a session, but not all of its flows.
    let mut bench = shared(&[5]);
    move_sessions(&mut bench, &[6], &[]);
    let answer = SNodeModificationRequestAcknowledge {
        changed: Some(Changed {
            added: vec![without_flow(6)],
            changed: vec![],
            released: vec![],
        }),
        ..is_changed(&[], &[], &[])
    };
    assert_eq!(on_xn(xn(&mut bench, OTHER_GNB, answer)), [expected()]);
    assert_eq!(second(&bench), None);
}

#[test]
fn a_second_gnb_without_sessions_has_to_stop() {
    let mut bench = shared(&[5, 6]);
    bench.amf(modify(5));
    for number in [5, 6] {
        assert_eq!(on_xn(bench.amf(release(&[number]))), []);
        bench.amf(set_up(vec![good(number)]));
    }
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[], &[], &[]));
    let normal = CauseRadioNetwork::NormalRelease;
    let expected = to_gnb(OTHER_GNB, release_request(1, true, normal));
    assert_eq!(on_xn(done), [expected]);
}

/// It has the number of one that the second gNB has.
#[test]
fn a_new_session_is_only_at_the_first_gnb() {
    let ended = || {
        change(PhoneChange {
            to_release: to_release(&[5]),
            ..PhoneChange::default()
        })
    };
    let mut bench = shared(&[5, 6]);
    bench.amf(modify(6));
    bench.amf(release(&[5]));
    bench.amf(set_up(vec![good(5)]));
    bench.amf(modify(5));
    bench.save_and_load();
    let done = on_xn(xn(&mut bench, OTHER_GNB, is_changed(&[], &[], &[])));
    assert_eq!(done, [ended()]);
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[], &[5], &[]));
    assert_eq!(done, [serves(&[6]), changed(OTHER_GNB)]);
    assert_shared(&bench, OTHER_GNB, &[6]);
    // It goes there as any other.
    move_sessions(&mut bench, &[5], &[]);
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[5], &[], &[]));
    assert_eq!(done, [serves(&[5, 6]), changed(OTHER_GNB)]);
}

/// Or else it would send packets of the new one to the second gNB, which has only the old one.
#[test]
fn the_phone_does_not_take_a_new_session_for_an_ended_one() {
    let replace = |bench: &mut Bench| {
        bench.amf(release(&[5]));
        bench.amf(set_up(vec![good(5)]));
    };
    let mut bench = with_sessions();
    add(&mut bench, OTHER_GNB, &[5, 6]);
    replace(&mut bench);
    let done = xn(&mut bench, OTHER_GNB, accept(1, &[5, 6]));
    assert_eq!(done, [use_second(OTHER_GNB, 0, &[6])]);

    let mut bench = shared(&[5]);
    move_sessions(&mut bench, &[6], &[]);
    replace(&mut bench);
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[6], &[], &[]));
    assert_eq!(done[0], serves(&[6]));
}

/// Whatever happened to a session before it goes to the second gNB is of no interest to that one.
#[test]
fn the_second_gnb_hears_nothing_of_what_was_before() {
    let mut bench = shared(&[5]);
    bench.amf(modify(6));
    bench.amf(release(&[6]));
    bench.amf(set_up(vec![good(6)]));
    bench.amf(modify(6));
    add(&mut bench, THIRD_GNB, &[6]);
    xn(&mut bench, THIRD_GNB, accept(2, &[6]));
    let done = on_xn(bench.phone(PHONE, USES));
    assert_eq!(done, [to_gnb(THIRD_GNB, complete(2))]);
    assert_eq!(second(&bench), Some((THIRD_GNB, some(&[6]))));
}

/// A session that the second gNB does not have, and that goes there later.
#[test]
fn a_session_goes_to_the_second_gnb_as_it_is_now() {
    let mut bench = shared(&[5]);
    assert_eq!(on_xn(amf(&mut bench, modify(6))), []);
    let done = move_sessions(&mut bench, &[6], &[]);
    let [Did::ToGnb(_, xnap::Message::SNodeModificationRequest(request))] = &done[..] else {
        panic!("{done:?}");
    };
    let change = request.change.as_ref().unwrap();
    assert_eq!(change.to_add.len(), 1);
    assert_eq!(change.to_change, []);
}

/// The time for the answer starts when the gNB asks.
#[test]
fn a_gnb_that_shall_stop_has_all_the_time() {
    let mut bench = shared(&[5]);
    move_sessions(&mut bench, &[6], &[]);
    run_until(&mut bench, after(2));
    assert_eq!(leave_second(&mut bench).len(), 3);
    assert_eq!(run_until(&mut bench, after(6)), []);
    assert_eq!(on_xn(run_until(&mut bench, after(7))).len(), 1);
}

#[test]
fn the_second_gnb_hears_which_sessions_the_core_ends() {
    let mut bench = shared(&[5, 6]);
    amf(&mut bench, modify(5));
    // The change is on its way, and does not matter any more after this.
    amf(&mut bench, modify(5));
    assert_eq!(on_xn(amf(&mut bench, release(&[5]))), []);
    let expected = PhoneChange {
        to_release: to_release(&[5]),
        ..PhoneChange::default()
    };
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[], &[], &[]));
    assert_eq!(done, [changed(OTHER_GNB), change(expected)]);
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[], &[5], &[]));
    assert_eq!(done, [serves(&[6]), changed(OTHER_GNB)]);
    assert_shared(&bench, OTHER_GNB, &[6]);
    let done = on_xn(amf(&mut bench, release(&[6])));
    let normal = CauseRadioNetwork::NormalRelease;
    assert_eq!(done, [to_gnb(OTHER_GNB, release_request(1, true, normal))]);
}

/// TS 23.527 §5.3.3.1: the gNB lets it go without being asked by the core.
#[test]
fn the_second_gnb_hears_which_sessions_the_upf_lost() {
    let mut bench = shared(&[5, 6]);
    let release_5 = change(PhoneChange {
        to_release: to_release(&[5]),
        ..PhoneChange::default()
    });
    // It means the session with the lowest number, because all have the same tunnel here.
    assert_eq!(on_xn(bench.send(UPF, unknown_tunnel())), [release_5]);
    // The next one waits for the answer.
    assert_eq!(on_xn(bench.send(UPF, unknown_tunnel())), []);
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[], &[5], &[]));
    let normal = CauseRadioNetwork::NormalRelease;
    let expected = to_gnb(OTHER_GNB, release_request(1, true, normal));
    assert_eq!(on_xn(done), [expected]);
    assert_eq!(second(&bench), None);
}

/// TS 33.501 §6.10.3.1.
#[test]
fn a_phone_that_came_from_another_gnb_can_have_a_second_one() {
    let mut bench = arrived();
    // The phone is not here for good yet.
    let done = add(&mut bench, OTHER_GNB, &[5]);
    assert_eq!(done, [not_added(OTHER_GNB, Some(WRONG_STATE))]);
    amf(&mut bench, switched());
    let done = add(&mut bench, OTHER_GNB, &[5]);
    let [
        Did::ToGnb(_, xnap::Message::SNodeAdditionRequest(request)),
        _,
    ] = &done[..]
    else {
        panic!("{done:?}");
    };
    // The key that the phone came with, which is that of the next hop only after the next handover.
    let own = common::handover_request().context.key;
    let own = key::KGnb::from_bytes(*own.as_bytes()).for_second_gnb(0);
    assert_eq!(request.key.as_bytes(), own.as_bytes());
    assert_ne!(own.as_bytes(), &NEXT_HOP);
}

fn give_back(sessions: &[u8]) -> SNodeModificationRequired {
    SNodeModificationRequired {
        first_id: id(1),
        second_id: THERE,
        cause: Some(radio(CauseRadioNetwork::ReduceLoad)),
        released: (!sessions.is_empty()).then(|| ReleasedSessions(some(sessions))),
    }
}

fn no_change(cause: Cause) -> Did {
    let refusal = SNodeModificationRefuse {
        first_id: id(1),
        second_id: THERE,
        cause: Some(cause),
        diagnostics: None,
    };
    to_gnb(OTHER_GNB, refusal)
}

/// TS 38.423 §8.3.4.2.
#[test]
fn the_second_gnb_gives_sessions_back() {
    let confirm = || {
        let confirm = SNodeModificationConfirm {
            first_id: id(1),
            second_id: THERE,
            released: None,
            diagnostics: None,
        };
        to_gnb(OTHER_GNB, confirm)
    };
    let mut bench = shared(&[5, 6]);
    let done = xn(&mut bench, OTHER_GNB, give_back(&[5]));
    assert_eq!(done, [confirm(), serves(&[6]), changed(OTHER_GNB)]);
    assert_shared(&bench, OTHER_GNB, &[6]);
    let done = xn(&mut bench, OTHER_GNB, give_back(&[6]));
    assert_eq!(done[0], confirm());
    assert_eq!(done[1..], ends(CauseRadioNetwork::NormalRelease));
}

/// TS 38.423 §8.3.4.3, §8.3.4.4.
#[test]
fn the_first_gnb_does_not_take_everything_back() {
    let mut bench = shared(&[5]);
    let done = xn(&mut bench, OTHER_GNB, give_back(&[]));
    assert_eq!(done, [no_change(WRONG_STATE)]);
    assert_shared(&bench, OTHER_GNB, &[5]);
    // Something is under way.
    move_sessions(&mut bench, &[6], &[]);
    let done = xn(&mut bench, OTHER_GNB, give_back(&[5]));
    assert_eq!(done, [no_change(WRONG_STATE)]);
    xn(&mut bench, OTHER_GNB, is_changed(&[6], &[], &[]));
    assert_shared(&bench, OTHER_GNB, &[5, 6]);

    // The two do not agree on what is there.
    let mut bench = shared(&[5]);
    let unknown = CauseRadioNetwork::UnknownPduSessionId;
    let done = xn(&mut bench, OTHER_GNB, give_back(&[5, 6]));
    assert_eq!(done[0], no_change(radio(unknown)));
    assert_eq!(done[1..], ends(unknown));

    // Nor on the phone.
    let mut bench = with_sessions();
    let done = xn(&mut bench, OTHER_GNB, give_back(&[5]));
    let cancelled = CauseRadioNetwork::ProcedureCancelled;
    let release = to_gnb(OTHER_GNB, release_request(1, true, cancelled));
    assert_eq!(done, [no_change(WRONG_STATE), release]);
}

/// TS 37.340 §10.5.2.
#[test]
fn the_first_gnb_takes_another_second_one() {
    let mut bench = shared(&[5]);
    // It gets what the present one has.
    let done = add(&mut bench, THIRD_GNB, &[]);
    let expected = to_gnb(THIRD_GNB, request(2, 1, &[5]));
    assert_eq!(done, [expected, requested(THIRD_GNB)]);
    // Until then, nothing changes. A refusal also changes nothing.
    assert_eq!(second(&bench), Some((OTHER_GNB, some(&[5]))));
    let cause = refuse(2).cause;
    let done = xn(&mut bench, THIRD_GNB, refuse(2));
    assert_eq!(done, [not_added(THIRD_GNB, cause)]);
    assert_shared(&bench, OTHER_GNB, &[5]);

    add(&mut bench, THIRD_GNB, &[6]);
    let done = xn(&mut bench, THIRD_GNB, accept(3, &[6]));
    let mobility = CauseRadioNetwork::SnMobility;
    let expected = [
        to_gnb(OTHER_GNB, release_request(1, true, mobility)),
        use_second(THIRD_GNB, 2, &[6]),
    ];
    assert_eq!(done, expected);
    let done = says(&mut bench, USES);
    assert_eq!(done[0], to_gnb(THIRD_GNB, complete(3)));
    xn(&mut bench, OTHER_GNB, is_released(1, Some(THERE)));
    assert_shared(&bench, THIRD_GNB, &[6]);
}

fn replace_me(number: u32) -> SNodeChangeRequired {
    let (Sender(target), ..) = about(number);
    SNodeChangeRequired {
        first_id: id(1),
        second_id: THERE,
        target: Sender(target),
        cause: Some(radio(CauseRadioNetwork::SnMobility)),
        container: Transfer(rrc::SECOND_GNB_STATE.to_vec()),
    }
}

fn go_on_there(cause: Cause) -> Did {
    let refusal = SNodeChangeRefuse {
        first_id: id(1),
        second_id: THERE,
        cause: Some(cause),
        diagnostics: None,
    };
    to_gnb(OTHER_GNB, refusal)
}

fn is_replaced() -> [Did; 2] {
    let confirm = SNodeChangeConfirm {
        first_id: id(1),
        second_id: THERE,
        moved: None,
        diagnostics: None,
    };
    [to_gnb(OTHER_GNB, confirm), to_gnb(OTHER_GNB, may_forget(1))]
}

/// TS 38.423 §8.3.5.2, TS 37.340 §10.5.2.
#[test]
fn the_second_gnb_wants_another_one_in_its_place() {
    let mut bench = shared(&[5]);
    let done = xn(&mut bench, OTHER_GNB, replace_me(3));
    let expected = to_gnb(THIRD_GNB, request(2, 1, &[5]));
    assert_eq!(done, [expected, requested(THIRD_GNB)]);
    // It says so twice.
    let done = xn(&mut bench, OTHER_GNB, replace_me(3));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    let done = xn(&mut bench, THIRD_GNB, accept(2, &[5]));
    assert_eq!(done, [use_second(THIRD_GNB, 1, &[5])]);
    let done = xn(&mut bench, OTHER_GNB, replace_me(3));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    bench.save_and_load();
    let done = says(&mut bench, USES);
    assert_eq!(done[..2], is_replaced());
    assert_eq!(done[2], to_gnb(THIRD_GNB, complete(2)));
    assert_shared(&bench, THIRD_GNB, &[5]);
}

/// The second gNB may not go before the phone has left it, but then it may, also if the phone does
/// not come to the next one.
#[test]
fn a_second_gnb_that_was_replaced_can_go() {
    let mut bench = shared(&[5]);
    xn(&mut bench, OTHER_GNB, replace_me(3));
    xn(&mut bench, THIRD_GNB, accept(2, &[5]));
    let done = says(&mut bench, LOST);
    let [confirm, may_forget] = is_replaced();
    let lost = CauseRadioNetwork::RadioConnectionWithUeLost;
    let expected = [
        to_phone(Downlink::LeaveSecond),
        confirm,
        may_forget,
        released(THIRD_GNB),
        to_gnb(THIRD_GNB, release_request(2, true, lost)),
    ];
    assert_eq!(done, expected);

    // It goes by itself before.
    let mut bench = shared(&[5]);
    xn(&mut bench, OTHER_GNB, replace_me(3));
    xn(&mut bench, THIRD_GNB, accept(2, &[5]));
    let done = xn(&mut bench, OTHER_GNB, stops());
    // Until the phone is there, the core sends its packets here.
    let [confirm, may_forget] = may_stop();
    assert_eq!(done, [confirm]);
    let done = says(&mut bench, USES);
    assert_eq!(done[0], to_gnb(THIRD_GNB, complete(2)));
    assert_eq!(done.last(), Some(&may_forget));

    // It starts anew.
    let mut bench = shared(&[5]);
    xn(&mut bench, OTHER_GNB, replace_me(3));
    xn(&mut bench, THIRD_GNB, accept(2, &[5]));
    starts_anew(&mut bench, OTHER_GNB);
    assert_eq!(says(&mut bench, USES)[0], to_gnb(THIRD_GNB, complete(2)));
}

/// TS 38.423 §8.3.5.3.
#[test]
fn a_second_gnb_that_cannot_be_replaced_goes_on() {
    let not_allowed = radio(CauseRadioNetwork::TargetNotAllowed);
    let mut bench = shared(&[5]);
    // This gNB, one that nobody knows, and the second one itself.
    for number in [1, 9, 2] {
        let done = xn(&mut bench, OTHER_GNB, replace_me(number));
        assert_eq!(done, [go_on_there(not_allowed)]);
    }
    assert_shared(&bench, OTHER_GNB, &[5]);
    // The third gNB refuses, starts anew, or does not answer in time.
    xn(&mut bench, OTHER_GNB, replace_me(3));
    let cause = refuse(2).cause;
    let done = xn(&mut bench, THIRD_GNB, refuse(2));
    let expected = [go_on_there(cause.unwrap()), not_added(THIRD_GNB, cause)];
    assert_eq!(done, expected);
    xn(&mut bench, OTHER_GNB, replace_me(3));
    let done = starts_anew(&mut bench, THIRD_GNB);
    let unspecified = radio(CauseRadioNetwork::Unspecified);
    assert_eq!(done[0], go_on_there(unspecified));
    xn(&mut bench, OTHER_GNB, replace_me(3));
    let expiry = CauseRadioNetwork::TxnDcPrepExpiry;
    let done = run_until(&mut bench, after(5));
    assert_eq!(done[1], go_on_there(radio(expiry)));
    xn(&mut bench, THIRD_GNB, is_released(4, None));
    assert_shared(&bench, OTHER_GNB, &[5]);

    // Nobody knows this phone.
    let mut bench = with_sessions();
    let done = xn(&mut bench, OTHER_GNB, replace_me(3));
    let cancelled = CauseRadioNetwork::ProcedureCancelled;
    let release = to_gnb(OTHER_GNB, release_request(1, true, cancelled));
    assert_eq!(done, [go_on_there(WRONG_STATE), release]);
}

const fn stops() -> SNodeReleaseRequired {
    SNodeReleaseRequired {
        first_id: id(1),
        second_id: THERE,
        cause: Some(radio(CauseRadioNetwork::Unspecified)),
    }
}

fn may_stop() -> [Did; 2] {
    let confirm = SNodeReleaseConfirm {
        first_id: id(1),
        second_id: THERE,
        released: None,
        diagnostics: None,
    };
    [to_gnb(OTHER_GNB, confirm), to_gnb(OTHER_GNB, may_forget(1))]
}

/// TS 38.423 §8.3.7.2.
#[test]
fn the_second_gnb_can_stop_at_any_time() {
    let mut bench = shared(&[5]);
    move_sessions(&mut bench, &[6], &[]);
    let done = xn(&mut bench, OTHER_GNB, stops());
    let [confirm, may_forget] = may_stop();
    let expected = [
        confirm,
        to_phone(Downlink::LeaveSecond),
        released(OTHER_GNB),
        may_forget,
    ];
    assert_eq!(done, expected);
    assert!(bench.gnb().is_settled());
    // It did not hear the answer.
    assert_eq!(xn(&mut bench, OTHER_GNB, stops()), may_stop());
    assert_eq!(run_until(&mut bench, after(60)), []);

    // Both want to end it at the same time.
    let mut bench = shared(&[5]);
    leave_second(&mut bench);
    assert_eq!(xn(&mut bench, THIRD_GNB, stops()).len(), 2);
    assert!(!bench.gnb().is_settled());
    assert_eq!(xn(&mut bench, OTHER_GNB, stops()), may_stop());
    assert!(bench.gnb().is_settled());
    assert_eq!(run_until(&mut bench, after(60)), []);

    // Another gNB was asked to take its place, and gets the phone.
    let mut bench = shared(&[5]);
    add(&mut bench, THIRD_GNB, &[]);
    xn(&mut bench, OTHER_GNB, stops());
    let done = xn(&mut bench, THIRD_GNB, accept(2, &[5]));
    assert_eq!(done, [use_second(THIRD_GNB, 1, &[5])]);
}

/// The other gNB asks for a connection again (TS 38.423 §8.4.1.2).
fn starts_anew(bench: &mut Bench, gnb: NodeId) -> Vec<Did> {
    let (sender, tracking_areas, amf_regions) = about(if gnb == OTHER_GNB { 2 } else { 3 });
    let request = XnSetupRequest {
        gnb: sender,
        tracking_areas,
        amf_regions,
    };
    let mut done = xn(bench, gnb, request);
    assert!(matches!(
        done.remove(0),
        Did::ToGnb(_, xnap::Message::XnSetupResponse(_))
    ));
    assert_eq!(done.pop(), Some(Did::Reported(Event::XnSetUp { gnb })));
    done
}

#[test]
fn a_gnb_that_started_anew_is_nobodys_second_one() {
    let mut bench = shared(&[5]);
    assert_eq!(starts_anew(&mut bench, THIRD_GNB), []);
    assert_shared(&bench, OTHER_GNB, &[5]);
    let done = starts_anew(&mut bench, OTHER_GNB);
    let expected = [to_phone(Downlink::LeaveSecond), released(OTHER_GNB)];
    assert_eq!(done, expected);
    assert!(bench.gnb().is_settled());

    // It was only asked. The present one stays.
    let mut bench = shared(&[5]);
    add(&mut bench, THIRD_GNB, &[]);
    let done = starts_anew(&mut bench, THIRD_GNB);
    assert_eq!(done, [not_added(THIRD_GNB, None)]);
    assert_shared(&bench, OTHER_GNB, &[5]);

    // It should have stopped.
    leave_second(&mut bench);
    starts_anew(&mut bench, THIRD_GNB);
    assert!(!bench.gnb().is_settled());
    starts_anew(&mut bench, OTHER_GNB);
    assert!(bench.gnb().is_settled());
    assert_eq!(run_until(&mut bench, after(60)), []);
}

/// TS 37.340 §10.7 would let the phone keep it. This gNB does not.
#[test]
fn a_phone_that_goes_to_another_gnb_leaves_the_second_one() {
    let mobility = CauseRadioNetwork::MnMobility;
    let mut bench = shared(&[5]);
    let done = says(&mut bench, Uplink::HearsBetter(THIRD_GNB));
    assert_eq!(on_xn(done).len(), 1);
    // Now nothing about the second gNB can start, or end because of the radio.
    assert_eq!(says(&mut bench, hears(&[], true)), []);
    assert_eq!(second(&bench), Some((OTHER_GNB, some(&[5]))));
    assert_eq!(move_sessions(&mut bench, &[6], &[]), [ignored()]);
    let done = add(&mut bench, OTHER_GNB, &[]);
    assert_eq!(done.len(), 1);
    let done = xn(&mut bench, OTHER_GNB, give_back(&[5]));
    assert_eq!(done, [no_change(WRONG_STATE)]);
    assert_eq!(second(&bench), Some((OTHER_GNB, some(&[5]))));
    let done = xn(&mut bench, THIRD_GNB, ready(2));
    let release = to_gnb(OTHER_GNB, release_request(1, true, mobility));
    assert!(done.contains(&release), "{done:?}");
    assert!(done.contains(&released(OTHER_GNB)));
    // The command to go says that too.
    assert!(!done.contains(&to_phone(Downlink::LeaveSecond)));

    // An attempt ends before.
    let mut bench = with_sessions();
    add(&mut bench, THIRD_GNB, &[5]);
    let done = says(&mut bench, BETTER);
    let release = to_gnb(THIRD_GNB, release_request(1, false, mobility));
    assert_eq!(done[0], release);
    assert_eq!(done[1], not_added(THIRD_GNB, Some(radio(mobility))));
    let done = add(&mut bench, THIRD_GNB, &[5]);
    assert_eq!(done, [not_added(THIRD_GNB, Some(WRONG_STATE))]);
    let mut bench = sent_away_from(with_session());
    let done = add(&mut bench, THIRD_GNB, &[5]);
    assert_eq!(done, [not_added(THIRD_GNB, Some(WRONG_STATE))]);
}

#[test]
fn a_phone_without_a_connection_has_no_second_gnb() {
    let lost = CauseRadioNetwork::RadioConnectionWithUeLost;
    let mut bench = shared(&[5]);
    let done = says(&mut bench, Uplink::Release);
    assert!(done.contains(&to_gnb(OTHER_GNB, release_request(1, true, lost))));
    assert_eq!(second(&bench), None);

    let mut bench = shared(&[5]);
    let cause = Some(ngap::Cause::Nas(ngap::CauseNas::NormalRelease));
    let release = ngap::UeContextReleaseCommand {
        ue_ids: ngap::UeNgapIds::Pair {
            amf: amf_id(7),
            ran: HERE,
        },
        cause,
    };
    let done = amf(&mut bench, release);
    let normal = CauseRadioNetwork::NormalRelease;
    assert!(done.contains(&to_gnb(OTHER_GNB, release_request(1, true, normal))));
    let gone = Event::PhoneReleased {
        phone: PHONE,
        ran_ue_id: HERE,
        reason: ReleaseReason::Command(cause),
    };
    assert!(done.contains(&Did::Reported(gone)));
}

/// The second gNB may have carried out a request that came twice, or a refusal came twice and the
/// first gNB took it for the answer to something else.
#[test]
fn an_answer_about_sessions_that_nobody_waits_for_ends_it() {
    let mut bench = shared(&[5]);
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[6], &[], &[]));
    assert_eq!(done, in_doubt());

    let mut bench = shared(&[5]);
    for _ in 0..2 {
        move_sessions(&mut bench, &[6], &[]);
        xn(&mut bench, OTHER_GNB, is_not_changed());
    }
    let done = xn(&mut bench, OTHER_GNB, is_changed(&[6], &[], &[]));
    assert_eq!(done, in_doubt());
    let done = xn(&mut bench, OTHER_GNB, is_not_changed());
    assert_eq!(done, [unexpected(OTHER_GNB)]);
}

fn cannot_use_two() -> Uplink {
    let Uplink::Connect {
        cause, s_tmsi, nas, ..
    } = connect()
    else {
        panic!("it connects");
    };
    Uplink::Connect {
        cause,
        s_tmsi,
        nas,
        can_use_two: false,
        attempt: None,
    }
}

/// What the gNB says to the next one of a phone that goes there.
fn said_to_next(bench: &mut Bench) -> Transfer {
    match says(bench, BETTER).swap_remove(0) {
        Did::ToGnb(OTHER_GNB, xnap::Message::HandoverRequest(request)) => request.context.rrc,
        did => panic!("{did:?}"),
    }
}

/// TS 37.340 §10.2.2 and TS 38.331 §11.2.2: each gNB tells the next one what the phone can do.
#[test]
fn a_phone_that_cannot_use_two_gnbs_is_not_asked() {
    let not_allowed = Some(radio(CauseRadioNetwork::TargetNotAllowed));
    let mut bench = connected();
    says(&mut bench, cannot_use_two());
    let mut bench = common::xn::with_context(bench);
    amf(&mut bench, set_up(vec![good(5)]));
    let done = add(&mut bench, OTHER_GNB, &[]);
    assert_eq!(done, [not_added(OTHER_GNB, not_allowed)]);
    let said = said_to_next(&mut bench);
    assert_eq!(said.0, rrc::handover_preparation(false));

    for can_use_two in [false, true] {
        let mut bench = connected();
        let mut request = common::handover_request();
        let rrc = rrc::handover_preparation(can_use_two);
        request.context.rrc = Transfer(rrc.to_vec());
        let done = xn(&mut bench, OTHER_GNB, request);
        assert_eq!(done.len(), 2);
        says(&mut bench, arrive(1));
        amf(&mut bench, switched());
        bench.save_and_load();
        if !can_use_two {
            let done = add(&mut bench, OTHER_GNB, &[]);
            assert_eq!(done, [not_added(OTHER_GNB, not_allowed)]);
        }
        assert_eq!(said_to_next(&mut bench).0, rrc);
    }
}

const fn activity(activity: Activity) -> ActivityNotification {
    ActivityNotification {
        first_id: id(1),
        second_id: THERE,
        activity: Some(activity),
    }
}

fn is_let_go(done: &[Did]) -> bool {
    let asks = |did: &Did| matches!(did, Did::ToAmf(ngap::Message::UeContextReleaseRequest(_)));
    done.iter().any(asks)
}

/// A gNB that lets phones go after ten seconds, and a phone that also uses another one.
fn shared_and_quiet() -> Bench {
    let bench = connected_with(Some(Duration::from_secs(10)));
    let mut bench = common::xn::with_session_on(bench);
    amf(&mut bench, set_up(vec![good(6)]));
    share(bench, &[5])
}

/// TS 38.423 §8.3.11.2. The first gNB cannot see what the phone does at the second one.
#[test]
fn a_phone_stays_while_it_uses_the_second_gnb() {
    let mut bench = shared_and_quiet();
    assert_eq!(run_until(&mut bench, after(35)), []);
    // Now it is quiet at both.
    let done = xn(&mut bench, OTHER_GNB, activity(Activity::Inactive));
    assert!(is_let_go(&done), "{done:?}");
    // The AMF did not answer, so the gNB asks again.
    assert!(is_let_go(&run_until(&mut bench, after(45))));
    let done = xn(&mut bench, OTHER_GNB, activity(Activity::Reactivated));
    assert_eq!(done, []);
    assert_eq!(run_until(&mut bench, after(100)), []);

    // It is quiet there first.
    let mut bench = shared_and_quiet();
    run_until(&mut bench, after(5));
    says(&mut bench, from_phone(6));
    let done = xn(&mut bench, OTHER_GNB, activity(Activity::Inactive));
    assert_eq!(done, []);
    bench.save_and_load();
    assert_eq!(run_until(&mut bench, after(14)), []);
    assert!(is_let_go(&run_until(&mut bench, after(15))));

    // This gNB lets nobody go.
    let mut bench = shared(&[5]);
    let done = xn(&mut bench, OTHER_GNB, activity(Activity::Inactive));
    assert_eq!(done, []);
}

/// Both gNBs could keep what they have (TS 37.340 §10.8). Ours start over when the phone is back.
#[test]
fn a_phone_that_rests_leaves_its_second_gnb() {
    let bench = connected_as(Config {
        rest_after: Some(Duration::from_secs(2)),
        ..config()
    });
    let mut bench = common::xn::with_session_on(bench);
    bench.amf(set_up(vec![good(6)]));
    bench.amf(may_rest());
    let mut bench = share(bench, &[5]);
    // It uses the second gNB.
    assert_eq!(bench.run_until(after(20)), []);
    xn(&mut bench, OTHER_GNB, activity(Activity::Inactive));
    let done = bench.run_until(after(22));
    let to_phone: Vec<_> = done
        .iter()
        .filter_map(|did| match did {
            Did::ToPhone(_, downlink) => Some(downlink),
            _ => None,
        })
        .collect();
    assert!(
        matches!(to_phone[..], [Downlink::LeaveSecond, Downlink::Rest { .. }]),
        "{done:?}"
    );
    assert_eq!(second(&bench), None);
}

/// What the phone heard before it knew that it should rest comes late.
#[test]
fn a_phone_that_rests_gets_no_second_gnb() {
    let bench = connected_as(Config {
        rest_after: Some(Duration::from_secs(2)),
        ..config()
    });
    let mut bench = common::xn::with_session_on(bench);
    bench.amf(may_rest());
    let done = bench.run_until(after(4));
    let rests = |did: &Did| matches!(did, Did::ToPhone(_, Downlink::Rest { .. }));
    assert!(done.iter().any(rests), "{done:?}");
    assert_eq!(bench.phone(PHONE, hears(&[OTHER_GNB], false)), []);
}

/// The second gNB says that a phone is quiet when the phone could rest there. For the end of its connection,
/// that is too early.
#[test]
fn a_phone_that_was_quiet_at_its_second_gnb_rests_before_it_goes() {
    let quiet_at_second = |can_rest: bool| {
        let bench = connected_as(Config {
            rest_after: Some(Duration::from_secs(2)),
            inactivity_timer: Some(Duration::from_secs(10)),
            ..config()
        });
        let mut bench = common::xn::with_session_on(bench);
        bench.amf(set_up(vec![good(6)]));
        if can_rest {
            bench.amf(may_rest());
        }
        let mut bench = share(bench, &[5]);
        assert_eq!(bench.run_until(after(20)), []);
        let done = xn(&mut bench, OTHER_GNB, activity(Activity::Inactive));
        assert_eq!(done, []);
        bench
    };
    // It was last used 2 s before, so its time is over 8 s later.
    let mut stays = quiet_at_second(false);
    let done = stays.run_until(after(27));
    assert!(!is_let_go(&done), "{done:?}");
    let done = stays.run_until(after(30));
    assert!(is_let_go(&done), "{done:?}");

    let done = quiet_at_second(true).run_until(after(22));
    assert!(!is_let_go(&done), "{done:?}");
    let rests = |did: &Did| matches!(did, Did::ToPhone(_, Downlink::Rest { .. }));
    assert!(done.iter().any(rests), "{done:?}");
}

fn may_rest() -> ngap::UeContextModificationRequest {
    let identity: rusty_core_types::STmsi = "004100000001".parse().unwrap();
    ngap::UeContextModificationRequest {
        amf_ue_id: common::amf_id(7),
        ran_ue_id: HERE,
        ue_ambr: None,
        assistance: Some(ngap::InactiveAssistance {
            index: identity.into(),
            drx: None,
            periodic_update: ngap::PeriodicUpdate::Never,
            areas: vec!["999-70-000001".parse().unwrap()],
        }),
        reports: None,
    }
}

/// Only the first gNB counts then, but it did not see what the phone sent until now.
#[test]
fn a_phone_is_not_quiet_when_it_has_just_lost_its_second_gnb() {
    let ends: [End<'_>; 5] = [
        &leave_second,
        &|bench| xn(bench, OTHER_GNB, stops()),
        &|bench| xn(bench, OTHER_GNB, give_back(&[5])),
        &|bench| bench.phone(PHONE, LOST),
        &|bench| starts_anew(bench, OTHER_GNB),
    ];
    for end in ends {
        let mut bench = shared_and_quiet();
        run_until(&mut bench, after(15));
        // It has not said that the phone is quiet there.
        let mut quiet = Bench(bench.0.clone());
        end(&mut bench);
        assert_eq!(second(&bench), None);
        assert!(!is_let_go(&run_until(&mut bench, after(24))));
        assert!(is_let_go(&run_until(&mut bench, after(25))));

        // It has said so.
        quiet.phone(PHONE, from_phone(6));
        xn(&mut quiet, OTHER_GNB, activity(Activity::Inactive));
        run_until(&mut quiet, after(20));
        end(&mut quiet);
        assert!(!is_let_go(&run_until(&mut quiet, after(24))));
        assert!(is_let_go(&run_until(&mut quiet, after(25))));
    }
}

#[test]
fn only_the_second_gnb_can_say_that_a_phone_is_quiet() {
    let mut bench = shared_and_quiet();
    run_until(&mut bench, after(15));
    let quiet = || activity(Activity::Inactive);
    let done = xn(&mut bench, THIRD_GNB, quiet());
    assert_eq!(done, [unexpected(THIRD_GNB)]);
    let mut about_others = [quiet(), quiet()];
    about_others[0].first_id = id(2);
    about_others[1].second_id = id(41);
    for wrong in about_others {
        let done = xn(&mut bench, OTHER_GNB, wrong);
        assert_eq!(done, [unexpected(OTHER_GNB)]);
    }
    assert!(!is_let_go(&run_until(&mut bench, after(60))));
}

/// Otherwise the second gNB would keep room for it.
#[test]
fn the_second_gnb_hears_which_flows_end() {
    let mut bench = with_sessions();
    let with = |flows, released| {
        let mut request = modify(5);
        let transfer = ModifyRequestTransfer {
            ambr: None,
            flows,
            released,
        };
        request.sessions[0].transfer = transfer.encode().unwrap();
        request
    };
    let new = common::flow(2, 7);
    amf(&mut bench, with(vec![new], vec![]));
    add(&mut bench, OTHER_GNB, &[5]);
    xn(&mut bench, OTHER_GNB, accept(1, &[5]));
    says(&mut bench, USES);
    let end = with(
        vec![common::flow(1, 8)],
        vec![(
            new.id,
            ngap::Cause::RadioNetwork(ngap::CauseRadioNetwork::Unspecified),
        )],
    );
    let expected = PhoneChange {
        to_change: vec![SessionToChange {
            released: vec![new.id],
            ..to_change(5)
        }],
        ..PhoneChange::default()
    };
    assert_eq!(on_xn(amf(&mut bench, end)), [change(expected)]);
}
