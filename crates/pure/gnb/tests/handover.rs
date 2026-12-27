//! Phones that go to another gNB, and phones that come from there (TS 38.413 §8.4).

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use core::time::Duration;

use common::{
    AMF, Bench, Did, OTHER_GNB, OTHER_PHONE, PHONE, THIRD_GNB, UPF, amf_id, config, connect,
    downlink_nas, good, neighbor, release, session, set_up, uplink, wanted, with_unknown_element,
};
use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{
        Cause, CauseProtocol, CauseRadioNetwork, CellIdentity, CellSize, ChainingCount, FlowToMove,
        GlobalCell, GlobalGnbId, HandoverAcceptedTransfer, HandoverCancel,
        HandoverCancelAcknowledge, HandoverCommand, HandoverFailure, HandoverNotify,
        HandoverPreparationFailure, HandoverRequest, HandoverRequestAcknowledge, HandoverRequired,
        HandoverRequiredTransfer, HandoverTarget, HandoverType, KGnb, ListedSession,
        Message as Ngap, ModifyRequestTransfer, NasPdu, PduSessionResourceModifyRequest,
        RanUeNgapId, SecurityContext, SessionItem, SessionToModify, SessionToMove,
        SessionToTakeOver, SetupFailureTransfer, SetupRequestTransfer, SourceContainer,
        TargetContainer, Transfer, Tunnel, TunnelAddress, UeContextReleaseCommand,
        UeContextReleaseComplete, UeContextReleaseRequest, UeNgapIds, UeSecurityCapabilities,
        UserLocation, VisitedCell,
    },
    rrc,
    session::{Ambr, BitRate},
    traffic::TunnelDatagram,
};
use rusty_core_gnb::{
    Downlink, DropReason, Event, HandoverCause, HandoverPath, Message, ReleaseReason, Uplink,
};
use rusty_core_node::Time;
use rusty_core_types::{Qfi, Tai, Teid};

const HERE: RanUeNgapId = RanUeNgapId(0);
/// The number of the element in a request.
const GUAMI: u8 = 28;
const BETTER: Uplink = Uplink::HearsBetter(OTHER_GNB);
const DONE: Cause = Cause::RadioNetwork(CauseRadioNetwork::SuccessfulHandover);

const fn failed(cause: CauseRadioNetwork) -> Cause {
    Cause::RadioNetwork(cause)
}

fn after(seconds: u64) -> Time {
    Time::ZERO.after(Duration::from_secs(seconds))
}

fn cell(gnb: u32) -> GlobalCell {
    GlobalCell {
        plmn: config().plmn,
        cell: CellIdentity::new(rusty_core_types::GnbId::new(gnb, 24).unwrap(), 1).unwrap(),
    }
}

const fn visited(cell: GlobalCell, seconds: u16) -> VisitedCell {
    VisitedCell {
        cell,
        size: CellSize::Medium,
        seconds,
    }
}

fn flows() -> Vec<FlowToMove> {
    vec![FlowToMove {
        id: Qfi::new(1).unwrap(),
        is_forwarded: false,
    }]
}

/// What the gNB asks the AMF about a phone with session 5.
fn required(history: Vec<VisitedCell>) -> Did {
    let transfer = HandoverRequiredTransfer::default().encode().unwrap();
    let container = SourceContainer {
        rrc: NasPdu(rrc::HANDOVER_PREPARATION.to_vec()),
        sessions: vec![SessionToMove {
            session: session(5),
            flows: flows(),
        }],
        target: cell(2),
        history,
    };
    let to = neighbor();
    let message = HandoverRequired {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        handover_type: HandoverType::Within5g,
        cause: Some(failed(CauseRadioNetwork::HandoverDesirableForRadioReason)),
        target: HandoverTarget {
            gnb: GlobalGnbId {
                plmn: to.plmn,
                gnb: to.id,
            },
            tai: Tai {
                plmn: to.plmn,
                tac: to.tracking_area,
            },
        },
        has_direct_path: false,
        sessions: vec![SessionItem {
            session: session(5),
            transfer,
        }],
        container: container.encode().unwrap(),
    };
    Did::ToAmf(message.into())
}

/// What the other gNB sends to the phone.
fn target_container(identity: u16) -> Transfer {
    let command = rrc::HandoverCommand {
        identity,
        chaining_count: ChainingCount::try_from(3).unwrap(),
        has_new_key: false,
    };
    let container = TargetContainer {
        rrc: NasPdu(command.encode().to_vec()),
    };
    container.encode().unwrap()
}

fn command(container: Transfer) -> HandoverCommand {
    HandoverCommand {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        handover_type: HandoverType::Within5g,
        moving: None,
        released: None,
        container,
        diagnostics: None,
    }
}

fn cancel(cause: Cause) -> Did {
    let message = HandoverCancel {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        cause: Some(cause),
    };
    Did::ToAmf(message.into())
}

fn stays(cause: Cause) -> Did {
    let cause = Some(HandoverCause::N2(cause));
    let phone = PHONE;
    Did::Reported(Event::HandoverFailed { phone, cause })
}

fn requested() -> Did {
    let (phone, to) = (PHONE, OTHER_GNB);
    Did::Reported(Event::HandoverRequested {
        phone,
        to,
        path: HandoverPath::N2,
    })
}

const fn unexpected(from: rusty_core_node::NodeId) -> Did {
    Did::Reported(Event::Unexpected { from })
}

/// A packet for the phone in this tunnel.
fn packet(tunnel: u32) -> Message {
    let container = gtpu::Downlink::new(Qfi::new(1).unwrap());
    let packet = Packet {
        teid: Teid(tunnel),
        sequence: None,
        container: Some(PduSessionContainer::Downlink(container)),
        message: gtpu::Message::Data(&[0x45, 0, 0, 1]),
    };
    Message::N3(TunnelDatagram::new(packet.encode().unwrap()))
}

fn release_command(amf: u64, cause: Cause) -> UeContextReleaseCommand {
    UeContextReleaseCommand {
        ue_ids: UeNgapIds::Pair {
            amf: amf_id(amf),
            ran: HERE,
        },
        cause: Some(cause),
    }
}

fn released(amf: u64) -> Did {
    let message = UeContextReleaseComplete {
        amf_ue_id: amf_id(amf),
        ran_ue_id: HERE,
        location: Some(location()),
        sessions: Some(vec![ListedSession(session(5))]),
        diagnostics: None,
    };
    Did::ToAmf(message.into())
}

fn location() -> UserLocation {
    let config = config();
    UserLocation {
        cell_plmn: config.plmn,
        cell: cell(1).cell,
        tai: Tai {
            plmn: config.plmn,
            tac: config.tracking_area,
        },
        time_stamp: None,
    }
}

/// A gNB with a phone that has session 5.
fn with_session() -> Bench {
    let mut bench = Bench::with_phone(7);
    bench.amf(set_up(vec![good(5)]));
    bench
}

/// The phone was told to go.
fn sent_away() -> Bench {
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let done = bench.amf(command(target_container(9)));
    let (phone, to, identity) = (PHONE, OTHER_GNB, 9);
    assert_eq!(
        done,
        [
            Did::ToPhone(PHONE, Downlink::HandOver { to, identity }),
            Did::Reported(Event::PhoneSentAway { phone, to }),
        ]
    );
    bench
}

#[test]
fn a_phone_that_hears_another_gnb_better_goes_there() {
    let mut bench = with_session();
    bench.run_until(after(20));
    assert_eq!(
        bench.phone(PHONE, BETTER),
        [required(vec![visited(cell(1), 20)]), requested()]
    );
    // It says so again and again.
    assert_eq!(bench.phone(PHONE, BETTER), []);
    bench.save_and_load();
    bench.amf(command(target_container(9)));

    // Packets that come too late are lost, and the gNB does not say that the tunnel is gone.
    assert_eq!(
        bench.send(UPF, packet(1)),
        [Did::Reported(Event::PacketDropped(DropReason::BetweenGnbs))]
    );
    let lost: Vec<_> = bench.gnb().lost_between_gnbs().collect();
    assert_eq!(lost.len(), 1);
    assert_eq!((lost[0].0, lost[0].1.packets), (PHONE, 1));
    // The phone hears nothing more.
    let reason = ReleaseReason::Command(Some(DONE));
    assert_eq!(
        bench.amf(release_command(7, DONE)),
        [
            Did::Reported(Event::PhoneReleased {
                phone: PHONE,
                ran_ue_id: HERE,
                reason
            }),
            released(7),
        ]
    );
    assert_eq!(bench.gnb().known_phones(), 0);
    assert_eq!(bench.run_until(after(100)), []);
}

#[test]
fn a_phone_stays_if_the_gnb_cannot_name_a_session_or_the_other_gnb() {
    let mut bench = Bench::with_phone(7);
    assert_eq!(bench.phone(PHONE, BETTER), []);
    bench.amf(set_up(vec![good(5)]));
    assert_eq!(bench.phone(PHONE, Uplink::HearsBetter(AMF)), []);
    // It believes that it is connected here.
    let nothing = Did::ToPhone(OTHER_PHONE, Downlink::NoConnection);
    assert_eq!(
        bench.phone(OTHER_PHONE, BETTER),
        [nothing, unexpected(OTHER_PHONE)]
    );
}

#[test]
fn a_phone_stays_if_the_core_refuses() {
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let cause = failed(CauseRadioNetwork::HoTargetNotAllowed);
    let refusal = HandoverPreparationFailure {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        cause: Some(cause),
        diagnostics: None,
    };
    assert_eq!(bench.amf(refusal), [stays(cause)]);
    // It says so again at each measurement, but the gNB waits for a moment.
    assert_eq!(bench.phone(PHONE, BETTER), []);
    assert_eq!(bench.run_until(after(60)), []);
    assert_eq!(
        bench.phone(PHONE, BETTER),
        [required(vec![visited(cell(1), 60)]), requested()]
    );
}

/// It waits twice as long each time, but not longer than a minute.
#[test]
fn a_phone_that_cannot_go_is_asked_for_less_and_less_often() {
    let mut bench = with_session();
    let refusal = HandoverPreparationFailure {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        cause: Some(failed(CauseRadioNetwork::HoTargetNotAllowed)),
        diagnostics: None,
    };
    let mut now = 0;
    for pause in [1, 2, 4, 8, 16, 32, 60, 60] {
        assert_eq!(bench.phone(PHONE, BETTER).len(), 2);
        bench.amf(refusal.clone());
        bench.run_until(after(now + pause - 1));
        assert_eq!(bench.phone(PHONE, BETTER), [], "{pause}");
        now += pause;
        bench.save_and_load();
        bench.run_until(after(now));
    }
    // The other gNBs are not to blame.
    assert_eq!(bench.phone(PHONE, BETTER).len(), 2);
    bench.amf(refusal.clone());
    for pause in [1, 2, 4] {
        assert_eq!(bench.phone(PHONE, Uplink::HearsBetter(THIRD_GNB)).len(), 2);
        bench.amf(refusal.clone());
        // They do not make the first one wait less.
        assert_eq!(bench.phone(PHONE, BETTER), []);
        bench.run_until(after(now + pause - 1));
        assert_eq!(bench.phone(PHONE, Uplink::HearsBetter(THIRD_GNB)), []);
        now += pause;
        bench.run_until(after(now));
    }
    now += 60;
    bench.run_until(after(now));
    // With another session, it may work.
    assert_eq!(bench.phone(PHONE, BETTER).len(), 2);
    bench.amf(refusal.clone());
    bench.amf(set_up(vec![good(6)]));
    assert_eq!(bench.phone(PHONE, BETTER).len(), 2);
    bench.amf(refusal);
    assert_eq!(bench.phone(PHONE, BETTER), []);
    bench.run_until(after(now + 1));
    assert_eq!(bench.phone(PHONE, BETTER).len(), 2);
}

/// The AMF may have got a request twice, or late. Nothing that it prepared may stay.
#[test]
fn a_command_that_nobody_waits_for_is_cancelled() {
    let cause = failed(CauseRadioNetwork::HandoverCancelled);
    let command = || command(target_container(9));
    let mut bench = with_session();
    assert_eq!(bench.amf(command()), [unexpected(AMF), cancel(cause)]);
    let answer = HandoverCancelAcknowledge {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        diagnostics: None,
    };
    assert_eq!(bench.amf(answer.clone()), []);

    bench.phone(PHONE, BETTER);
    let refusal = HandoverPreparationFailure {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        cause: Some(cause),
        diagnostics: None,
    };
    bench.amf(refusal);
    assert_eq!(bench.amf(command()), [unexpected(AMF), cancel(cause)]);
    // It was told already.
    assert_eq!(bench.amf(command()), [unexpected(AMF)]);
    assert_eq!(bench.amf(answer), []);
    bench.run_until(after(1));
    assert_eq!(bench.phone(PHONE, BETTER).len(), 2);
}

/// The phone is gone, and nothing may stop it.
#[test]
fn a_repeated_command_changes_nothing() {
    let mut bench = sent_away();
    assert_eq!(bench.amf(command(target_container(9))), [unexpected(AMF)]);
}

/// TS 38.413 §8.4.1.3.
#[test]
fn a_phone_stays_if_the_core_takes_too_long() {
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let cause = failed(CauseRadioNetwork::TngRelocPrepExpiry);
    assert_eq!(bench.run_until(after(4)), []);
    assert_eq!(bench.run_until(after(5)), [cancel(cause), stays(cause)]);
    // Its answer comes too late, and is not one to the next request.
    assert_eq!(bench.phone(PHONE, BETTER), []);
    assert_eq!(bench.amf(command(target_container(9))), [unexpected(AMF)]);
    let refusal = HandoverPreparationFailure {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        cause: Some(cause),
        diagnostics: None,
    };
    assert_eq!(bench.amf(refusal), [unexpected(AMF)]);
    let answer = HandoverCancelAcknowledge {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        diagnostics: None,
    };
    assert_eq!(bench.amf(answer.clone()), []);
    assert_eq!(bench.amf(answer), [unexpected(AMF)]);
    assert_eq!(bench.phone(PHONE, BETTER), []);
    bench.run_until(after(6));
    assert_eq!(bench.phone(PHONE, BETTER).len(), 2);
}

/// TS 38.413 §8.4.1.2, on interactions.
#[test]
fn a_change_of_the_sessions_stops_the_preparation() {
    let cause = failed(CauseRadioNetwork::HandoverCancelled);
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    assert_eq!(
        bench.amf(set_up(vec![good(6)]))[..2],
        [cancel(cause), stays(cause)]
    );
    // Without an answer to the cancellation, it can ask again later.
    assert_eq!(bench.run_until(after(5)), []);
    bench.phone(PHONE, BETTER);
    assert_eq!(bench.amf(release(&[5]))[..2], [cancel(cause), stays(cause)]);
    assert_eq!(bench.run_until(after(60)), []);

    // TS 38.413 §8.2.3.2 says the same for a change of a session.
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let did = bench.amf(faster(5));
    assert_eq!(did[..2], [cancel(cause), stays(cause)]);
    assert!(matches!(
        did[2..],
        [Did::Reported(Event::SessionModified { .. }), Did::ToAmf(_)]
    ));
}

/// Session changes to a rate.
fn faster(number: u8) -> PduSessionResourceModifyRequest {
    let transfer = ModifyRequestTransfer {
        ambr: common::wanted().ambr,
        flows: vec![],
    };
    PduSessionResourceModifyRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        sessions: vec![SessionToModify {
            session: session(number),
            nas: None,
            transfer: transfer.encode().unwrap(),
        }],
    }
}

/// The core has to change it at the other gNB (TS 38.413 §8.2.3.4).
#[test]
fn a_session_does_not_change_while_its_phone_moves() {
    let mut bench = sent_away();
    let did = bench.amf(faster(5));
    let cause = failed(CauseRadioNetwork::NgIntraSystemHandoverTriggered);
    let [
        Did::Reported(Event::SessionNotModified {
            phone: PHONE,
            session: number,
            cause: reported,
        }),
        Did::ToAmf(Ngap::PduSessionResourceModifyResponse(response)),
    ] = &did[..]
    else {
        panic!("unexpected {did:?}");
    };
    assert_eq!((*number, *reported), (session(5), cause));
    assert_eq!(response.modified, None);
    assert_eq!(response.failed.as_ref().unwrap().len(), 1);
}

#[test]
fn a_phone_stays_if_the_other_gnb_sends_nonsense() {
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let cause = Cause::Protocol(CauseProtocol::SemanticError);
    let container = TargetContainer {
        rrc: NasPdu(vec![1, 2, 3]),
    };
    assert_eq!(
        bench.amf(command(container.encode().unwrap())),
        [cancel(cause), stays(cause)]
    );
}

#[test]
fn a_phone_that_arrives_nowhere_is_given_up() {
    let mut bench = sent_away();
    let request = UeContextReleaseRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        sessions: Some(vec![ListedSession(session(5))]),
        cause: Some(failed(CauseRadioNetwork::TngRelocOverallExpiry)),
    };
    assert_eq!(
        bench.run_until(after(5)),
        [
            Did::ToAmf(request.into()),
            Did::Reported(Event::PhoneReleased {
                phone: PHONE,
                ran_ue_id: HERE,
                reason: ReleaseReason::HandoverExpired
            }),
            // It may not have heard the command to go.
            Did::ToPhone(PHONE, Downlink::Release),
        ]
    );
}

/// It may still be here, because it did not get the command to go.
#[test]
fn a_phone_that_has_not_moved_learns_that_its_connection_ends() {
    let mut bench = sent_away();
    let cause = failed(CauseRadioNetwork::RadioConnectionWithUeLost);
    let done = bench.amf(release_command(7, cause));
    assert!(done.contains(&Did::ToPhone(PHONE, Downlink::Release)));
}

#[test]
fn a_phone_that_comes_back_is_not_given_up_again() {
    let mut bench = sent_away();
    bench.phone(PHONE, connect());
    bench.amf(release_command(7, DONE));
    bench.amf(downlink_nas(8, 1));
    assert_eq!(bench.run_until(after(60)), []);
    assert_eq!(bench.gnb().known_phones(), 1);
}

fn to_take_over(number: u8, transfer: &SetupRequestTransfer) -> SessionToTakeOver {
    SessionToTakeOver {
        session: session(number),
        slice: "1".parse().unwrap(),
        transfer: transfer.encode().unwrap(),
    }
}

fn request(sessions: Vec<SessionToTakeOver>) -> HandoverRequest {
    let container = SourceContainer {
        rrc: NasPdu(rrc::HANDOVER_PREPARATION.to_vec()),
        sessions: vec![],
        target: cell(1),
        history: vec![visited(cell(2), 100); 16],
    };
    let rate = BitRate::new(1_000_000).unwrap();
    HandoverRequest {
        amf_ue_id: amf_id(70),
        handover_type: HandoverType::Within5g,
        cause: Some(failed(CauseRadioNetwork::HandoverDesirableForRadioReason)),
        ue_ambr: Ambr {
            downlink: rate,
            uplink: rate,
        },
        security_capabilities: UeSecurityCapabilities {
            nr_encryption: 0,
            nr_integrity: 0x8000,
            eutra_encryption: 0,
            eutra_integrity: 0,
        },
        security_context: SecurityContext {
            chaining_count: ChainingCount::try_from(3).unwrap(),
            next_hop: KGnb::from_bytes([1; 32]),
        },
        has_new_key: false,
        nas: None,
        sessions,
        allowed_slices: config().slices,
        container: container.encode().unwrap(),
        guami: "999-70-010041".parse().unwrap(),
    }
}

/// The gNB said that a phone can come with session 5. Returns how it recognizes the phone.
fn expecting(bench: &mut Bench) -> u16 {
    let done = bench.amf(request(vec![to_take_over(5, &wanted())]));
    let accepted = HandoverAcceptedTransfer {
        downlink: Tunnel {
            address: TunnelAddress::V4([192, 0, 2, 1].into()),
            teid: Teid(1),
        },
        forwarding: None,
        flows: flows(),
        failed_flows: vec![],
    };
    let answer = HandoverRequestAcknowledge {
        amf_ue_id: amf_id(70),
        ran_ue_id: HERE,
        admitted: Some(vec![SessionItem {
            session: session(5),
            transfer: accepted.encode().unwrap(),
        }]),
        failed: None,
        container: target_container(1),
        diagnostics: None,
    };
    let ran_ue_id = HERE;
    assert_eq!(
        done,
        [
            Did::ToAmf(answer.into()),
            Did::Reported(Event::PhoneExpected { ran_ue_id })
        ]
    );
    1
}

#[test]
fn a_phone_comes_from_another_gnb() {
    let mut bench = Bench::ready();
    let identity = expecting(&mut bench);
    // The phone is not there yet.
    assert_eq!(
        bench.send(UPF, packet(1)),
        [Did::Reported(Event::PacketDropped(DropReason::BetweenGnbs))]
    );
    bench.save_and_load();
    let notify = HandoverNotify {
        amf_ue_id: amf_id(70),
        ran_ue_id: HERE,
        location: Some(location()),
    };
    let (phone, ran_ue_id) = (PHONE, HERE);
    let session = session(5);
    assert_eq!(
        bench.phone(PHONE, Uplink::Arrive(identity)),
        [
            Did::ToPhone(PHONE, Downlink::Arrived),
            Did::ToAmf(notify.into()),
            Did::Reported(Event::PhoneArrived { phone, ran_ue_id }),
            Did::Reported(Event::SessionSetUp { phone, session }),
        ]
    );
    let downlink = |did: &Did| matches!(did, Did::ToPhone(PHONE, Downlink::Data { .. }));
    assert!(bench.send(UPF, packet(1)).iter().any(downlink));
    let (_, data) = bench.gnb().data_sessions(PHONE).next().unwrap();
    assert_eq!(data.uplink, uplink());

    // It goes on to the next gNB, which learns where it was.
    bench.run_until(after(60));
    let done = bench.phone(PHONE, BETTER);
    let Did::ToAmf(Ngap::HandoverRequired(required)) = &done[0] else {
        panic!("{done:?}");
    };
    let container = SourceContainer::decode(&required.container.0).unwrap();
    let mut history = vec![visited(cell(2), 100); 16];
    history[0] = visited(cell(1), 60);
    assert_eq!(container.history, history);
}

#[test]
fn a_phone_that_arrives_twice_stays() {
    let mut bench = Bench::ready();
    let identity = expecting(&mut bench);
    bench.phone(PHONE, Uplink::Arrive(identity));
    bench.save_and_load();
    let again = bench.phone(PHONE, Uplink::Arrive(identity));
    assert_eq!(again, [unexpected(PHONE)]);
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 1);
    // Also if it is about to go on to another gNB, which can fail.
    bench.phone(PHONE, BETTER);
    bench.amf(HandoverCommand {
        amf_ue_id: amf_id(70),
        ..command(target_container(9))
    });
    let again = bench.phone(PHONE, Uplink::Arrive(identity));
    assert_eq!(again, [unexpected(PHONE)]);
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 1);
    // Also if it has connected anew since.
    bench.phone(PHONE, connect());
    let again = bench.phone(PHONE, Uplink::Arrive(identity));
    assert_eq!(again, [unexpected(PHONE)]);
}

#[test]
fn a_phone_that_was_here_before_drops_its_old_connection() {
    let mut bench = Bench::ready();
    let identity = expecting(&mut bench);
    bench.phone(PHONE, connect());
    bench.amf(downlink_nas(71, 1));
    let done = bench.phone(PHONE, Uplink::Arrive(identity));
    let old = Did::Reported(Event::PhoneReleased {
        phone: PHONE,
        ran_ue_id: RanUeNgapId(1),
        reason: ReleaseReason::Reconnected,
    });
    assert!(done.contains(&old), "{done:?}");
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 1);
}

#[test]
fn a_phone_that_nobody_expects_has_to_connect() {
    let mut bench = Bench::ready();
    let gone = [Did::ToPhone(PHONE, Downlink::Release), unexpected(PHONE)];
    assert_eq!(bench.phone(PHONE, Uplink::Arrive(1)), gone);

    // The AMF gave up the handover.
    let identity = expecting(&mut bench);
    let cancelled = failed(CauseRadioNetwork::HandoverCancelled);
    assert_eq!(bench.amf(release_command(70, cancelled)), [released(70)]);
    assert_eq!(bench.phone(PHONE, Uplink::Arrive(identity)), gone);
    assert_eq!(bench.run_until(after(60)), []);
}

#[test]
fn a_phone_that_does_not_arrive_is_given_up() {
    let mut bench = Bench::ready();
    let identity = expecting(&mut bench);
    let request = UeContextReleaseRequest {
        amf_ue_id: amf_id(70),
        ran_ue_id: HERE,
        sessions: Some(vec![ListedSession(session(5))]),
        cause: Some(failed(CauseRadioNetwork::RadioConnectionWithUeLost)),
    };
    let ran_ue_id = HERE;
    assert_eq!(
        bench.run_until(after(15)),
        [
            Did::Reported(Event::PhoneNotArrived { ran_ue_id }),
            Did::ToAmf(request.into())
        ]
    );
    assert_eq!(bench.phone(PHONE, Uplink::Arrive(identity)).len(), 2);
    bench.run_until(after(60));
    assert_eq!(bench.gnb().known_phones(), 0);
}

#[test]
fn a_phone_without_a_session_that_works_is_refused() {
    let refusal = |cause| {
        let failure = HandoverFailure {
            amf_ue_id: amf_id(70),
            cause: Some(cause),
            diagnostics: None,
        };
        [
            Did::ToAmf(failure.into()),
            Did::Reported(Event::PhoneNotTaken {
                cause: HandoverCause::N2(cause),
            }),
        ]
    };
    let none = failed(CauseRadioNetwork::HoFailureInTarget5gcNgranNodeOrTargetSystem);
    let without_limit = SetupRequestTransfer {
        ambr: None,
        ..wanted()
    };
    let mut bench = Bench::ready();
    let bad = to_take_over(5, &without_limit);
    let twice = to_take_over(6, &wanted());
    let sessions = vec![bad.clone(), twice.clone(), twice];
    assert_eq!(bench.amf(request(sessions)), refusal(none));
    assert_eq!(bench.gnb().known_phones(), 0);

    // One that works is enough, and the SMF learns about the other one.
    let done = bench.amf(request(vec![bad, to_take_over(7, &wanted())]));
    let Did::ToAmf(Ngap::HandoverRequestAcknowledge(answer)) = &done[0] else {
        panic!("{done:?}");
    };
    let why = SetupFailureTransfer {
        cause: failed(CauseRadioNetwork::InvalidQosCombination),
        diagnostics: None,
    };
    let item = SessionItem {
        session: session(5),
        transfer: why.encode().unwrap(),
    };
    assert_eq!(answer.failed, Some(vec![item]));

    // The AMF uses a number twice.
    let taken = failed(CauseRadioNetwork::InconsistentRemoteUeNgapId);
    let again = vec![to_take_over(5, &wanted())];
    assert_eq!(bench.amf(request(again.clone())), refusal(taken));

    // It has not accepted the gNB.
    let state = CauseProtocol::MessageNotCompatibleWithReceiverState;
    let mut bench = Bench::new();
    bench.run_until(Time::ZERO);
    assert_eq!(bench.amf(request(again)), refusal(Cause::Protocol(state)));
}

#[test]
fn a_reset_ends_handovers() {
    let mut bench = sent_away();
    bench.send(AMF, Message::N2Lost);
    assert_eq!(bench.gnb().known_phones(), 0);
    let nothing = |did: &Did| !matches!(did, Did::ToPhone(..));
    assert!(bench.run_until(after(60)).iter().all(nothing));
}

#[test]
fn a_request_that_cannot_be_understood_is_a_refusal() {
    let mut bench = Bench::ready();
    let octets = Ngap::from(request(vec![to_take_over(5, &wanted())]));
    let octets = with_unknown_element(octets.encode().unwrap(), GUAMI);
    let done = bench.send(AMF, Message::N2(octets));
    let cause = Cause::Protocol(CauseProtocol::AbstractSyntaxErrorReject);
    let [
        Did::ToAmf(Ngap::HandoverFailure(failure)),
        Did::Reported(Event::Undecodable(_)),
        Did::Reported(Event::PhoneNotTaken { cause: reported }),
    ] = &done[..]
    else {
        panic!("{done:?}");
    };
    assert_eq!(failure.cause, Some(cause));
    assert_eq!(*reported, HandoverCause::N2(cause));
}

/// Each one needs an identity of 16 bits.
#[test]
fn only_so_many_phones_can_be_on_their_way() {
    let mut bench = Bench::ready();
    let mut request = request(vec![to_take_over(5, &wanted())]);
    for number in 1..=65_536 {
        request.amf_ue_id = amf_id(number);
        let done = bench.amf(request.clone());
        assert!(matches!(
            done[0],
            Did::ToAmf(Ngap::HandoverRequestAcknowledge(_))
        ));
    }
    request.amf_ue_id = amf_id(65_537);
    let cause = failed(CauseRadioNetwork::NoRadioResourcesAvailableInTargetCell);
    let failure = HandoverFailure {
        amf_ue_id: request.amf_ue_id,
        cause: Some(cause),
        diagnostics: None,
    };
    let refusal = [
        Did::ToAmf(failure.into()),
        Did::Reported(Event::PhoneNotTaken {
            cause: HandoverCause::N2(cause),
        }),
    ];
    assert_eq!(bench.amf(request.clone()), refusal);

    // The first one arrives, which leaves room for another.
    bench.phone(PHONE, Uplink::Arrive(1));
    assert_ne!(bench.amf(request), refusal);
}
