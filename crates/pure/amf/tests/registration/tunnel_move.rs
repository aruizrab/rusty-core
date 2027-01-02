//! The gNB of a phone wants packets in other tunnels (TS 23.502 §4.14.1, TS 38.413 §8.2.5). What gNBs
//! and SMFs say about a session is made up here, because the AMF does not read it.

use std::time::Duration;

use rusty_core_amf::Message as Sent;
use rusty_core_codec::{
    ngap::{
        self, Cause, CauseRadioNetwork, PathNotSwitchedTransfer, PduSessionResourceModifyConfirm,
        PduSessionResourceModifyIndication, SessionItem, Transfer, UeContextReleaseRequest,
    },
    sbi::{
        RecoveryTime,
        nsmf::{Error, FromGnb, ToGnb, UpdateError, Updated},
    },
};

use crate::{
    data_sessions::{FIRST, SECOND, answer_update, items, notify, session, transfer, transferred},
    handover::{answer_all, for_gnb, updates, with_sessions},
    network::*,
    path_switch::{done as switched, moved as phone_moved},
    repeating::GIVES_UP,
};

const UNSPECIFIED: Cause = Cause::RadioNetwork(CauseRadioNetwork::Unspecified);

fn wanted(network: &Network, sessions: &[u8]) -> PduSessionResourceModifyIndication {
    PduSessionResourceModifyIndication {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: items(sessions).unwrap(),
        location: None,
    }
}

fn done(octet: u8) -> Result<Updated, UpdateError> {
    for_gnb(ToGnb::TunnelMoved(Transfer(vec![octet])))
}

fn item(number: u8, octet: u8) -> SessionItem {
    SessionItem {
        session: session(number),
        transfer: Transfer(vec![octet]),
    }
}

/// What the AMF says itself about a session that no SMF moved.
fn stays(number: u8) -> SessionItem {
    let cause = UNSPECIFIED;
    SessionItem {
        session: session(number),
        transfer: PathNotSwitchedTransfer { cause }.encode().unwrap(),
    }
}

#[track_caller]
fn confirmed(log: &Log) -> &PduSessionResourceModifyConfirm {
    let [ngap::Message::PduSessionResourceModifyConfirm(answer)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    answer
}

#[test]
fn each_smf_learns_which_tunnel_the_gnb_wants() {
    let (mut network, _) = with_sessions();
    let log = network.n2(wanted(&network, &[5, 6]));
    assert_eq!(log.n2, []);
    let asked: Vec<_> = updates(&log.smf)
        .into_iter()
        .map(|request| (request.operation.context, request.operation.gnb))
        .collect();
    let said = |octet| Some(FromGnb::MoveTunnel(Transfer(vec![octet])));
    assert_eq!(asked, [(FIRST, said(5)), (SECOND, said(6))]);

    // Nothing else waits for this.
    let release = ToGnb::Release(Transfer(vec![3]));
    let other = transfer(&mut network, SMF, 5, release);
    assert!(matches!(
        other.n2[..],
        [ngap::Message::PduSessionResourceReleaseCommand(_)]
    ));
    assert_eq!(
        other.smf,
        transferred(Ok(rusty_core_codec::sbi::namf::Transferred::Initiated))
    );

    let log = answer_all(&mut network, &log, [done(1), done(2)]);
    let answer = confirmed(&log);
    let ids = (answer.amf_ue_id, answer.ran_ue_id);
    assert_eq!(ids, (network.id, network.ran_id()));
    assert_eq!(answer.modified, Some(vec![item(5, 1), item(6, 2)]));
    assert_eq!(answer.failed, None);
    network.wait(Duration::from_secs(20)).assert_silent();
}

/// The SMF refuses one, says nothing about the next, and the AMF does not know the last.
#[test]
fn some_tunnels_stay() {
    let (mut network, _) = with_sessions();
    let log = network.n2(wanted(&network, &[5, 6, 7]));
    let refusal = |gnb| {
        Err(UpdateError {
            recovery_time: RecoveryTime::ZERO,
            error: Error::SystemFailure,
            nas: None,
            gnb,
        })
    };
    let refused = refusal(Some(ToGnb::TunnelNotMoved(Transfer(vec![9]))));
    let log = answer_all(&mut network, &log, [refused, refusal(None)]);
    let answer = confirmed(&log);
    assert_eq!(answer.modified, None);
    assert_eq!(answer.failed, Some(vec![stays(7), item(5, 9), stays(6)]));
}

/// The SMF may have moved the tunnel, so the AMF does not say that it stays. It asks until it has an answer.
#[test]
fn an_answer_about_a_tunnel_can_be_lost() {
    let (mut network, _) = with_sessions();
    network.smfs.are_silent = true;
    let first = network.n2(wanted(&network, &[5, 6]));
    answer_all(&mut network, &first, [done(1)]).assert_silent();
    let log = network.wait(Duration::from_secs(GIVES_UP - 1));
    assert_eq!(log.n2, []);
    let question = &updates(&first.smf)[1];
    let again = updates(&log.smf);
    assert_eq!(again.len(), 3);
    assert!(again.iter().all(|request| request == question));
    let log = answer_update(&mut network, question, done(2));
    assert_eq!(confirmed(&log).modified, Some(vec![item(5, 1), item(6, 2)]));
}

/// Then the session ends, and nothing is left that could go to the wrong place.
#[test]
fn a_session_ends_if_its_smf_does_not_say_where_its_packets_go() {
    let (mut network, _) = with_sessions();
    network.smfs.are_silent = true;
    let first = network.n2(wanted(&network, &[5, 6]));
    answer_all(&mut network, &first, [done(1)]).assert_silent();
    let mut log = network.wait(Duration::from_secs(GIVES_UP));
    let end = log.n2.remove(0);
    assert!(matches!(
        end,
        ngap::Message::PduSessionResourceReleaseCommand(_)
    ));
    let answer = confirmed(&log);
    assert_eq!(answer.modified, Some(vec![item(5, 1)]));
    assert_eq!(answer.failed, Some(vec![stays(6)]));
}

/// Only the last request counts.
#[test]
fn a_gnb_can_want_something_else() {
    let (mut network, _) = with_sessions();
    let first = network.n2(wanted(&network, &[5]));
    let second = network.n2(wanted(&network, &[5]));
    answer_all(&mut network, &first, [done(1)]).assert_silent();
    let log = answer_all(&mut network, &second, [done(2)]);
    assert_eq!(confirmed(&log).modified, Some(vec![item(5, 2)]));
}

/// An SMF moves the tunnel and ends the session right after that, and the second message is faster.
#[test]
fn a_session_that_ended_has_no_tunnel_to_move() {
    let (mut network, _) = with_sessions();
    let asked = network.n2(wanted(&network, &[5, 6]));
    assert_eq!(notify(&mut network, SMF, 5, FIRST), Ok(()));
    let log = answer_all(&mut network, &asked, [done(1), done(2)]);
    let answer = confirmed(&log);
    assert_eq!(answer.modified, Some(vec![item(6, 2)]));
    assert_eq!(answer.failed, Some(vec![stays(5)]));
}

/// The phone leaves the gNB that asked, in two ways.
#[test]
fn nobody_waits_for_the_tunnels_of_a_phone_that_left() {
    let (mut network, _) = with_sessions();
    let first = network.n2(wanted(&network, &[5]));
    network.send(GNB, Sent::N2Lost);
    answer_all(&mut network, &first, [done(1)]).assert_silent();
    network.wait(Duration::from_secs(20)).assert_silent();

    let (mut network, _) = with_sessions();
    let first = network.n2(wanted(&network, &[5]));
    let there = network.n2_from(OTHER_GNB, phone_moved(&network, &[5, 6], &[]));
    answer_all(&mut network, &first, [done(1)]).assert_silent();
    let log = answer_all(&mut network, &there, [switched(1), switched(2)]);
    assert!(matches!(
        log.n2[..],
        [ngap::Message::PathSwitchRequestAcknowledge(_)]
    ));
    network.wait(Duration::from_secs(20)).assert_silent();

    let (mut network, _) = with_sessions();
    let first = network.n2(wanted(&network, &[5]));
    network.n2(UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: None,
        cause: Some(UNSPECIFIED),
    });
    answer_all(&mut network, &first, [done(1)]).assert_silent();
}

/// TS 38.413 §10.6.
#[test]
fn a_gnb_cannot_ask_for_the_phone_of_another() {
    let (mut network, _) = with_sessions();
    let log = network.n2_from(OTHER_GNB, wanted(&network, &[5]));
    assert!(matches!(log.n2[..], [ngap::Message::ErrorIndication(_)]));
    assert_eq!(updates(&log.smf), []);
}
