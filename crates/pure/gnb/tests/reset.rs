//! The AMF resets phones, or is lost (TS 38.413 §8.7.4).

mod common;

use std::time::Duration;

use common::{
    AMF, Bench, Did, GNB, OTHER_PHONE, PHONE, amf_id, connect, downlink_nas, good, nas, set_up,
    setup_response,
};
use rusty_core_codec::ngap::{
    self, Cause, CauseMisc, CauseProtocol, ConnectionIds, Criticality, CriticalityDiagnostics,
    ErrorIndication, IeDiagnostics, IeError, NgReset, NgResetAcknowledge, NgSetupFailure,
    RanUeNgapId, ResetType, TimeToWait, TriggeringMessage,
};
use rusty_core_gnb::{Downlink, Event, Message, ReleaseReason, Uplink};
use rusty_core_node::{NodeId, Time};

const CAUSE: Cause = Cause::Misc(CauseMisc::HardwareFailure);
const WRONG_STATE: Cause = Cause::Protocol(CauseProtocol::MessageNotCompatibleWithReceiverState);
const THIRD_PHONE: NodeId = NodeId::new(2, 2);

/// When the gNB sets up again, if it lost the AMF at the start.
fn one_second() -> Time {
    Time::ZERO.after(Duration::from_secs(1))
}

fn reset(reset: ResetType) -> NgReset {
    let cause = Some(CAUSE);
    NgReset { cause, reset }
}

fn was_reset() -> Did {
    Did::Reported(Event::Reset { cause: Some(CAUSE) })
}

fn acknowledge(connections: Option<Vec<ConnectionIds>>) -> Did {
    let diagnostics = None;
    let answer = NgResetAcknowledge {
        connections,
        diagnostics,
    };
    Did::ToAmf(answer.into())
}

fn released(phone: NodeId, ran: u32, reason: ReleaseReason) -> [Did; 2] {
    let ran_ue_id = RanUeNgapId(ran);
    [
        Did::Reported(Event::PhoneReleased {
            phone,
            ran_ue_id,
            reason,
        }),
        Did::ToPhone(phone, Downlink::Release),
    ]
}

/// The first has the numbers 7 and 0, the second 8 and 1. The third has only number 2 yet.
fn three_phones() -> Bench {
    let mut bench = Bench::with_phone(7);
    bench.phone(OTHER_PHONE, connect());
    bench.amf(downlink_nas(8, 1));
    bench.phone(THIRD_PHONE, connect());
    bench
}

fn all_released(reason: ReleaseReason) -> Vec<Did> {
    [(PHONE, 0), (OTHER_PHONE, 1), (THIRD_PHONE, 2)]
        .into_iter()
        .flat_map(|(phone, ran)| released(phone, ran, reason))
        .collect()
}

/// Whether the gNB still knows the connection of a phone.
fn is_connected(bench: &mut Bench, phone: NodeId) -> bool {
    let did = bench.phone(phone, Uplink::Nas(nas(0x57)));
    !did.contains(&Did::ToPhone(phone, Downlink::NoConnection))
}

/// §8.7.4.2.1.
#[test]
fn a_reset_ends_all_connections() {
    let mut bench = three_phones();
    bench.amf(set_up(vec![good(1)]));
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 1);

    let mut expected = vec![was_reset()];
    expected.extend(all_released(ReleaseReason::Reset));
    expected.push(acknowledge(None));
    assert_eq!(bench.amf(reset(ResetType::All)), expected);
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 0);

    // The gNB stays set up, and the old numbers are free.
    let did = bench.phone(PHONE, connect());
    assert!(matches!(did[..], [Did::ToAmf(_), Did::Reported(_)]));
    assert_eq!(bench.amf(downlink_nas(7, 3)).len(), 1);
}

/// §8.7.4.2.1: the answer has the same connections in the same order, also unknown ones.
#[test]
fn a_reset_can_name_connections() {
    let mut bench = three_phones();
    let connections = vec![
        ConnectionIds::Ran(RanUeNgapId(2)),
        ConnectionIds::Amf(amf_id(99)),
        ConnectionIds::Pair {
            amf: amf_id(7),
            ran: RanUeNgapId(0),
        },
    ];
    let mut expected = vec![was_reset()];
    expected.extend(released(THIRD_PHONE, 2, ReleaseReason::Reset));
    expected.extend(released(PHONE, 0, ReleaseReason::Reset));
    expected.push(acknowledge(Some(connections.clone())));
    let did = bench.amf(reset(ResetType::Connections(connections)));
    assert_eq!(did, expected);
    assert!(is_connected(&mut bench, OTHER_PHONE));

    let by_amf_id = vec![ConnectionIds::Amf(amf_id(8))];
    bench.amf(reset(ResetType::Connections(by_amf_id)));
    assert!(!is_connected(&mut bench, OTHER_PHONE));
}

/// It only waits for the AMF to let it go, which a reset does.
#[test]
fn a_reset_also_ends_the_connection_of_a_lost_phone() {
    let mut bench = Bench::with_phone(7);
    bench.phone(PHONE, Uplink::Release);
    let did = bench.amf(reset(ResetType::All));
    assert_eq!(did, [was_reset(), acknowledge(None)]);
    // Nor does it ask for that again.
    let did = bench.run_until(Time::ZERO.after(Duration::from_secs(60)));
    assert_eq!(did, []);
    let did = bench.amf(downlink_nas(7, 0));
    assert!(matches!(
        did[..],
        [
            Did::ToAmf(ngap::Message::ErrorIndication(_)),
            Did::Reported(Event::WrongPhone(_))
        ]
    ));
}

/// §9.3.1.3: the answer already says which procedure it is about.
#[test]
fn a_reset_can_have_elements_that_are_not_understood() {
    let mut bench = Bench::ready();
    let mut octets = ngap::Message::from(reset(ResetType::All)).encode().unwrap();
    // The cause becomes an unknown element 999 that has to be reported.
    let cause = [0x00, 15, 0x40];
    let at = octets.windows(3).position(|part| part == cause).unwrap();
    octets[at..at + 3].copy_from_slice(&[0x03, 0xE7, 0x80]);
    let answer = NgResetAcknowledge {
        connections: None,
        diagnostics: Some(CriticalityDiagnostics {
            elements: vec![IeDiagnostics {
                criticality: Criticality::Notify,
                id: 999,
                error: IeError::NotUnderstood,
            }],
            ..CriticalityDiagnostics::default()
        }),
    };
    let did = bench.send(AMF, Message::N2(octets));
    let was_reset = Did::Reported(Event::Reset { cause: None });
    assert_eq!(did, [was_reset, Did::ToAmf(answer.into())]);
}

/// §10.4.
#[test]
fn refuses_a_reset_before_the_setup() {
    let mut bench = Bench::new();
    bench.run_until(Time::ZERO);
    let error = ErrorIndication {
        amf_ue_id: None,
        ran_ue_id: None,
        cause: Some(WRONG_STATE),
        diagnostics: Some(CriticalityDiagnostics {
            procedure_code: Some(20),
            triggering_message: Some(TriggeringMessage::Initiating),
            ..CriticalityDiagnostics::default()
        }),
        s_tmsi: None,
    };
    let unexpected = Did::Reported(Event::Unexpected { from: AMF });
    assert_eq!(
        bench.amf(reset(ResetType::All)),
        [Did::ToAmf(error.into()), unexpected]
    );
}

#[test]
fn sets_up_again_after_it_lost_the_amf() {
    let mut bench = three_phones();
    let mut expected = vec![Did::Reported(Event::AmfLost)];
    expected.extend(all_released(ReleaseReason::AmfLost));
    // The AMF is told nothing, because nothing would reach it.
    assert_eq!(bench.send(AMF, Message::N2Lost), expected);
    assert!(!bench.gnb().is_ready());
    let did = bench.phone(PHONE, connect());
    assert_eq!(did[0], Did::ToPhone(PHONE, Downlink::Reject { wait: None }));

    // Losing it once more does not start a second attempt.
    let did = bench.send(AMF, Message::N2Lost);
    assert_eq!(did, [Did::Reported(Event::AmfLost)]);
    let did = bench.run_until(one_second());
    assert!(
        matches!(did[..], [Did::ToAmf(ngap::Message::NgSetupRequest(_))]),
        "{did:?}"
    );
    bench.amf(setup_response());
    assert!(bench.gnb().is_ready());
    let did = bench.run_until(Time::ZERO.after(Duration::from_secs(60)));
    assert_eq!(did, [], "it asks once");
    bench.phone(PHONE, connect());
    assert!(is_connected(&mut bench, PHONE));
}

/// The answer to the setup can be what got lost.
#[test]
fn sets_up_again_if_the_amf_is_lost_during_the_setup() {
    let mut bench = Bench::new();
    bench.run_until(Time::ZERO);
    bench.send(AMF, Message::N2Lost);
    assert_eq!(bench.run_until(one_second()).len(), 1);
    bench.amf(setup_response());
    assert!(bench.gnb().is_ready());
}

/// The loss changes nothing about why it was refused, or when it may ask again.
#[test]
fn a_refused_gnb_keeps_its_pause_when_the_amf_is_lost() {
    for time_to_wait in [None, Some(TimeToWait::Seconds10)] {
        let mut bench = Bench::new();
        bench.run_until(Time::ZERO);
        bench.amf(NgSetupFailure {
            cause: Some(CAUSE),
            time_to_wait,
            diagnostics: None,
        });
        bench.send(AMF, Message::N2Lost);
        assert_eq!(
            bench.run_until(Time::ZERO.after(Duration::from_secs(9))),
            []
        );
        let did = bench.run_until(Time::ZERO.after(Duration::from_secs(12)));
        assert_eq!(did.len(), usize::from(time_to_wait.is_some()));
    }
}

#[test]
fn only_the_amf_can_be_lost() {
    let mut bench = Bench::with_phone(7);
    let did = bench.send(PHONE, Message::N2Lost);
    assert_eq!(did, [Did::Reported(Event::Unexpected { from: PHONE })]);
    assert!(is_connected(&mut bench, PHONE));
}

/// Without it, the phone would wait for an answer that never comes.
#[test]
fn a_phone_whose_first_message_failed_is_released() {
    let error = |amf: Option<u64>, ran, cause| ErrorIndication {
        amf_ue_id: amf.map(amf_id),
        ran_ue_id: Some(RanUeNgapId(ran)),
        cause: Some(cause),
        diagnostics: None,
        s_tmsi: None,
    };
    let reported = |cause| Did::Reported(Event::ReportedByAmf(Some(cause)));
    let went_on = Cause::Protocol(CauseProtocol::AbstractSyntaxErrorIgnoreAndNotify);
    let mut bench = three_phones();
    // The AMF knows the first phone, or says that it went on.
    for (amf, ran, cause) in [
        (None, 0, WRONG_STATE),
        (Some(9), 2, WRONG_STATE),
        (None, 2, went_on),
    ] {
        assert_eq!(bench.amf(error(amf, ran, cause)), [reported(cause)]);
    }
    let mut expected = vec![reported(WRONG_STATE)];
    expected.extend(released(THIRD_PHONE, 2, ReleaseReason::NotAccepted));
    assert_eq!(bench.amf(error(None, 2, WRONG_STATE)), expected);
}

#[test]
fn a_saved_gnb_still_sets_up_again() {
    let mut bench = Bench::with_phone(7);
    bench.send(AMF, Message::N2Lost);
    let saved = serde_json::to_string(&bench.0).unwrap();
    let mut bench = Bench(serde_json::from_str(&saved).unwrap());
    assert_eq!(bench.run_until(one_second()).len(), 1);
    assert!(bench.0.node(GNB).is_some());
}
