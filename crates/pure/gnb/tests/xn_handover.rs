//! Phones that go to another gNB, and phones that come from there, without the AMF (TS 38.423
//! §8.2).

#![expect(clippy::unwrap_used, reason = "a failed test may panic")]

mod common;

use core::time::Duration;

use common::{
    AMF, Bench, Did, GNB, OTHER_GNB, OTHER_PHONE, PHONE, THIRD_GNB, amf_id, arrive_with, config,
    connect, downlink_nas, good, handover_request, nas, release, session, set_up, uplink, wanted,
    with_ignored_element, with_unknown_element,
    xn::{
        BETTER, CAPABILITIES, FIRST_KEY, FROM_GNB, HERE, NEXT_HOP, THERE, about, accept, after,
        arrive, arrived, arrived_at, command, connect_over_xn, connected, connected_with,
        done_there, for_phone, is_switched, not_connected, radio, ready, request_of_amf, restarted,
        sent_away, sent_away_from, slice_rates, switch_request, switched, unexpected, with_key_at,
        with_session, with_session_on, xn,
    },
};
use rusty_core_codec::{
    ngap::{
        self, ChainingCount, HandoverPreparationFailure as RefusedByAmf, ListedSession,
        NasNonDeliveryIndication, NasPdu, PathNotSwitchedTransfer, PathSwitchRequestAcknowledge,
        PathSwitchRequestFailure, PathSwitchedTransfer, PduSessionResourceSetupRequest,
        RanUeNgapId, SessionItem, SetupFailureTransfer, SetupResponseTransfer, Transfer, Tunnel,
        TunnelAddress, UeContextReleaseRequest, UeSecurityCapabilities,
    },
    rrc,
    session::{Ambr, BitRate},
    xnap::{
        self, Cause, CauseMisc, CauseProtocol, CauseRadioNetwork, HandoverCancel,
        HandoverPreparationFailure, HandoverRequest, HandoverRequestAcknowledge, RefusedSession,
        UeContextRelease, UeXnapId, XnSetupRequest,
    },
};
use rusty_core_crypto::{TargetCell, key};
use rusty_core_gnb::{
    Downlink, Event, HandoverCause, HandoverPath, Message, ReleaseReason, Uplink, WhyNoHandover,
};
use rusty_core_node::NodeId;
use rusty_core_types::{GnbId, Teid};

const fn requested(to: NodeId) -> Did {
    Did::Reported(Event::HandoverRequested {
        phone: PHONE,
        to,
        path: HandoverPath::Xn,
    })
}

/// What the gNB asked another one.
fn request(done: &[Did], to: NodeId) -> HandoverRequest {
    let [
        Did::ToGnb(gnb, xnap::Message::HandoverRequest(request)),
        report,
    ] = done
    else {
        panic!("{done:?}");
    };
    assert_eq!((*gnb, report), (to, &requested(to)));
    request.clone()
}

fn cancel(source_id: u32, target_id: Option<UeXnapId>, cause: CauseRadioNetwork) -> Did {
    let cancel = HandoverCancel {
        source_id: UeXnapId(source_id),
        target_id,
        cause: Some(radio(cause)),
    };
    Did::ToGnb(OTHER_GNB, cancel.into())
}

fn stays(cause: Cause) -> Did {
    Did::Reported(Event::HandoverFailed {
        phone: PHONE,
        cause: Some(HandoverCause::Xn(cause)),
    })
}

fn released(reason: ReleaseReason) -> Did {
    Did::Reported(Event::PhoneReleased {
        phone: PHONE,
        ran_ue_id: HERE,
        reason,
    })
}

fn release_request(cause: ngap::CauseRadioNetwork) -> Did {
    let request = UeContextReleaseRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        sessions: Some(vec![ListedSession(session(5))]),
        cause: Some(ngap::Cause::RadioNetwork(cause)),
    };
    Did::ToAmf(request.into())
}

/// TS 33.501 §6.9.2.3.2: without a key of the AMF for the next gNB, the new key comes from the old.
#[test]
fn a_phone_goes_to_a_gnb_that_is_connected() {
    let mut bench = with_session();
    bench.run_until(after(20));
    let request = request(&bench.phone(PHONE, BETTER), OTHER_GNB);
    let there = TargetCell::new(2, 632_628).unwrap();
    let key = key::KGnb::from_bytes(FIRST_KEY).for_target(there);
    let expected = handover_request();
    assert_eq!(request.source_id, UeXnapId(1));
    assert_eq!(request.guami, expected.guami);
    assert_eq!(request.context.amf_ue_id, amf_id(7));
    assert_eq!(request.context.amf_address, config().amf_address);
    assert_eq!(request.context.security_capabilities, CAPABILITIES);
    assert_eq!(request.context.key.as_bytes(), key.as_bytes());
    assert_eq!(request.context.chaining_count, ChainingCount::default());
    assert_eq!(request.context.sessions, expected.context.sessions);
    assert_eq!(request.history.unwrap().0[0].seconds, 20);
    assert_eq!(request.context.slice_rates, slice_rates());
    // It says so again and again.
    assert_eq!(bench.phone(PHONE, BETTER), []);
    bench.save_and_load();

    // Only the one that was asked can answer, and only to this try.
    let cause = CauseRadioNetwork::ProcedureCancelled;
    let done = xn(&mut bench, THIRD_GNB, ready(1));
    assert_eq!(done[0], unexpected(THIRD_GNB));
    assert!(matches!(done[1], Did::ToGnb(THIRD_GNB, _)), "{done:?}");
    assert_eq!(
        xn(&mut bench, OTHER_GNB, ready(2)),
        [unexpected(OTHER_GNB), cancel(2, Some(THERE), cause)]
    );
    assert_eq!(xn(&mut bench, OTHER_GNB, ready(1)).len(), 2);
    assert_eq!(xn(&mut bench, OTHER_GNB, ready(1)), [unexpected(OTHER_GNB)]);
    bench.save_and_load();

    let wrong = UeContextRelease {
        target_id: UeXnapId(41),
        ..done_there(1)
    };
    assert_eq!(xn(&mut bench, OTHER_GNB, wrong), [unexpected(OTHER_GNB)]);
    assert_eq!(
        xn(&mut bench, THIRD_GNB, done_there(1)),
        [unexpected(THIRD_GNB)]
    );
    let refusal = HandoverPreparationFailure {
        source_id: UeXnapId(1),
        cause: Some(radio(CauseRadioNetwork::Unspecified)),
        diagnostics: None,
    };
    assert_eq!(xn(&mut bench, OTHER_GNB, refusal), [unexpected(OTHER_GNB)]);
    // The AMF knows already, and the phone does not listen here any more.
    assert_eq!(
        xn(&mut bench, OTHER_GNB, done_there(1)),
        [released(ReleaseReason::HandedOver)]
    );
    assert_eq!(
        xn(&mut bench, OTHER_GNB, done_there(1)),
        [unexpected(OTHER_GNB)]
    );
    assert_eq!(bench.gnb().known_phones(), 0);
    assert_eq!(bench.run_until(after(100)), []);
}

/// The phone learns which of its sessions have no user plane at the new gNB (§8.2.1.2).
#[test]
fn a_session_can_stay_behind() {
    let mut bench = with_session();
    bench.amf(set_up(vec![good(6)]));
    bench.phone(PHONE, BETTER);
    let done = xn(&mut bench, OTHER_GNB, ready(1));
    let downlink = Downlink::HandOver {
        to: OTHER_GNB,
        command: for_phone(9),
        without: vec![session(6)],
    };
    assert_eq!(done[0], Did::ToPhone(PHONE, downlink));
}

#[test]
fn without_a_connection_the_amf_is_asked() {
    // The gNBs are not connected.
    let bench = with_session_on(not_connected(None));
    // The AMF has not said which key the phone has.
    let mut without_key = connected();
    without_key.phone(PHONE, connect());
    without_key.amf(downlink_nas(7, 0));
    without_key.amf(set_up(vec![good(5)]));
    for mut bench in [bench, without_key] {
        let done = bench.phone(PHONE, BETTER);
        let [Did::ToAmf(ngap::Message::HandoverRequired(_)), report] = &done[..] else {
            panic!("{done:?}");
        };
        let path = HandoverPath::N2;
        let (phone, to) = (PHONE, OTHER_GNB);
        let requested = Event::HandoverRequested { phone, to, path };
        assert_eq!(report, &Did::Reported(requested));
    }
}

#[test]
fn a_phone_stays_if_the_other_gnb_does_not_take_it() {
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let cause = radio(CauseRadioNetwork::NoRadioResourcesAvailableInTargetCell);
    let refusal = HandoverPreparationFailure {
        source_id: UeXnapId(1),
        cause: Some(cause),
        diagnostics: None,
    };
    let refuse = |bench: &mut Bench, gnb| xn(bench, gnb, refusal.clone());
    assert_eq!(refuse(&mut bench, THIRD_GNB), [unexpected(THIRD_GNB)]);
    assert_eq!(refuse(&mut bench, OTHER_GNB), [stays(cause)]);
    assert_eq!(refuse(&mut bench, OTHER_GNB), [unexpected(OTHER_GNB)]);
    // It waits a moment before it asks again.
    assert_eq!(bench.phone(PHONE, BETTER), []);
    assert_eq!(bench.run_until(after(1)), []);
    let again = request(&bench.phone(PHONE, BETTER), OTHER_GNB);
    assert_eq!(again.source_id, UeXnapId(2));
}

/// §8.2.1.3: what comes after the cancellation is ignored.
#[test]
fn a_gnb_that_does_not_answer_is_told_that_the_phone_stays() {
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    assert_eq!(bench.run_until(after(4)), []);
    let cause = CauseRadioNetwork::TxnRelocPrepExpiry;
    assert_eq!(
        bench.run_until(after(5)),
        [cancel(1, None, cause), stays(radio(cause))]
    );
    // The other gNB may not have got the cancellation.
    assert_eq!(
        xn(&mut bench, OTHER_GNB, ready(1)),
        [
            unexpected(OTHER_GNB),
            cancel(1, Some(THERE), CauseRadioNetwork::ProcedureCancelled)
        ]
    );

    // Something that the phone would not understand.
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let unreadable = HandoverRequestAcknowledge {
        container: Some(Transfer(vec![1])),
        ..ready(1)
    };
    let cause = CauseRadioNetwork::Unspecified;
    assert_eq!(
        xn(&mut bench, OTHER_GNB, unreadable),
        [cancel(1, Some(THERE), cause), stays(radio(cause))]
    );
}

/// §8.2.7.4.
#[test]
fn a_phone_that_does_not_get_there_is_released() {
    let mut bench = sent_away();
    assert_eq!(bench.run_until(after(9)), []);
    let done = bench.run_until(after(10));
    assert_eq!(
        done,
        [
            cancel(1, Some(THERE), CauseRadioNetwork::TxnRelocOverallExpiry),
            release_request(ngap::CauseRadioNetwork::TxnRelocOverallExpiry),
            released(ReleaseReason::HandoverExpired),
            Did::ToPhone(PHONE, Downlink::Release),
        ]
    );

    // It lost the connection, and says so before.
    for mut bench in [sent_away(), {
        let mut bench = with_session();
        bench.phone(PHONE, BETTER);
        bench
    }] {
        let done = bench.phone(PHONE, Uplink::Release);
        let is_cancelled =
            |did: &Did| matches!(did, Did::ToGnb(OTHER_GNB, xnap::Message::HandoverCancel(_)));
        assert!(is_cancelled(&done[0]), "{done:?}");
        assert!(!done[1..].iter().any(is_cancelled), "{done:?}");
    }
}

/// TS 38.413 §8.2.1.2.
#[test]
fn a_change_of_the_sessions_comes_first() {
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let done = bench.amf(set_up(vec![good(6)]));
    let cause = CauseRadioNetwork::ProcedureCancelled;
    assert_eq!(done[..2], [cancel(1, None, cause), stays(radio(cause))]);
    let again = request(&bench.phone(PHONE, BETTER), OTHER_GNB);
    assert_eq!(again.context.sessions.len(), 2);
    // The limit of the phone can change with its sessions.
    let rate = BitRate::new(77_000).unwrap();
    let ambr = Ambr {
        downlink: rate,
        uplink: rate,
    };
    bench.amf(ngap::PduSessionResourceSetupRequest {
        ue_ambr: Some(ambr),
        ..set_up(vec![good(7)])
    });
    let again = request(&bench.phone(PHONE, BETTER), OTHER_GNB);
    assert_eq!(again.context.ambr, ambr);

    // It is too late once the phone has gone.
    let done = sent_away().amf(set_up(vec![good(6)]));
    let Some(Did::ToAmf(ngap::Message::PduSessionResourceSetupResponse(response))) = done.last()
    else {
        panic!("{done:?}");
    };
    let failed = response.failed.as_ref().unwrap();
    let transfer = SetupFailureTransfer::decode(&failed[0].transfer.0).unwrap();
    let cause = ngap::Cause::RadioNetwork(ngap::CauseRadioNetwork::XnHandoverTriggered);
    assert_eq!(transfer.cause, cause);

    // The same for a change of a session, which is in what the other gNB gets.
    let faster = |number| {
        let ambr = Some(ambr);
        let transfer = ngap::ModifyRequestTransfer {
            ambr,
            flows: vec![],
            released: vec![],
        };
        ngap::PduSessionResourceModifyRequest {
            amf_ue_id: amf_id(7),
            ran_ue_id: HERE,
            sessions: vec![ngap::SessionToModify {
                session: session(number),
                nas: None,
                transfer: transfer.encode().unwrap(),
            }],
        }
    };
    let done = bench.amf(faster(5));
    let stopped = radio(CauseRadioNetwork::ProcedureCancelled);
    assert_eq!(done[1], stays(stopped));
    let again = request(&bench.phone(PHONE, BETTER), OTHER_GNB);
    assert_eq!(again.context.sessions[0].ambr, Some(ambr));
    let done = sent_away().amf(faster(5));
    let refused = Event::SessionNotModified {
        phone: PHONE,
        session: session(5),
        cause,
    };
    assert_eq!(done[0], Did::Reported(refused));
}

/// The other gNB would not hear of it (TS 38.413 §8.3.4).
#[test]
fn a_change_of_the_limit_comes_first() {
    let limit = |rate| {
        let rate = BitRate::new(rate).unwrap();
        ngap::UeContextModificationRequest {
            assistance: None,
            reports: None,
            amf_ue_id: amf_id(7),
            ran_ue_id: HERE,
            ue_ambr: Some(Ambr {
                downlink: rate,
                uplink: rate,
            }),
        }
    };
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let change = limit(44_000);
    let done = bench.amf(change.clone());
    let cause = CauseRadioNetwork::ProcedureCancelled;
    assert_eq!(done[..2], [cancel(1, None, cause), stays(radio(cause))]);
    let again = request(&bench.phone(PHONE, BETTER), OTHER_GNB);
    assert_eq!(Some(again.context.ambr), change.ue_ambr);

    let mut bench = sent_away();
    let before = bench.gnb().limit(PHONE);
    let refusal = ngap::UeContextModificationFailure {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        cause: Some(ngap::Cause::RadioNetwork(
            ngap::CauseRadioNetwork::XnHandoverTriggered,
        )),
        diagnostics: None,
    };
    assert_eq!(bench.amf(change), [Did::ToAmf(refusal.into())]);
    assert_eq!(bench.gnb().limit(PHONE), before);
}

#[test]
fn what_the_amf_says_about_handovers_is_not_about_one_over_xn() {
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let refusal = RefusedByAmf {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        cause: Some(ngap::Cause::RadioNetwork(
            ngap::CauseRadioNetwork::Unspecified,
        )),
        diagnostics: None,
    };
    assert_eq!(bench.amf(refusal), [unexpected(AMF)]);
    let command = ngap::HandoverCommand {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        handover_type: ngap::HandoverType::Within5g,
        moving: None,
        released: None,
        container: ngap::TargetContainer {
            rrc: ngap::NasPdu(command(9).0),
        }
        .encode()
        .unwrap(),
        diagnostics: None,
    };
    assert_eq!(bench.amf(command), [unexpected(AMF)]);
    assert_eq!(xn(&mut bench, OTHER_GNB, ready(1)).len(), 2);
}

/// TS 38.413 §8.4.4.2, and TS 33.501 §6.9.2.3.2 for the keys.
#[test]
fn a_phone_that_arrives_gets_its_packets_here() {
    let mut bench = arrived();
    // It cannot go on before the AMF knows that it is here.
    let better = Uplink::HearsBetter(THIRD_GNB);
    assert_eq!(bench.phone(PHONE, better.clone()), []);
    let mut answer = switched();
    let uplink = Tunnel {
        teid: Teid(501),
        ..uplink()
    };
    let transfer = PathSwitchedTransfer {
        security: None,
        uplink: Some(uplink),
    };
    answer.switched.as_mut().unwrap()[0].transfer = transfer.encode().unwrap();
    let capabilities = UeSecurityCapabilities {
        nr_encryption: 0x8000,
        ..CAPABILITIES
    };
    answer.security_capabilities = Some(capabilities);
    assert_eq!(bench.amf(answer.clone()), is_switched());
    assert_eq!(bench.amf(answer), [unexpected(AMF)]);
    // The old gNB says nothing about packets.
    let done = bench.run_until(after(60));
    let not_ended = Event::TunnelNotEnded(FROM_GNB);
    assert_eq!(done, [Did::Reported(not_ended)]);
    bench.save_and_load();

    // The next gNB gets a key that this one cannot make from its own.
    let request = request(&bench.phone(PHONE, better), THIRD_GNB);
    let there = TargetCell::new(3, 632_628).unwrap();
    let key = key::NextHop::from_bytes(NEXT_HOP).for_target(there);
    assert_eq!(request.context.key.as_bytes(), key.as_bytes());
    assert_eq!(request.context.chaining_count, 3.try_into().unwrap());
    assert_eq!(request.context.sessions[0].uplink, uplink);
    assert_eq!(request.context.security_capabilities, capabilities);
    let history = request.history.unwrap().0;
    assert_eq!(history.len(), 2);
    assert_eq!(history[1], handover_request().history.unwrap().0[0]);
}

/// TS 33.501 §6.9.2.3.2: with the indicator of a new key, the gNB uses it at once.
#[test]
fn a_new_key_of_the_amf_is_used_at_once() {
    let mut bench = arrived();
    let answer = PathSwitchRequestAcknowledge {
        has_new_key: true,
        ..switched()
    };
    let new_key = Downlink::NewKey(3.try_into().unwrap());
    assert_eq!(bench.amf(answer)[0], Did::ToPhone(PHONE, new_key));
    let better = Uplink::HearsBetter(THIRD_GNB);
    let request = request(&bench.phone(PHONE, better), THIRD_GNB);
    let [here, there] = [1, 3].map(|pci| TargetCell::new(pci, 632_628).unwrap());
    let key = key::NextHop::from_bytes(NEXT_HOP).for_target(here);
    let key = key.for_target(there);
    assert_eq!(request.context.key.as_bytes(), key.as_bytes());
    assert_eq!(request.context.chaining_count, 3.try_into().unwrap());
}

#[test]
fn the_amf_is_asked_three_times() {
    let mut bench = arrived();
    for seconds in [3, 6] {
        assert_eq!(bench.run_until(after(seconds)), [switch_request()]);
    }
    let mut lost = arrived();
    lost.run_until(after(8));
    assert_eq!(lost.amf(switched()), is_switched());

    bench.save_and_load();
    let cause = ngap::CauseRadioNetwork::RadioConnectionWithUeLost;
    assert_eq!(
        bench.run_until(after(9)),
        [
            release_request(cause),
            released(ReleaseReason::PathNotSwitched),
            Did::ToPhone(PHONE, Downlink::Release),
        ]
    );
}

/// The AMF took so long that it gets several requests. One that arrives after the phone has moved on
/// would bring its path back here (TS 38.413 §8.4.4.2).
#[test]
fn a_phone_stays_while_the_amf_has_more_requests_to_answer() {
    let slow = || {
        let mut bench = arrived();
        bench.run_until(after(7));
        assert_eq!(bench.amf(switched()), is_switched());
        bench.save_and_load();
        bench
    };
    let better = || Uplink::HearsBetter(THIRD_GNB);

    let mut bench = slow();
    assert_eq!(bench.phone(PHONE, better()), []);
    let command = rusty_core_gnb::Command::HandOver {
        phone: PHONE,
        to: THIRD_GNB,
        hears: true,
    };
    let refused = Did::Reported(Event::HandoverNotStarted {
        phone: PHONE,
        to: THIRD_GNB,
        why: WhyNoHandover::Busy,
    });
    let did = bench.send(NodeId::new(0, 0), Message::Command(command));
    assert_eq!(did, [refused]);
    // Two more answers belong to the requests, and a third does not.
    assert_eq!(bench.amf(switched()), []);
    assert_eq!(bench.phone(PHONE, better()), []);
    assert_eq!(bench.amf(switched()), []);
    assert_eq!(bench.amf(switched()), [unexpected(AMF)]);
    request(&bench.phone(PHONE, better()), THIRD_GNB);

    // They may be lost, or the AMF gives only one answer.
    let mut bench = slow();
    bench.run_until(after(15));
    assert_eq!(bench.phone(PHONE, better()), []);
    bench.run_until(after(16));
    request(&bench.phone(PHONE, better()), THIRD_GNB);

    // The AMF has forgotten the connection after all.
    let failure = PathSwitchRequestFailure {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        released: switched().switched,
        diagnostics: None,
    };
    let mut bench = slow();
    assert_eq!(
        bench.amf(failure),
        [
            released(ReleaseReason::PathNotSwitched),
            Did::ToPhone(PHONE, Downlink::Release),
        ]
    );
    let left = serde_json::to_value(bench.gnb()).unwrap()["handovers"]["asked_again"].clone();
    assert_eq!(left, serde_json::json!({}));
}

/// TS 38.413 §8.4.4.3.
#[test]
fn a_phone_that_the_core_does_not_reach_here_is_released() {
    let cause = ngap::Cause::RadioNetwork(ngap::CauseRadioNetwork::Unspecified);
    let transfer = PathNotSwitchedTransfer { cause }.encode().unwrap();
    let not_switched = vec![SessionItem {
        session: session(5),
        transfer,
    }];
    let failure = PathSwitchRequestFailure {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        released: Some(not_switched.clone()),
        diagnostics: None,
    };
    let mut bench = arrived();
    assert_eq!(
        bench.amf(failure.clone()),
        [
            released(ReleaseReason::PathNotSwitched),
            Did::ToPhone(PHONE, Downlink::Release),
        ]
    );
    assert_eq!(bench.gnb().known_phones(), 0);
    assert_eq!(bench.run_until(after(60)), []);

    // Nobody asked.
    let mut bench = with_session();
    assert_eq!(bench.amf(failure), [unexpected(AMF)]);
    assert_eq!(bench.gnb().known_phones(), 1);

    // Only one of two sessions.
    let mut bench = connected();
    let mut request = handover_request();
    let mut more = request.context.sessions[0].clone();
    more.session = session(6);
    request.context.sessions.push(more);
    xn(&mut bench, OTHER_GNB, request);
    bench.phone(PHONE, arrive(1));
    let mut answer = switched();
    answer.switched.as_mut().unwrap()[0].session = session(6);
    answer.released = Some(not_switched);
    let gone = Event::SessionReleased {
        phone: PHONE,
        session: session(5),
    };
    let told = Downlink::SessionReleased {
        session: session(5),
    };
    let did = bench.amf(answer);
    assert_eq!(did[..2], [Did::Reported(gone), Did::ToPhone(PHONE, told)]);
}

/// The phone is gone before the AMF has answered. The old gNB hears of it at once.
#[test]
fn a_phone_that_is_lost_during_the_path_switch_is_forgotten_everywhere() {
    let is_told = |done: &[Did]| {
        let release = |did: &&Did| {
            matches!(
                did,
                Did::ToGnb(OTHER_GNB, xnap::Message::UeContextRelease(_))
            )
        };
        done.iter().filter(release).count()
    };
    let mut bench = arrived();
    assert_eq!(is_told(&bench.phone(PHONE, Uplink::Release)), 1);
    assert_eq!(bench.amf(switched()), [unexpected(AMF)]);
    // It connects anew.
    let mut bench = arrived();
    assert_eq!(is_told(&bench.phone(PHONE, connect())), 1);
    // The AMF lets it go instead of answering.
    let mut bench = arrived();
    let let_go = ngap::UeContextReleaseCommand {
        ue_ids: ngap::UeNgapIds::Pair {
            amf: amf_id(7),
            ran: HERE,
        },
        cause: Some(ngap::Cause::Nas(ngap::CauseNas::Deregister)),
    };
    assert_eq!(is_told(&bench.amf(let_go.clone())), 1);
    // It has not arrived, so the old gNB still has it.
    let mut bench = connected();
    accept(&mut bench);
    assert_eq!(is_told(&bench.amf(let_go)), 0);
    // Not if the AMF has answered.
    let mut bench = arrived();
    bench.amf(switched());
    assert_eq!(is_told(&bench.phone(PHONE, Uplink::Release)), 0);
}

/// The AMF answers what nobody asked, because the phone is not here yet.
#[test]
fn an_answer_about_a_phone_that_has_not_arrived_changes_nothing() {
    let cause = ngap::Cause::RadioNetwork(ngap::CauseRadioNetwork::Unspecified);
    let not_switched = SessionItem {
        session: session(5),
        transfer: PathNotSwitchedTransfer { cause }.encode().unwrap(),
    };
    let failure = PathSwitchRequestFailure {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        released: Some(vec![not_switched]),
        diagnostics: None,
    };
    let mut bench = connected();
    let identity = accept(&mut bench);
    assert_eq!(bench.amf(failure), [unexpected(AMF)]);
    assert_eq!(bench.amf(switched()), [unexpected(AMF)]);
    bench.phone(PHONE, arrive(identity));
    assert_eq!(bench.amf(switched()), is_switched());
}

#[test]
fn a_phone_that_does_not_come_is_forgotten() {
    let cancel = HandoverCancel {
        source_id: UeXnapId(9),
        target_id: None,
        cause: Some(radio(CauseRadioNetwork::ProcedureCancelled)),
    };
    let mut bench = connected();
    let identity = accept(&mut bench);
    assert_eq!(xn(&mut bench, THIRD_GNB, cancel.clone()), []);
    assert_eq!(bench.gnb().known_phones(), 1);
    assert_eq!(xn(&mut bench, OTHER_GNB, cancel.clone()), []);
    assert_eq!(bench.gnb().known_phones(), 0);
    // §8.2.3.4.
    assert_eq!(xn(&mut bench, OTHER_GNB, cancel.clone()), []);
    assert_eq!(
        bench.phone(PHONE, arrive(identity)),
        [Did::ToPhone(PHONE, Downlink::Release), unexpected(PHONE)]
    );
    assert_eq!(bench.run_until(after(60)), []);

    // The AMF does not know that it was to come.
    let mut bench = connected();
    accept(&mut bench);
    assert_eq!(bench.run_until(after(14)), []);
    assert_eq!(
        bench.run_until(after(15)),
        [Did::Reported(Event::PhoneNotArrived { ran_ue_id: HERE })]
    );
    assert_eq!(bench.gnb().known_phones(), 0);
    assert_eq!(bench.run_until(after(60)), []);

    // It is too late once the phone is here.
    let mut bench = arrived();
    assert_eq!(xn(&mut bench, OTHER_GNB, cancel), []);
    assert_eq!(bench.amf(switched()), is_switched());
}

/// A gNB that started anew gives its numbers again.
#[test]
fn a_gnb_that_starts_anew_does_not_send_its_phones() {
    let mut bench = connected();
    accept(&mut bench);
    // The same request again was answered.
    let again = xn(&mut bench, OTHER_GNB, handover_request());
    assert_eq!(again, [unexpected(OTHER_GNB)]);
    start_anew(&mut bench, THIRD_GNB);
    assert_eq!(bench.gnb().known_phones(), 1);
    start_anew(&mut bench, OTHER_GNB);
    assert_eq!(bench.gnb().known_phones(), 0);
    let done = xn(&mut bench, OTHER_GNB, handover_request());
    assert!(is_taken(&done), "{done:?}");

    // Another phone has the number of one that is here, or that was cancelled.
    let mut another = handover_request();
    another.context.amf_ue_id = amf_id(8);
    let mut cancelled = connected();
    assert_eq!(xn(&mut cancelled, OTHER_GNB, cancel_early(9)), []);
    for mut bench in [arrived(), cancelled] {
        start_anew(&mut bench, OTHER_GNB);
        let done = xn(&mut bench, OTHER_GNB, another.clone());
        assert!(is_taken(&done), "{done:?}");
    }
}

fn start_anew(bench: &mut Bench, node: NodeId) {
    let number = if node == OTHER_GNB { 2 } else { 3 };
    let (gnb, tracking_areas, amf_regions) = about(number);
    let request = XnSetupRequest {
        gnb,
        tracking_areas,
        amf_regions,
    };
    xn(bench, node, request);
}

const fn is_taken(done: &[Did]) -> bool {
    matches!(
        done,
        [
            Did::ToGnb(_, xnap::Message::HandoverRequestAcknowledge(_)),
            ..
        ]
    )
}

/// The other gNB gives up a try that this one does not know yet.
const fn cancel_early(source_id: u32) -> HandoverCancel {
    HandoverCancel {
        source_id: UeXnapId(source_id),
        target_id: None,
        cause: Some(radio(CauseRadioNetwork::TxnRelocPrepExpiry)),
    }
}

/// What was under way when the gNB crashed matches nothing afterwards (issue #966).
#[test]
fn a_gnb_that_starts_anew_gives_no_number_again() {
    // The phone had the first number, tunnel and try.
    let mut before = with_session();
    request(&before.phone(PHONE, BETTER), OTHER_GNB);
    let ran_ue_id = RanUeNgapId(1);
    let mut bench = with_key_at(restarted(&before), ran_ue_id);
    let set_up = PduSessionResourceSetupRequest {
        ran_ue_id,
        ..set_up(vec![good(5)])
    };
    let done = bench.amf(set_up);
    let Some(Did::ToAmf(ngap::Message::PduSessionResourceSetupResponse(answer))) = done.last()
    else {
        panic!("{done:?}");
    };
    let transfer = &answer.set_up.as_ref().unwrap()[0].transfer;
    let transfer = SetupResponseTransfer::decode(&transfer.0).unwrap();
    assert_eq!(transfer.downlink.teid, Teid(2));
    let request = request(&bench.phone(PHONE, BETTER), OTHER_GNB);
    assert_eq!(request.source_id, UeXnapId(2));
    let late = xn(&mut bench, OTHER_GNB, ready(1));
    assert_eq!(late[0], unexpected(OTHER_GNB));
    let done = xn(&mut bench, OTHER_GNB, ready(2));
    assert!(matches!(done[0], Did::ToPhone(PHONE, _)), "{done:?}");
}

/// A phone that was told to come before the crash does not take the place of another one.
#[test]
fn a_gnb_that_starts_anew_expects_nobody_from_before() {
    let mut before = connected();
    let identity = accept(&mut before);
    let mut bench = restarted(&before);
    let done = xn(&mut bench, OTHER_GNB, handover_request());
    let Did::ToGnb(_, xnap::Message::HandoverRequestAcknowledge(answer)) = &done[0] else {
        panic!("{done:?}");
    };
    assert_eq!(answer.target_id, UeXnapId(1));
    let container = answer.container.as_ref().unwrap();
    let command = rrc::HandoverCommand::decode(&container.0).unwrap();
    assert_ne!(command.identity, identity);
}

/// The AMF does not know yet that the phone is on its way (TS 38.413 §8.6.4). It gets the message
/// back, and nothing says that the phone lost its session, which moves with it.
#[test]
fn what_the_phone_does_not_get_goes_back_to_the_amf() {
    let mut bench = sent_away();
    let given_back = |message: NasPdu, cause| {
        let told = NasNonDeliveryIndication {
            amf_ue_id: amf_id(7),
            ran_ue_id: HERE,
            nas: Some(message),
            cause: Some(ngap::Cause::RadioNetwork(cause)),
        };
        Did::ToAmf(told.into())
    };
    let cause = ngap::CauseRadioNetwork::XnHandoverTriggered;
    let mut message = downlink_nas(7, 0);
    message.nas = nas(0x54);
    assert_eq!(bench.amf(message.clone()), [given_back(nas(0x54), cause)]);
    let command = release(&[5]);
    let nas_of_it = command.nas.clone().unwrap();
    assert_eq!(
        bench.amf(command.clone()),
        [given_back(nas_of_it.clone(), cause)]
    );
    // The answer would have said what the gNB did not understand.
    let done = bench.send(AMF, with_ignored_element(command.clone()));
    assert!(
        matches!(&done[1], Did::ToAmf(ngap::Message::ErrorIndication(told)) if told.diagnostics.is_some()),
        "{done:?}"
    );
    let mut request = set_up(vec![good(6)]);
    request.nas = Some(nas(0x68));
    let done = bench.amf(request);
    assert_eq!(done[0], given_back(nas(0x68), cause));
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 1);

    // It is not on its way, but gone.
    let mut bench = with_session();
    bench.phone(PHONE, Uplink::Release);
    let cause = ngap::CauseRadioNetwork::RadioConnectionWithUeLost;
    assert_eq!(bench.amf(message), [given_back(nas(0x54), cause)]);
    let done = bench.amf(command);
    assert_eq!(done[0], given_back(nas_of_it, cause));
    assert!(
        matches!(
            done[1],
            Did::ToAmf(ngap::Message::PduSessionResourceReleaseResponse(_))
        ),
        "{done:?}"
    );
}

/// The gNB cannot know which of the two is the newer one, so the phone stays where it is.
#[test]
fn a_request_of_the_amf_does_not_replace_one_over_xn() {
    let mut bench = connected();
    let identity = accept(&mut bench);
    let done = bench.amf(request_of_amf(vec![ngap::SessionToTakeOver {
        session: session(5),
        slice: config().slices[0],
        transfer: wanted().encode().unwrap(),
    }]));
    let cause = ngap::CauseRadioNetwork::InconsistentRemoteUeNgapId;
    let cause = HandoverCause::N2(ngap::Cause::RadioNetwork(cause));
    assert_eq!(done[1], Did::Reported(Event::PhoneNotTaken { cause }));
    assert_eq!(bench.phone(PHONE, arrive(identity)).len(), 4);
}

/// The AMF gives this gNB all that the next one has to know (TS 38.413 §9.2.3.4).
#[test]
fn a_phone_that_came_over_the_amf_can_go_on_over_xn() {
    let mut bench = connected();
    let done = bench.amf(request_of_amf(vec![ngap::SessionToTakeOver {
        session: session(5),
        slice: config().slices[0],
        transfer: wanted().encode().unwrap(),
    }]));
    let Some(Did::ToAmf(ngap::Message::HandoverRequestAcknowledge(answer))) = done.first() else {
        panic!("{done:?}");
    };
    let container = ngap::TargetContainer::decode(&answer.container.0).unwrap();
    let command = rrc::HandoverCommand::decode(&container.rrc.0).unwrap();
    let cell = |number| TargetCell::new(number, 632_628).unwrap();
    let here = key::KGnb::from_bytes(NEXT_HOP).for_target(cell(1));
    bench.phone(PHONE, arrive_with(command.identity, &here));
    bench.run_until(after(20));
    let request = request(&bench.phone(PHONE, BETTER), OTHER_GNB);
    assert_eq!(request.guami, handover_request().guami);
    assert_eq!(request.context.security_capabilities, CAPABILITIES);
    assert_eq!(
        request.context.key.as_bytes(),
        here.for_target(cell(2)).as_bytes()
    );
}

fn try_with(source_id: u32) -> HandoverRequest {
    HandoverRequest {
        source_id: UeXnapId(source_id),
        ..handover_request()
    }
}

/// Whatever became of a try, a copy of its request changes nothing for half a minute, not even if the
/// gNB waits for the same phone again.
#[test]
fn a_late_copy_of_a_request_changes_nothing() {
    let cancelled = || {
        let mut bench = connected();
        accept(&mut bench);
        assert_eq!(xn(&mut bench, OTHER_GNB, cancel_early(9)), []);
        bench
    };
    let was_refused = || {
        let mut bench = connected();
        let mut request = handover_request();
        request.context.sessions[0].ambr = None;
        refused(&mut bench, request);
        bench
    };
    let not_arrived = || {
        let mut bench = connected();
        accept(&mut bench);
        bench.run_until(after(15));
        bench
    };
    let gone_again = || {
        let mut bench = arrived();
        bench.amf(switched());
        bench.phone(PHONE, BETTER);
        xn(&mut bench, OTHER_GNB, ready(1));
        xn(&mut bench, OTHER_GNB, done_there(1));
        bench
    };
    let cancelled_first = || {
        let mut bench = connected();
        assert_eq!(xn(&mut bench, OTHER_GNB, cancel_early(9)), []);
        bench
    };
    for before in [
        cancelled(),
        was_refused(),
        not_arrived(),
        gone_again(),
        cancelled_first(),
    ] {
        let mut bench = before;
        assert_eq!(bench.gnb().known_phones(), 0);
        let done = xn(&mut bench, OTHER_GNB, try_with(10));
        assert!(is_taken(&done), "{done:?}");
        bench.save_and_load();
        let late = xn(&mut bench, OTHER_GNB, handover_request());
        assert_eq!(late, [unexpected(OTHER_GNB)]);
        assert_eq!(bench.gnb().known_phones(), 1);
    }
}

/// The other gNB may use a number again.
#[test]
fn a_gnb_does_not_remember_a_try_for_ever() {
    let mut bench = connected();
    assert_eq!(xn(&mut bench, OTHER_GNB, cancel_early(9)), []);
    bench.run_until(after(29));
    let late = xn(&mut bench, OTHER_GNB, handover_request());
    assert_eq!(late, [unexpected(OTHER_GNB)]);
    bench.run_until(after(30));
    let done = xn(&mut bench, OTHER_GNB, handover_request());
    assert!(is_taken(&done), "{done:?}");

    // There are too many.
    let mut bench = connected();
    for number in 9..(9 + 1025) {
        assert_eq!(xn(&mut bench, OTHER_GNB, cancel_early(number)), []);
    }
    let late = xn(&mut bench, OTHER_GNB, try_with(10));
    assert_eq!(late, [unexpected(OTHER_GNB)]);
    let done = xn(&mut bench, OTHER_GNB, handover_request());
    assert!(is_taken(&done), "{done:?}");

    // The other gNB has to be connected.
    let mut bench = not_connected(None);
    assert_eq!(xn(&mut bench, OTHER_GNB, cancel_early(9)), []);
    connect_over_xn(&mut bench, OTHER_GNB);
    let done = xn(&mut bench, OTHER_GNB, handover_request());
    assert!(is_taken(&done), "{done:?}");
}

/// The gNB does not ask the AMF to end the connection of a phone that belongs to another gNB, or of
/// which the AMF does not know yet that it is here.
#[test]
fn a_phone_between_two_gnbs_is_not_quiet() {
    let quiet = Some(Duration::from_secs(1));
    let mut bench = sent_away_from(with_session_on(connected_with(quiet)));
    assert_eq!(bench.run_until(after(9)), []);
    let mut bench = arrived_at(connected_with(quiet));
    assert_eq!(bench.run_until(after(2)), []);
    assert_eq!(bench.amf(switched()), is_switched());
    assert_ne!(bench.run_until(after(4)), []);
}

/// TS 33.501 §6.9.2.3.2: the old gNB made the key.
#[test]
fn a_phone_without_the_key_does_not_get_the_connection() {
    let mut bench = connected();
    let identity = accept(&mut bench);
    let wrong = key::KGnb::from_bytes([0xAC; 32]);
    assert_eq!(
        bench.phone(OTHER_PHONE, arrive_with(identity, &wrong)),
        [
            Did::ToPhone(OTHER_PHONE, Downlink::Release),
            Did::Reported(Event::ArrivalRefused { phone: OTHER_PHONE })
        ]
    );
    assert_eq!(bench.phone(PHONE, arrive(identity)).len(), 4);
}

/// The answer and the cancellation got lost, so this gNB still waits for the first try.
#[test]
fn a_new_request_for_a_phone_replaces_the_one_before() {
    let mut bench = connected();
    let old = accept(&mut bench);
    let again = HandoverRequest {
        source_id: UeXnapId(10),
        ..handover_request()
    };
    let done = xn(&mut bench, OTHER_GNB, again.clone());
    let Did::ToGnb(_, xnap::Message::HandoverRequestAcknowledge(answer)) = &done[0] else {
        panic!("{done:?}");
    };
    assert_eq!(answer.source_id, UeXnapId(10));
    assert_eq!(bench.gnb().known_phones(), 1);
    let command = answer.container.as_ref().unwrap();
    let new = rrc::HandoverCommand::decode(&command.0).unwrap().identity;
    assert_ne!(new, old);
    assert_eq!(bench.phone(PHONE, arrive(new)).len(), 4);
    // Now it is here.
    let another = HandoverRequest {
        source_id: UeXnapId(11),
        ..again
    };
    let done = xn(&mut bench, OTHER_GNB, another);
    let cause = HandoverCause::Xn(radio(CauseRadioNetwork::Unspecified));
    assert_eq!(done[1], Did::Reported(Event::PhoneNotTaken { cause }));
}

/// The other gNB said that the phone is there, but that got lost.
#[test]
fn a_phone_can_come_back_at_once() {
    // It is still here, and the other gNB has not even answered.
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let done = xn(&mut bench, OTHER_GNB, handover_request());
    let cause = HandoverCause::Xn(radio(CauseRadioNetwork::Unspecified));
    assert_eq!(done[1], Did::Reported(Event::PhoneNotTaken { cause }));

    let mut bench = sent_away();
    let done = xn(&mut bench, THIRD_GNB, handover_request());
    let cause = HandoverCause::Xn(radio(CauseRadioNetwork::Unspecified));
    assert_eq!(done[1], Did::Reported(Event::PhoneNotTaken { cause }));

    let done = xn(&mut bench, OTHER_GNB, handover_request());
    let [
        before,
        Did::ToGnb(OTHER_GNB, xnap::Message::HandoverRequestAcknowledge(answer)),
        Did::Reported(Event::PhoneExpected { .. }),
    ] = &done[..]
    else {
        panic!("{done:?}");
    };
    assert_eq!(before, &released(ReleaseReason::HandedOver));
    assert_eq!(bench.gnb().known_phones(), 1);
    let command = answer.container.as_ref().unwrap();
    let command = rrc::HandoverCommand::decode(&command.0).unwrap();
    let done = bench.phone(PHONE, arrive(command.identity));
    assert_eq!(done.len(), 4);
}

/// A request that is late, refused or from somebody else does not end a good try.
#[test]
fn only_a_newer_try_of_the_same_gnb_replaces_the_one_before() {
    let mut bench = connected();
    // The gNB hears of the end of a try before it hears of the try.
    assert_eq!(xn(&mut bench, OTHER_GNB, cancel_early(8)), []);
    bench.save_and_load();
    let identity = accept(&mut bench);
    let late = xn(&mut bench, OTHER_GNB, try_with(8));
    assert_eq!(late, [unexpected(OTHER_GNB)]);

    let mut elsewhere = try_with(10);
    elsewhere.target.cell = ngap::CellIdentity::new(GnbId::new(2, 24).unwrap(), 1).unwrap();
    let mut twice = try_with(11);
    let same = twice.context.sessions[0].clone();
    twice.context.sessions.push(same);
    let not_twice = CauseRadioNetwork::MultiplePduSessionIdInstances;
    for (from, request, cause) in [
        (OTHER_GNB, elsewhere, CauseRadioNetwork::CellNotAvailable),
        (OTHER_GNB, twice, not_twice),
        (THIRD_GNB, try_with(1), CauseRadioNetwork::Unspecified),
    ] {
        let done = xn(&mut bench, from, request);
        let cause = HandoverCause::Xn(radio(cause));
        assert_eq!(done[1], Did::Reported(Event::PhoneNotTaken { cause }));
    }
    assert_eq!(bench.phone(PHONE, arrive(identity)).len(), 4);
}

/// Only the setup makes sure that the other gNB is who it says.
#[test]
fn a_gnb_takes_no_phone_from_one_that_is_not_connected() {
    let mut bench = Bench::ready();
    let done = xn(&mut bench, OTHER_GNB, handover_request());
    let cause = Cause::Protocol(CauseProtocol::MessageNotCompatibleWithReceiverState);
    let cause = HandoverCause::Xn(cause);
    assert_eq!(done[1], Did::Reported(Event::PhoneNotTaken { cause }));
    assert_eq!(bench.gnb().known_phones(), 0);
}

/// The gNB does not take the phone, and says why.
fn refused(bench: &mut Bench, request: HandoverRequest) -> Cause {
    let done = xn(bench, OTHER_GNB, request);
    let [
        Did::ToGnb(OTHER_GNB, xnap::Message::HandoverPreparationFailure(failure)),
        report,
    ] = &done[..]
    else {
        panic!("{done:?}");
    };
    let cause = failure.cause.unwrap();
    assert_eq!(failure.source_id, UeXnapId(9));
    let reported = HandoverCause::Xn(cause);
    assert_eq!(
        report,
        &Did::Reported(Event::PhoneNotTaken { cause: reported })
    );
    cause
}

/// A phone on its way has its place already.
#[test]
fn a_full_gnb_takes_no_phone() {
    let mut bench = connected();
    let gnb = bench.0.node_mut(GNB).unwrap();
    gnb.set_most_phones(Some(1));
    accept(&mut bench);
    let mut request = handover_request();
    request.source_id = UeXnapId(10);
    request.context.amf_ue_id = amf_id(8);
    let done = xn(&mut bench, OTHER_GNB, request);
    assert_eq!(done[..2], [Event::Full, Event::Refused].map(Did::Reported));
    let Did::ToGnb(_, xnap::Message::HandoverPreparationFailure(failure)) = &done[2] else {
        panic!("{done:?}");
    };
    let cause = radio(CauseRadioNetwork::NoRadioResourcesAvailableInTargetCell);
    assert_eq!(failure.cause, Some(cause));
    let did = bench.phone(OTHER_PHONE, connect());
    assert!(matches!(
        did[1],
        Did::ToPhone(_, Downlink::Reject { wait: Some(1..=16) })
    ));
}

#[test]
fn a_request_that_cannot_be_understood_is_a_refusal() {
    const GUAMI: u8 = 15;
    let mut bench = connected();
    let octets = xnap::Message::from(handover_request()).encode().unwrap();
    let octets = with_unknown_element(octets, GUAMI);
    let done = bench.send(OTHER_GNB, Message::Xn(octets));
    let cause = Cause::Protocol(CauseProtocol::AbstractSyntaxErrorReject);
    let [
        Did::ToGnb(OTHER_GNB, xnap::Message::HandoverPreparationFailure(failure)),
        Did::Reported(Event::XnUndecodable { .. }),
        Did::Reported(Event::PhoneNotTaken { cause: reported }),
    ] = &done[..]
    else {
        panic!("{done:?}");
    };
    assert_eq!(failure.cause, Some(cause));
    assert_eq!(*reported, HandoverCause::Xn(cause));
}

#[test]
fn a_gnb_does_not_take_every_phone() {
    let mut other_amf = handover_request();
    other_amf.guami = "999-70-020041".parse().unwrap();
    let mut other_cell = handover_request();
    other_cell.target.cell = ngap::CellIdentity::new(GnbId::new(2, 24).unwrap(), 1).unwrap();
    let mut no_rate = handover_request();
    no_rate.context.sessions[0].ambr = None;
    let mut other_slice = handover_request();
    other_slice.context.sessions[0].slice = "9".parse().unwrap();
    let mut twice = handover_request();
    let same = twice.context.sessions[0].clone();
    twice.context.sessions.push(same);
    for (request, cause) in [
        (other_amf, CauseRadioNetwork::UnknownGuami),
        (other_cell, CauseRadioNetwork::CellNotAvailable),
        (no_rate, CauseRadioNetwork::InvalidQosCombination),
        (other_slice, CauseRadioNetwork::SliceNotSupportedByNgRan),
        (twice, CauseRadioNetwork::MultiplePduSessionIdInstances),
    ] {
        let mut bench = connected();
        assert_eq!(refused(&mut bench, request), radio(cause));
        assert_eq!(bench.gnb().known_phones(), 0);
    }
    // The number of the phone at the AMF belongs to one that is here.
    let cause = radio(CauseRadioNetwork::Unspecified);
    assert_eq!(refused(&mut with_session(), handover_request()), cause);

    let mut bench = connected();
    bench.send(AMF, Message::N2Lost);
    let cause = Cause::Protocol(CauseProtocol::MessageNotCompatibleWithReceiverState);
    assert_eq!(refused(&mut bench, handover_request()), cause);
}

#[test]
fn the_smf_hears_which_sessions_do_not_work_here() {
    let mut request = handover_request();
    let mut other = request.context.sessions[0].clone();
    other.session = session(6);
    other.uplink.address = TunnelAddress::V6("2001:db8::1".parse().unwrap());
    request.context.sessions.push(other);
    let mut bench = connected();
    let done = xn(&mut bench, OTHER_GNB, request);
    let Did::ToGnb(_, xnap::Message::HandoverRequestAcknowledge(answer)) = &done[0] else {
        panic!("{done:?}");
    };
    let refused = RefusedSession {
        session: session(6),
        cause: Some(Cause::Transport(
            ngap::CauseTransport::TransportResourceUnavailable,
        )),
    };
    assert_eq!(answer.not_admitted, Some(vec![refused]));
    let done = bench.phone(PHONE, arrive(1));
    let Did::ToAmf(ngap::Message::PathSwitchRequest(request)) = &done[1] else {
        panic!("{done:?}");
    };
    assert_eq!(request.sessions.len(), 1);
    let failed = request.failed.as_ref().unwrap();
    assert_eq!(failed[0].session, session(6));
}

/// TS 38.423 §9.2.3.2 has a cause for operation and maintenance.
#[test]
fn an_operator_can_hand_a_phone_over() {
    let mut bench = with_session();
    let command = rusty_core_gnb::Command::HandOver {
        phone: PHONE,
        to: OTHER_GNB,
        hears: true,
    };
    let done = bench.send(NodeId::new(0, 0), Message::Command(command));
    let request = request(&done, OTHER_GNB);
    assert_eq!(request.cause, Cause::Misc(CauseMisc::OmIntervention));
}

/// The AMF can ask for something that crosses the path switch, and does not know the old numbers any
/// more when the answer comes. The old gNB still has packets to send on.
#[test]
fn an_error_about_a_phone_that_has_left_ends_nothing() {
    let mut bench = sent_away();
    let cause = ngap::Cause::RadioNetwork(ngap::CauseRadioNetwork::UnknownLocalUeNgapId);
    let error = ngap::ErrorIndication {
        amf_ue_id: Some(amf_id(7)),
        ran_ue_id: Some(RanUeNgapId(0)),
        cause: Some(cause),
        diagnostics: None,
        s_tmsi: None,
    };
    let reported = Did::Reported(Event::ReportedByAmf(Some(cause)));
    assert_eq!(bench.amf(error), [reported]);
    assert_eq!(
        xn(&mut bench, OTHER_GNB, done_there(1)),
        [released(ReleaseReason::HandedOver)]
    );
}
