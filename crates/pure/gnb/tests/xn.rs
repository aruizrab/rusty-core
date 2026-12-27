//! The connections between gNBs, seen from one of them (TS 38.423 §8.4.1).

#![expect(clippy::unwrap_used, reason = "a failed test may panic")]

mod common;

use core::time::Duration;

use common::{
    AMF, Bench, Did, GNB, OTHER_GNB, THIRD_GNB, amf_id, config, neighbor, session, setup_response,
    wanted,
};
use rusty_core_codec::{
    ngap::{
        CellIdentity, CellSize, Fault, GlobalCell, GlobalGnbId, KGnb, PlmnSupport,
        SetupRequestTransfer, SupportedTa, TimeToWait, Transfer, TunnelAddress,
        UeSecurityCapabilities, VisitedCell,
    },
    rrc,
    xnap::{
        self, AmfRegion, Cause, CauseMisc, CauseProtocol, CauseRadioNetwork, ErrorIndication,
        HandoverPreparationFailure, HandoverRequest, History, Sender, SessionToSetUp,
        TrackingAreas, UeContext, UeContextRelease, UeXnapId, XnSetupFailure, XnSetupRequest,
        XnSetupResponse,
    },
};
use rusty_core_gnb::{Config, Event, Gnb, Message, Neighbor};
use rusty_core_node::{HideKeys as _, NodeId, Time};
use rusty_core_sim::Sim;
use rusty_core_types::GnbId;

const UNSPECIFIED: Cause = Cause::Misc(CauseMisc::Unspecified);

fn after(millis: u64) -> Time {
    Time::ZERO.after(Duration::from_millis(millis))
}

/// The gNB has this identity, and may be connected to one neighbor.
fn started(id: u32) -> Bench {
    let config = Config {
        id: GnbId::new(id, 24).unwrap(),
        neighbors: [
            (
                OTHER_GNB,
                Neighbor {
                    has_xn: true,
                    ..neighbor()
                },
            ),
            (THIRD_GNB, neighbor()),
        ]
        .into(),
        ..config()
    };
    let mut sim = Sim::new(1);
    sim.insert(GNB, Gnb::new(config).unwrap(), Time::ZERO)
        .unwrap();
    let mut bench = Bench(sim);
    bench.run_until(Time::ZERO);
    bench
}

fn name(id: u32) -> Sender {
    Sender(GlobalGnbId {
        plmn: config().plmn,
        gnb: GnbId::new(id, 24).unwrap(),
    })
}

fn areas(area: &str) -> TrackingAreas {
    let config = Config {
        tracking_area: area.parse().unwrap(),
        ..config()
    };
    let plmns = vec![PlmnSupport {
        plmn: config.plmn,
        slices: config.slices,
    }];
    TrackingAreas(vec![SupportedTa {
        tac: config.tracking_area,
        plmns,
    }])
}

fn regions() -> Vec<AmfRegion> {
    vec![AmfRegion {
        plmn: config().plmn,
        region: 1,
    }]
}

fn request(id: u32, area: &str) -> xnap::Message {
    XnSetupRequest {
        gnb: name(id),
        tracking_areas: areas(area),
        amf_regions: regions(),
    }
    .into()
}

fn response(id: u32, area: &str) -> xnap::Message {
    XnSetupResponse {
        gnb: name(id),
        tracking_areas: areas(area),
        diagnostics: None,
        amf_regions: Some(regions()),
    }
    .into()
}

fn failure(time_to_wait: Option<TimeToWait>) -> xnap::Message {
    XnSetupFailure {
        cause: Some(UNSPECIFIED),
        time_to_wait,
        diagnostics: None,
    }
    .into()
}

fn send(bench: &mut Bench, from: NodeId, message: &xnap::Message) -> Vec<Did> {
    bench.send(from, Message::Xn(message.encode().unwrap()))
}

fn asked() -> Did {
    Did::ToGnb(OTHER_GNB, request(1, "000001"))
}

fn is_up() -> Did {
    Did::Reported(Event::XnSetUp { gnb: OTHER_GNB })
}

fn unexpected(from: NodeId) -> Did {
    Did::Reported(Event::Unexpected { from })
}

fn handover_request() -> HandoverRequest {
    let SetupRequestTransfer {
        ambr,
        uplink,
        session_type,
        flows,
    } = wanted();
    let algorithms = 0xC000;
    HandoverRequest {
        source_id: UeXnapId(9),
        cause: Cause::RadioNetwork(CauseRadioNetwork::HandoverDesirableForRadioReasons),
        target: GlobalCell {
            plmn: config().plmn,
            cell: CellIdentity::new(config().id, 1).unwrap(),
        },
        guami: "999-70-010041".parse().unwrap(),
        context: UeContext {
            amf_ue_id: amf_id(7),
            amf_address: TunnelAddress::V4([192, 0, 2, 3].into()),
            security_capabilities: UeSecurityCapabilities {
                nr_encryption: algorithms,
                nr_integrity: algorithms,
                eutra_encryption: 0,
                eutra_integrity: 0,
            },
            key: KGnb::from_bytes([0xAB; 32]),
            chaining_count: 0.try_into().unwrap(),
            ambr: ambr.unwrap(),
            sessions: vec![SessionToSetUp {
                session: session(5),
                slice: config().slices[0],
                ambr,
                uplink,
                session_type,
                flows,
            }],
            rrc: Transfer(rrc::HANDOVER_PREPARATION.to_vec()),
        },
        history: Some(History(vec![VisitedCell {
            cell: GlobalCell {
                plmn: config().plmn,
                cell: CellIdentity::new(config().id, 1).unwrap(),
            },
            size: CellSize::Large,
            seconds: 10,
        }])),
    }
}

#[test]
fn a_gnb_asks_its_neighbor_once_the_amf_accepts_it() {
    let mut bench = started(1);
    let done = bench.amf(setup_response());
    assert_eq!(done[1..], [asked()]);
    assert!(!bench.gnb().has_xn_with(OTHER_GNB));
    bench.save_and_load();
    assert_eq!(
        send(&mut bench, OTHER_GNB, &response(2, "000002")),
        [is_up()]
    );
    assert!(bench.gnb().has_xn_with(OTHER_GNB));
    assert_eq!(bench.run_until(after(60_000)), []);
    // The same answer again.
    let again = send(&mut bench, OTHER_GNB, &response(2, "000002"));
    assert_eq!(again, [unexpected(OTHER_GNB)]);
}

#[test]
fn it_asks_again_without_an_answer() {
    let mut bench = started(1);
    bench.amf(setup_response());
    let not_answered = || Did::Reported(Event::XnNotAnswered { gnb: OTHER_GNB });
    assert_eq!(bench.run_until(after(4_999)), []);
    assert_eq!(bench.run_until(after(5_000)), [not_answered(), asked()]);
    bench.save_and_load();
    assert_eq!(bench.run_until(after(10_000)), [not_answered(), asked()]);
    assert_eq!(
        send(&mut bench, OTHER_GNB, &response(2, "000002")),
        [is_up()]
    );
    assert_eq!(bench.run_until(after(60_000)), []);
}

#[test]
fn the_gnb_with_the_higher_identity_lets_the_other_one_ask_first() {
    let answer = || Did::ToGnb(OTHER_GNB, response(3, "000001"));
    let mut bench = started(3);
    assert_eq!(bench.amf(setup_response()).len(), 1);
    assert_eq!(bench.run_until(after(999)), []);
    let done = send(&mut bench, OTHER_GNB, &request(2, "000002"));
    assert_eq!(done, [answer(), is_up()]);
    assert_eq!(bench.run_until(after(60_000)), []);
    // The other gNB has started anew.
    let done = send(&mut bench, OTHER_GNB, &request(2, "000002"));
    assert_eq!(done, [answer(), is_up()]);

    // The other one does not ask.
    let mut bench = started(3);
    bench.amf(setup_response());
    let asked = Did::ToGnb(OTHER_GNB, request(3, "000001"));
    assert_eq!(bench.run_until(after(1_000)), [asked]);
}

#[test]
fn both_can_ask_at_the_same_time() {
    let mut bench = started(1);
    bench.amf(setup_response());
    let done = send(&mut bench, OTHER_GNB, &request(2, "000002"));
    let answer = Did::ToGnb(OTHER_GNB, response(1, "000001"));
    assert_eq!(done, [answer, is_up()]);
    assert_eq!(send(&mut bench, OTHER_GNB, &response(2, "000002")), []);
    assert_eq!(bench.run_until(after(60_000)), []);

    // The answer got lost, but the connection is there.
    let mut bench = started(1);
    bench.amf(setup_response());
    send(&mut bench, OTHER_GNB, &request(2, "000002"));
    assert_eq!(bench.run_until(after(60_000)), []);
}

/// The answer has to say to which groups of AMFs the gNB belongs.
#[test]
fn a_gnb_without_an_amf_wants_to_be_asked_later() {
    let mut bench = started(1);
    let done = send(&mut bench, OTHER_GNB, &request(2, "000002"));
    let cause = Cause::Protocol(CauseProtocol::MessageNotCompatibleWithReceiverState);
    let failure = XnSetupFailure {
        cause: Some(cause),
        time_to_wait: Some(TimeToWait::Seconds10),
        diagnostics: None,
    };
    let refused = Event::XnNotSetUp {
        gnb: OTHER_GNB,
        cause,
    };
    assert_eq!(
        done,
        [
            Did::ToGnb(OTHER_GNB, failure.into()),
            Did::Reported(refused)
        ]
    );
    // It does not have to be, because it asks by itself.
    assert_eq!(bench.amf(setup_response())[1..], [asked()]);
}

/// TS 38.423 §8.4.1.4: both have asked, and one of them does not want the connection.
#[test]
fn one_refusal_is_enough_if_both_ask() {
    let mut bench = started(1);
    bench.amf(setup_response());
    send(&mut bench, OTHER_GNB, &request(2, "000002"));
    let done = send(&mut bench, OTHER_GNB, &failure(None));
    let refused = Event::XnRefused {
        gnb: OTHER_GNB,
        cause: Some(UNSPECIFIED),
        retry_after: Duration::from_secs(60),
    };
    assert_eq!(done, [Did::Reported(refused)]);
    assert_eq!(bench.gnb().missing_xn().collect::<Vec<_>>(), [OTHER_GNB]);
    assert_eq!(bench.run_until(after(59_999)), []);
    assert_eq!(bench.run_until(after(60_000)), [asked()]);

    // Late, when the gNB does not wait for an answer any more.
    let mut bench = started(1);
    bench.amf(setup_response());
    send(&mut bench, OTHER_GNB, &request(2, "000002"));
    assert_eq!(bench.run_until(after(7_000)), []);
    send(&mut bench, OTHER_GNB, &failure(None));
    assert!(!bench.gnb().has_xn_with(OTHER_GNB));
    assert_eq!(bench.run_until(after(66_999)), []);
    assert_eq!(bench.run_until(after(67_000)), [asked()]);

    // The same refusal once more does not end the next connection.
    send(&mut bench, OTHER_GNB, &response(2, "000002"));
    let done = send(&mut bench, OTHER_GNB, &failure(None));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    assert!(bench.gnb().has_xn_with(OTHER_GNB));

    // Nor does one after the other gNB started anew.
    let mut bench = started(1);
    bench.amf(setup_response());
    send(&mut bench, OTHER_GNB, &request(2, "000002"));
    bench.run_until(after(7_000));
    let done = send(&mut bench, OTHER_GNB, &request(2, "000002"));
    assert_eq!(done.last(), Some(&is_up()));
    let done = send(&mut bench, OTHER_GNB, &failure(None));
    assert_eq!(done, [unexpected(OTHER_GNB)]);

    // Without its tracking areas, element 75.
    let mut incomplete = request(2, "000002").encode().unwrap();
    let at = incomplete.windows(3).position(|part| part == [0, 75, 0]);
    incomplete[at.unwrap() + 1] = 0xFF;
    for refused in [request(7, "000002").encode().unwrap(), incomplete] {
        let mut bench = started(1);
        bench.amf(setup_response());
        let done = bench.send(OTHER_GNB, Message::Xn(refused));
        assert!(matches!(
            done[0],
            Did::ToGnb(OTHER_GNB, xnap::Message::XnSetupFailure(_))
        ));
        let done = send(&mut bench, OTHER_GNB, &response(2, "000002"));
        assert_eq!(done, [unexpected(OTHER_GNB)]);
        assert!(!bench.gnb().has_xn_with(OTHER_GNB));
        assert_eq!(bench.run_until(after(59_999)), []);
        assert_eq!(bench.run_until(after(60_000)), [asked()]);
    }
}

/// The other gNB asks again on a connection that exists, and is turned down.
#[test]
fn a_refused_request_ends_a_connection() {
    let mut incomplete = request(2, "000002").encode().unwrap();
    let at = incomplete.windows(3).position(|part| part == [0, 75, 0]);
    incomplete[at.unwrap() + 1] = 0xFF;
    for refused in [request(7, "000002").encode().unwrap(), incomplete] {
        let mut bench = started(1);
        bench.amf(setup_response());
        send(&mut bench, OTHER_GNB, &response(2, "000002"));
        assert!(bench.gnb().has_xn_with(OTHER_GNB));
        let done = bench.send(OTHER_GNB, Message::Xn(refused));
        let Some(Did::Reported(Event::XnNotSetUp { gnb, .. })) = done.last() else {
            panic!("{done:?}");
        };
        assert_eq!(*gnb, OTHER_GNB);
        assert!(!bench.gnb().has_xn_with(OTHER_GNB));
        assert_eq!(bench.run_until(after(59_999)), []);
        assert_eq!(bench.run_until(after(60_000)), [asked()]);
    }
}

/// TS 38.423 §8.4.1.3.
#[test]
fn a_new_association_with_the_amf_does_not_end_the_wait() {
    for (answer, millis) in [
        (Some(failure(Some(TimeToWait::Seconds20))), 20_000),
        (None, 5_000),
    ] {
        let mut bench = started(1);
        bench.amf(setup_response());
        if let Some(answer) = &answer {
            send(&mut bench, OTHER_GNB, answer);
        }
        bench.send(AMF, Message::N2Lost);
        bench.run_until(after(1_000));
        assert_eq!(bench.amf(setup_response()).len(), 1);
        assert_eq!(bench.run_until(after(millis - 1)), []);
        let done = bench.run_until(after(millis));
        assert_eq!(done.last(), Some(&asked()));
    }
}

#[test]
fn a_refused_gnb_asks_again_when_the_other_one_says() {
    for (time_to_wait, retry_after) in [(None, 60), (Some(TimeToWait::Seconds2), 2)] {
        let mut bench = started(1);
        bench.amf(setup_response());
        let refused = Event::XnRefused {
            gnb: OTHER_GNB,
            cause: Some(UNSPECIFIED),
            retry_after: Duration::from_secs(retry_after),
        };
        let failure = failure(time_to_wait);
        let done = send(&mut bench, OTHER_GNB, &failure);
        assert_eq!(done, [Did::Reported(refused)]);
        assert_eq!(
            send(&mut bench, OTHER_GNB, &failure),
            [unexpected(OTHER_GNB)]
        );
        let time = retry_after * 1_000;
        assert_eq!(bench.run_until(after(time - 1)), []);
        assert_eq!(bench.run_until(after(time)), [asked()]);
    }
}

#[test]
fn a_neighbor_with_another_name_or_without_xn_is_refused() {
    for (from, id) in [(OTHER_GNB, 7), (THIRD_GNB, 2)] {
        let mut bench = started(1);
        let done = send(&mut bench, from, &request(id, "000002"));
        let refused = Event::XnNotSetUp {
            gnb: from,
            cause: UNSPECIFIED,
        };
        assert_eq!(
            done,
            [Did::ToGnb(from, failure(None)), Did::Reported(refused)]
        );
        assert!(!bench.gnb().has_xn_with(from));
    }
    let mut bench = started(1);
    bench.amf(setup_response());
    let done = send(&mut bench, OTHER_GNB, &response(7, "000002"));
    let refused = Event::XnNotSetUp {
        gnb: OTHER_GNB,
        cause: UNSPECIFIED,
    };
    assert_eq!(done, [Did::Reported(refused)]);
    assert!(!bench.gnb().has_xn_with(OTHER_GNB));
    assert_eq!(bench.run_until(after(59_999)), []);
    assert_eq!(bench.run_until(after(60_000)), [asked()]);
    // Nobody else is on Xn.
    assert_eq!(
        send(&mut bench, AMF, &request(2, "000002")),
        [unexpected(AMF)]
    );
}

#[test]
fn a_gnb_that_lost_the_amf_waits_until_it_is_back() {
    let mut bench = started(1);
    bench.amf(setup_response());
    bench.send(AMF, Message::N2Lost);
    let done = bench.run_until(after(9_000));
    assert!(!done.contains(&asked()));
    assert!(bench.amf(setup_response()).contains(&asked()));
}

#[test]
fn other_messages_get_the_right_answer() {
    let mut bench = started(1);
    // Something that is no XnAP.
    let done = bench.send(OTHER_GNB, Message::Xn(vec![0xFF; 3]));
    let Did::Reported(Event::XnUndecodable {
        gnb: OTHER_GNB,
        error,
    }) = &done[done.len() - 1]
    else {
        panic!("{done:?}");
    };
    assert_eq!(error.fault(), Fault::Malformed);
    assert_eq!(
        done[..done.len() - 1].len(),
        usize::from(error.answer().is_some())
    );

    let error = ErrorIndication {
        source_id: None,
        target_id: None,
        cause: Some(UNSPECIFIED),
        diagnostics: None,
    };
    let reported = Event::ReportedByGnb {
        gnb: OTHER_GNB,
        cause: Some(UNSPECIFIED),
    };
    assert_eq!(
        send(&mut bench, OTHER_GNB, &error.into()),
        [Did::Reported(reported)]
    );
    let release = UeContextRelease {
        source_id: UeXnapId(1),
        target_id: UeXnapId(2),
    };
    assert_eq!(
        send(&mut bench, OTHER_GNB, &release.into()),
        [unexpected(OTHER_GNB)]
    );

    let request = handover_request();
    let failure = HandoverPreparationFailure {
        source_id: request.source_id,
        cause: Some(Cause::Protocol(
            CauseProtocol::MessageNotCompatibleWithReceiverState,
        )),
        diagnostics: None,
    };
    let done = send(&mut bench, OTHER_GNB, &request.into());
    assert_eq!(
        done,
        [Did::ToGnb(OTHER_GNB, failure.into()), unexpected(OTHER_GNB)]
    );
}

#[test]
fn nothing_that_can_be_stored_has_the_key_of_a_phone() {
    let octets = xnap::Message::from(handover_request()).encode().unwrap();
    let message = Message::Xn(octets.clone());
    assert_eq!(
        format!("{message:?}"),
        format!("Xn({} octets)", octets.len())
    );
    let Message::Xn(hidden) = message.without_keys() else {
        panic!("another kind of message");
    };
    assert!(!hidden.windows(8).any(|part| part == [0xAB; 8]));
    assert_eq!(hidden, xnap::without_keys(&octets));
}
