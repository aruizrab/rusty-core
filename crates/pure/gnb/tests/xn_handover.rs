//! Phones that go to another gNB, and phones that come from there, without the AMF (TS 38.423
//! §8.2).

#![expect(clippy::unwrap_used, reason = "a failed test may panic")]

mod common;

use core::time::Duration;

use common::{
    AMF, Bench, Did, GNB, OTHER_GNB, PHONE, THIRD_GNB, amf_id, config, connect, downlink_nas, good,
    handover_request, neighbor, session, set_up, setup_response, uplink, wanted,
    with_unknown_element,
};
use rusty_core_codec::{
    ngap::{
        self, ChainingCount, HandoverPreparationFailure as RefusedByAmf,
        InitialContextSetupRequest, KGnb, ListedSession, PathNotSwitchedTransfer,
        PathSwitchRequest, PathSwitchRequestAcknowledge, PathSwitchRequestFailure,
        PathSwitchTransfer, PathSwitchedTransfer, PlmnSupport, RanUeNgapId, SecurityContext,
        SessionItem, SetupFailureTransfer, SupportedTa, Transfer, Tunnel, TunnelAddress,
        UeContextReleaseRequest, UeSecurityCapabilities, UserLocation,
    },
    rrc,
    session::{Ambr, BitRate},
    xnap::{
        self, AdmittedSession, AmfRegion, Cause, CauseProtocol, CauseRadioNetwork, HandoverCancel,
        HandoverPreparationFailure, HandoverRequest, HandoverRequestAcknowledge, RefusedSession,
        Sender, TrackingAreas, UeContextRelease, UeXnapId, XnSetupRequest, XnSetupResponse,
    },
};
use rusty_core_crypto::{TargetCell, key};
use rusty_core_gnb::{
    Cell, Config, Downlink, Event, Gnb, HandoverCause, HandoverPath, Message, Neighbor,
    ReleaseReason, Uplink,
};
use rusty_core_node::{NodeId, Time};
use rusty_core_sim::Sim;
use rusty_core_types::{GnbId, Qfi, Tai, Teid};

const HERE: RanUeNgapId = RanUeNgapId(0);
const BETTER: Uplink = Uplink::HearsBetter(OTHER_GNB);
/// The number that the other gNB gives the phone.
const THERE: UeXnapId = UeXnapId(40);
const FIRST_KEY: [u8; 32] = [0xAB; 32];
const NEXT_HOP: [u8; 32] = [0xCD; 32];
const CAPABILITIES: UeSecurityCapabilities = UeSecurityCapabilities {
    nr_encryption: 0xC000,
    nr_integrity: 0xC000,
    eutra_encryption: 0,
    eutra_integrity: 0,
};

fn after(seconds: u64) -> Time {
    Time::ZERO.after(Duration::from_secs(seconds))
}

const fn radio(cause: CauseRadioNetwork) -> Cause {
    Cause::RadioNetwork(cause)
}

/// Another gNB, the second or third in the network.
fn other(number: u16) -> Neighbor {
    Neighbor {
        id: GnbId::new(number.into(), 24).unwrap(),
        cell: Cell {
            pci: number,
            arfcn: 632_628,
        },
        has_xn: true,
        ..neighbor()
    }
}

/// This gNB is connected to two others and to the AMF.
fn connected() -> Bench {
    connected_with(None)
}

fn connected_with(inactivity_timer: Option<Duration>) -> Bench {
    let mut bench = not_connected(inactivity_timer);
    for node in [OTHER_GNB, THIRD_GNB] {
        connect_over_xn(&mut bench, node);
    }
    bench
}

/// The other gNBs have not answered yet.
fn not_connected(inactivity_timer: Option<Duration>) -> Bench {
    let config = Config {
        neighbors: [(OTHER_GNB, other(2)), (THIRD_GNB, other(3))].into(),
        inactivity_timer,
        ..config()
    };
    let gnb = Gnb::new(config).unwrap();
    let mut sim = Sim::new(1);
    sim.insert(GNB, gnb, Time::ZERO).unwrap();
    let mut bench = Bench(sim);
    bench.run_until(Time::ZERO);
    bench.amf(setup_response());
    bench
}

fn connect_over_xn(bench: &mut Bench, node: NodeId) {
    let number = if node == OTHER_GNB { 2 } else { 3 };
    let (gnb, tracking_areas, amf_regions) = about(number);
    let response = XnSetupResponse {
        gnb,
        tracking_areas,
        diagnostics: None,
        amf_regions: Some(amf_regions),
    };
    xn(bench, node, response);
    assert!(bench.gnb().has_xn_with(node));
}

fn about(number: u32) -> (Sender, TrackingAreas, Vec<AmfRegion>) {
    let config = config();
    let gnb = Sender(ngap::GlobalGnbId {
        plmn: config.plmn,
        gnb: GnbId::new(number, 24).unwrap(),
    });
    let plmns = vec![PlmnSupport {
        plmn: config.plmn,
        slices: config.slices,
    }];
    let area = SupportedTa {
        tac: config.tracking_area,
        plmns,
    };
    let region = AmfRegion {
        plmn: config.plmn,
        region: 1,
    };
    (gnb, TrackingAreas(vec![area]), vec![region])
}

fn xn(bench: &mut Bench, from: NodeId, message: impl Into<xnap::Message>) -> Vec<Did> {
    let octets = message.into().encode().unwrap();
    bench.send(from, Message::Xn(octets))
}

/// The gNB has a phone with a key, without a session.
fn with_key(mut bench: Bench) -> Bench {
    bench.phone(PHONE, connect());
    bench.amf(downlink_nas(7, 0));
    bench.amf(InitialContextSetupRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        guami: "999-70-010041".parse().unwrap(),
        allowed_slices: config().slices,
        security_capabilities: CAPABILITIES,
        key: KGnb::from_bytes(FIRST_KEY),
        nas: None,
    });
    bench
}

fn with_session() -> Bench {
    with_session_on(connected())
}

fn with_session_on(bench: Bench) -> Bench {
    let mut bench = with_key(bench);
    bench.amf(set_up(vec![good(5)]));
    bench
}

const fn unexpected(from: NodeId) -> Did {
    Did::Reported(Event::Unexpected { from })
}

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

/// What the phone has to be told to go to the other gNB.
fn command(identity: u16) -> Transfer {
    let command = rrc::HandoverCommand {
        identity,
        chaining_count: 0.try_into().unwrap(),
        has_new_key: false,
    };
    Transfer(command.encode().to_vec())
}

fn ready(source_id: u32) -> HandoverRequestAcknowledge {
    HandoverRequestAcknowledge {
        source_id: UeXnapId(source_id),
        target_id: THERE,
        admitted: Some(vec![AdmittedSession {
            session: session(5),
            flows: vec![Qfi::new(1).unwrap()],
            failed_flows: Vec::new(),
            forwarding: None,
        }]),
        not_admitted: None,
        container: Some(command(9)),
        diagnostics: None,
    }
}

const fn done_there(source_id: u32) -> UeContextRelease {
    UeContextRelease {
        source_id: UeXnapId(source_id),
        target_id: THERE,
    }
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

/// The phone was told to go. Its try has the number 1.
fn sent_away() -> Bench {
    sent_away_from(with_session())
}

fn sent_away_from(mut bench: Bench) -> Bench {
    bench.phone(PHONE, BETTER);
    let done = xn(&mut bench, OTHER_GNB, ready(1));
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
    let cause = ngap::CauseRadioNetwork::XnHandoverTriggered;
    assert_eq!(transfer.cause, ngap::Cause::RadioNetwork(cause));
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

/// The answer of a gNB to [`handover_request`], and the identity that the phone has to show.
fn accept(bench: &mut Bench) -> u16 {
    let done = xn(bench, OTHER_GNB, handover_request());
    let [
        Did::ToGnb(OTHER_GNB, xnap::Message::HandoverRequestAcknowledge(answer)),
        report,
    ] = &done[..]
    else {
        panic!("{done:?}");
    };
    let (source_id, target_id) = (UeXnapId(9), UeXnapId(0));
    let container = answer.container.clone();
    let expected = HandoverRequestAcknowledge {
        source_id,
        target_id,
        container: container.clone(),
        ..ready(9)
    };
    assert_eq!(answer, &expected);
    assert_eq!(
        report,
        &Did::Reported(Event::PhoneExpected { ran_ue_id: HERE })
    );
    let command = rrc::HandoverCommand::decode(&container.unwrap().0).unwrap();
    assert!(!command.has_new_key);
    command.identity
}

fn switch_request() -> Did {
    let config = config();
    let transfer = PathSwitchTransfer {
        downlink: Tunnel {
            address: TunnelAddress::V4(config.n3_address),
            teid: Teid(1),
        },
        flows: vec![Qfi::new(1).unwrap()],
    };
    let request = PathSwitchRequest {
        ran_ue_id: HERE,
        amf_ue_id: amf_id(7),
        location: Some(UserLocation {
            cell_plmn: config.plmn,
            cell: handover_request().target.cell,
            tai: Tai {
                plmn: config.plmn,
                tac: config.tracking_area,
            },
            time_stamp: None,
        }),
        security_capabilities: Some(CAPABILITIES),
        sessions: vec![SessionItem {
            session: session(5),
            transfer: transfer.encode().unwrap(),
        }],
        failed: None,
    };
    Did::ToAmf(request.into())
}

fn switched() -> PathSwitchRequestAcknowledge {
    let transfer = PathSwitchedTransfer { uplink: None };
    PathSwitchRequestAcknowledge {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        security_capabilities: None,
        security_context: SecurityContext {
            chaining_count: 3.try_into().unwrap(),
            next_hop: KGnb::from_bytes(NEXT_HOP),
        },
        has_new_key: false,
        switched: Some(vec![SessionItem {
            session: session(5),
            transfer: transfer.encode().unwrap(),
        }]),
        released: None,
        allowed_slices: config().slices,
        diagnostics: None,
    }
}

/// The phone has arrived from the other gNB, and the AMF was asked.
fn arrived() -> Bench {
    arrived_at(connected())
}

fn arrived_at(mut bench: Bench) -> Bench {
    let identity = accept(&mut bench);
    bench.save_and_load();
    let (phone, session) = (PHONE, session(5));
    assert_eq!(
        bench.phone(PHONE, Uplink::Arrive(identity)),
        [
            Did::ToPhone(PHONE, Downlink::Arrived),
            switch_request(),
            Did::Reported(Event::PhoneArrived {
                phone,
                ran_ue_id: HERE
            }),
            Did::Reported(Event::SessionSetUp { phone, session }),
        ]
    );
    bench.save_and_load();
    bench
}

fn is_switched() -> [Did; 2] {
    let release = UeContextRelease {
        source_id: UeXnapId(9),
        target_id: UeXnapId(0),
    };
    [
        Did::ToGnb(OTHER_GNB, release.into()),
        Did::Reported(Event::PathSwitched { phone: PHONE }),
    ]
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
    assert_eq!(bench.run_until(after(60)), []);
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
    bench.amf(answer);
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
    bench.phone(PHONE, Uplink::Arrive(1));
    let mut answer = switched();
    answer.switched.as_mut().unwrap()[0].session = session(6);
    answer.released = Some(not_switched);
    let gone = Event::SessionReleased {
        phone: PHONE,
        session: session(5),
    };
    assert_eq!(bench.amf(answer)[0], Did::Reported(gone));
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
        bench.phone(PHONE, Uplink::Arrive(identity)),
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
    assert_eq!(bench.phone(PHONE, Uplink::Arrive(identity)).len(), 4);
}

fn request_of_amf(sessions: Vec<ngap::SessionToTakeOver>) -> ngap::HandoverRequest {
    let over_xn = handover_request();
    let container = ngap::SourceContainer {
        rrc: ngap::NasPdu(rrc::HANDOVER_PREPARATION.to_vec()),
        sessions: vec![],
        target: over_xn.target,
        history: over_xn.history.unwrap().0,
    };
    ngap::HandoverRequest {
        amf_ue_id: amf_id(7),
        handover_type: ngap::HandoverType::Within5g,
        cause: Some(ngap::Cause::RadioNetwork(
            ngap::CauseRadioNetwork::HandoverDesirableForRadioReason,
        )),
        ue_ambr: over_xn.context.ambr,
        security_capabilities: CAPABILITIES,
        security_context: SecurityContext {
            chaining_count: ChainingCount::default(),
            next_hop: KGnb::from_bytes(NEXT_HOP),
        },
        has_new_key: false,
        nas: None,
        sessions,
        allowed_slices: config().slices,
        container: container.encode().unwrap(),
        guami: over_xn.guami,
    }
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
    assert_eq!(bench.phone(PHONE, Uplink::Arrive(new)).len(), 4);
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
    let done = bench.phone(PHONE, Uplink::Arrive(command.identity));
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
    assert_eq!(bench.phone(PHONE, Uplink::Arrive(identity)).len(), 4);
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
    let done = bench.phone(PHONE, Uplink::Arrive(1));
    let Did::ToAmf(ngap::Message::PathSwitchRequest(request)) = &done[1] else {
        panic!("{done:?}");
    };
    assert_eq!(request.sessions.len(), 1);
    let failed = request.failed.as_ref().unwrap();
    assert_eq!(failed[0].session, session(6));
}
