//! The radio side of data sessions, of which the AMF passes on what the SMF asks.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{
    Bench, Did, OTHER_PHONE, PHONE, amf_id, connect, downlink_nas, flow, good, guaranteed, item,
    nas, release, session, set_up, uplink, wanted,
};
use rusty_core_codec::{
    ngap::{
        self, Cause, CauseNas, CauseProtocol, CauseRadioNetwork, CauseTransport, ListedSession,
        PduSessionResourceReleaseResponse, PduSessionResourceSetupRequest,
        PduSessionResourceSetupResponse, RanUeNgapId, ReleaseResponseTransfer, SessionItem,
        SetupFailureTransfer, SetupRequestTransfer, SetupResponseTransfer, Transfer, Tunnel,
        TunnelAddress,
    },
    session::SessionType,
};
use rusty_core_gnb::{DataSession, Downlink, Event, Gnb, ReleaseReason, Uplink};
use rusty_core_node::NodeId;
use rusty_core_types::{Qfi, SmallMap, Teid};

const REPEATED: Cause = Cause::RadioNetwork(CauseRadioNetwork::MultiplePduSessionIdInstances);
const INVALID_QOS: Cause = Cause::RadioNetwork(CauseRadioNetwork::InvalidQosCombination);

/// What the gNB answers about the sessions that work, by their tunnels, and about those
/// that do not.
fn answer(set_up: &[(u8, u32)], failed: &[(u8, Cause)]) -> Did {
    let set_up = set_up.iter().map(|(number, tunnel)| {
        let response = SetupResponseTransfer {
            protected: None,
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
    Did::Reported(Event::SessionSetUp {
        protected: None,
        wanted: None,
        phone,
        session,
    })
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
        security: None,
        slice: "1".parse().unwrap(),
        session_type: SessionType::Ipv4,
        downlink: Teid(1),
        uplink: uplink(),
        ambr: wanted().ambr,
        flows: wanted().flows,
        used: SmallMap::default(),
        gone: Vec::new(),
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
        // The gNB does not know the UPF there.
        (
            SetupRequestTransfer {
                uplink: Tunnel {
                    address: TunnelAddress::V4([192, 0, 2, 101].into()),
                    ..wanted().uplink
                },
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
        let has_way = !matches!(cause, Cause::Transport(_));
        let away: Vec<_> = bench.gnb().out_of_reach().collect();
        assert_eq!(away.is_empty(), has_way, "{away:?}");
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

/// 5QI 128 is the operator's own, and can have a guaranteed rate or none (TS 38.413 §8.2.1.4).
#[test]
fn flows_with_a_guaranteed_rate_have_to_say_it() {
    let flows = [
        flow(1, 9),
        guaranteed(2, 1),
        flow(3, 1),
        flow(4, 128),
        guaranteed(5, 128),
    ];
    let transfer = SetupRequestTransfer {
        flows: flows.to_vec(),
        ..wanted()
    };
    let mut bench = Bench::with_phone(7);
    let did = bench.amf(set_up(vec![item(5, transfer.encode().unwrap())]));
    let Some(Did::ToAmf(ngap::Message::PduSessionResourceSetupResponse(response))) = did.last()
    else {
        panic!("unexpected {did:?}");
    };
    let items = response.set_up.as_ref().unwrap();
    let response = SetupResponseTransfer::decode(&items[0].transfer.0).unwrap();
    let failed = (Qfi::new(3).unwrap(), INVALID_QOS);
    assert_eq!(response.failed_flows, [failed]);
    let (_, session) = bench.gnb().data_sessions(PHONE).next().unwrap();
    let served = [flows[0], flows[1], flows[3], flows[4]];
    assert_eq!(session.flows, served);

    // Only flows without a guaranteed rate need to know how much they may use together.
    for (flows, is_up) in [
        (vec![guaranteed(2, 1)], true),
        (vec![guaranteed(2, 1), flow(1, 9)], false),
    ] {
        let transfer = SetupRequestTransfer {
            ambr: None,
            flows,
            ..wanted()
        };
        let mut bench = Bench::with_phone(7);
        bench.amf(set_up(vec![item(5, transfer.encode().unwrap())]));
        assert_eq!(bench.gnb().data_sessions(PHONE).count() == 1, is_up);
    }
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
    assert!(
        matches!(
            did[..],
            [
                Did::ToAmf(ngap::Message::NasNonDeliveryIndication(_)),
                Did::ToAmf(ngap::Message::PduSessionResourceReleaseResponse(_)),
            ]
        ),
        "{did:?}"
    );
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

/// TS 38.413 §8.3.3.2. A phone that was lost before had sessions too, but not those that
/// were released since.
#[test]
fn names_the_sessions_that_ended_with_the_connection() {
    for is_lost in [false, true] {
        for (released, left) in [(&[][..], &[5, 6][..]), (&[5], &[6]), (&[5, 6], &[])] {
            let mut bench = Bench::with_phone(7);
            bench.amf(set_up(vec![good(5), good(6)]));
            if is_lost {
                bench.phone(PHONE, Uplink::Release);
            }
            if !released.is_empty() {
                bench.amf(release(released));
            }
            let command = ngap::UeContextReleaseCommand {
                ue_ids: ngap::UeNgapIds::Amf(amf_id(7)),
                cause: Some(Cause::Nas(CauseNas::NormalRelease)),
            };
            let did = bench.amf(command);
            let listed = did.iter().find_map(|did| match did {
                Did::ToAmf(ngap::Message::UeContextReleaseComplete(it)) => Some(&it.sessions),
                _ => None,
            });
            let expected = (!left.is_empty())
                .then(|| Vec::from_iter(left.iter().map(|id| ListedSession(session(*id)))));
            assert_eq!(listed, Some(&expected));
        }
    }
}

/// TS 38.413 §8.2.1.2. For a session that the phone had before, there is no NAS message.
#[test]
fn tells_the_phone_that_a_session_is_ready() {
    let mut bench = Bench::with_phone(7);
    let without_nas = |number| ngap::SessionToSetUp {
        nas: None,
        ..good(number)
    };
    let did = bench.amf(set_up(vec![without_nas(5), good(6)]));
    let ready = |did: &Did| match did {
        Did::ToPhone(PHONE, Downlink::SessionReady { session }) => Some(*session),
        _ => None,
    };
    assert_eq!(Vec::from_iter(did.iter().filter_map(ready)), [session(5)]);
}

/// TS 38.413 §8.2.3.
mod modification {
    use rusty_core_codec::{
        gtpu::{Packet, PduSessionContainer},
        ngap::{
            ModifyRequestTransfer, ModifyResponseTransfer, PduSessionResourceModifyRequest,
            PduSessionResourceModifyResponse, QosFlow, SessionToModify,
            UeContextModificationFailure, UeContextModificationRequest,
            UeContextModificationResponse,
        },
        session::{Ambr, BitRate},
        traffic::IpPacket,
    };
    use rusty_core_gnb::DropReason;

    use super::*;

    const LOST: Cause = Cause::RadioNetwork(CauseRadioNetwork::RadioConnectionWithUeLost);

    fn rates(bits: u64) -> Ambr {
        let rate = BitRate::new(bits).unwrap();
        Ambr {
            downlink: rate,
            uplink: rate,
        }
    }

    fn change(number: u8, ambr: Option<Ambr>, flows: &[QosFlow]) -> SessionToModify {
        let flows = flows.to_vec();
        SessionToModify {
            session: session(number),
            nas: Some(nas(number + 0x10)),
            transfer: ModifyRequestTransfer {
                ambr,
                flows,
                released: vec![],
            }
            .encode()
            .unwrap(),
        }
    }

    fn modify(sessions: Vec<SessionToModify>) -> PduSessionResourceModifyRequest {
        PduSessionResourceModifyRequest {
            amf_ue_id: amf_id(7),
            ran_ue_id: RanUeNgapId(0),
            sessions,
        }
    }

    /// A session with its flows that changed and those that did not.
    type Modified<'a> = (u8, &'a [u8], &'a [(u8, Cause)]);

    /// What the gNB answers about sessions that changed, and those that did not.
    fn answer(modified: &[Modified<'_>], failed: &[(u8, Cause)]) -> Did {
        let id = |flow: u8| Qfi::new(flow).unwrap();
        let modified = modified.iter().map(|(number, flows, failed)| {
            let transfer = ModifyResponseTransfer {
                flows: flows.iter().map(|flow| id(*flow)).collect(),
                failed_flows: failed.iter().map(|(flow, why)| (id(*flow), *why)).collect(),
            };
            (*number, transfer.encode())
        });
        let failed = failed.iter().map(|(number, cause)| {
            let refusal = SetupFailureTransfer {
                cause: *cause,
                diagnostics: None,
            };
            (*number, refusal.encode())
        });
        let response = PduSessionResourceModifyResponse {
            amf_ue_id: amf_id(7),
            ran_ue_id: RanUeNgapId(0),
            modified: listed(modified),
            failed: listed(failed),
            location: Some(ngap::UserLocation {
                cell_plmn: common::config().plmn,
                cell: ngap::CellIdentity::new(common::config().id, 1).unwrap(),
                tai: "999-70-000001".parse().unwrap(),
                time_stamp: None,
            }),
            diagnostics: None,
        };
        Did::ToAmf(response.into())
    }

    fn is_modified(number: u8) -> Did {
        Did::Reported(Event::SessionModified {
            phone: PHONE,
            session: session(number),
        })
    }

    fn not_modified(number: u8, cause: Cause) -> Did {
        Did::Reported(Event::SessionNotModified {
            phone: PHONE,
            session: session(number),
            cause,
        })
    }

    fn with_sessions(numbers: &[u8]) -> Bench {
        let mut bench = Bench::with_phone(7);
        bench.amf(set_up(numbers.iter().copied().map(good).collect()));
        bench
    }

    /// The rates and flows of the only session.
    fn found(bench: &Bench) -> (Option<Ambr>, Vec<QosFlow>) {
        let (_, session) = bench.gnb().data_sessions(PHONE).next().unwrap();
        (session.ambr, session.flows.clone())
    }

    #[test]
    fn changes_what_the_request_names() {
        let mut bench = with_sessions(&[5]);
        let request = change(5, Some(rates(5000)), &[flow(1, 7), flow(2, 8)]);
        let did = bench.amf(modify(vec![request]));
        let done = |flows| {
            [
                is_modified(5),
                to_phone(0x15),
                answer(&[(5, flows, &[])], &[]),
            ]
        };
        assert_eq!(did, done(&[1, 2]));
        let both = || vec![flow(1, 7), flow(2, 8)];
        assert_eq!(found(&bench), (Some(rates(5000)), both()));

        let did = bench.amf(modify(vec![change(5, Some(rates(6000)), &[])]));
        assert_eq!(did, done(&[]));
        assert_eq!(found(&bench), (Some(rates(6000)), both()));
        let did = bench.amf(modify(vec![change(5, None, &[flow(2, 9)])]));
        assert_eq!(did, done(&[2]));
        let flows = vec![flow(1, 7), flow(2, 9)];
        assert_eq!(found(&bench), (Some(rates(6000)), flows));

        // The SMF takes one away. That it names one that is not there does no harm.
        let less = |ids: &[u8], flows: &[QosFlow]| {
            let released = ids.iter().map(|id| (Qfi::new(*id).unwrap(), REPEATED));
            let request = ModifyRequestTransfer {
                ambr: None,
                flows: flows.to_vec(),
                released: released.collect(),
            };
            modify(vec![SessionToModify {
                transfer: request.encode().unwrap(),
                ..change(5, None, &[])
            }])
        };
        let did = bench.amf(less(&[2, 3], &[flow(4, 9)]));
        assert_eq!(did, done(&[4]));
        let flows = vec![flow(1, 7), flow(4, 9)];
        assert_eq!(found(&bench), (Some(rates(6000)), flows.clone()));
        // Not the last ones, and not one that it also wants to change.
        let twice = Cause::RadioNetwork(CauseRadioNetwork::MultipleQosFlowIdInstances);
        for (request, cause) in [
            (less(&[1, 4], &[]), INVALID_QOS),
            (less(&[1], &[flow(1, 9)]), twice),
        ] {
            let did = bench.amf(request);
            assert_eq!(did, [not_modified(5, cause), answer(&[], &[(5, cause)])]);
            assert_eq!(found(&bench), (Some(rates(6000)), flows.clone()));
        }

        // The phone need not hear about it.
        let silent = SessionToModify {
            nas: None,
            ..change(5, Some(rates(7000)), &[])
        };
        let did = bench.amf(modify(vec![silent]));
        assert_eq!(did, [is_modified(5), answer(&[(5, &[], &[])], &[])]);
    }

    /// The phone hears only about changes that happen (TS 38.413 §8.2.3.2).
    #[test]
    fn each_change_succeeds_or_fails_on_its_own() {
        let mut bench = with_sessions(&[5, 6, 7]);
        let faster = |number| change(number, Some(rates(5000)), &[]);
        let unreadable = SessionToModify {
            transfer: Transfer(vec![]),
            ..faster(7)
        };
        let sessions = vec![faster(5), faster(9), faster(6), unreadable, faster(5)];
        let did = bench.amf(modify(sessions));
        let unknown = Cause::RadioNetwork(CauseRadioNetwork::UnknownPduSessionId);
        let not_readable = Cause::Protocol(CauseProtocol::TransferSyntaxError);
        let failed = [
            (5, REPEATED),
            (9, unknown),
            (7, not_readable),
            (5, REPEATED),
        ];
        let expected = [
            not_modified(5, REPEATED),
            not_modified(9, unknown),
            is_modified(6),
            to_phone(0x16),
            not_modified(7, not_readable),
            not_modified(5, REPEATED),
            answer(&[(6, &[], &[])], &failed),
        ];
        assert_eq!(did, expected);
        let rates_of = |(_, session): (_, &DataSession)| session.ambr;
        let found: Vec<_> = bench.gnb().data_sessions(PHONE).map(rates_of).collect();
        assert_eq!(found, [wanted().ambr, Some(rates(5000)), wanted().ambr]);
    }

    /// 5QI 1 needs a guaranteed rate, which is not there (TS 38.413 §8.2.3.4).
    #[test]
    fn leaves_flows_that_it_cannot_serve_as_they_were() {
        let mut bench = with_sessions(&[5]);
        let request = change(5, None, &[flow(1, 1), flow(2, 9)]);
        let did = bench.amf(modify(vec![request]));
        let partly = answer(&[(5, &[2], &[(1, INVALID_QOS)])], &[]);
        assert_eq!(did, [is_modified(5), to_phone(0x15), partly]);
        let flows = || vec![flow(1, 9), flow(2, 9)];
        assert_eq!(found(&bench), (wanted().ambr, flows()));

        // The rest of the change still counts.
        let did = bench.amf(modify(vec![change(5, Some(rates(5000)), &[flow(1, 1)])]));
        let partly = answer(&[(5, &[], &[(1, INVALID_QOS)])], &[]);
        assert_eq!(did, [is_modified(5), to_phone(0x15), partly]);
        assert_eq!(found(&bench), (Some(rates(5000)), flows()));

        // Nothing is left of these.
        let twice = Cause::RadioNetwork(CauseRadioNetwork::MultipleQosFlowIdInstances);
        for (request, cause) in [
            (change(5, None, &[flow(1, 1)]), INVALID_QOS),
            (change(5, Some(rates(1)), &[flow(1, 7), flow(1, 8)]), twice),
        ] {
            let did = bench.amf(modify(vec![request]));
            let expected = [not_modified(5, cause), answer(&[], &[(5, cause)])];
            assert_eq!(did, expected);
            assert_eq!(found(&bench), (Some(rates(5000)), flows()));
        }
    }

    /// The phone hears later that a flow is gone or never came, and has packets under way then.
    #[test]
    fn packets_of_a_flow_that_is_gone_go_on_in_another() {
        let mut bench = with_sessions(&[5]);
        let passed_in = |bench: &mut Bench, in_flow: u8| {
            let packet = Uplink::Data {
                session: session(5),
                flow: Qfi::new(in_flow).unwrap(),
                packet: IpPacket {
                    octets: b"packet".to_vec(),
                    stands_for: None,
                },
            };
            let did = bench.phone(PHONE, packet);
            let [Did::ToUpf(datagram)] = &did[..] else {
                assert_eq!(
                    did,
                    [Did::Reported(Event::PacketDropped(DropReason::UnknownFlow))]
                );
                return None;
            };
            match Packet::decode(&datagram.octets).unwrap().container {
                Some(PduSessionContainer::Uplink(about)) => Some(about.qfi.get()),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(passed_in(&mut bench, 2), None);
        // Flow 3 needs a rate, which is not there.
        let request = change(5, None, &[guaranteed(2, 1), flow(3, 1)]);
        bench.amf(modify(vec![request]));
        assert_eq!(
            [2, 3].map(|flow| passed_in(&mut bench, flow)),
            [2, 1].map(Some)
        );
        // One that cannot change stays.
        bench.amf(modify(vec![change(5, Some(rates(5000)), &[flow(2, 1)])]));
        assert_eq!(passed_in(&mut bench, 2), Some(2));

        let mut less = change(5, None, &[]);
        let released = vec![(Qfi::new(2).unwrap(), REPEATED)];
        let transfer = ModifyRequestTransfer {
            ambr: None,
            flows: vec![],
            released,
        };
        less.transfer = transfer.encode().unwrap();
        bench.amf(modify(vec![less]));
        assert_eq!(
            [2, 4].map(|flow| passed_in(&mut bench, flow)),
            [Some(1), None]
        );
        // It can come again.
        bench.amf(modify(vec![change(5, None, &[guaranteed(2, 1)])]));
        assert_eq!(passed_in(&mut bench, 2), Some(2));
    }

    /// Nobody said how much the ordinary flow may use.
    #[test]
    fn refuses_a_flow_without_any_rate() {
        let mut transfer = wanted();
        transfer.ambr = None;
        transfer.flows = vec![guaranteed(1, 1)];
        let mut bench = Bench::with_phone(7);
        bench.amf(set_up(vec![item(5, transfer.encode().unwrap())]));
        let before = (None, vec![guaranteed(1, 1)]);
        assert_eq!(found(&bench), before);
        let did = bench.amf(modify(vec![change(5, None, &[flow(2, 9)])]));
        let expected = [
            not_modified(5, INVALID_QOS),
            answer(&[], &[(5, INVALID_QOS)]),
        ];
        assert_eq!(did, expected);
        assert_eq!(found(&bench), before);

        // It is fine with one, and one for a guaranteed flow needs none.
        let more = [guaranteed(3, 1)];
        bench.amf(modify(vec![change(5, None, &more)]));
        assert_eq!(found(&bench).1.len(), 2);
        bench.amf(modify(vec![change(5, Some(rates(5000)), &[flow(2, 9)])]));
        assert_eq!(found(&bench).0, Some(rates(5000)));
        assert_eq!(found(&bench).1.len(), 3);
    }

    #[test]
    fn changes_nothing_for_a_phone_that_is_gone() {
        let mut bench = with_sessions(&[5]);
        bench.phone(PHONE, Uplink::Release);
        let did = bench.amf(modify(vec![change(5, Some(rates(5000)), &[])]));
        assert_eq!(did, [answer(&[], &[(5, LOST)])]);
        let unknown = PduSessionResourceModifyRequest {
            ran_ue_id: RanUeNgapId(9),
            ..modify(vec![change(5, None, &[])])
        };
        let did = bench.amf(unknown);
        assert!(
            matches!(did[0], Did::ToAmf(ngap::Message::ErrorIndication(_))),
            "{did:?}"
        );
    }

    fn limit(ue_ambr: Option<Ambr>) -> UeContextModificationRequest {
        UeContextModificationRequest {
            assistance: None,
            reports: None,
            amf_ue_id: amf_id(7),
            ran_ue_id: RanUeNgapId(0),
            ue_ambr,
        }
    }

    /// TS 38.413 §8.2.1.2 and §8.3.4.2.
    #[test]
    fn learns_how_much_a_phone_may_use() {
        let mut bench = Bench::with_phone(7);
        let limit_of = |bench: &Bench| bench.gnb().limit(PHONE);
        bench.amf(set_up(vec![good(5)]));
        assert_eq!(limit_of(&bench), None);
        let request = PduSessionResourceSetupRequest {
            ue_ambr: Some(rates(5000)),
            ..set_up(vec![good(6)])
        };
        bench.amf(request);
        assert_eq!(limit_of(&bench), Some(rates(5000)));
        // This says nothing new.
        bench.amf(set_up(vec![good(7)]));
        assert_eq!(limit_of(&bench), Some(rates(5000)));

        let response = UeContextModificationResponse {
            state: None,
            amf_ue_id: amf_id(7),
            ran_ue_id: RanUeNgapId(0),
            location: None,
            diagnostics: None,
        };
        let done = || Did::ToAmf(response.clone().into());
        let limited = Event::PhoneLimited {
            phone: PHONE,
            limit: rates(6000),
        };
        let did = bench.amf(limit(Some(rates(6000))));
        assert_eq!(did, [Did::Reported(limited), done()]);
        assert_eq!(limit_of(&bench), Some(rates(6000)));
        assert_eq!(bench.amf(limit(None)), [done()]);
        assert_eq!(limit_of(&bench), Some(rates(6000)));
        assert_eq!(bench.gnb().limit(OTHER_PHONE), None);
    }

    #[test]
    fn does_not_limit_a_phone_that_is_gone() {
        let mut bench = with_sessions(&[5]);
        bench.phone(PHONE, Uplink::Release);
        let failure = UeContextModificationFailure {
            amf_ue_id: amf_id(7),
            ran_ue_id: RanUeNgapId(0),
            cause: Some(LOST),
            diagnostics: None,
        };
        let did = bench.amf(limit(Some(rates(5000))));
        assert_eq!(did, [Did::ToAmf(failure.into())]);
        let unknown = UeContextModificationRequest {
            ran_ue_id: RanUeNgapId(9),
            ..limit(None)
        };
        let did = bench.amf(unknown);
        assert!(
            matches!(did[0], Did::ToAmf(ngap::Message::ErrorIndication(_))),
            "{did:?}"
        );
    }
}

/// The phone would send into nothing if the core released a session without a word to it.
#[test]
fn tells_a_phone_that_the_radio_released_a_session() {
    let mut bench = Bench::with_phone(7);
    bench.amf(set_up(vec![good(5), good(6)]));
    let command = ngap::PduSessionResourceReleaseCommand {
        nas: None,
        ..release(&[5, 9])
    };
    let did = bench.amf(command);
    let released = Downlink::SessionReleased {
        session: session(5),
    };
    let told = |did: &Did| matches!(did, Did::ToPhone(..));
    let told: Vec<_> = did.into_iter().filter(told).collect();
    assert_eq!(told, [Did::ToPhone(PHONE, released)]);
}
