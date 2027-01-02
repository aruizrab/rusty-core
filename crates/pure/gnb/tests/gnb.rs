//! What a gNB does with each thing that the AMF and phones can tell it.

mod common;

use std::time::Duration;

use common::{
    AMF, Bench, Did, GNB, OTHER_PHONE, PHONE, amf_id, config, connect, downlink_nas, good, nas,
    session, set_up, setup_response, with_ignored_element,
};
use rusty_core_codec::ngap::{
    self, AmfUeNgapId, Cause, CauseMisc, CauseNas, CauseProtocol, CauseRadioNetwork,
    CriticalityDiagnostics, IeDiagnostics, IeError, RanUeNgapId, TimeToWait, TriggeringMessage,
    UeNgapIds,
};
use rusty_core_gnb::{Downlink, Event, Gnb, Message, ReleaseReason, Uplink};
use rusty_core_node::{HideKeys, NodeId, Time};
use rusty_core_types::{GnbId, PduSessionId, Snssai, Tai};

const WRONG_STATE: Cause = Cause::Protocol(CauseProtocol::MessageNotCompatibleWithReceiverState);
const UNKNOWN: Cause = Cause::RadioNetwork(CauseRadioNetwork::UnknownLocalUeNgapId);
const INCONSISTENT: Cause = Cause::RadioNetwork(CauseRadioNetwork::InconsistentRemoteUeNgapId);

fn location() -> ngap::UserLocation {
    ngap::UserLocation {
        cell_plmn: config().plmn,
        cell: ngap::CellIdentity::new(config().id, 1).expect("a cell"),
        tai: "999-70-000001".parse().expect("an area"),
        time_stamp: None,
    }
}

fn error(amf: Option<u64>, ran: Option<u32>, cause: Cause) -> ngap::ErrorIndication {
    ngap::ErrorIndication {
        amf_ue_id: amf.map(amf_id),
        ran_ue_id: ran.map(RanUeNgapId),
        cause: Some(cause),
        diagnostics: None,
        s_tmsi: None,
    }
}

fn release(ue_ids: UeNgapIds) -> ngap::UeContextReleaseCommand {
    ngap::UeContextReleaseCommand {
        ue_ids,
        cause: Some(Cause::Nas(CauseNas::Deregister)),
    }
}

fn context_request(amf: u64, ran: u32) -> ngap::InitialContextSetupRequest {
    ngap::InitialContextSetupRequest {
        assistance: None,
        reports: None,
        amf_ue_id: amf_id(amf),
        ran_ue_id: ran.into(),
        guami: "999-70-010041".parse().expect("an identity"),
        allowed_slices: config().slices,
        security_capabilities: ngap::UeSecurityCapabilities {
            nr_encryption: 0x4000,
            nr_integrity: 0x4000,
            eutra_encryption: 0,
            eutra_integrity: 0,
        },
        key: ngap::KGnb::from_bytes([0xAB; 32]),
        nas: Some(nas(0x42)),
        slice_rates: None,
    }
}

#[test]
fn a_message_can_leave_the_key_of_a_phone_out() {
    let n2 = |key| {
        let mut request = context_request(7, 0);
        request.key = ngap::KGnb::from_bytes(key);
        let octets = ngap::Message::from(request).encode();
        Message::N2(octets.expect("a valid message"))
    };
    assert_eq!(n2([0xAB; 32]).without_keys(), n2([0; 32]));
}

fn to_amf(message: impl Into<ngap::Message>) -> Did {
    Did::ToAmf(message.into())
}

fn released(phone: NodeId, ran: u32, reason: ReleaseReason) -> Did {
    Did::Reported(Event::PhoneReleased {
        phone,
        ran_ue_id: ran.into(),
        reason,
    })
}

fn unexpected(from: NodeId) -> Did {
    Did::Reported(Event::Unexpected { from })
}

// NG Setup.

#[test]
fn introduces_itself_and_is_accepted() {
    let mut bench = Bench::new();
    let request = ngap::NgSetupRequest {
        gnb: ngap::GlobalGnbId {
            plmn: config().plmn,
            gnb: config().id,
        },
        name: Some(config().name),
        tracking_areas: vec![ngap::SupportedTa {
            tac: config().tracking_area,
            plmns: vec![ngap::PlmnSupport {
                plmn: config().plmn,
                slices: config().slices,
            }],
        }],
        default_paging_drx: Some(ngap::PagingDrx::V128),
    };
    assert_eq!(bench.run_until(Time::ZERO), [to_amf(request)]);
    assert!(!bench.gnb().is_ready());

    let amf = setup_response().name;
    assert_eq!(
        bench.amf(setup_response()),
        [Did::Reported(Event::SetupComplete { amf })]
    );
    assert!(bench.gnb().is_ready());
}

fn refusal(time_to_wait: Option<TimeToWait>) -> ngap::NgSetupFailure {
    ngap::NgSetupFailure {
        cause: Some(Cause::Misc(CauseMisc::UnknownPlmnOrSnpn)),
        time_to_wait,
        diagnostics: None,
    }
}

#[test]
fn stays_down_when_refused_without_a_time() {
    let mut bench = Bench::new();
    bench.run_until(Time::ZERO);
    assert_eq!(
        bench.amf(refusal(None)),
        [Did::Reported(Event::SetupRefused {
            cause: refusal(None).cause,
            retry_after: None,
        })]
    );
    assert_eq!(bench.0.next_time(), None);
    assert!(!bench.gnb().is_ready());
}

#[test]
fn tries_again_after_the_time_that_the_amf_gives() {
    for (time_to_wait, seconds) in TimeToWait::ALL.iter().zip([1, 2, 5, 10, 20, 60]) {
        let mut bench = Bench::new();
        bench.run_until(Time::ZERO);
        bench.amf(refusal(Some(*time_to_wait)));
        let retry = Time::ZERO.after(Duration::from_secs(seconds));
        assert_eq!(bench.run_until(Time::from_nanos(retry.as_nanos() - 1)), []);
        assert!(matches!(
            bench.run_until(retry)[..],
            [Did::ToAmf(ngap::Message::NgSetupRequest(_))]
        ));
        bench.amf(setup_response());
        assert!(bench.gnb().is_ready());
    }
    assert_eq!(TimeToWait::ALL.len(), 6);
}

#[test]
fn asks_again_while_the_amf_is_silent() {
    let mut bench = Bench::new();
    let request = bench.run_until(Time::ZERO);
    for tries in 1..=20 {
        let retry = Time::ZERO.after(Duration::from_secs(5 * tries));
        assert_eq!(bench.run_until(Time::from_nanos(retry.as_nanos() - 1)), []);
        bench.save_and_load();
        let did = bench.run_until(retry);
        assert_eq!(did[..1], [Did::Reported(Event::SetupNotAnswered)]);
        assert_eq!(did[1..], request);
    }
    assert!(!bench.gnb().is_ready());

    bench.amf(setup_response());
    assert!(bench.gnb().is_ready());
    assert_eq!(bench.0.next_time(), None);
}

/// Such as when a fault on the way made the request unreadable.
#[test]
fn asks_again_after_an_error_that_decides_nothing() {
    let mut bench = Bench::new();
    let request = bench.run_until(Time::ZERO);
    let cause = Cause::Protocol(CauseProtocol::TransferSyntaxError);
    let did = bench.amf(error(None, None, cause));
    assert_eq!(did, [Did::Reported(Event::ReportedByAmf(Some(cause)))]);

    let did = bench.run_until(Time::ZERO.after(Duration::from_secs(5)));
    assert_eq!(did[..1], [Did::Reported(Event::SetupNotAnswered)]);
    assert_eq!(did[1..], request);
}

#[test]
fn waits_as_long_as_the_amf_says_after_an_unanswered_request() {
    let mut bench = Bench::new();
    let retry = Time::ZERO.after(Duration::from_secs(5));
    bench.run_until(retry);
    bench.amf(refusal(Some(TimeToWait::Seconds20)));
    let next = retry.after(Duration::from_secs(20));
    assert_eq!(bench.0.next_time(), Some(next));
    // Only the request, because the AMF did answer.
    assert_eq!(bench.run_until(next).len(), 1);
}

#[test]
fn ignores_answers_that_it_is_not_waiting_for() {
    let mut bench = Bench::ready();
    assert_eq!(bench.amf(refusal(None)), [unexpected(AMF)]);
    assert!(bench.gnb().is_ready());

    let mut bench = Bench::new();
    bench.run_until(Time::ZERO);
    bench.amf(refusal(None));
    assert_eq!(bench.amf(setup_response()), [unexpected(AMF)]);
    assert!(!bench.gnb().is_ready());
}

#[test]
fn needs_a_valid_configuration() {
    let with_slices = |slices| {
        let mut config = config();
        config.slices = slices;
        Gnb::new(config).is_ok()
    };
    assert!(!with_slices(vec![]));
    assert!(with_slices(vec![Snssai::new(1, None); 1024]));
    assert!(!with_slices(vec![Snssai::new(1, None); 1025]));
}

#[test]
fn every_size_of_identity_has_room_for_the_cell() {
    for bits in 22..=32 {
        let mut config = config();
        config.id = GnbId::new(u32::MAX >> (32 - bits), bits).unwrap();
        let mut bench = Bench(rusty_core_sim::Sim::new(1));
        let gnb = Gnb::new(config).unwrap();
        bench.0.insert(GNB, gnb, Time::ZERO).unwrap();
        bench.run_until(Time::ZERO);
        bench.amf(setup_response());
        assert_eq!(bench.phone(PHONE, connect()).len(), 2);
    }
}

// Signaling between phones and the core.

#[test]
fn carries_messages_both_ways() {
    let mut bench = Bench::ready();
    let first = ngap::InitialUeMessage {
        ran_ue_id: RanUeNgapId(0),
        nas: nas(0x41),
        location: location(),
        establishment_cause: Some(ngap::RrcEstablishmentCause::MoSignalling),
        s_tmsi: Some("004100000001".parse().unwrap()),
        context_requested: true,
        allowed_slices: None,
    };
    let connected = Event::PhoneConnected {
        phone: PHONE,
        ran_ue_id: RanUeNgapId(0),
    };
    assert_eq!(
        bench.phone(PHONE, connect()),
        [to_amf(first), Did::Reported(connected)]
    );
    assert_eq!(
        bench.amf(downlink_nas(7, 0)),
        [Did::ToPhone(PHONE, Downlink::Nas(nas(0x56)))]
    );
    let uplink = ngap::UplinkNasTransport {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        nas: nas(0x57),
        location: Some(location()),
    };
    assert_eq!(bench.phone(PHONE, Uplink::Nas(nas(0x57))), [to_amf(uplink)]);
}

#[test]
fn keeps_phones_apart() {
    let mut bench = Bench::with_phone(7);
    bench.phone(OTHER_PHONE, connect());
    assert_eq!(
        bench.amf(downlink_nas(8, 1)),
        [Did::ToPhone(OTHER_PHONE, Downlink::Nas(nas(0x56)))]
    );
    assert_eq!(
        bench.amf(downlink_nas(7, 0)),
        [Did::ToPhone(PHONE, Downlink::Nas(nas(0x56)))]
    );
    let sent = bench.phone(OTHER_PHONE, Uplink::Nas(nas(0x57)));
    assert!(
        matches!(&sent[..], [Did::ToAmf(ngap::Message::UplinkNasTransport(m))]
            if m.amf_ue_id == amf_id(8) && m.ran_ue_id == RanUeNgapId(1))
    );
}

#[test]
fn turns_phones_away_without_a_core() {
    let mut bench = Bench::new();
    bench.run_until(Time::ZERO);
    assert_eq!(
        bench.phone(PHONE, connect()),
        [
            Did::ToPhone(PHONE, Downlink::Reject { wait: None }),
            Did::Reported(Event::PhoneRejected {
                phone: PHONE,
                wait: None
            }),
        ]
    );
}

/// Also if it cannot help the phone, because the phone ignores everything before this.
#[test]
fn first_tells_a_phone_that_comes_back_that_it_heard_it() {
    let again = || Uplink::Connect {
        cause: ngap::RrcEstablishmentCause::MoSignalling,
        s_tmsi: None,
        nas: nas(0x41),
        can_use_two: false,
        attempt: Some(7),
    };
    let heard = Did::ToPhone(PHONE, Downlink::Heard(7));
    let mut without_core = Bench::new();
    without_core.run_until(Time::ZERO);
    let did = without_core.phone(PHONE, again());
    let reject = Did::ToPhone(PHONE, Downlink::Reject { wait: None });
    assert_eq!(did[..2], [heard, reject]);

    let mut bench = Bench::ready();
    bench.phone(PHONE, connect());
    let did = bench.phone(PHONE, again());
    assert_eq!(did[0], Did::ToPhone(PHONE, Downlink::Heard(7)));
    assert!(did.len() > 1);
}

#[test]
fn drops_what_it_cannot_pass_on() {
    let mut bench = Bench::ready();
    let more = || Uplink::Nas(nas(0x57));
    // Not connected.
    assert_eq!(
        bench.phone(PHONE, more()),
        [
            Did::ToPhone(PHONE, Downlink::NoConnection),
            unexpected(PHONE)
        ]
    );
    // Connected, but the AMF has not given it a number.
    bench.phone(PHONE, connect());
    assert_eq!(bench.phone(PHONE, more()), [unexpected(PHONE)]);
    // Not a phone.
    assert_eq!(bench.phone(AMF, connect()), [unexpected(AMF)]);
    assert_eq!(bench.phone(GNB, connect()), [unexpected(GNB)]);
    // Not from where it should come.
    let octets = ngap::Message::from(setup_response()).encode().unwrap();
    assert_eq!(bench.send(PHONE, Message::N2(octets)), [unexpected(PHONE)]);
    assert_eq!(
        bench.send(PHONE, Message::Downlink(Downlink::Release)),
        [unexpected(PHONE)]
    );
}

#[test]
fn turns_away_a_phone_whose_first_message_is_too_long() {
    let too_long = || ngap::NasPdu(vec![0; 200_000]);
    let connect_with_too_much = Uplink::Connect {
        cause: ngap::RrcEstablishmentCause::MoSignalling,
        s_tmsi: None,
        nas: too_long(),
        attempt: None,
        can_use_two: false,
    };
    let unsendable = Did::Reported(Event::Unsendable(ngap::EncodeError::TooLong));
    let mut bench = Bench::ready();
    assert_eq!(
        bench.phone(PHONE, connect_with_too_much),
        [
            unsendable,
            Did::ToPhone(PHONE, Downlink::Reject { wait: None }),
            Did::Reported(Event::PhoneRejected {
                phone: PHONE,
                wait: None
            }),
        ]
    );
    // It is not connected, and can try again.
    assert_eq!(
        bench.phone(PHONE, Uplink::Nas(nas(0x57)))[0],
        Did::ToPhone(PHONE, Downlink::NoConnection)
    );
    assert_eq!(bench.phone(PHONE, connect()).len(), 2);

    // A later message that is too long is only lost.
    let mut bench = Bench::with_phone(7);
    let did = bench.phone(PHONE, Uplink::Nas(too_long()));
    assert!(matches!(did[..], [Did::Reported(Event::Unsendable(_))]));
    assert_eq!(bench.phone(PHONE, Uplink::Nas(nas(0x57))).len(), 1);
}

#[test]
fn a_phone_that_connects_again_gets_a_new_number() {
    let mut bench = Bench::with_phone(7);
    let did = bench.phone(PHONE, connect());
    assert_eq!(did[0], to_amf(release_request()));
    assert_eq!(did[1], released(PHONE, 0, ReleaseReason::Reconnected));
    assert_eq!(did.len(), 4);
    assert_eq!(bench.amf(downlink_nas(8, 1)).len(), 1);
    // The end of the old connection does not touch the new one.
    assert_eq!(bench.amf(release(both())), [to_amf(release_complete())]);
    let did = bench.phone(PHONE, Uplink::Nas(nas(0x57)));
    assert!(matches!(did[..], [Did::ToAmf(_)]));
}

/// A radio does not repeat the message, but a fault can. Only a protected one says that it is a copy.
#[test]
fn a_copy_of_a_connection_request_changes_nothing() {
    let connect_with = |octet| {
        let mut request = connect();
        if let Uplink::Connect { nas, .. } = &mut request {
            // Protected, with this octet as its count.
            *nas = rusty_core_codec::ngap::NasPdu(vec![0x7E, 1, 0, 0, 0, 0, octet, 0x7E, 0, 0x4C]);
        }
        request
    };
    let mut bench = Bench::ready();
    bench.phone(PHONE, connect_with(1));
    bench.amf(downlink_nas(7, 0));
    let did = bench.phone(PHONE, connect_with(1));
    assert_eq!(did, [Did::Reported(Event::Unexpected { from: PHONE })]);
    let did = bench.phone(PHONE, Uplink::Nas(nas(0x57)));
    assert!(matches!(did[..], [Did::ToAmf(_)]));

    let did = bench.phone(PHONE, connect_with(2));
    assert_eq!(did[1], released(PHONE, 0, ReleaseReason::Reconnected));
}

/// TS 38.413 §8.3.2.2 and §8.3.1.3.
#[test]
fn asks_the_amf_to_let_a_lost_phone_go() {
    let mut bench = Bench::with_phone(7);
    assert_eq!(
        bench.phone(PHONE, Uplink::Release),
        [
            to_amf(release_request()),
            released(PHONE, 0, ReleaseReason::PhoneLost),
        ]
    );
    // What the AMF sent before it knew.
    let given_back = ngap::NasNonDeliveryIndication {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        nas: Some(downlink_nas(7, 0).nas),
        cause: release_request().cause,
    };
    assert_eq!(bench.amf(downlink_nas(7, 0)), [to_amf(given_back)]);
    let failure = ngap::InitialContextSetupFailure {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        cause: release_request().cause,
        diagnostics: None,
    };
    assert_eq!(bench.amf(context_request(7, 0)), [to_amf(failure)]);
    // There is nothing left to end, which is normal if the phone did not hear of it.
    assert_eq!(bench.phone(PHONE, Uplink::Release), []);

    assert_eq!(bench.amf(release(both())), [to_amf(release_complete())]);
    let did = bench.amf(release(both()));
    assert_eq!(did[1], Did::Reported(Event::WrongPhone(UNKNOWN)));
}

/// How long that takes is our choice.
#[test]
fn takes_a_phone_for_gone_that_it_does_not_hear() {
    let mut bench = Bench::with_phone(7);
    assert_eq!(bench.phone(PHONE, Uplink::Silence), []);
    // The gNB still sends to it.
    assert_ne!(bench.amf(downlink_nas(7, 0)), []);
    bench.save_and_load();
    assert_eq!(bench.run_until(seconds(4)), []);
    assert_eq!(
        bench.run_until(seconds(5)),
        [
            to_amf(release_request()),
            released(PHONE, 0, ReleaseReason::PhoneSilent),
        ]
    );

    // Nothing is left to do if it connected again, or the AMF let it go before.
    let mut bench = Bench::with_phone(7);
    bench.phone(PHONE, Uplink::Silence);
    bench.phone(PHONE, connect());
    bench.amf(release(both()));
    assert_eq!(bench.run_until(seconds(100)), []);
    assert_eq!(bench.gnb().known_phones(), 1);

    let mut bench = Bench::with_phone(7);
    bench.phone(PHONE, Uplink::Silence);
    bench.amf(release(both()));
    assert_eq!(bench.run_until(seconds(100)), []);

    // Without a connection, the gNB cannot miss it.
    assert_eq!(bench.phone(PHONE, Uplink::Silence), []);
    assert_eq!(bench.run_until(seconds(200)), []);
}

#[test]
fn forgets_a_lost_phone_that_the_amf_gave_no_number() {
    let mut bench = Bench::ready();
    bench.phone(PHONE, connect());
    let lost = released(PHONE, 0, ReleaseReason::PhoneLost);
    assert_eq!(bench.phone(PHONE, Uplink::Release), [lost]);
    assert_eq!(
        bench.amf(downlink_nas(7, 0)),
        [
            to_amf(error(Some(7), Some(0), UNKNOWN)),
            Did::Reported(Event::WrongPhone(UNKNOWN)),
        ]
    );
}

/// The AMF does not answer, so the gNB asks five times and then forgets the phone.
#[test]
fn stops_to_wait_for_a_silent_amf() {
    let mut bench = Bench::with_phone(7);
    bench.amf(set_up(vec![good(5)]));
    let request = || {
        let sessions = Some(vec![ngap::ListedSession(session(5))]);
        to_amf(ngap::UeContextReleaseRequest {
            sessions,
            ..release_request()
        })
    };
    assert_eq!(bench.phone(PHONE, Uplink::Release)[0], request());
    for number in 1..5 {
        // Not a moment earlier.
        let almost = Time::from_nanos(number * 5_000_000_000 - 1);
        assert_eq!(bench.run_until(almost), []);
        bench.save_and_load();
        assert_eq!(bench.run_until(seconds(number * 5)), [request()]);
        assert_eq!(bench.gnb().known_phones(), 1);
    }
    let gave_up = Event::ReleaseNotAnswered {
        ran_ue_id: RanUeNgapId(0),
    };
    assert_eq!(bench.run_until(seconds(100)), [Did::Reported(gave_up)]);
    assert_eq!(bench.gnb().known_phones(), 0);
    // The AMF learns it when it speaks up again.
    let did = bench.amf(release(both()));
    assert_eq!(did[0], to_amf(error(Some(7), Some(0), UNKNOWN)));
}

/// Both ways in which the AMF can answer, at the first try and later.
#[test]
fn asks_no_more_once_the_amf_answers() {
    for wait in [0, 12] {
        for answer in [
            ngap::Message::from(release(both())),
            error(Some(7), Some(0), UNKNOWN).into(),
        ] {
            let mut bench = Bench::with_phone(7);
            bench.phone(PHONE, Uplink::Release);
            bench.run_until(seconds(wait));
            bench.amf(answer);
            assert_eq!(bench.gnb().known_phones(), 0);
            // Its timer is gone too.
            assert_eq!(bench.0.next_time(), None);
        }
    }
}

const fn seconds(number: u64) -> Time {
    Time::from_nanos(number * 1_000_000_000)
}

/// The numbers of the first phone.
fn both() -> UeNgapIds {
    UeNgapIds::Pair {
        amf: amf_id(7),
        ran: RanUeNgapId(0),
    }
}

fn release_request() -> ngap::UeContextReleaseRequest {
    let cause = CauseRadioNetwork::RadioConnectionWithUeLost;
    ngap::UeContextReleaseRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        sessions: None,
        cause: Some(Cause::RadioNetwork(cause)),
    }
}

fn release_complete() -> ngap::UeContextReleaseComplete {
    ngap::UeContextReleaseComplete {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        location: Some(location()),
        sessions: None,
        diagnostics: None,
    }
}

#[test]
fn sets_up_a_context() {
    let mut bench = Bench::ready();
    bench.phone(PHONE, connect());
    let response = ngap::InitialContextSetupResponse {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        diagnostics: None,
    };
    assert_eq!(
        bench.amf(context_request(7, 0)),
        [
            Did::ToPhone(PHONE, Downlink::Nas(nas(0x42))),
            to_amf(response),
            Did::Reported(Event::PhoneContextSetUp { phone: PHONE }),
        ]
    );
}

#[test]
fn releases_a_phone() {
    for ue_ids in [both(), UeNgapIds::Amf(amf_id(7))] {
        let mut bench = Bench::with_phone(7);
        assert_eq!(
            bench.amf(release(ue_ids)),
            [
                released(PHONE, 0, ReleaseReason::Command(release(ue_ids).cause)),
                Did::ToPhone(PHONE, Downlink::Release),
                to_amf(release_complete()),
            ]
        );
        assert!(matches!(
            bench.amf(release(ue_ids))[..],
            [
                Did::ToAmf(ngap::Message::ErrorIndication(_)),
                Did::Reported(Event::WrongPhone(_))
            ]
        ));
    }
}

// Numbers that do not fit (TS 38.413 §10.6).

#[test]
fn an_unknown_number_ends_the_connection_with_the_other_number() {
    let mut bench = Bench::with_phone(7);
    assert_eq!(
        bench.amf(context_request(7, 99)),
        [
            to_amf(error(Some(7), Some(99), UNKNOWN)),
            Did::Reported(Event::WrongPhone(UNKNOWN)),
            released(PHONE, 0, ReleaseReason::Mismatch),
            Did::ToPhone(PHONE, Downlink::Release),
        ]
    );
}

#[test]
fn a_changed_number_ends_the_connection() {
    let mut bench = Bench::with_phone(7);
    assert_eq!(
        bench.amf(downlink_nas(8, 0)),
        [
            to_amf(error(Some(8), Some(0), INCONSISTENT)),
            Did::Reported(Event::WrongPhone(INCONSISTENT)),
            released(PHONE, 0, ReleaseReason::Mismatch),
            Did::ToPhone(PHONE, Downlink::Release),
        ]
    );
}

/// The AMF can give it to the next phone.
#[test]
fn a_number_is_free_after_its_phone_was_released() {
    let mut bench = Bench::with_phone(7);
    bench.amf(release(both()));
    bench.phone(OTHER_PHONE, connect());
    let expected = Did::ToPhone(OTHER_PHONE, Downlink::Nas(downlink_nas(7, 1).nas));
    assert_eq!(bench.amf(downlink_nas(7, 1)), [expected]);
}

#[test]
fn a_number_belongs_to_one_phone() {
    let mut bench = Bench::with_phone(7);
    bench.phone(OTHER_PHONE, connect());
    assert_eq!(
        bench.amf(downlink_nas(7, 1)),
        [
            to_amf(error(Some(7), Some(1), INCONSISTENT)),
            Did::Reported(Event::WrongPhone(INCONSISTENT)),
            released(OTHER_PHONE, 1, ReleaseReason::Mismatch),
            Did::ToPhone(OTHER_PHONE, Downlink::Release),
            released(PHONE, 0, ReleaseReason::Mismatch),
            Did::ToPhone(PHONE, Downlink::Release),
        ]
    );
    // Nothing is left of either.
    assert_eq!(bench.gnb().known_phones(), 0);
}

#[test]
fn an_error_about_numbers_ends_the_connection() {
    for (cause, ids) in [
        (UNKNOWN, (Some(7), Some(0))),
        (INCONSISTENT, (Some(7), Some(0))),
        (UNKNOWN, (Some(7), None)),
    ] {
        let mut bench = Bench::with_phone(7);
        assert_eq!(
            bench.amf(error(ids.0, ids.1, cause)),
            [
                Did::Reported(Event::ReportedByAmf(Some(cause))),
                released(PHONE, 0, ReleaseReason::Mismatch),
                Did::ToPhone(PHONE, Downlink::Release),
            ]
        );
    }
    // Any other error only gets reported.
    let mut bench = Bench::with_phone(7);
    assert_eq!(
        bench.amf(error(Some(7), Some(0), WRONG_STATE)),
        [Did::Reported(Event::ReportedByAmf(Some(WRONG_STATE)))]
    );
}

// Messages that are wrong in themselves (TS 38.413 §10.2 to §10.4).

#[test]
fn answers_octets_that_are_not_a_message() {
    let mut bench = Bench::ready();
    let syntax = Cause::Protocol(CauseProtocol::TransferSyntaxError);
    assert!(matches!(
        &bench.send(AMF, Message::N2(vec![0xFF; 3]))[..],
        [
            Did::ToAmf(ngap::Message::ErrorIndication(answer)),
            Did::Reported(Event::Undecodable(_))
        ] if answer.cause == Some(syntax)
    ));
}

#[test]
fn refuses_requests_that_only_a_gnb_sends() {
    let mut bench = Bench::ready();
    let uplink = ngap::UplinkNasTransport {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        nas: nas(0x57),
        location: Some(location()),
    };
    let mut refused = error(Some(7), Some(0), WRONG_STATE);
    refused.diagnostics = Some(CriticalityDiagnostics {
        procedure_code: Some(46),
        triggering_message: Some(TriggeringMessage::Initiating),
        ..CriticalityDiagnostics::default()
    });
    assert_eq!(bench.amf(uplink), [to_amf(refused), unexpected(AMF)]);

    let mut refused = error(Some(7), Some(0), WRONG_STATE);
    refused.diagnostics = Some(CriticalityDiagnostics {
        procedure_code: Some(42),
        triggering_message: Some(TriggeringMessage::Initiating),
        ..CriticalityDiagnostics::default()
    });
    let did = bench.amf(release_request());
    assert_eq!(did, [to_amf(refused), unexpected(AMF)]);

    let first = ngap::InitialUeMessage {
        ran_ue_id: RanUeNgapId(3),
        nas: nas(0x41),
        location: location(),
        establishment_cause: Some(ngap::RrcEstablishmentCause::MoData),
        s_tmsi: None,
        context_requested: false,
        allowed_slices: None,
    };
    let mut refused = error(None, Some(3), WRONG_STATE);
    refused.diagnostics = Some(CriticalityDiagnostics {
        procedure_code: Some(15),
        triggering_message: Some(TriggeringMessage::Initiating),
        ..CriticalityDiagnostics::default()
    });
    assert_eq!(bench.amf(first), [to_amf(refused), unexpected(AMF)]);
}

/// The requests of a handover, for the phone with these numbers. The first two have an answer
/// that refuses them.
fn handover_requests(amf_ue_id: AmfUeNgapId, ran_ue_id: RanUeNgapId) -> [ngap::Message; 4] {
    let tai: Tai = "999-70-000001".parse().expect("an area");
    let transfer = ngap::Transfer(vec![1]);
    let session = PduSessionId::new(1).expect("a session");
    let cause = Some(WRONG_STATE);
    let required = ngap::HandoverRequired {
        amf_ue_id,
        ran_ue_id,
        handover_type: ngap::HandoverType::Within5g,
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
        container: transfer,
    };
    let notify = ngap::HandoverNotify {
        amf_ue_id,
        ran_ue_id,
        location: Some(location()),
    };
    let cancel = ngap::HandoverCancel {
        amf_ue_id,
        ran_ue_id,
        cause,
    };
    let status = ngap::UplinkRanStatusTransfer {
        amf_ue_id,
        ran_ue_id,
        status: ngap::BearerStatus(vec![1]),
    };
    [required.into(), notify.into(), cancel.into(), status.into()]
}

/// TS 38.413 §8.4.7. An old gNB that numbers packets sends it, but this one numbers none.
#[test]
fn takes_the_status_of_radio_bearers_and_ignores_it() {
    let mut bench = Bench::with_phone(7);
    let status = |amf, ran| ngap::DownlinkRanStatusTransfer {
        amf_ue_id: amf_id(amf),
        ran_ue_id: RanUeNgapId(ran),
        status: ngap::BearerStatus(vec![1]),
    };
    assert_eq!(bench.amf(status(7, 0)), []);
    let done = bench.amf(status(7, 5));
    assert_eq!(done[0], Did::ToAmf(error(Some(7), Some(5), UNKNOWN).into()));
}

/// TS 38.413 §10.4. The AMF must not wait for an answer.
#[test]
fn refuses_handovers_that_make_no_sense() {
    let (amf, ran) = (amf_id(7), RanUeNgapId(0));
    let mut bench = Bench::ready();
    let not_prepared = ngap::HandoverPreparationFailure {
        amf_ue_id: amf,
        ran_ue_id: ran,
        cause: Some(WRONG_STATE),
        diagnostics: None,
    };
    let refused = |procedure| {
        let mut refused = error(Some(7), Some(0), WRONG_STATE);
        refused.diagnostics = Some(CriticalityDiagnostics {
            procedure_code: Some(procedure),
            triggering_message: Some(TriggeringMessage::Initiating),
            ..CriticalityDiagnostics::default()
        });
        refused.into()
    };
    let answers = [not_prepared.into(), refused(11), refused(10), refused(49)];
    for (message, answer) in handover_requests(amf, ran).into_iter().zip(answers) {
        assert_eq!(bench.amf(message), [Did::ToAmf(answer), unexpected(AMF)]);
    }
}

#[test]
fn refuses_a_setup_that_the_amf_starts() {
    let mut bench = Bench::ready();
    let request = ngap::NgSetupRequest {
        gnb: ngap::GlobalGnbId {
            plmn: config().plmn,
            gnb: config().id,
        },
        name: None,
        tracking_areas: vec![ngap::SupportedTa {
            tac: config().tracking_area,
            plmns: setup_response().plmns,
        }],
        default_paging_drx: Some(ngap::PagingDrx::V32),
    };
    let failure = ngap::NgSetupFailure {
        cause: Some(WRONG_STATE),
        time_to_wait: None,
        diagnostics: None,
    };
    assert_eq!(bench.amf(request), [to_amf(failure), unexpected(AMF)]);
    assert!(bench.gnb().is_ready());
}

#[test]
fn tells_the_amf_which_elements_it_ignored() {
    let ignored = |code, part, criticality| {
        Some(CriticalityDiagnostics {
            procedure_code: Some(code),
            triggering_message: Some(part),
            procedure_criticality: Some(criticality),
            elements: vec![IeDiagnostics {
                criticality: ngap::Criticality::Notify,
                id: 65000,
                error: IeError::NotUnderstood,
            }],
        })
    };
    let notify = Cause::Protocol(CauseProtocol::AbstractSyntaxErrorIgnoreAndNotify);

    // In an Error Indication, if the message has no answer.
    let mut bench = Bench::new();
    bench.run_until(Time::ZERO);
    let did = bench.send(AMF, with_ignored_element(setup_response()));
    let mut told = error(None, None, notify);
    let part = TriggeringMessage::SuccessfulOutcome;
    told.diagnostics = ignored(21, part, ngap::Criticality::Reject);
    assert_eq!(did[1], to_amf(told));
    assert!(bench.gnb().is_ready());

    bench.phone(PHONE, connect());
    let did = bench.send(AMF, with_ignored_element(downlink_nas(7, 0)));
    let mut told = error(Some(7), Some(0), notify);
    let part = TriggeringMessage::Initiating;
    told.diagnostics = ignored(4, part, ngap::Criticality::Ignore);
    assert_eq!(
        did,
        [Did::ToPhone(PHONE, Downlink::Nas(nas(0x56))), to_amf(told)]
    );

    let start = ngap::OverloadStart {
        response: None,
        reduction: None,
    };
    let did = bench.send(AMF, with_ignored_element(start));
    let mut told = error(None, None, notify);
    told.diagnostics = ignored(22, part, ngap::Criticality::Ignore);
    assert_eq!(did[1..], [to_amf(told)]);

    // In the answer, if there is one.
    let did = bench.send(AMF, with_ignored_element(context_request(7, 0)));
    let expected = ignored(14, part, ngap::Criticality::Reject);
    assert!(
        matches!(&did[1], Did::ToAmf(ngap::Message::InitialContextSetupResponse(r))
            if r.diagnostics == expected)
    );
    let command = release(UeNgapIds::Amf(amf_id(7)));
    let did = bench.send(AMF, with_ignored_element(command));
    let expected = ignored(41, part, ngap::Criticality::Reject);
    assert!(
        matches!(&did[2], Did::ToAmf(ngap::Message::UeContextReleaseComplete(r))
            if r.diagnostics == expected)
    );
}

#[test]
fn no_debug_output_or_state_holds_the_key() {
    let mut bench = Bench::ready();
    bench.phone(PHONE, connect());
    let octets = ngap::Message::from(context_request(7, 0)).encode().unwrap();
    let length = octets.len();
    let message = Message::N2(octets);
    assert_eq!(format!("{message:?}"), format!("N2({length} octets)"));

    let did = bench.send(AMF, message);
    assert_eq!(did.len(), 3);
    let state = serde_json::to_string(bench.gnb()).unwrap();
    for text in [format!("{did:?}"), state] {
        assert!(!text.contains("171,171") && !text.contains("171, 171"));
        assert!(!text.to_lowercase().contains("abab"));
    }
}
