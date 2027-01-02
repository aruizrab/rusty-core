//! Phones that rest at their gNB, which calls them when something comes (TS 38.300 §9.2.2).

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::{ops::RangeInclusive, time::Duration};

use common::{
    Bench, Did, GNB, OTHER_GNB, PHONE, amf_id, arrive_with, config, connect, downlink_nas, good,
    nas, release, session, set_up,
    xn::{
        BETTER, CAPABILITIES, NEXT_HOP, arrived_at, connected_as, from_phone, from_upf,
        is_switched, request_of_amf, sent_away_from, switched, unknown_tunnel,
    },
};
use rusty_core_codec::{
    ngap::{
        self, Cause, CauseRadioNetwork, CellIdentity, ChainingCount, InactiveAssistance,
        InactiveReports, InitialContextSetupRequest, KGnb, ListedSession, NasNonDeliveryIndication,
        PeriodicUpdate, RrcInactiveTransitionReport, RrcState, UeContextModificationRequest,
        UeContextModificationResponse, UeContextReleaseCommand, UeContextReleaseRequest, UeNgapIds,
        UserLocation,
    },
    rrc::{HandoverCommand, InactiveRnti},
    traffic::Amount,
};
use rusty_core_crypto::{TargetCell, key};
use rusty_core_gnb::{
    Command, Config, Downlink, DropReason, Event, Message, ReleaseReason, ResumeCause, Uplink,
    WhyNoHandover,
};
use rusty_core_node::{NodeId, Time};
use rusty_core_types::STmsi;

const HERE: &str = "999-70-000001";
const ELSEWHERE: &str = "999-70-000002";
/// T380 for a phone that has to tell the core after an hour.
const HALF_AN_HOUR: u64 = 30 * 60;

fn at(seconds: u64) -> Time {
    Time::ZERO.after(Duration::from_secs(seconds))
}

fn rnti() -> InactiveRnti {
    InactiveRnti::new(1, 0)
}

fn assistance(areas: &[&str]) -> InactiveAssistance {
    let identity: STmsi = "004100000001".parse().unwrap();
    InactiveAssistance {
        index: identity.into(),
        drx: None,
        periodic_update: PeriodicUpdate::Seconds(3600),
        areas: areas.iter().map(|area| area.parse().unwrap()).collect(),
    }
}

fn context(areas: &[&str], reports: Option<InactiveReports>) -> InitialContextSetupRequest {
    InitialContextSetupRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: 0.into(),
        guami: "999-70-010041".parse().unwrap(),
        allowed_slices: config().slices,
        security_capabilities: CAPABILITIES,
        key: KGnb::from_bytes([1; 32]),
        nas: None,
        slice_rates: None,
        assistance: Some(assistance(areas)),
        reports,
    }
}

/// Lets phones rest after 2 s.
fn restful() -> Config {
    Config {
        rest_after: Some(Duration::from_secs(2)),
        ..config()
    }
}

/// A phone that is connected since the start, and may rest.
fn bench_with(config: Config, reports: Option<InactiveReports>) -> Bench {
    let mut bench = Bench::with_phone_and(7, config);
    bench.amf(context(&[ELSEWHERE, HERE], reports));
    bench.amf(set_up(vec![good(1)]));
    bench
}

fn rest() -> [Did; 2] {
    let command = Downlink::Rest {
        identity: rnti(),
        update_every: Duration::from_secs(HALF_AN_HOUR),
        neighbors: vec![],
        chaining_count: ChainingCount::default(),
    };
    [
        Did::ToPhone(PHONE, command),
        Did::Reported(Event::PhoneRests { phone: PHONE }),
    ]
}

/// The same, and the phone rests.
fn resting_with(config: Config) -> Bench {
    let mut bench = bench_with(config, None);
    assert_eq!(bench.run_until(at(2)), rest());
    bench.save_and_load();
    bench
}

fn resting() -> Bench {
    resting_with(restful())
}

fn call() -> [Did; 2] {
    [
        Did::ToPhone(PHONE, Downlink::CallResting(rnti())),
        Did::Reported(Event::RestingPhoneCalled { phone: PHONE }),
    ]
}

fn resume(bench: &mut Bench, cause: ResumeCause) -> Vec<Did> {
    let identity = rnti();
    let code = None;
    let uplink = Uplink::Resume {
        identity,
        cause,
        code,
    };
    bench.phone(PHONE, uplink)
}

fn resumed(cause: ResumeCause) -> [Did; 2] {
    [
        Did::ToPhone(PHONE, Downlink::Resumed),
        Did::Reported(Event::PhoneResumed {
            phone: PHONE,
            cause,
            from: None,
        }),
    ]
}

fn report(state: RrcState) -> Did {
    let report = RrcInactiveTransitionReport {
        amf_ue_id: amf_id(7),
        ran_ue_id: 0.into(),
        state: Some(state),
        location: Some(location()),
    };
    Did::ToAmf(report.into())
}

fn location() -> UserLocation {
    UserLocation {
        cell_plmn: config().plmn,
        cell: CellIdentity::new(config().id, 1).unwrap(),
        tai: HERE.parse().unwrap(),
        time_stamp: None,
    }
}

fn not_reached() -> [Did; 2] {
    let request = UeContextReleaseRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: 0.into(),
        sessions: Some(vec![ListedSession(session(1))]),
        cause: Some(Cause::RadioNetwork(
            CauseRadioNetwork::UeInRrcInactiveStateNotReachable,
        )),
    };
    [
        Did::ToAmf(request.into()),
        Did::Reported(Event::PhoneReleased {
            phone: PHONE,
            ran_ue_id: 0.into(),
            reason: ReleaseReason::NotReached,
        }),
    ]
}

fn hand_over() -> Command {
    Command::HandOver {
        phone: PHONE,
        to: OTHER_GNB,
        hears: true,
    }
}

fn not_handed_over() -> Did {
    Did::Reported(Event::HandoverNotStarted {
        phone: PHONE,
        to: OTHER_GNB,
        why: WhyNoHandover::NoConnection,
    })
}

fn dropped(reason: DropReason) -> Did {
    Did::Reported(Event::PacketDropped(reason))
}

fn all(parts: impl IntoIterator<Item = impl IntoIterator<Item = Did>>) -> Vec<Did> {
    parts.into_iter().flatten().collect()
}

#[test]
fn a_quiet_phone_rests() {
    let mut bench = bench_with(restful(), None);
    assert_eq!(bench.run_until(at(1)), []);
    bench.phone(PHONE, from_phone(1));
    bench.save_and_load();
    assert_eq!(bench.run_until(at(2)), []);
    assert_eq!(bench.run_until(at(3)), rest());
    // As long as it says now and then that it is there.
    assert_eq!(bench.run_until(at(3 + HALF_AN_HOUR)), []);
}

/// TS 38.331 §5.3.8.2.
#[test]
fn only_a_phone_with_a_data_session_rests() {
    let mut bench = Bench::with_phone_and(7, restful());
    bench.amf(context(&[HERE], None));
    assert_eq!(bench.run_until(at(5)), []);
    bench.amf(set_up(vec![good(1)]));
    assert_eq!(bench.run_until(at(7)), rest());
    // The only one gives its radio back.
    let mut bench = bench_with(restful(), None);
    bench.amf(release(&[1]));
    assert_eq!(bench.run_until(at(20)), []);
}

/// The AMF has to support it, and the phone has to be registered in the area of the gNB.
#[test]
fn a_phone_rests_only_where_it_may() {
    let mut without = Bench::with_phone_and(7, restful());
    without.amf(set_up(vec![good(1)]));
    assert_eq!(without.run_until(at(20)), []);

    let mut elsewhere = Bench::with_phone_and(7, restful());
    elsewhere.amf(context(&[ELSEWHERE], None));
    elsewhere.amf(set_up(vec![good(1)]));
    assert_eq!(elsewhere.run_until(at(5)), []);
    // It has updated its registration.
    let did = elsewhere.amf(modification(Some(assistance(&[HERE])), None));
    assert_eq!(did.len(), 1, "{did:?}");
    assert_eq!(elsewhere.run_until(at(6)), []);
    assert_eq!(elsewhere.run_until(at(7)), rest());

    let mut unwilling = bench_with(config(), None);
    assert_eq!(unwilling.run_until(at(20)), []);
}

fn modification(
    assistance: Option<InactiveAssistance>,
    reports: Option<InactiveReports>,
) -> UeContextModificationRequest {
    UeContextModificationRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: 0.into(),
        ue_ambr: None,
        assistance,
        reports,
    }
}

/// TS 38.413 §8.3.4.2 and §8.3.5.2.
#[test]
fn the_amf_learns_what_it_asks_for() {
    let every = RrcState::Inactive;
    let mut bench = bench_with(restful(), Some(InactiveReports::Each));
    let [command, event] = rest();
    assert_eq!(bench.run_until(at(2)), [command, event, report(every)]);
    let [answer, event] = resumed(ResumeCause::Signaling);
    assert_eq!(
        resume(&mut bench, ResumeCause::Signaling),
        [answer, event, report(RrcState::Connected)]
    );
    bench.run_until(at(4));

    let answered = |state: Option<RrcState>| {
        let response = UeContextModificationResponse {
            amf_ue_id: amf_id(7),
            ran_ue_id: 0.into(),
            state,
            location: state.map(|_| location()),
            diagnostics: None,
        };
        [Did::ToAmf(response.into())]
    };
    let ask = |reports| modification(None, reports);
    assert_eq!(bench.amf(ask(None)), answered(None));
    let once = Some(InactiveReports::OnceConnected);
    assert_eq!(bench.amf(ask(once)), answered(Some(RrcState::Inactive)));
    assert!(resume(&mut bench, ResumeCause::Data).contains(&report(RrcState::Connected)));
    // That was the only one.
    assert_eq!(bench.run_until(at(6)), rest());
    assert_eq!(
        resume(&mut bench, ResumeCause::Data),
        resumed(ResumeCause::Data)
    );
    // The phone is connected, so the answer says it all.
    assert_eq!(bench.amf(ask(once)), answered(Some(RrcState::Connected)));
    assert_eq!(bench.run_until(at(8)), rest());
    assert_eq!(
        resume(&mut bench, ResumeCause::Data),
        resumed(ResumeCause::Data)
    );
    let each = Some(InactiveReports::Each);
    assert_eq!(bench.amf(ask(each)), answered(Some(RrcState::Connected)));
    let stop = Some(InactiveReports::Stop);
    assert_eq!(bench.amf(ask(stop)), answered(Some(RrcState::Connected)));
    assert_eq!(bench.run_until(at(10)), rest());
}

/// A change that does not mention reports leaves them as they are.
#[test]
fn the_amf_asks_once_for_reports() {
    let mut bench = bench_with(restful(), Some(InactiveReports::Each));
    bench.amf(modification(Some(assistance(&[HERE])), None));
    let [command, event] = rest();
    let did = bench.run_until(at(2));
    assert_eq!(did, [command, event, report(RrcState::Inactive)]);
}

/// Only what needs the phone waits, and in its order.
#[test]
fn what_comes_for_a_resting_phone_waits_until_it_is_back() {
    let mut bench = resting();
    assert_eq!(bench.amf(downlink_nas(7, 0)), call());
    // The gNB calls once for all.
    assert_eq!(bench.send(common::UPF, from_upf(1)), []);
    assert_eq!(bench.amf(set_up(vec![good(2)])), []);
    assert_eq!(bench.amf(release(&[2])), []);
    bench.save_and_load();
    let did = resume(&mut bench, ResumeCause::Called);
    assert_eq!(did[..2], resumed(ResumeCause::Called));
    let kinds: Vec<_> = did[2..]
        .iter()
        .filter_map(|did| match did {
            Did::ToPhone(_, Downlink::Nas(_)) => Some("nas"),
            Did::ToPhone(_, Downlink::Data { .. }) => Some("data"),
            Did::ToAmf(message) => Some(message.name()),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "nas",
            "data",
            "nas",
            "PduSessionResourceSetupResponse",
            "nas",
            "PduSessionResourceReleaseResponse",
        ],
        "{did:?}"
    );
    // Nothing waits any more, and it rests again. Only the last time counts for how long it may.
    assert_eq!(bench.run_until(at(4)), rest());
    assert_eq!(bench.run_until(at(4 + HALF_AN_HOUR + 59)), []);
}

#[test]
fn an_earlier_call_does_not_count() {
    let mut bench = resting();
    assert_eq!(bench.amf(downlink_nas(7, 0)), call());
    resume(&mut bench, ResumeCause::Called);
    assert_eq!(bench.run_until(at(5)), rest());
    assert_eq!(bench.amf(downlink_nas(7, 0)), call());
    assert_eq!(bench.run_until(at(8)), []);
    assert_eq!(bench.run_until(at(9)), call());
}

/// It would be about another phone.
#[test]
fn a_message_with_wrong_numbers_does_not_wait() {
    let mut bench = resting();
    let did = bench.amf(downlink_nas(8, 0));
    assert!(!did.contains(&call()[0]), "{did:?}");
    assert_ne!(did, []);
}

/// TS 23.501 §5.3.3.2.5.
#[test]
fn a_phone_that_does_not_come_is_given_up() {
    let mut bench = resting();
    assert_eq!(bench.amf(downlink_nas(7, 0)), call());
    bench.send(common::UPF, from_upf(1));
    bench.send(GNB, Message::Command(hand_over()));
    assert_eq!(bench.run_until(at(5)), []);
    assert_eq!(bench.run_until(at(6)), call());
    bench.save_and_load();
    assert_eq!(bench.run_until(at(10)), call());
    assert_eq!(bench.run_until(at(13)), []);
    let undelivered = NasNonDeliveryIndication {
        amf_ue_id: amf_id(7),
        ran_ue_id: 0.into(),
        nas: Some(nas(0x56)),
        cause: Some(Cause::RadioNetwork(
            CauseRadioNetwork::RadioConnectionWithUeLost,
        )),
    };
    let did = bench.run_until(at(14));
    let [request, released] = not_reached();
    let Did::ToAmf(ngap::Message::NasNonDeliveryIndication(indication)) = &did[0] else {
        panic!("{did:?}");
    };
    assert_eq!(indication.nas, undelivered.nas);
    assert_eq!(
        did[1..],
        [
            dropped(DropReason::NotReached),
            request,
            released,
            not_handed_over(),
        ]
    );
    let missed: Vec<_> = bench.gnb().missed_at_rest().collect();
    let one = Amount {
        packets: 1,
        octets: 6,
    };
    assert_eq!(missed, [(PHONE, one)]);
}

/// What a phone sends as long as it takes itself for connected.
fn as_if_connected() -> [Uplink; 3] {
    [Uplink::Nas(nas(5)), from_phone(1), BETTER]
}

/// TS 38.331 §5.3.8.3: a phone goes on for 60 ms after it was told to rest.
#[test]
fn what_a_phone_sent_just_before_it_rested_arrives() {
    let moment = |after: Duration| at(2).after(after);
    let soon = Duration::from_millis(60);
    let [message, packet, better] = as_if_connected();
    let mut bench = resting();
    assert_eq!(bench.run_until(moment(soon)), []);
    let did = bench.phone(PHONE, message.clone());
    assert!(matches!(did[..], [Did::ToAmf(_)]), "{did:?}");
    let did = bench.phone(PHONE, packet);
    assert_eq!(did.len(), 1, "{did:?}");
    assert!(!did.contains(&dropped(DropReason::UnknownSession)));
    assert_eq!(bench.phone(PHONE, better), []);
    // It still rests. The gNB hears nothing of it anyway.
    assert_eq!(bench.phone(PHONE, Uplink::Silence), []);
    assert_eq!(bench.amf(downlink_nas(7, 0)), call());

    // The same after each time that it said that it is there.
    let mut bench = resting();
    bench.run_until(at(100));
    resume(&mut bench, ResumeCause::Update);
    let did = bench.phone(PHONE, message);
    assert!(matches!(did[..], [Did::ToAmf(_)]), "{did:?}");
}

/// It has not heard that it should rest, so it would not hear a call either.
#[test]
fn a_phone_that_does_not_know_that_it_rests_loses_its_connection() {
    let too_late = at(2).after(Duration::from_millis(60) + Duration::from_nanos(1));
    for uplink in as_if_connected() {
        let mut bench = resting();
        assert_eq!(bench.run_until(too_late), []);
        let did = bench.phone(PHONE, uplink.clone());
        let last = match &uplink {
            Uplink::Data { .. } => vec![dropped(DropReason::UnknownSession)],
            _ => vec![Did::Reported(Event::Unexpected { from: PHONE })],
        };
        assert_eq!(did[0], Did::ToPhone(PHONE, Downlink::NoConnection));
        assert!(
            matches!(
                did[1],
                Did::ToAmf(ngap::Message::UeContextReleaseRequest(_))
            ),
            "{did:?}"
        );
        let released = Event::PhoneReleased {
            phone: PHONE,
            ran_ue_id: 0.into(),
            reason: ReleaseReason::MissedRest,
        };
        assert_eq!(did[2], Did::Reported(released));
        assert_eq!(did[3..], last, "{uplink:?}");
        // The AMF looks for it from now on.
        let calls = bench.amf(downlink_nas(7, 0));
        assert!(!calls.contains(&call()[0]), "{calls:?}");
    }
}

/// Our choice, the same as in our UPF.
#[test]
fn only_so_many_packets_wait() {
    let mut bench = resting();
    assert_eq!(bench.send(common::UPF, from_upf(1)), call());
    for _ in 1..32 {
        assert_eq!(bench.send(common::UPF, from_upf(1)), []);
    }
    // Messages of the AMF do not count.
    assert_eq!(bench.amf(downlink_nas(7, 0)), []);
    let too_many = bench.send(common::UPF, from_upf(1));
    assert_eq!(too_many, [dropped(DropReason::Resting)]);
    let packets: Vec<_> = bench
        .gnb()
        .missed_at_rest()
        .map(|(_, it)| it.packets)
        .collect();
    assert_eq!(packets, [1]);
    let did = resume(&mut bench, ResumeCause::Called);
    let is_data = |did: &&Did| matches!(did, Did::ToPhone(_, Downlink::Data { .. }));
    assert_eq!(did.iter().filter(is_data).count(), 32);
}

/// TS 38.331 §5.3.13.8.
#[test]
fn a_phone_says_now_and_then_that_it_is_there() {
    let mut bench = resting();
    bench.run_until(at(2 + HALF_AN_HOUR));
    let [command, _] = rest();
    let still = Did::Reported(Event::PhoneStillRests { phone: PHONE });
    let did = resume(&mut bench, ResumeCause::Update);
    assert_eq!(did, [command, still]);
    bench.save_and_load();
    // It has a minute longer than it knows.
    assert_eq!(bench.run_until(at(2 + 2 * HALF_AN_HOUR + 59)), []);
    assert_eq!(
        bench.run_until(at(2 + 2 * HALF_AN_HOUR + 60)),
        not_reached()
    );
    assert_eq!(bench.gnb().missed_at_rest().count(), 0);
}

/// If something waits, the phone does not go on resting.
#[test]
fn a_phone_that_says_that_it_is_there_gets_what_waits() {
    let mut bench = resting();
    bench.send(common::UPF, from_upf(1));
    let did = resume(&mut bench, ResumeCause::Update);
    assert_eq!(did[..2], resumed(ResumeCause::Update));
    assert_eq!(did.len(), 3);

    // Nor if it may not rest here any more.
    let mut bench = resting();
    bench.amf(modification(Some(assistance(&[ELSEWHERE])), None));
    let did = resume(&mut bench, ResumeCause::Update);
    assert_eq!(did, resumed(ResumeCause::Update));
}

#[test]
fn an_unknown_phone_has_to_connect_anew() {
    let refused = [
        Did::ToPhone(PHONE, Downlink::CannotResume),
        Did::Reported(Event::PhoneNotResumed { phone: PHONE }),
    ];
    let mut bench = Bench::ready_with(restful());
    assert_eq!(resume(&mut bench, ResumeCause::Data), refused);
    let mut bench = resting();
    let identity = InactiveRnti::new(2, 0);
    let cause = ResumeCause::Data;
    let uplink = Uplink::Resume {
        identity,
        cause,
        code: None,
    };
    let did = bench.phone(PHONE, uplink);
    assert_eq!(did, refused);
    // The gNB does not know who that was.
    assert_eq!(resume(&mut bench, cause), resumed(cause));
}

/// It did not hear the answer.
#[test]
fn a_phone_can_ask_twice() {
    let mut bench = resting();
    resume(&mut bench, ResumeCause::Data);
    let did = resume(&mut bench, ResumeCause::Data);
    assert_eq!(did, [Did::ToPhone(PHONE, Downlink::Resumed)]);
}

/// The phone has to learn that its connection ends.
#[test]
fn a_phone_that_is_quiet_for_longer_comes_back_to_be_let_go() {
    let mut bench = resting_with(Config {
        inactivity_timer: Some(Duration::from_secs(10)),
        ..restful()
    });
    assert_eq!(bench.run_until(at(9)), []);
    assert_eq!(bench.run_until(at(10)), call());
    let did = resume(&mut bench, ResumeCause::Called);
    let request = UeContextReleaseRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: 0.into(),
        sessions: Some(vec![ListedSession(session(1))]),
        cause: Some(Cause::RadioNetwork(CauseRadioNetwork::UserInactivity)),
    };
    let expected = all([
        resumed(ResumeCause::Called).into(),
        vec![Did::ToAmf(request.into())],
    ]);
    assert_eq!(did, expected);

    // To come back counts as a use.
    let mut bench = resting_with(Config {
        inactivity_timer: Some(Duration::from_secs(10)),
        ..restful()
    });
    bench.run_until(at(5));
    resume(&mut bench, ResumeCause::Data);
    assert_eq!(bench.run_until(at(14)), rest());
    assert_eq!(bench.run_until(at(15)), call());
}

/// It is asked for once, however often the phone was called for it.
#[test]
fn a_phone_that_comes_back_to_say_something_is_not_let_go() {
    let resting = || {
        let mut bench = resting_with(Config {
            inactivity_timer: Some(Duration::from_secs(3)),
            ..restful()
        });
        // It has been quiet for long enough twice.
        let did = bench.run_until(at(6));
        assert_eq!(did.iter().filter(|did| **did == call()[0]).count(), 1);
        bench
    };
    let releases = |did: &[Did]| {
        let is_release =
            |did: &&Did| matches!(did, Did::ToAmf(ngap::Message::UeContextReleaseRequest(_)));
        did.iter().filter(is_release).count()
    };
    for (cause, expected) in [
        (ResumeCause::Called, 1),
        (ResumeCause::Update, 1),
        (ResumeCause::Data, 0),
        (ResumeCause::Signaling, 0),
    ] {
        assert_eq!(
            releases(&resume(&mut resting(), cause)),
            expected,
            "{cause:?}"
        );
    }
    // Something came for it meanwhile.
    let mut bench = resting();
    bench.send(common::UPF, from_upf(1));
    assert_eq!(releases(&resume(&mut bench, ResumeCause::Called)), 0);
}

/// It is asked for once, although the phone had been quiet for long enough by itself. And a quiet phone does not
/// begin to rest while the gNB waits for the AMF.
#[test]
fn a_phone_is_let_go_once_before_the_gnb_is_switched_off() {
    let releases = |did: &[Did]| -> Vec<_> {
        let cause = |did: &Did| match did {
            Did::ToAmf(ngap::Message::UeContextReleaseRequest(request)) => request.cause,
            _ => None,
        };
        did.iter().filter_map(cause).collect()
    };
    let operator = Cause::Misc(ngap::CauseMisc::OmIntervention);
    let switch_off = || Message::Command(Command::SwitchOff);

    let mut bench = resting_with(Config {
        inactivity_timer: Some(Duration::from_secs(3)),
        ..restful()
    });
    bench.run_until(at(3));
    bench.send(NodeId::new(0, 0), switch_off());
    let did = resume(&mut bench, ResumeCause::Called);
    assert_eq!(releases(&did), [operator]);

    let mut bench = bench_with(restful(), None);
    let did = bench.send(NodeId::new(0, 0), switch_off());
    assert_eq!(releases(&did), [operator]);
    assert_eq!(bench.run_until(at(4)), []);
}

/// It hears only calls. What it misses, it learns when it comes back.
#[test]
fn a_resting_phone_is_told_nothing() {
    let to_phone = |did: &Did| matches!(did, Did::ToPhone(..));
    let mut bench = resting();
    let did = bench.send(common::UPF, unknown_tunnel());
    assert!(!did.iter().any(to_phone), "{did:?}");
    assert!(
        did.iter().any(|did| matches!(did, Did::ToAmf(_))),
        "{did:?}"
    );

    let mut bench = resting();
    bench.send(common::UPF, from_upf(1));
    bench.amf(downlink_nas(7, 0));
    bench.send(GNB, Message::Command(hand_over()));
    let did = bench.amf(UeContextReleaseCommand {
        ue_ids: UeNgapIds::Pair {
            amf: amf_id(7),
            ran: 0.into(),
        },
        cause: Some(Cause::RadioNetwork(CauseRadioNetwork::SuccessfulHandover)),
    });
    assert!(!did.iter().any(to_phone), "{did:?}");
    assert!(did.contains(&dropped(DropReason::NotReached)));
    // The AMF knows by itself that its message did not arrive.
    let is_indication =
        |did: &Did| matches!(did, Did::ToAmf(ngap::Message::NasNonDeliveryIndication(_)));
    assert!(!did.iter().any(is_indication), "{did:?}");
    assert!(did.contains(&not_handed_over()), "{did:?}");
    assert_eq!(bench.gnb().known_phones(), 0);
    assert_eq!(bench.gnb().missed_at_rest().count(), 1);
    // Neither call nor guard is left.
    assert_eq!(bench.run_until(at(10 * HALF_AN_HOUR)), []);
    let did = resume(&mut bench, ResumeCause::Called);
    assert_eq!(did[0], Did::ToPhone(PHONE, Downlink::CannotResume));
}

#[test]
fn a_phone_that_connects_anew_does_not_rest_any_more() {
    let mut bench = resting();
    bench.amf(downlink_nas(7, 0));
    bench.phone(PHONE, connect());
    bench.amf(downlink_nas(8, 1));
    let did = bench.run_until(at(60));
    assert!(!did.contains(&call()[0]), "{did:?}");
}

/// The commands of the operator are for phones that use their radio.
#[test]
fn a_command_waits_for_the_phone() {
    let phone = PHONE;
    let gnb = OTHER_GNB;
    let sessions = Vec::new();
    let commands = [
        hand_over(),
        Command::AddSecond {
            phone,
            gnb,
            sessions: sessions.clone(),
            hears: true,
        },
        Command::MoveSessions {
            phone,
            to_second: sessions.clone(),
            to_first: sessions,
        },
        Command::ReleaseSecond { phone },
        Command::ReplaceSecond { phone, gnb },
    ];
    for command in commands {
        let mut awake = bench_with(config(), None);
        awake.run_until(at(2));
        let expected = awake.send(GNB, Message::Command(command.clone()));
        assert_ne!(expected, []);
        let mut bench = resting();
        let did = bench.send(GNB, Message::Command(command.clone()));
        assert_eq!(did, call(), "{command:?}");
        let did = resume(&mut bench, ResumeCause::Called);
        assert_eq!(did[2..], expected, "{command:?}");
    }
    let mut bench = resting();
    let did = bench.send(GNB, Message::Command(Command::TakePhones(Some(1))));
    assert_eq!(did, []);
}

fn is_told_to_rest(bench: &mut Bench, seconds: RangeInclusive<u64>) -> bool {
    bench.run_until(at(*seconds.start()));
    let did = bench.run_until(at(*seconds.end()));
    let is_rest = |did: &Did| matches!(did, Did::ToPhone(_, Downlink::Rest { .. }));
    did.iter().any(is_rest)
}

/// Such a phone is about to change its gNB, or just did.
#[test]
fn a_phone_on_its_way_does_not_rest() {
    let restful = || connected_as(restful());
    let mut leaving = restful();
    leaving.phone(PHONE, connect());
    leaving.amf(downlink_nas(7, 0));
    leaving.amf(context(&[HERE], None));
    leaving.amf(set_up(vec![good(5)]));
    let mut leaving = sent_away_from(leaving);
    assert!(!is_told_to_rest(&mut leaving, 0..=2));

    // The AMF has not switched its path yet, and says with that how it may rest.
    let mut arriving = arrived_at(restful());
    assert!(!is_told_to_rest(&mut arriving, 0..=2));
    let mut switched = switched();
    switched.assistance = Some(assistance(&[HERE]));
    switched.reports = Some(InactiveReports::Each);
    let did = arriving.amf(switched);
    let mut expected = vec![report(RrcState::Connected)];
    expected.extend(is_switched());
    assert_eq!(did, expected);
    let mut arriving_later = arriving;
    assert!(is_told_to_rest(&mut arriving_later, 2..=4));

    // A second request for the path is on its way, and the phone could wake up somewhere else.
    let mut asked_twice = arrived_at(connected_as(self::restful()));
    asked_twice.run_until(at(4));
    let mut answer = common::xn::switched();
    answer.assistance = Some(assistance(&[HERE]));
    asked_twice.amf(answer);
    assert!(!is_told_to_rest(&mut asked_twice, 5..=12));
    assert!(is_told_to_rest(&mut asked_twice, 12..=15));
}

fn request_with_assistance() -> ngap::HandoverRequest {
    let mut request = request_of_amf(vec![ngap::SessionToTakeOver {
        session: session(1),
        slice: config().slices[0],
        transfer: common::wanted().encode().unwrap(),
    }]);
    request.assistance = Some(assistance(&[HERE]));
    request.reports = Some(InactiveReports::Each);
    request
}

/// The AMF says it to the new gNB when it prepares the handover.
#[test]
fn a_phone_that_was_handed_over_through_the_amf_can_rest() {
    let mut bench = Bench::ready_with(restful());
    let did = bench.amf(request_with_assistance());
    let Some(identity) = did.iter().find_map(|did| match did {
        Did::ToAmf(ngap::Message::HandoverRequestAcknowledge(answer)) => {
            let container = ngap::TargetContainer::decode(&answer.container.0).unwrap();
            Some(HandoverCommand::decode(&container.rrc.0).unwrap().identity)
        }
        _ => None,
    }) else {
        panic!("{did:?}");
    };
    let cell = TargetCell::new(1, 632_628).unwrap();
    let key = key::KGnb::from_bytes(NEXT_HOP).for_target(cell);
    bench.phone(PHONE, arrive_with(identity, &key));
    let did = bench.run_until(at(2));
    assert!(did.contains(&report(RrcState::Inactive)), "{did:?}");
}

#[test]
fn nothing_stays_of_a_phone_that_does_not_arrive() {
    let known =
        |bench: &Bench| serde_json::to_value(bench.gnb()).unwrap()["rests"]["known"].clone();
    let mut bench = Bench::ready_with(restful());
    bench.amf(request_with_assistance());
    assert_ne!(known(&bench), serde_json::json!({}));
    bench.run_until(at(3600));
    assert_eq!(known(&bench), serde_json::json!({}));
}

/// TS 38.413 §8.4.4.2: the state of a phone that has just come is a report too, also where phones never rest.
#[test]
fn the_amf_learns_that_a_phone_is_connected_at_its_new_gnb() {
    let connected = report(RrcState::Connected);
    for config in [config(), restful()] {
        for (reports, is_told) in [
            (None, false),
            (Some(InactiveReports::Stop), false),
            (Some(InactiveReports::OnceConnected), true),
            (Some(InactiveReports::Each), true),
        ] {
            let rests = config.rest_after.is_some();
            let mut bench = arrived_at(connected_as(config.clone()));
            let mut answer = switched();
            answer.assistance = Some(assistance(&[HERE]));
            answer.reports = reports;
            let did = bench.amf(answer);
            assert_eq!(did.contains(&connected), is_told, "{reports:?}");
            // Only one of them wants more than that.
            let later = bench.run_until(at(10));
            let is_told = later.contains(&report(RrcState::Inactive));
            let wants_more = reports == Some(InactiveReports::Each);
            assert_eq!(is_told, rests && wants_more, "{reports:?}");
            if rests {
                let back = resume(&mut bench, ResumeCause::Data);
                assert_eq!(back.contains(&connected), wants_more, "{reports:?}");
            }
        }
    }
}
