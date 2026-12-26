//! A gNB resets phones, is lost, or sends what does not fit (TS 38.413 §8.7.4 and §10).

use rusty_core_amf::{Event, Message as Sent};
use rusty_core_codec::ngap::{
    self, AmfUeNgapId, Cause, CauseMisc, CauseNas, CauseProtocol, CauseRadioNetwork, ConnectionIds,
    CriticalityDiagnostics, ErrorIndication, IeDiagnostics, IeError, InitialContextSetupFailure,
    NasPdu, NgReset, NgResetAcknowledge, RanUeNgapId, ResetType, TriggeringMessage,
    UeContextReleaseCommand, UeContextReleaseComplete, UeNgapIds,
};
use rusty_core_codec::session::{Ambr, BitRate};
use rusty_core_node::NodeId;
use rusty_core_types::{GnbId, PduSessionId, Tai};

use crate::network::{GNB, Log, Network, OTHER_GNB, encoded, first_message, request, setup, supi};
use crate::{is_recognized, returning};

const WRONG_STATE: Cause = Cause::Protocol(CauseProtocol::MessageNotCompatibleWithReceiverState);
const UNKNOWN: Cause = Cause::RadioNetwork(CauseRadioNetwork::UnknownLocalUeNgapId);
const INCONSISTENT: Cause = Cause::RadioNetwork(CauseRadioNetwork::InconsistentRemoteUeNgapId);
const NOT_SET_UP: NodeId = NodeId::new(2, 2);

/// The number that the gNB gives none of the phones here.
const NOBODY: RanUeNgapId = RanUeNgapId(99);

fn reset(reset: ResetType) -> NgReset {
    NgReset {
        cause: Some(Cause::Misc(CauseMisc::HardwareFailure)),
        reset,
    }
}

fn was_reset() -> Event {
    Event::GnbReset {
        gnb: GNB,
        cause: reset(ResetType::All).cause,
    }
}

fn acknowledge(connections: Option<Vec<ConnectionIds>>) -> ngap::Message {
    let diagnostics = None;
    NgResetAcknowledge {
        connections,
        diagnostics,
    }
    .into()
}

/// The first phone is registered, the others are asked who they are. All are at one gNB,
/// except for the last one, which has the number of the first one at another gNB.
fn four_phones() -> (Network, [AmfUeNgapId; 4]) {
    let (mut network, _) = Network::registered();
    let first = network.id;
    let mut more = || {
        network.connect(request());
        network.id
    };
    let (second, third) = (more(), more());
    let log = network.n2_from(OTHER_GNB, first_message(1, encoded(request())));
    let [Event::PhoneConnected { phone: fourth, .. }] = log.reported[..] else {
        panic!("not connected: {:?}", log.reported);
    };
    network.connections += 1;
    network.id = first;
    (network, [first, second, third, fourth])
}

fn ran_id(network: &mut Network, phone: AmfUeNgapId) -> RanUeNgapId {
    let id = std::mem::replace(&mut network.id, phone);
    let ran_id = network.ran_id();
    network.id = id;
    ran_id
}

fn released(log: &Log) -> Vec<AmfUeNgapId> {
    let released = log.reported.iter().filter_map(|event| match event {
        Event::PhoneReleased(phone) => Some(*phone),
        _ => None,
    });
    released.collect()
}

/// §8.7.4.2.2.
#[test]
fn a_reset_gnb_loses_its_phones_only() {
    let (mut network, [first, second, third, _]) = four_phones();
    let log = network.n2(reset(ResetType::All));
    assert_eq!(log.reported[0], was_reset());
    assert_eq!(released(&log), [first, second, third]);
    // The gNB is not told to release them.
    assert_eq!(log.n2, [acknowledge(None)]);
    assert_eq!(network.amf().connected_phones(), 1);

    // It is still set up, and can also reset if it has no phones.
    let log = network.n2(reset(ResetType::All));
    assert_eq!(log.reported, [was_reset()]);
    assert_eq!(log.n2, [acknowledge(None)]);
    network.connect(request());
}

/// §8.7.4.2.2: the answer has the same connections in the same order, also unknown ones.
#[test]
fn a_gnb_can_reset_some_phones() {
    let (mut network, [first, second, third, fourth]) = four_phones();
    let ran = ran_id(&mut network, second);
    let connections = vec![
        ConnectionIds::Ran(ran),
        ConnectionIds::Ran(NOBODY),
        ConnectionIds::Amf(fourth),
        ConnectionIds::Pair {
            amf: first,
            ran: network.ran_id(),
        },
        ConnectionIds::Amf(first),
    ];
    let log = network.n2(reset(ResetType::Connections(connections.clone())));
    assert_eq!(log.reported[0], was_reset());
    // The fourth is at another gNB.
    assert_eq!(released(&log), [second, first]);
    assert_eq!(log.n2, [acknowledge(Some(connections))]);
    assert_eq!(network.amf().connected_phones(), 2);

    let log = network.n2(reset(ResetType::Connections(vec![ConnectionIds::Amf(
        third,
    )])));
    assert_eq!(released(&log), [third]);
}

/// §8.7.4.4 and §10.3.4.2: the answer tells what was not understood.
#[test]
fn a_reset_can_have_elements_that_are_not_understood() {
    let mut network = Network::new();
    let mut octets = ngap::Message::from(reset(ResetType::All)).encode().unwrap();
    // The cause becomes an unknown element 999 that has to be reported.
    let cause = [0x00, 15, 0x40];
    let at = octets.windows(3).position(|part| part == cause).unwrap();
    octets[at..at + 3].copy_from_slice(&[0x03, 0xE7, 0x80]);
    let log = network.send(GNB, Sent::N2(octets));
    let expected = NgResetAcknowledge {
        connections: None,
        diagnostics: Some(CriticalityDiagnostics {
            elements: vec![IeDiagnostics {
                criticality: ngap::Criticality::Notify,
                id: 999,
                error: IeError::NotUnderstood,
            }],
            ..CriticalityDiagnostics::default()
        }),
    };
    assert_eq!(log.n2, [expected.into()]);
}

/// It is not even read, so everything stays as it is, and the gNB learns that.
#[test]
fn a_reset_that_is_too_long_is_refused() {
    let (mut network, _) = four_phones();
    let octets = vec![0; rusty_core_codec::MAX_MESSAGE_LEN + 1];
    let log = network.send(GNB, Sent::N2(octets));
    let [ngap::Message::ErrorIndication(error)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(
        error.cause,
        Some(Cause::Protocol(CauseProtocol::Unspecified))
    );
    assert_eq!(network.amf().connected_phones(), 4);
}

#[test]
fn a_lost_gnb_has_to_set_up_again() {
    let (mut network, [first, second, third, _]) = four_phones();
    let log = network.send(GNB, Sent::N2Lost);
    assert_eq!(log.reported[0], Event::GnbLost(GNB));
    assert_eq!(released(&log), [first, second, third]);
    assert_eq!(log.n2, []);
    assert_eq!(network.amf().connected_phones(), 1);
    assert_eq!(network.amf().gnb(GNB), None);
    assert!(network.amf().gnb(OTHER_GNB).is_some());

    // Nothing is left to lose.
    let log = network.send(GNB, Sent::N2Lost);
    log.assert_silent();
    assert_eq!(log.reported, [Event::Ignored]);

    network.n2(setup(1, "999-70"));
    network.connect(request());
}

/// Its registration and its keys outlast the connection.
#[test]
fn a_phone_can_come_back_after_each_failure() {
    let fail: [fn(&mut Network) -> Log; 2] = [
        |network| network.n2(reset(ResetType::All)),
        |network| {
            network.send(GNB, Sent::N2Lost);
            network.n2(setup(1, "999-70"))
        },
    ];
    for fail in fail {
        let (mut network, mut phone) = Network::registered();
        let back = returning(&network);
        fail(&mut network);
        assert_eq!(network.amf().connected_phones(), 0);
        let log = network.connect_in(1, phone.protect_initial(back).unwrap());
        assert!(is_recognized(&log));
    }
}

/// §10.6: both sides forget what one of the numbers belongs to.
#[test]
fn wrong_numbers_end_the_connections_that_they_name() {
    let (mut network, [first, second, third, fourth]) = four_phones();
    let unknown = AmfUeNgapId::try_from(77).unwrap();
    let [first_ran, second_ran] = [first, second].map(|id| ran_id(&mut network, id));
    for (amf, ran, cause, expected) in [
        (unknown, first_ran, UNKNOWN, vec![first]),
        (first, NOBODY, INCONSISTENT, vec![first]),
        (first, second_ran, INCONSISTENT, vec![first, second]),
        // A gNB cannot end the connections of another one.
        (fourth, NOBODY, UNKNOWN, vec![]),
        (fourth, second_ran, UNKNOWN, vec![second]),
        (third, first_ran, INCONSISTENT, vec![third, first]),
    ] {
        let error = ErrorIndication {
            amf_ue_id: Some(amf),
            ran_ue_id: Some(ran),
            cause: Some(cause),
            diagnostics: None,
            s_tmsi: None,
        };
        let uplink = ngap::UplinkNasTransport {
            amf_ue_id: amf,
            ran_ue_id: ran,
            nas: NasPdu(encoded(request())),
            location: Some(crate::network::location(1)),
        };
        let complete = UeContextReleaseComplete {
            amf_ue_id: amf,
            ran_ue_id: ran,
            location: None,
            sessions: None,
            diagnostics: None,
        };
        let reported = Event::ReportedByGnb {
            gnb: GNB,
            cause: Some(cause),
        };
        let wrong = Event::WrongPhone(cause);
        // Neither the last message about a phone nor an error gets an answer.
        for (message, event, answer) in [
            (uplink.into(), wrong.clone(), vec![error.clone().into()]),
            (complete.into(), wrong, vec![]),
            (ngap::Message::from(error), reported, vec![]),
        ] {
            let mut network = Network {
                sim: network.sim.clone(),
                ..network
            };
            let log = network.n2(message);
            assert_eq!(log.reported[0], event);
            assert_eq!(released(&log), expected);
            assert_eq!(log.n2, answer);
            assert_eq!(network.amf().connected_phones(), 4 - expected.len());
        }
    }
}

/// Only the phone that it is about could be affected, and that one has its timers.
#[test]
fn any_other_error_is_only_reported() {
    let (mut network, _) = Network::registered();
    let log = network.n2(ErrorIndication {
        amf_ue_id: Some(network.id),
        ran_ue_id: Some(network.ran_id()),
        cause: Some(WRONG_STATE),
        diagnostics: None,
        s_tmsi: None,
    });
    log.assert_silent();
    let cause = Some(WRONG_STATE);
    assert_eq!(log.reported, [Event::ReportedByGnb { gnb: GNB, cause }]);
    assert!(network.amf().registration(supi()).is_some());
}

/// The gNB gives a number again only once it is free.
#[test]
fn a_number_that_comes_again_belongs_to_the_new_phone() {
    let (mut network, [first, ..]) = four_phones();
    let log = network.n2(first_message(1, encoded(request())));
    let [
        Event::PhoneReleased(old),
        Event::PhoneConnected { phone: new, .. },
    ] = log.reported[..]
    else {
        panic!("unexpected {:?}", log.reported);
    };
    assert_eq!(old, first);
    assert_ne!(new, first);
    assert_eq!(network.amf().connected_phones(), 4);
    let ran = network.ran_id();
    let log = network.n2(reset(ResetType::Connections(vec![ConnectionIds::Ran(ran)])));
    assert_eq!(released(&log), [new]);
}

fn refusal(amf: Option<AmfUeNgapId>, ran: Option<RanUeNgapId>, procedure: u8) -> ngap::Message {
    ErrorIndication {
        amf_ue_id: amf,
        ran_ue_id: ran,
        cause: Some(WRONG_STATE),
        diagnostics: Some(CriticalityDiagnostics {
            procedure_code: Some(procedure),
            triggering_message: Some(TriggeringMessage::Initiating),
            ..CriticalityDiagnostics::default()
        }),
        s_tmsi: None,
    }
    .into()
}

/// §10.4.
#[test]
fn a_gnb_can_only_set_up_at_first() {
    let mut network = Network::new();
    let first = first_message(1, encoded(request()));
    let ran = first.ran_ue_id;
    for (message, answer) in [
        (first.into(), refusal(None, Some(ran), 15)),
        (reset(ResetType::All).into(), refusal(None, None, 20)),
    ] {
        let message: ngap::Message = message;
        let log = network.n2_from(NOT_SET_UP, message);
        assert_eq!(log.n2, [answer]);
        assert_eq!(log.reported, [Event::Ignored]);
    }
}

/// The requests of a handover, for the phone with these numbers. The first two have an answer
/// that refuses them.
fn handover_requests(amf_ue_id: AmfUeNgapId, ran_ue_id: RanUeNgapId) -> [ngap::Message; 4] {
    let tai: Tai = "999-70-000001".parse().unwrap();
    let transfer = ngap::Transfer(vec![1]);
    let session = PduSessionId::new(1).expect("a session");
    let rate = BitRate::new(1000).expect("a rate");
    let cause = Some(WRONG_STATE);
    let handover_type = ngap::HandoverType::Within5g;
    let required = ngap::HandoverRequired {
        amf_ue_id,
        ran_ue_id,
        handover_type,
        cause,
        target: ngap::HandoverTarget {
            gnb: ngap::GlobalGnbId {
                plmn: tai.plmn,
                gnb: GnbId::new(2, 24).expect("a gNB"),
            },
            tai,
        },
        has_direct_path: false,
        sessions: vec![ngap::SessionItem {
            session,
            transfer: transfer.clone(),
        }],
        container: transfer.clone(),
    };
    let request = ngap::HandoverRequest {
        amf_ue_id,
        handover_type,
        cause,
        ue_ambr: Ambr {
            downlink: rate,
            uplink: rate,
        },
        security_capabilities: ngap::UeSecurityCapabilities {
            nr_encryption: 0x4000,
            nr_integrity: 0x4000,
            eutra_encryption: 0,
            eutra_integrity: 0,
        },
        security_context: ngap::SecurityContext {
            chaining_count: ngap::ChainingCount::try_from(1).expect("a count"),
            next_hop: ngap::KGnb::from_bytes([1; 32]),
        },
        has_new_key: false,
        nas: None,
        sessions: vec![ngap::SessionToTakeOver {
            session,
            slice: "1".parse().expect("a slice"),
            transfer: transfer.clone(),
        }],
        allowed_slices: crate::network::slices(&["1"]),
        container: transfer,
        guami: "999-70-010041".parse().expect("an AMF"),
    };
    let notify = ngap::HandoverNotify {
        amf_ue_id,
        ran_ue_id,
        location: Some(crate::network::location(1)),
    };
    let cancel = ngap::HandoverCancel {
        amf_ue_id,
        ran_ue_id,
        cause,
    };
    [
        required.into(),
        request.into(),
        notify.into(),
        cancel.into(),
    ]
}

/// The first two of [`handover_requests`] are refused with these.
fn handover_refusals(amf_ue_id: AmfUeNgapId, ran_ue_id: RanUeNgapId) -> [ngap::Message; 2] {
    let cause = Some(WRONG_STATE);
    let not_prepared = ngap::HandoverPreparationFailure {
        amf_ue_id,
        ran_ue_id,
        cause,
        diagnostics: None,
    };
    let not_taken = ngap::HandoverFailure {
        amf_ue_id,
        cause,
        diagnostics: None,
    };
    [not_prepared.into(), not_taken.into()]
}

/// §10.4. The AMF does not move phones yet, but the gNB must not wait for an answer.
#[test]
fn refuses_handovers() {
    let (mut network, _) = Network::registered();
    let (amf, ran) = (network.id, network.ran_id());
    let [not_prepared, not_taken] = handover_refusals(amf, ran);
    let both = |procedure| refusal(Some(amf), Some(ran), procedure);
    let answers = [not_prepared, not_taken, both(11), both(10)];
    for (message, answer) in handover_requests(amf, ran).into_iter().zip(answers) {
        let log = network.n2(message);
        assert_eq!(log.n2, [answer]);
        assert_eq!(log.reported, [Event::Ignored]);
    }
    assert!(network.amf().registration(supi()).is_some());
}

/// §10.4. Only an AMF sends these requests.
#[test]
fn refuses_requests_that_only_an_amf_sends() {
    let (mut network, _) = Network::registered();
    let (amf, ran) = (network.id, network.ran_id());
    let command = |ue_ids| UeContextReleaseCommand {
        ue_ids,
        cause: Some(Cause::Nas(CauseNas::Deregister)),
    };
    let downlink = ngap::DownlinkNasTransport {
        amf_ue_id: amf,
        ran_ue_id: ran,
        nas: NasPdu(vec![1]),
        allowed_slices: None,
    };
    let context = ngap::InitialContextSetupRequest {
        amf_ue_id: amf,
        ran_ue_id: ran,
        guami: "999-70-010041".parse().unwrap(),
        allowed_slices: crate::network::slices(&["1"]),
        security_capabilities: ngap::UeSecurityCapabilities {
            nr_encryption: 0x4000,
            nr_integrity: 0x4000,
            eutra_encryption: 0,
            eutra_integrity: 0,
        },
        key: ngap::KGnb::from_bytes([1; 32]),
        nas: None,
    };
    let failure = InitialContextSetupFailure {
        amf_ue_id: amf,
        ran_ue_id: ran,
        cause: Some(WRONG_STATE),
        diagnostics: None,
    };
    let sessions = ngap::PduSessionResourceReleaseCommand {
        amf_ue_id: amf,
        ran_ue_id: ran,
        nas: None,
        sessions: vec![ngap::SessionItem {
            session: rusty_core_types::PduSessionId::new(1).unwrap(),
            transfer: ngap::Transfer(vec![1]),
        }],
    };
    let both = |procedure| refusal(Some(amf), Some(ran), procedure);
    let messages: [(ngap::Message, ngap::Message); 5] = [
        (downlink.into(), both(4)),
        (command(UeNgapIds::Pair { amf, ran }).into(), both(41)),
        (
            command(UeNgapIds::Amf(amf)).into(),
            refusal(Some(amf), None, 41),
        ),
        (sessions.into(), both(28)),
        (context.into(), failure.into()),
    ];
    for (message, answer) in messages {
        let log = network.n2(message);
        assert_eq!(log.n2, [answer]);
        assert_eq!(log.reported, [Event::Ignored]);
    }
    // Nobody asked for this answer, so it gets none.
    let log = network.n2(acknowledge(None));
    log.assert_silent();
    assert_eq!(log.reported, [Event::Ignored]);
    assert!(network.amf().registration(supi()).is_some());
}
