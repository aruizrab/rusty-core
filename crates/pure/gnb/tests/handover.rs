//! Phones that go to another gNB, and phones that come from there (TS 38.413 §8.4).

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use core::time::Duration;

use common::{
    AMF, Bench, Did, GNB, OTHER_GNB, OTHER_PHONE, PHONE, THIRD_GNB, UPF, amf_id, arrive_with,
    config, connect, downlink_nas, good, neighbor, release, session, set_up, setup_response,
    uplink, wanted, with_unknown_element,
    xn::{connected, guest_request, guest_session, radio, xn},
};
use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{
        Cause, CauseMisc, CauseProtocol, CauseRadioNetwork, CellIdentity, CellSize, ChainingCount,
        FlowToMove, GlobalCell, GlobalGnbId, HandoverAcceptedTransfer, HandoverCancel,
        HandoverCancelAcknowledge, HandoverCommand, HandoverCommandTransfer, HandoverFailure,
        HandoverNotify, HandoverPreparationFailure, HandoverRequest, HandoverRequestAcknowledge,
        HandoverRequired, HandoverRequiredTransfer, HandoverTarget, HandoverType, KGnb,
        ListedSession, Message as Ngap, ModifyRequestTransfer, NasPdu,
        PduSessionResourceModifyRequest, RanUeNgapId, SecurityContext, SessionItem,
        SessionToModify, SessionToMove, SessionToTakeOver, SetupFailureTransfer,
        SetupRequestTransfer, SourceContainer, TargetContainer, Transfer, Tunnel, TunnelAddress,
        UeContextReleaseCommand, UeContextReleaseComplete, UeContextReleaseRequest, UeNgapIds,
        UeSecurityCapabilities, UserLocation, VisitedCell,
    },
    rrc,
    session::{Ambr, BitRate},
    traffic::TunnelDatagram,
    xnap,
};
use rusty_core_crypto::{TargetCell, key};
use rusty_core_gnb::{
    Cell, Command, Config, Downlink, DropReason, Event, Gnb, HandoverCause, HandoverPath, Message,
    ReleaseReason, Uplink, WhyNoHandover,
};
use rusty_core_node::{NodeId, Time};
use rusty_core_sim::Sim;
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
        is_forwarded: true,
    }]
}

fn not_forwarded() -> Vec<FlowToMove> {
    vec![FlowToMove {
        is_forwarded: false,
        ..flows()[0]
    }]
}

/// What the gNB asks the AMF about a phone with session 5.
fn required(history: Vec<VisitedCell>) -> Did {
    let transfer = HandoverRequiredTransfer::default().encode().unwrap();
    let container = SourceContainer {
        rrc: NasPdu(rrc::handover_preparation(true).to_vec()),
        sessions: vec![SessionToMove {
            session: session(5),
            flows: flows(),
            bearers: vec![],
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

/// What the AMF gives this gNB for the key of a phone.
const NEXT_HOP: [u8; 32] = [1; 32];

/// What the other gNB sends to the phone.
fn for_phone(identity: u16) -> rrc::HandoverCommand {
    rrc::HandoverCommand {
        identity,
        chaining_count: ChainingCount::try_from(3).unwrap(),
        has_new_key: false,
    }
}

/// The phone comes with the key that the AMF meant (TS 33.501 §6.9.2.3.3).
fn arrive(identity: u16) -> Uplink {
    arrive_from(identity, NEXT_HOP, 1)
}

/// The phone comes with the key from another next hop, or for the cell with this number.
fn arrive_from(identity: u16, next_hop: [u8; 32], pci: u16) -> Uplink {
    let cell = TargetCell::new(pci, 632_628).unwrap();
    let key = key::NextHop::from_bytes(next_hop).for_target(cell);
    arrive_with(identity, &key)
}

fn target_container(identity: u16) -> Transfer {
    let container = TargetContainer {
        rrc: NasPdu(for_phone(identity).encode().to_vec()),
    };
    container.encode().unwrap()
}

fn command(container: Transfer) -> HandoverCommand {
    HandoverCommand {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        handover_type: HandoverType::Within5g,
        moving: Some(vec![SessionItem {
            session: session(5),
            transfer: HandoverCommandTransfer::default().encode().unwrap(),
        }]),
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
    let (phone, to) = (PHONE, OTHER_GNB);
    assert_eq!(
        done,
        [
            Did::ToPhone(
                PHONE,
                Downlink::HandOver {
                    to,
                    command: for_phone(9),
                    without: vec![]
                }
            ),
            Did::Reported(Event::PhoneSentAway { phone, to }),
        ]
    );
    bench
}

/// The phone learns which of its sessions have no user plane at the new gNB (§8.4.1.2).
#[test]
fn a_session_can_stay_behind() {
    for moving in [&[5][..], &[]] {
        let mut bench = with_session();
        bench.amf(set_up(vec![good(6)]));
        bench.phone(PHONE, BETTER);
        let mut command = command(target_container(9));
        if moving.is_empty() {
            command.moving = None;
        }
        let without = if moving.is_empty() {
            vec![session(5), session(6)]
        } else {
            vec![session(6)]
        };
        let downlink = Downlink::HandOver {
            to: OTHER_GNB,
            command: for_phone(9),
            without,
        };
        assert_eq!(bench.amf(command)[0], Did::ToPhone(PHONE, downlink));
    }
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
    let after_restart = common::xn::restarted(&bench);
    assert!(after_restart.gnb().lost_between_gnbs().eq(lost));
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
    // With another session, it may work, but not with a changed one.
    assert_eq!(bench.phone(PHONE, BETTER).len(), 2);
    bench.amf(refusal.clone());
    let changed = Event::SessionModified {
        phone: PHONE,
        session: session(5),
    };
    assert_eq!(bench.amf(faster(5))[0], Did::Reported(changed));
    assert_eq!(bench.phone(PHONE, BETTER), []);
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
}

/// The UPF lost the session. A phone that has not left yet stays, and one that has left has the
/// session at the new gNB, which finds out by itself.
#[test]
fn a_session_that_the_upf_lost_does_not_move() {
    let teid = common::uplink().teid;
    let lost = Did::Reported(Event::TunnelLost(teid));
    let cause = failed(CauseRadioNetwork::HandoverCancelled);
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let did = bench.send(UPF, no_such_tunnel(teid));
    assert_eq!(did[..3], [lost, cancel(cause), stays(cause)]);
    assert!(matches!(
        did.last(),
        Some(Did::ToAmf(Ngap::PduSessionResourceNotify(_)))
    ));

    let mut bench = sent_away();
    let lost = Did::Reported(Event::TunnelLost(teid));
    assert_eq!(bench.send(UPF, no_such_tunnel(teid)), [lost]);
}

/// Session changes to a rate.
fn faster(number: u8) -> PduSessionResourceModifyRequest {
    let transfer = ModifyRequestTransfer {
        ambr: common::wanted().ambr,
        flows: vec![],
        released: vec![],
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

/// The core has to change it at the other gNB (TS 38.413 §8.2.3.2, on interactions), also if the
/// phone only gets ready to go (§8.4.1.2, option 2).
#[test]
fn a_session_does_not_change_while_its_phone_moves() {
    assert_not_changed(&sent_away().amf(faster(5)));

    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    assert_not_changed(&bench.amf(faster(5)));
    // The handover goes on.
    let did = bench.amf(command(target_container(9)));
    let away = Event::PhoneSentAway {
        phone: PHONE,
        to: OTHER_GNB,
    };
    assert!(did.contains(&Did::Reported(away)), "{did:?}");
}

fn assert_not_changed(did: &[Did]) {
    let cause = failed(CauseRadioNetwork::NgIntraSystemHandoverTriggered);
    let [
        Did::Reported(Event::SessionNotModified {
            phone: PHONE,
            session: number,
            cause: reported,
        }),
        Did::ToAmf(Ngap::PduSessionResourceModifyResponse(response)),
    ] = did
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
        rrc: NasPdu(rrc::handover_preparation(true).to_vec()),
        sessions: vec![],
        target: cell(1),
        history: vec![visited(cell(2), 100); 16],
    };
    let rate = BitRate::new(1_000_000).unwrap();
    HandoverRequest {
        assistance: None,
        reports: None,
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
            next_hop: KGnb::from_bytes(NEXT_HOP),
        },
        has_new_key: false,
        nas: None,
        sessions,
        allowed_slices: config().slices,
        container: container.encode().unwrap(),
        guami: "999-70-010041".parse().unwrap(),
        slice_rates: None,
    }
}

/// The gNB said that a phone can come with session 5. Returns how it recognizes the phone.
fn expecting(bench: &mut Bench) -> u16 {
    let done = bench.amf(request(vec![to_take_over(5, &wanted())]));
    let accepted = HandoverAcceptedTransfer {
        protected: None,
        downlink: Tunnel {
            address: TunnelAddress::V4([192, 0, 2, 1].into()),
            teid: Teid(1),
        },
        forwarding: None,
        flows: not_forwarded(),
        failed_flows: vec![],
        bearers: vec![],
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
        bench.phone(PHONE, arrive(identity)),
        [
            Did::ToPhone(PHONE, Downlink::Arrived),
            Did::ToAmf(notify.into()),
            Did::Reported(Event::PhoneArrived { phone, ran_ue_id }),
            Did::Reported(Event::SessionSetUp {
                protected: None,
                wanted: None,
                phone,
                session
            }),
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

/// The core can change something for a phone before that is here.
#[test]
fn a_phone_that_has_not_arrived_is_not_quiet() {
    let mut bench = common::xn::connected_with(Some(Duration::from_secs(1)));
    expecting(&mut bench);
    bench.amf(downlink_nas(70, 0));
    assert_eq!(bench.run_until(after(3)), []);
}

/// Each gNB tells the next one whether the phone can use two gNBs (TS 38.331 §11.2.2).
#[test]
fn what_a_phone_can_do_goes_with_it() {
    for can_use_two in [false, true] {
        let rrc = NasPdu(rrc::handover_preparation(can_use_two).to_vec());
        let mut request = request(vec![to_take_over(5, &wanted())]);
        let container = SourceContainer::decode(&request.container.0).unwrap();
        let container = SourceContainer {
            rrc: rrc.clone(),
            ..container
        };
        request.container = container.encode().unwrap();
        let mut bench = Bench::ready();
        bench.amf(request);
        bench.phone(PHONE, arrive(1));
        bench.save_and_load();
        let done = bench.phone(PHONE, BETTER);
        let Did::ToAmf(Ngap::HandoverRequired(required)) = &done[0] else {
            panic!("{done:?}");
        };
        let container = SourceContainer::decode(&required.container.0).unwrap();
        assert_eq!(container.rrc, rrc);
    }
}

/// Also if the AMF gave the gNB a wrong next hop, so that the right phone has another key.
#[test]
fn a_phone_without_the_key_does_not_get_the_connection() {
    let mut bench = Bench::ready();
    let identity = expecting(&mut bench);
    let wrong_hop = arrive_from(identity, [2; 32], 1);
    let wrong_cell = arrive_from(identity, NEXT_HOP, 2);
    let refused = || Did::Reported(Event::ArrivalRefused { phone: OTHER_PHONE });
    let wrongs = [
        (wrong_hop.clone(), refused()),
        (wrong_cell, refused()),
        (arrive(identity + 1), unexpected(OTHER_PHONE)),
    ];
    for (wrong, reported) in wrongs {
        assert_eq!(
            bench.phone(OTHER_PHONE, wrong),
            [Did::ToPhone(OTHER_PHONE, Downlink::Release), reported]
        );
    }
    bench.save_and_load();
    // One that has a connection keeps it.
    bench.phone(OTHER_PHONE, connect());
    bench.amf(downlink_nas(71, 1));
    assert_eq!(bench.phone(OTHER_PHONE, wrong_hop), [refused()]);
    assert_eq!(bench.gnb().known_phones(), 2);
    // The right one can still come.
    assert_eq!(bench.phone(PHONE, arrive(identity)).len(), 4);
}

/// It cannot make a key.
#[test]
fn a_gnb_with_an_impossible_cell_takes_no_phone() {
    let cell = Cell {
        pci: 1008,
        ..config().cell
    };
    let gnb = Gnb::new(Config { cell, ..config() }).unwrap();
    let mut sim = Sim::new(1);
    sim.insert(GNB, gnb, Time::ZERO).unwrap();
    let mut bench = Bench(sim);
    bench.run_until(Time::ZERO);
    bench.amf(setup_response());
    let done = bench.amf(request(vec![to_take_over(5, &wanted())]));
    let cause = failed(CauseRadioNetwork::HoFailureInTarget5gcNgranNodeOrTargetSystem);
    let cause = HandoverCause::N2(cause);
    assert_eq!(done[1], Did::Reported(Event::PhoneNotTaken { cause }));
}

#[test]
fn a_phone_that_arrives_twice_stays() {
    let mut bench = Bench::ready();
    let identity = expecting(&mut bench);
    bench.phone(PHONE, arrive(identity));
    bench.save_and_load();
    let again = bench.phone(PHONE, arrive(identity));
    assert_eq!(again, [unexpected(PHONE)]);
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 1);
    // Also if it is about to go on to another gNB, which can fail.
    bench.phone(PHONE, BETTER);
    bench.amf(HandoverCommand {
        amf_ue_id: amf_id(70),
        ..command(target_container(9))
    });
    let again = bench.phone(PHONE, arrive(identity));
    assert_eq!(again, [unexpected(PHONE)]);
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 1);
    // Also if it has connected anew since.
    bench.phone(PHONE, connect());
    let again = bench.phone(PHONE, arrive(identity));
    assert_eq!(again, [unexpected(PHONE)]);
}

#[test]
fn a_phone_that_was_here_before_drops_its_old_connection() {
    let mut bench = Bench::ready();
    let identity = expecting(&mut bench);
    bench.phone(PHONE, connect());
    bench.amf(downlink_nas(71, 1));
    let done = bench.phone(PHONE, arrive(identity));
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
    assert_eq!(bench.phone(PHONE, arrive(1)), gone);

    // The AMF gave up the handover.
    let identity = expecting(&mut bench);
    let cancelled = failed(CauseRadioNetwork::HandoverCancelled);
    assert_eq!(bench.amf(release_command(70, cancelled)), [released(70)]);
    assert_eq!(bench.phone(PHONE, arrive(identity)), gone);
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
    assert_eq!(bench.phone(PHONE, arrive(identity)).len(), 2);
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
    let without_limit = SetupRequestTransfer {
        ambr: None,
        ..wanted()
    };
    let mut bench = Bench::ready();
    let bad = to_take_over(5, &without_limit);
    let twice = to_take_over(6, &wanted());
    let sessions = vec![bad.clone(), twice.clone(), twice];
    // It says why the first one does not.
    let why = failed(CauseRadioNetwork::InvalidQosCombination);
    assert_eq!(bench.amf(request(sessions)), refusal(why));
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

#[test]
fn a_gnb_that_is_being_switched_off_takes_no_phone() {
    let mut bench = Bench::with_phone(7);
    bench.send(NodeId::new(0, 0), Message::Command(Command::SwitchOff));
    let cause = Cause::Misc(CauseMisc::OmIntervention);
    let failure = HandoverFailure {
        amf_ue_id: amf_id(70),
        cause: Some(cause),
        diagnostics: None,
    };
    assert_eq!(
        bench.amf(request(vec![to_take_over(5, &wanted())])),
        [
            Did::ToAmf(failure.into()),
            Did::Reported(Event::PhoneNotTaken {
                cause: HandoverCause::N2(cause)
            }),
        ]
    );
    assert_eq!(bench.gnb().known_phones(), 1);
}

#[test]
fn a_full_gnb_takes_no_phone() {
    let mut bench = Bench::ready();
    let gnb = bench.0.node_mut(GNB).unwrap();
    gnb.set_most_phones(Some(0));
    let done = bench.amf(request(vec![to_take_over(5, &wanted())]));
    let cause = failed(CauseRadioNetwork::NoRadioResourcesAvailableInTargetCell);
    let [
        Did::Reported(Event::Full),
        Did::Reported(Event::Refused),
        Did::ToAmf(Ngap::HandoverFailure(failure)),
        Did::Reported(Event::PhoneNotTaken { .. }),
    ] = &done[..]
    else {
        panic!("{done:?}");
    };
    assert_eq!(failure.cause, Some(cause));
    assert_eq!(bench.gnb().known_phones(), 0);
}

/// Each one needs an identity of 16 bits.
#[test]
fn only_so_many_phones_can_be_on_their_way() {
    let mut bench = connected();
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
    // The same holds if this would be the second gNB of the phone.
    let done = xn(&mut bench, OTHER_GNB, guest_request(vec![guest_session(5)]));
    let gnb = OTHER_GNB;
    let cause = radio(xnap::CauseRadioNetwork::NoRadioResourcesAvailable);
    assert_eq!(
        done[1..],
        [Did::Reported(Event::GuestNotTaken { gnb, cause })]
    );

    // The first one arrives, which leaves room for another.
    bench.phone(PHONE, arrive(1));
    assert_ne!(bench.amf(request), refusal);
}

// Packets that the phone left behind go through the UPF (TS 23.502 §4.9.1.3.3, step 3b).

/// Tunnels: from the UPF at the old gNB, that of the UPF for what is forwarded, from the UPF at the
/// new gNB, and there for what is forwarded.
const FROM_UPF: Teid = Teid(1);
const TO_UPF: Teid = Teid(0x99);
const NEW: Teid = Teid(1);
const FORWARDED: Teid = Teid(2);
const NONE: [u8; 0] = [];
const UPF_ADDRESS: [u8; 4] = [192, 0, 2, 100];

fn message(teid: Teid, message: gtpu::Message<'_>) -> Message {
    let flow = gtpu::Downlink::new(Qfi::new(1).unwrap());
    let is_data = matches!(message, gtpu::Message::Data(_));
    let packet = Packet {
        teid,
        sequence: None,
        container: is_data.then_some(PduSessionContainer::Downlink(flow)),
        message,
    };
    Message::N3(TunnelDatagram::new(packet.encode().unwrap()))
}

fn data(teid: Teid, number: u8) -> Message {
    message(teid, gtpu::Message::Data(&[number]))
}

fn to_upf(message: Message) -> Did {
    let Message::N3(datagram) = message else {
        panic!("{message:?}");
    };
    Did::ToUpf(datagram)
}

/// The numbers of the packets that the phone gets.
fn received(done: &[Did]) -> Vec<u8> {
    let packets = done.iter().filter_map(|did| match did {
        Did::ToPhone(PHONE, Downlink::Data { packet, .. }) => Some(packet.octets[0]),
        _ => None,
    });
    packets.collect()
}

/// The phone was told to go, and the UPF at this address takes these flows.
fn followed(address: [u8; 4], flows: Vec<Qfi>) -> Bench {
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let transfer = HandoverCommandTransfer {
        forwarding: Some(Tunnel {
            address: TunnelAddress::V4(address.into()),
            teid: TO_UPF,
        }),
        flows,
        bearers: vec![],
    };
    let mut command = command(target_container(9));
    command.moving = Some(vec![SessionItem {
        session: session(5),
        transfer: transfer.encode().unwrap(),
    }]);
    assert_eq!(bench.amf(command).len(), 2);
    bench.save_and_load();
    bench
}

#[test]
fn packets_that_come_late_go_back_to_the_upf() {
    let one = || vec![Qfi::new(1).unwrap()];
    let mut bench = followed(UPF_ADDRESS, one());
    let done = bench.send(UPF, data(FROM_UPF, 1));
    assert_eq!(done, [to_upf(data(TO_UPF, 1))]);
    // Also after the AMF knows that the phone is there.
    bench.amf(release_command(7, DONE));
    let done = bench.send(UPF, data(FROM_UPF, 2));
    assert_eq!(done, [to_upf(data(TO_UPF, 2))]);
    let done = bench.send(UPF, message(FROM_UPF, gtpu::Message::EndMarker));
    let end = to_upf(message(TO_UPF, gtpu::Message::EndMarker));
    assert_eq!(done, [Did::Reported(Event::TunnelEnded(FROM_UPF)), end]);
    assert_eq!(bench.gnb().lost_between_gnbs().count(), 0);
    let unknown = Did::Reported(Event::PacketDropped(DropReason::UnknownTunnel));
    assert_eq!(bench.send(UPF, data(FROM_UPF, 3))[0], unknown);

    let lost = [Did::Reported(Event::PacketDropped(DropReason::BetweenGnbs))];
    for mut bench in [
        followed(UPF_ADDRESS, vec![]),
        followed([203, 0, 113, 9], one()),
    ] {
        assert_eq!(bench.send(UPF, data(FROM_UPF, 1)), lost);
    }
}

/// The UPF does not have this tunnel (TS 29.281 §7.3.1).
fn no_such_tunnel(teid: Teid) -> Message {
    let gone = Packet {
        teid: Teid(0),
        sequence: Some(0),
        container: None,
        message: gtpu::Message::ErrorIndication {
            teid,
            address: std::net::IpAddr::from(UPF_ADDRESS),
        },
    };
    Message::N3(TunnelDatagram::new(gone.encode().unwrap()))
}

/// It is not told what became of the phone, so nothing else ends.
#[test]
fn a_upf_that_has_forgotten_the_tunnel_gets_no_more() {
    let mut bench = followed(UPF_ADDRESS, vec![Qfi::new(1).unwrap()]);
    let gone = no_such_tunnel(TO_UPF);
    let lost = Did::Reported(Event::TunnelLost(TO_UPF));
    assert_eq!(bench.send(UPF, gone), [lost]);
    let lost = Did::Reported(Event::PacketDropped(DropReason::BetweenGnbs));
    assert_eq!(bench.send(UPF, data(FROM_UPF, 1)), [lost]);
}

/// A phone is about to come whose old gNB offers this. Returns what the gNB accepts.
fn offered(flows: Vec<FlowToMove>) -> (Bench, HandoverAcceptedTransfer) {
    let mut bench = Bench::ready();
    let mut request = request(vec![to_take_over(5, &wanted())]);
    let container = SourceContainer {
        sessions: vec![SessionToMove {
            session: session(5),
            flows,
            bearers: vec![],
        }],
        ..SourceContainer::decode(&request.container.0).unwrap()
    };
    request.container = container.encode().unwrap();
    let done = bench.amf(request);
    let Did::ToAmf(Ngap::HandoverRequestAcknowledge(answer)) = &done[0] else {
        panic!("{done:?}");
    };
    let transfer = &answer.admitted.as_ref().unwrap()[0].transfer;
    (
        bench,
        HandoverAcceptedTransfer::decode(&transfer.0).unwrap(),
    )
}

#[test]
fn a_new_gnb_wants_what_is_offered() {
    let (_, accepted) = offered(flows());
    let tunnel = |teid| Tunnel {
        address: TunnelAddress::V4([192, 0, 2, 1].into()),
        teid,
    };
    let expected = HandoverAcceptedTransfer {
        protected: None,
        downlink: tunnel(NEW),
        forwarding: Some(tunnel(FORWARDED)),
        flows: flows(),
        failed_flows: vec![],
        bearers: vec![],
    };
    assert_eq!(accepted, expected);
    let (_, accepted) = offered(not_forwarded());
    assert_eq!(
        (accepted.forwarding, accepted.flows),
        (None, not_forwarded())
    );
}

/// They come through the UPF, and before what the UPF itself has.
#[test]
fn packets_from_the_old_gnb_come_first() {
    let (mut bench, _) = offered(flows());
    assert_eq!(bench.send(UPF, data(FORWARDED, 1)), []);
    bench.save_and_load();
    let done = bench.phone(PHONE, arrive(1));
    assert_eq!(received(&done), [1]);
    assert_eq!(bench.send(UPF, data(NEW, 4)), []);
    assert_eq!(received(&bench.send(UPF, data(FORWARDED, 2))), [2]);
    // Nobody else sends in this tunnel.
    let Message::N3(datagram) = data(FORWARDED, 9) else {
        panic!("another interface");
    };
    assert_eq!(
        received(&bench.send(OTHER_GNB, Message::XnU(datagram))),
        NONE
    );
    let done = bench.send(UPF, message(FORWARDED, gtpu::Message::EndMarker));
    assert_eq!(received(&done), [4]);
    assert_eq!(received(&bench.send(UPF, data(NEW, 5))), [5]);
}

#[test]
fn a_phone_does_not_wait_long_for_what_the_old_gnb_has() {
    let (mut bench, _) = offered(flows());
    bench.phone(PHONE, arrive(1));
    // The AMF and the SMF have to tell the UPF first. Once it sends here, the end marker is due.
    let ended = Did::Reported(Event::TunnelNotEnded(FORWARDED));
    let (mut without, _) = offered(flows());
    without.phone(PHONE, arrive(1));
    assert_eq!(received(&without.run_until(after(2))), NONE);
    assert!(without.run_until(after(3)).contains(&ended));
    // Without a packet from the old gNB, it may have been told to send none.
    assert_eq!(bench.run_until(after(1)), []);
    bench.send(UPF, data(NEW, 1));
    let millis = |count| after(1).after(Duration::from_millis(count));
    assert_eq!(received(&bench.run_until(millis(99))), NONE);
    bench.send(UPF, data(NEW, 2));
    let done = bench.run_until(millis(100));
    assert!(done.contains(&ended));
    assert_eq!(received(&done), [1, 2]);
    // One that is late gets through, and changes nothing else.
    assert_eq!(received(&bench.send(UPF, data(FORWARDED, 3))), [3]);
    assert_eq!(received(&bench.send(UPF, data(NEW, 4))), [4]);
    assert_eq!(received(&bench.run_until(after(5))), NONE);
    assert_eq!(received(&bench.send(UPF, data(FORWARDED, 5))), [5]);
    bench.run_until(after(7));
    assert_eq!(received(&bench.send(UPF, data(FORWARDED, 6))), NONE);

    // With one, the wait is a second, no matter which of the two comes first.
    for is_before in [true, false] {
        let (mut bench, _) = offered(flows());
        bench.phone(PHONE, arrive(1));
        bench.run_until(after(1));
        if is_before {
            bench.send(UPF, data(FORWARDED, 1));
        }
        bench.send(UPF, data(NEW, 2));
        if !is_before {
            bench.send(UPF, data(FORWARDED, 1));
        }
        bench.save_and_load();
        assert_eq!(received(&bench.run_until(millis(500))), NONE);
        // More of them do not make it longer.
        bench.send(UPF, data(FORWARDED, 3));
        assert_eq!(received(&bench.run_until(millis(999))), NONE);
        assert_eq!(received(&bench.run_until(after(2))), [2]);
    }
}

/// The phone goes on before the end marker came, to a gNB that wants none of its packets.
#[test]
fn a_phone_that_goes_on_gets_what_waits_first() {
    let (mut bench, _) = offered(flows());
    bench.phone(PHONE, arrive(1));
    bench.send(UPF, data(NEW, 1));
    bench.phone(PHONE, BETTER);
    let done = bench.amf(HandoverCommand {
        amf_ue_id: amf_id(70),
        ..command(target_container(9))
    });
    assert_eq!(received(&done), [1]);
    let left = |did: &Did| matches!(did, Did::ToPhone(_, Downlink::HandOver { .. }));
    let position = done.iter().position(left);
    assert!(position > Some(0), "{done:?}");
    assert_eq!(bench.gnb().lost_between_gnbs().count(), 0);
}

fn order(bench: &mut Bench, phone: NodeId, to: NodeId) -> Vec<Did> {
    let command = Command::HandOver {
        phone,
        to,
        hears: true,
    };
    bench.send(NodeId::new(0, 0), Message::Command(command))
}

const fn not_started(to: NodeId, why: WhyNoHandover) -> Did {
    let phone = PHONE;
    Did::Reported(Event::HandoverNotStarted { phone, to, why })
}

/// The operator does not wait until the phone hears the other gNB better, or until it is time for
/// another try.
#[test]
fn an_operator_can_hand_a_phone_over() {
    let mut bench = with_session();
    let done = order(&mut bench, PHONE, OTHER_GNB);
    let [Did::ToAmf(Ngap::HandoverRequired(request)), asked] = &done[..] else {
        panic!("{done:?}");
    };
    // TS 38.413 §9.3.1.2: operation and maintenance want it.
    let cause = Cause::Misc(CauseMisc::OmIntervention);
    assert_eq!(request.cause, Some(cause));
    assert_eq!(*asked, requested());
    // What the phone hears changes nothing now, and the operator hears why.
    assert_eq!(bench.phone(PHONE, BETTER), []);
    assert_eq!(
        order(&mut bench, PHONE, OTHER_GNB),
        [not_started(OTHER_GNB, WhyNoHandover::Busy)]
    );

    bench.amf(HandoverPreparationFailure {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        cause: Some(failed(CauseRadioNetwork::HoTargetNotAllowed)),
        diagnostics: None,
    });
    assert_eq!(bench.phone(PHONE, BETTER), []);
    assert_eq!(order(&mut bench, PHONE, OTHER_GNB)[1], requested());
}

#[test]
fn an_operator_hears_why_a_phone_stays() {
    let mut bench = Bench::with_phone(7);
    for (to, why) in [
        (OTHER_GNB, WhyNoHandover::NoSession),
        (GNB, WhyNoHandover::AlreadyThere),
        (NodeId::new(9, 9), WhyNoHandover::NotNeighbor),
    ] {
        assert_eq!(order(&mut bench, PHONE, to), [not_started(to, why)]);
    }
    let [Did::Reported(Event::HandoverNotStarted { phone, why, .. })] =
        order(&mut bench, OTHER_PHONE, OTHER_GNB)[..]
    else {
        panic!("it says why");
    };
    assert_eq!((phone, why), (OTHER_PHONE, WhyNoHandover::NoConnection));

    let mut bench = with_session();
    let command = Command::HandOver {
        phone: PHONE,
        to: OTHER_GNB,
        hears: false,
    };
    assert_eq!(
        bench.send(NodeId::new(0, 0), Message::Command(command)),
        [not_started(OTHER_GNB, WhyNoHandover::NotHeard)]
    );
}
