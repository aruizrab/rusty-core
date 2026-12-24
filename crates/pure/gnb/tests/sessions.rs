//! The radio side of data sessions, of which the AMF passes on what the SMF asks.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{Bench, Did, OTHER_PHONE, PHONE, amf_id, connect, downlink_nas, nas};
use rusty_core_codec::{
    ngap::{
        self, Cause, CauseNas, CauseProtocol, CauseRadioNetwork, CauseTransport, ListedSession,
        PduSessionResourceReleaseCommand, PduSessionResourceReleaseResponse,
        PduSessionResourceSetupRequest, PduSessionResourceSetupResponse, QosFlow, RanUeNgapId,
        ReleaseCommandTransfer, ReleaseResponseTransfer, SessionItem, SessionToSetUp,
        SetupFailureTransfer, SetupRequestTransfer, SetupResponseTransfer, Transfer, Tunnel,
        TunnelAddress,
    },
    session::{Ambr, Arp, ArpPriority, BitRate, FiveQi, SessionType},
};
use rusty_core_gnb::{DataSession, Downlink, Event, Gnb, ReleaseReason, Uplink};
use rusty_core_node::NodeId;
use rusty_core_types::{PduSessionId, Qfi, Teid};

const REPEATED: Cause = Cause::RadioNetwork(CauseRadioNetwork::MultiplePduSessionIdInstances);
const INVALID_QOS: Cause = Cause::RadioNetwork(CauseRadioNetwork::InvalidQosCombination);

fn session(number: u8) -> PduSessionId {
    PduSessionId::new(number).unwrap()
}

fn flow(id: u8, five_qi: u8) -> QosFlow {
    QosFlow {
        id: Qfi::new(id).unwrap(),
        five_qi: FiveQi::new(five_qi).unwrap(),
        arp: Arp {
            priority: ArpPriority::new(8).unwrap(),
            may_preempt: false,
            preemptable: true,
        },
    }
}

/// The tunnel end in the UPF.
fn uplink() -> Tunnel {
    Tunnel {
        address: TunnelAddress::V4([192, 0, 2, 100].into()),
        teid: Teid(500),
    }
}

fn wanted() -> SetupRequestTransfer {
    let rate = BitRate::new(1_000_000).unwrap();
    SetupRequestTransfer {
        ambr: Some(Ambr {
            downlink: rate,
            uplink: rate,
        }),
        uplink: uplink(),
        session_type: SessionType::Ipv4,
        flows: vec![flow(1, 9)],
    }
}

fn item(number: u8, transfer: Transfer) -> SessionToSetUp {
    SessionToSetUp {
        session: session(number),
        nas: Some(nas(number)),
        slice: "1".parse().unwrap(),
        transfer,
    }
}

fn good(number: u8) -> SessionToSetUp {
    item(number, wanted().encode().unwrap())
}

fn set_up(sessions: Vec<SessionToSetUp>) -> PduSessionResourceSetupRequest {
    PduSessionResourceSetupRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        nas: None,
        sessions,
        ue_ambr: None,
    }
}

fn release(numbers: &[u8]) -> PduSessionResourceReleaseCommand {
    let cause = Cause::Nas(CauseNas::NormalRelease);
    let transfer = ReleaseCommandTransfer { cause }.encode().unwrap();
    let item = |number: &u8| SessionItem {
        session: session(*number),
        transfer: transfer.clone(),
    };
    PduSessionResourceReleaseCommand {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        nas: Some(nas(0xD3)),
        sessions: numbers.iter().map(item).collect(),
    }
}

/// What the gNB answers about the sessions that work, by their tunnels, and about those
/// that do not.
fn answer(set_up: &[(u8, u32)], failed: &[(u8, Cause)]) -> Did {
    let set_up = set_up.iter().map(|(number, tunnel)| {
        let response = SetupResponseTransfer {
            downlink: Tunnel {
                address: TunnelAddress::V4([192, 0, 2, 1].into()),
                teid: Teid(*tunnel),
            },
            flows: vec![Qfi::new(1).unwrap()],
            failed_flows: vec![],
        };
        (*number, response.encode())
    });
    let failed = failed.iter().map(|(number, cause)| {
        let refusal = SetupFailureTransfer {
            cause: *cause,
            diagnostics: None,
        };
        (*number, refusal.encode())
    });
    let response = PduSessionResourceSetupResponse {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        set_up: listed(set_up),
        failed: listed(failed),
        diagnostics: None,
    };
    Did::ToAmf(response.into())
}

fn listed(
    items: impl Iterator<Item = (u8, Result<Transfer, ngap::EncodeError>)>,
) -> Option<Vec<SessionItem>> {
    let items: Vec<_> = items
        .map(|(number, transfer)| SessionItem {
            session: session(number),
            transfer: transfer.unwrap(),
        })
        .collect();
    (!items.is_empty()).then_some(items)
}

fn is_up(phone: NodeId, number: u8) -> Did {
    let session = session(number);
    Did::Reported(Event::SessionSetUp { phone, session })
}

fn not_up(number: u8, cause: Cause) -> Did {
    Did::Reported(Event::SessionNotSetUp {
        phone: PHONE,
        session: session(number),
        cause,
    })
}

fn to_phone(octet: u8) -> Did {
    Did::ToPhone(PHONE, Downlink::Nas(nas(octet)))
}

/// The numbers of the sessions of a phone, with their tunnels.
fn sessions(gnb: &Gnb, phone: NodeId) -> Vec<(u8, u32)> {
    gnb.data_sessions(phone)
        .map(|(id, session)| (id.get(), session.downlink.0))
        .collect()
}

/// TS 38.413 §8.2.1.2.
#[test]
fn sets_up_a_session() {
    let mut bench = Bench::with_phone(7);
    assert_eq!(
        bench.amf(set_up(vec![good(5)])),
        [is_up(PHONE, 5), to_phone(5), answer(&[(5, 1)], &[])]
    );
    let expected = DataSession {
        slice: "1".parse().unwrap(),
        session_type: SessionType::Ipv4,
        downlink: Teid(1),
        uplink: uplink(),
        ambr: wanted().ambr,
        flows: wanted().flows,
    };
    let found: Vec<_> = bench.gnb().data_sessions(PHONE).collect();
    assert_eq!(found, [(session(5), &expected)]);
}

#[test]
fn each_session_succeeds_or_fails_on_its_own() {
    let mut bench = Bench::with_phone(7);
    bench.amf(set_up(vec![good(5)]));

    let not_readable = Cause::Protocol(CauseProtocol::TransferSyntaxError);
    let mut request = set_up(vec![
        good(5),
        good(6),
        good(7),
        item(8, Transfer(vec![])),
        good(7),
        good(9),
    ]);
    request.nas = Some(nas(0x99));
    let did = bench.amf(request);
    let failed = [
        (5, REPEATED),
        (7, REPEATED),
        (8, not_readable),
        (7, REPEATED),
    ];
    assert_eq!(
        did,
        [
            to_phone(0x99),
            not_up(5, REPEATED),
            is_up(PHONE, 6),
            to_phone(6),
            not_up(7, REPEATED),
            not_up(8, not_readable),
            not_up(7, REPEATED),
            is_up(PHONE, 9),
            to_phone(9),
            answer(&[(6, 2), (9, 3)], &failed),
        ]
    );
    assert_eq!(sessions(bench.gnb(), PHONE), [(5, 1), (6, 2), (9, 3)]);
}

/// TS 38.413 §8.2.1.4, and what this gNB cannot do.
#[test]
fn refuses_a_session_that_it_cannot_serve() {
    let radio = Cause::RadioNetwork;
    let over_ipv6 = Tunnel {
        address: TunnelAddress::V6("2001:db8::1".parse().unwrap()),
        ..uplink()
    };
    for (transfer, cause) in [
        (
            SetupRequestTransfer {
                ambr: None,
                ..wanted()
            },
            INVALID_QOS,
        ),
        (
            SetupRequestTransfer {
                uplink: over_ipv6,
                ..wanted()
            },
            Cause::Transport(CauseTransport::TransportResourceUnavailable),
        ),
        (
            SetupRequestTransfer {
                flows: vec![flow(1, 9), flow(1, 8)],
                ..wanted()
            },
            radio(CauseRadioNetwork::MultipleQosFlowIdInstances),
        ),
        // 5QI 1 needs a guaranteed rate, which is not there.
        (
            SetupRequestTransfer {
                flows: vec![flow(1, 1)],
                ..wanted()
            },
            INVALID_QOS,
        ),
    ] {
        let mut bench = Bench::with_phone(7);
        let item = item(5, transfer.encode().unwrap());
        assert_eq!(
            bench.amf(set_up(vec![item])),
            [not_up(5, cause), answer(&[], &[(5, cause)])]
        );
        assert_eq!(sessions(bench.gnb(), PHONE), []);
    }
}

#[test]
fn sets_up_a_session_without_the_flows_that_it_cannot_serve() {
    let mut bench = Bench::with_phone(7);
    let transfer = SetupRequestTransfer {
        flows: vec![flow(1, 9), flow(2, 1)],
        ..wanted()
    };
    let did = bench.amf(set_up(vec![item(5, transfer.encode().unwrap())]));
    let Some(Did::ToAmf(ngap::Message::PduSessionResourceSetupResponse(response))) = did.last()
    else {
        panic!("unexpected {did:?}");
    };
    let items = response.set_up.as_ref().unwrap();
    let response = SetupResponseTransfer::decode(&items[0].transfer.0).unwrap();
    assert_eq!(response.flows, [Qfi::new(1).unwrap()]);
    let failed = (Qfi::new(2).unwrap(), INVALID_QOS);
    assert_eq!(response.failed_flows, [failed]);
    let (_, session) = bench.gnb().data_sessions(PHONE).next().unwrap();
    assert_eq!(session.flows, [flow(1, 9)]);
}

/// TS 38.413 §8.2.2.2 and §8.2.2.4.
#[test]
fn releases_sessions() {
    let mut bench = Bench::with_phone(7);
    bench.amf(set_up(vec![good(5), good(6)]));
    let item = |number| (number, ReleaseResponseTransfer.encode());
    let response = |numbers: &[u8]| {
        let response = PduSessionResourceReleaseResponse {
            amf_ue_id: amf_id(7),
            ran_ue_id: RanUeNgapId(0),
            released: listed(numbers.iter().copied().map(item)),
            location: Some(ngap::UserLocation {
                cell_plmn: common::config().plmn,
                cell: ngap::CellIdentity::new(common::config().id, 1).unwrap(),
                tai: "999-70-000001".parse().unwrap(),
                time_stamp: None,
            }),
            diagnostics: None,
        };
        Did::ToAmf(response.into())
    };
    let released = Did::Reported(Event::SessionReleased {
        phone: PHONE,
        session: session(5),
    });
    // It confirms a session that it does not have, because that is gone as well.
    assert_eq!(
        bench.amf(release(&[5, 9, 5])),
        [to_phone(0xD3), released, response(&[5, 9])]
    );
    assert_eq!(sessions(bench.gnb(), PHONE), [(6, 2)]);

    // The number can be used again, for another tunnel.
    bench.amf(set_up(vec![good(5)]));
    assert_eq!(sessions(bench.gnb(), PHONE), [(5, 3), (6, 2)]);
}

/// TS 38.413 §8.3.2.2.
#[test]
fn names_the_sessions_of_a_lost_phone() {
    let mut bench = Bench::with_phone(7);
    bench.amf(set_up(vec![good(5), good(6)]));
    let cause = Cause::RadioNetwork(CauseRadioNetwork::RadioConnectionWithUeLost);
    let request = ngap::UeContextReleaseRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        sessions: Some(vec![ListedSession(session(5)), ListedSession(session(6))]),
        cause: Some(cause),
    };
    let did = bench.phone(PHONE, Uplink::Release);
    assert_eq!(did[0], Did::ToAmf(request.into()));
    assert_eq!(sessions(bench.gnb(), PHONE), []);

    // What the AMF sent before it knew. There is nobody to report about.
    let did = bench.amf(set_up(vec![good(8)]));
    assert_eq!(did, [answer(&[], &[(8, cause)])]);
    let did = bench.amf(release(&[5]));
    assert!(matches!(
        did[..],
        [Did::ToAmf(
            ngap::Message::PduSessionResourceReleaseResponse(_)
        )]
    ));
}

#[test]
fn a_phone_that_leaves_has_no_sessions_when_it_comes_back() {
    let mut bench = Bench::with_phone(7);
    bench.phone(OTHER_PHONE, connect());
    bench.amf(downlink_nas(8, 1));
    let other = PduSessionResourceSetupRequest {
        amf_ue_id: amf_id(8),
        ran_ue_id: RanUeNgapId(1),
        ..set_up(vec![good(5)])
    };
    bench.amf(set_up(vec![good(5)]));
    bench.amf(other);
    assert_eq!(sessions(bench.gnb(), PHONE), [(5, 1)]);
    assert_eq!(sessions(bench.gnb(), OTHER_PHONE), [(5, 2)]);

    let cause = Some(Cause::Nas(CauseNas::Deregister));
    let did = bench.amf(ngap::UeContextReleaseCommand {
        ue_ids: ngap::UeNgapIds::Amf(amf_id(7)),
        cause,
    });
    let gone = Event::PhoneReleased {
        phone: PHONE,
        ran_ue_id: RanUeNgapId(0),
        reason: ReleaseReason::Command(cause),
    };
    assert_eq!(did[0], Did::Reported(gone));
    // Under its old number the phone cannot be looked up any more, only in what is saved.
    let saved = serde_json::to_value(bench.gnb()).unwrap();
    assert_eq!(saved["sessions"]["sessions"].as_array().unwrap().len(), 1);
    bench.phone(PHONE, connect());
    assert_eq!(sessions(bench.gnb(), PHONE), []);
    assert_eq!(sessions(bench.gnb(), OTHER_PHONE), [(5, 2)]);
}

#[test]
fn a_saved_gnb_still_has_its_sessions() {
    let mut bench = Bench::with_phone(7);
    bench.amf(set_up(vec![good(5), good(6)]));
    let saved = serde_json::to_string(&bench.0).unwrap();
    let mut bench = Bench(serde_json::from_str(&saved).unwrap());
    assert_eq!(serde_json::to_string(&bench.0).unwrap(), saved);
    assert_eq!(sessions(bench.gnb(), PHONE), [(5, 1), (6, 2)]);
    bench.amf(set_up(vec![good(7)]));
    assert_eq!(sessions(bench.gnb(), PHONE), [(5, 1), (6, 2), (7, 3)]);
}

#[test]
fn a_message_about_an_unknown_phone_changes_nothing() {
    let mut bench = Bench::with_phone(7);
    let wrong = Event::WrongPhone(Cause::RadioNetwork(CauseRadioNetwork::UnknownLocalUeNgapId));
    let mut request = set_up(vec![good(5)]);
    let mut command = release(&[5]);
    (request.amf_ue_id, request.ran_ue_id) = (amf_id(9), RanUeNgapId(9));
    (command.amf_ue_id, command.ran_ue_id) = (amf_id(9), RanUeNgapId(9));
    let messages: [ngap::Message; 2] = [request.into(), command.into()];
    for message in messages {
        let did = bench.amf(message);
        assert_eq!(did[1], Did::Reported(wrong.clone()));
        assert_eq!(did.len(), 2);
    }
}
