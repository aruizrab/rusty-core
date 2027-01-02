//! What a gNB does as the second one of a phone. The test plays the first one and the phone. The
//! other side is in `second.rs`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use core::{num::NonZeroU64, time::Duration};

use common::{
    Bench, Did, GNB, OTHER_GNB, OTHER_PHONE, PHONE, THIRD_GNB, UPF, arrive_with, config, connect,
    flow, session,
    xn::{
        GUEST_KEY as KEY, about, accept as accept_handover, after, arrive as arrive_for_good,
        connected, connected_as, connected_with, for_the_phone, from_phone, from_upf,
        guest_request as request, guest_session as to_add, not_connected, radio, unexpected,
        unknown_tunnel, with_session, xn,
    },
};
use rusty_core_codec::{
    gtpu::Packet,
    ngap::{KGnb, QosFlow, RanUeNgapId, Transfer, Tunnel, TunnelAddress},
    rrc::{self, SecondGnbCommand},
    session::{BitRate, FlowRates},
    xnap::{
        self, Activity, ActivityNotification, AddedSession, Cause, CauseProtocol,
        CauseRadioNetwork, CauseTransport, Changed, NotAdded, NotChanged, Outcome, PhoneChange,
        RefusedSession, ReleasedSessions, SNodeAdditionRequest, SNodeAdditionRequestAcknowledge,
        SNodeAdditionRequestReject, SNodeChangeConfirm, SNodeChangeRefuse, SNodeChangeRequired,
        SNodeModificationConfirm, SNodeModificationRefuse, SNodeModificationRequest,
        SNodeModificationRequestAcknowledge, SNodeModificationRequestReject,
        SNodeModificationRequired, SNodeReconfigurationComplete, SNodeReleaseConfirm,
        SNodeReleaseRequest, SNodeReleaseRequestAcknowledge, SNodeReleaseRequired, SessionToAdd,
        SessionToChange, SessionToSetUp, UeContextRelease, UeXnapId, XnSetupRequest,
    },
};
use rusty_core_crypto::key;
use rusty_core_gnb::{
    Capacity, Command, Config, DataSession, Downlink, DropReason, Event, Message, Timer, Uplink,
};
use rusty_core_node::{Ctx, Effect, EventId, Input, Node, NodeId, Time, Underway};
use rusty_core_sim::{Randomness, Seed};
use rusty_core_types::{PduSessionId, Teid};
use serde_json::json;

/// The number that the first gNB gives the phone.
const FIRST: UeXnapId = UeXnapId(9);
/// The number that the phone gets here.
const HERE: UeXnapId = UeXnapId(1);
const NEXT_KEY: [u8; 32] = [0x22; 32];
const WRONG_STATE: Cause = Cause::Protocol(CauseProtocol::MessageNotCompatibleWithReceiverState);
const UNKNOWN: Cause = Cause::RadioNetwork(CauseRadioNetwork::UnknownPduSessionId);
const NO_SLICE: Cause = Cause::RadioNetwork(CauseRadioNetwork::SliceNotSupportedByNgRan);

fn some(sessions: &[u8]) -> Vec<PduSessionId> {
    sessions.iter().map(|number| session(*number)).collect()
}

/// This one is in a slice that the gNB does not have.
fn impossible(number: u8) -> SessionToAdd {
    let SessionToAdd(possible) = to_add(number);
    SessionToAdd(SessionToSetUp {
        slice: "7".parse().unwrap(),
        ..possible
    })
}

fn to_first(message: impl Into<xnap::Message>) -> Did {
    Did::ToGnb(OTHER_GNB, message.into())
}

fn added(number: u8, tunnel: u32) -> AddedSession {
    AddedSession {
        protected: None,
        session: session(number),
        downlink: Tunnel {
            address: TunnelAddress::V4(config().n3_address),
            teid: Teid(tunnel),
        },
        forwarding: None,
        failed_flows: vec![],
    }
}

fn accepted(added: Vec<AddedSession>) -> SNodeAdditionRequestAcknowledge {
    SNodeAdditionRequestAcknowledge {
        first_id: FIRST,
        second_id: HERE,
        added: Some(added),
        not_added: None,
        container: command(1),
        diagnostics: None,
    }
}

fn command(identity: u16) -> Transfer {
    Transfer(SecondGnbCommand { identity }.encode().to_vec())
}

const EXPECTED: Did = Did::Reported(Event::GuestExpected { gnb: OTHER_GNB });
const ARRIVED: Did = Did::Reported(Event::GuestArrived { phone: PHONE });
const CHANGED: Did = Did::Reported(Event::GuestChanged { gnb: OTHER_GNB });
const LEFT: Did = Did::Reported(Event::GuestLeft {
    gnb: OTHER_GNB,
    phone: Some(PHONE),
});
const NEVER_CAME: Did = Did::Reported(Event::GuestLeft {
    gnb: OTHER_GNB,
    phone: None,
});
const IGNORED: Did = Did::Reported(Event::CommandIgnored { phone: PHONE });

const fn not_changed(cause: Cause) -> Did {
    Did::Reported(Event::GuestNotChanged {
        gnb: OTHER_GNB,
        cause: Some(cause),
    })
}

fn welcome() -> Did {
    Did::ToPhone(PHONE, Downlink::Arrived)
}

fn arrive(identity: u16, key: [u8; 32]) -> Uplink {
    arrive_with(identity, &key::KGnb::from_bytes(key))
}

fn complete(outcome: Outcome) -> SNodeReconfigurationComplete {
    SNodeReconfigurationComplete {
        first_id: FIRST,
        second_id: HERE,
        outcome: Some(outcome),
    }
}

/// The phone has the sessions 5 and 6 here, but has not come.
fn expecting() -> Bench {
    expecting_in(connected())
}

fn expecting_in(mut bench: Bench) -> Bench {
    let done = xn(&mut bench, OTHER_GNB, request(vec![to_add(5), to_add(6)]));
    let answer = accepted(vec![added(5, 1), added(6, 2)]);
    assert_eq!(done, [to_first(answer), EXPECTED]);
    bench.save_and_load();
    assert_eq!(bench.gnb().guests().count(), 0);
    bench
}

fn serving() -> Bench {
    let mut bench = expecting();
    let done = bench.phone(PHONE, arrive(1, KEY));
    assert_eq!(done, [welcome(), ARRIVED]);
    let done = xn(&mut bench, OTHER_GNB, complete(Outcome::Applied(None)));
    assert_eq!(done, []);
    assert_serves(&bench, &[5, 6]);
    bench
}

/// The first gNB hears that a guest cannot stay, and goes on alone.
#[test]
fn guests_leave_a_gnb_that_is_switched_off() {
    let mut bench = serving();
    let command = Message::Command(Command::SwitchOff);
    let done = bench.send(NodeId::new(0, 0), command);
    assert_eq!(done[0], Did::Reported(Event::SwitchingOff));
    assert_eq!(done[1], LEFT);
    let stops = stops(CauseRadioNetwork::SwitchOffOngoing);
    assert_eq!(done[2..], [Did::ToGnb(OTHER_GNB, stops.into())]);
    assert_eq!(xn(&mut bench, OTHER_GNB, MAY_STOP), []);
    let later = Time::ZERO.after(std::time::Duration::from_millis(100));
    assert_eq!(
        bench.run_until(later),
        [Did::Reported(Event::ReadyToSwitchOff)]
    );
}

#[track_caller]
fn assert_serves(bench: &Bench, sessions: &[u8]) {
    let guests: Vec<_> = bench.gnb().guests().collect();
    assert_eq!(guests, [(PHONE, OTHER_GNB)]);
    assert_eq!(sessions_here(bench), some(sessions));
}

fn sessions_here(bench: &Bench) -> Vec<PduSessionId> {
    bench
        .gnb()
        .guest_sessions(PHONE)
        .map(|(id, _)| id)
        .collect()
}

#[track_caller]
fn assert_forgotten(bench: &mut Bench) {
    assert_eq!(bench.gnb().known_guests(), 0);
    // Nothing about it stays in the memory of the gNB.
    let state = serde_json::to_value(bench.gnb()).unwrap();
    let nothing = json!({"all": {}, "numbers": {}, "phones": {}});
    assert_eq!(state["guests"], nothing);
    assert_eq!(state["connections"]["held"], json!([]));
    assert_eq!(state["sessions"]["sessions"], json!([]));
    assert_eq!(state["handovers"]["coming"], json!({}));
    assert_eq!(bench.gnb().guests().count(), 0);
    let later = bench.0.now().after(Duration::from_secs(100));
    assert_eq!(bench.run_until(later), []);
}

const fn stops(cause: CauseRadioNetwork) -> SNodeReleaseRequired {
    SNodeReleaseRequired {
        first_id: FIRST,
        second_id: HERE,
        cause: Some(radio(cause)),
    }
}

const MAY_STOP: SNodeReleaseConfirm = SNodeReleaseConfirm {
    released: None,
    first_id: FIRST,
    second_id: HERE,
    diagnostics: None,
};

const MAY_FORGET: UeContextRelease = UeContextRelease {
    source_id: HERE,
    target_id: FIRST,
};

const fn stop(second_id: Option<UeXnapId>) -> SNodeReleaseRequest {
    SNodeReleaseRequest {
        first_id: FIRST,
        second_id,
        cause: Some(radio(CauseRadioNetwork::NormalRelease)),
    }
}

const fn stopped(second_id: Option<UeXnapId>) -> SNodeReleaseRequestAcknowledge {
    SNodeReleaseRequestAcknowledge {
        first_id: FIRST,
        second_id,
        diagnostics: None,
    }
}

fn operator(bench: &mut Bench, command: Command) -> Vec<Did> {
    bench.send(GNB, Message::Command(command))
}

/// TS 38.423 §8.3.1.2, §8.3.2.2. What comes first does not matter.
#[test]
fn a_phone_uses_this_gnb_too() {
    let mut bench = serving();
    assert_eq!(bench.gnb().known_phones(), 0);
    assert_eq!(bench.run_until(after(60)), []);

    let mut bench = expecting();
    assert_eq!(
        xn(&mut bench, OTHER_GNB, complete(Outcome::Applied(None))),
        []
    );
    let done = bench.phone(PHONE, arrive(1, KEY));
    assert_eq!(done, [welcome(), ARRIVED]);
    assert_eq!(bench.run_until(after(60)), []);
    assert_serves(&bench, &[5, 6]);
    // Only one phone has this number, also among those that connect here.
    let done = bench.phone(OTHER_PHONE, connect());
    let Did::Reported(Event::PhoneConnected { ran_ue_id, .. }) = &done[1] else {
        panic!("{done:?}");
    };
    assert_eq!(ran_ue_id.0, 1);
}

/// TS 33.501 §6.10.2.1. The radio is not encrypted, so the gNB checks the key when the phone comes.
#[test]
fn only_a_phone_with_the_key_can_come() {
    let refused = Did::Reported(Event::ArrivalRefused { phone: PHONE });
    let tries = [
        (arrive(1, NEXT_KEY), refused),
        (arrive(2, KEY), unexpected(PHONE)),
    ];
    for (wrong, event) in tries {
        let mut bench = expecting();
        let done = bench.phone(PHONE, wrong);
        let refusal = Did::ToPhone(PHONE, Downlink::Release);
        assert_eq!(done, [refusal, event]);
        // The right one still can.
        let done = bench.phone(PHONE, arrive(1, KEY));
        assert_eq!(done, [welcome(), ARRIVED]);
        // Once.
        let done = bench.phone(PHONE, arrive(1, KEY));
        assert_eq!(done, [unexpected(PHONE)]);
        assert_serves(&bench, &[5, 6]);
    }
}

#[test]
fn a_session_that_does_not_work_stays_at_the_first_gnb() {
    let mut bench = connected();
    let done = xn(
        &mut bench,
        OTHER_GNB,
        request(vec![impossible(5), to_add(6)]),
    );
    let refused = RefusedSession {
        session: session(5),
        cause: Some(radio(CauseRadioNetwork::SliceNotSupportedByNgRan)),
    };
    let answer = SNodeAdditionRequestAcknowledge {
        not_added: Some(NotAdded(vec![refused])),
        ..accepted(vec![added(6, 1)])
    };
    assert_eq!(done, [to_first(answer), EXPECTED]);
}

/// TS 38.423 §8.3.1.3.
#[test]
fn a_gnb_that_cannot_serve_a_phone_says_so() {
    let refused = |cause| {
        let refusal = SNodeAdditionRequestReject {
            first_id: FIRST,
            second_id: HERE,
            cause: Some(cause),
            diagnostics: None,
        };
        let gnb = OTHER_GNB;
        [
            to_first(refusal),
            Did::Reported(Event::GuestNotTaken { gnb, cause }),
        ]
    };
    let mut bench = connected();
    let done = xn(&mut bench, OTHER_GNB, request(vec![impossible(5)]));
    let cause = radio(CauseRadioNetwork::SliceNotSupportedByNgRan);
    assert_eq!(done, refused(cause));
    assert_forgotten(&mut bench);

    let mut bench = not_connected(None);
    let done = xn(&mut bench, OTHER_GNB, request(vec![to_add(5)]));
    assert_eq!(done, refused(WRONG_STATE));
    // The AMF is gone.
    let mut bench = connected();
    bench.send(common::AMF, Message::N2Lost);
    let done = xn(&mut bench, OTHER_GNB, request(vec![to_add(5)]));
    assert_eq!(done, refused(WRONG_STATE));
    // The gNB is about to go too.
    let mut bench = connected();
    bench.send(NodeId::new(0, 0), Message::Command(Command::SwitchOff));
    let done = xn(&mut bench, OTHER_GNB, request(vec![to_add(5)]));
    assert_eq!(done, refused(radio(CauseRadioNetwork::SwitchOffOngoing)));
}

fn take_at_most(bench: &mut Bench, phones: u32) {
    let gnb = bench.0.node_mut(GNB).expect("the gNB exists");
    gnb.set_most_phones(Some(phones));
}

/// A guest needs a place in the cell as any other phone.
#[test]
fn a_full_cell_takes_no_guests() {
    let mut bench = connected();
    take_at_most(&mut bench, 0);
    let done = xn(&mut bench, OTHER_GNB, request(vec![to_add(5)]));
    let cause = radio(CauseRadioNetwork::NoRadioResourcesAvailable);
    let refusal = SNodeAdditionRequestReject {
        first_id: FIRST,
        second_id: HERE,
        cause: Some(cause),
        diagnostics: None,
    };
    let gnb = OTHER_GNB;
    let expected = [
        Did::Reported(Event::Full),
        Did::Reported(Event::Refused),
        to_first(refusal),
        Did::Reported(Event::GuestNotTaken { gnb, cause }),
    ];
    assert_eq!(done, expected);
    assert_forgotten(&mut bench);
}

#[test]
fn a_guest_fills_the_cell_until_it_leaves() {
    for is_here in [false, true] {
        let mut bench = if is_here { serving() } else { expecting() };
        take_at_most(&mut bench, 2);
        let connects = |bench: &mut Bench, phone| {
            let done = bench.phone(phone, connect());
            matches!(
                done.last(),
                Some(Did::Reported(Event::PhoneConnected { .. }))
            )
        };
        let third = NodeId::new(PHONE.group(), 99);
        assert!(connects(&mut bench, OTHER_PHONE), "{is_here}");
        assert!(!connects(&mut bench, third), "{is_here}");
        let done = xn(&mut bench, OTHER_GNB, stop(None));
        assert_eq!(done.last(), Some(&Did::Reported(Event::Free)), "{is_here}");
        assert!(connects(&mut bench, third), "{is_here}");
    }
}

/// TS 38.423 §8.3.1.4: the first gNB counts on the timer of the second one.
#[test]
fn the_gnb_does_not_wait_for_a_phone_for_ever() {
    let overall = CauseRadioNetwork::TxnDcOverallExpiry;
    // Neither of the two is enough.
    for (did_come, is_told) in [(false, false), (true, false), (false, true)] {
        let mut bench = expecting();
        if did_come {
            bench.phone(PHONE, arrive(1, KEY));
        }
        if is_told {
            xn(&mut bench, OTHER_GNB, complete(Outcome::Applied(None)));
        }
        let end = if did_come { LEFT } else { NEVER_CAME };
        assert_eq!(bench.run_until(after(14)), []);
        let done = bench.run_until(after(15));
        assert_eq!(done, [end, to_first(stops(overall))]);
        // Now the phone cannot come any more.
        let done = bench.phone(PHONE, arrive(1, KEY));
        assert_eq!(done.last(), Some(&unexpected(PHONE)));
        assert_eq!(bench.gnb().guests().count(), 0);
        assert_eq!(sessions_here(&bench), []);
        // Nobody answers.
        for seconds in [30, 45] {
            let done = bench.run_until(after(seconds));
            assert_eq!(done, [to_first(stops(overall))]);
        }
        let gnb = OTHER_GNB;
        assert_eq!(
            bench.run_until(after(60)),
            [Did::Reported(Event::SecondGnbNotAnswered { gnb })]
        );
        assert_forgotten(&mut bench);
    }
}

/// The phone did not do what the first gNB told it (TS 38.423 §8.3.2.2).
#[test]
fn a_phone_that_does_not_come_is_forgotten() {
    let mut bench = expecting();
    let rejected = || Outcome::Rejected(WRONG_STATE);
    let done = xn(&mut bench, OTHER_GNB, complete(rejected()));
    assert_eq!(done, [NEVER_CAME]);
    assert_forgotten(&mut bench);
    let done = xn(&mut bench, OTHER_GNB, complete(rejected()));
    assert_eq!(done, [unexpected(OTHER_GNB)]);

    // Later, this is no answer to anything.
    let mut bench = serving();
    let done = xn(&mut bench, OTHER_GNB, complete(rejected()));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    let done = xn(&mut bench, THIRD_GNB, complete(rejected()));
    assert_eq!(done, [unexpected(THIRD_GNB)]);
    assert_serves(&bench, &[5, 6]);
}

/// TS 38.423 §8.3.6.2.
#[test]
fn the_first_gnb_ends_it() {
    // It may not know the number from here.
    for number in [Some(HERE), None] {
        let mut bench = serving();
        let done = xn(&mut bench, OTHER_GNB, stop(number));
        assert_eq!(done, [LEFT, to_first(stopped(Some(HERE)))]);
        assert_eq!(sessions_here(&bench), []);
        assert_eq!(bench.gnb().guests().count(), 0);
        // It asks again if the answer is lost.
        let done = xn(&mut bench, OTHER_GNB, stop(number));
        assert_eq!(done, [to_first(stopped(Some(HERE)))]);
        assert_eq!(bench.gnb().known_guests(), 1);
        assert_eq!(xn(&mut bench, OTHER_GNB, MAY_FORGET), []);
        let done = xn(&mut bench, OTHER_GNB, stop(number));
        assert_eq!(done, [to_first(stopped(number))]);
        assert_forgotten(&mut bench);
    }
    // Nobody says that the gNB may forget the phone.
    let mut bench = serving();
    xn(&mut bench, OTHER_GNB, stop(None));
    assert_eq!(bench.run_until(after(39)), []);
    assert_eq!(bench.gnb().known_guests(), 1);
    assert_eq!(bench.run_until(after(40)), []);
    assert_forgotten(&mut bench);
}

/// TS 38.423 §8.3.6.4: a request to release something unknown is ignored. The one to serve the phone
/// can come after it.
#[test]
fn a_request_that_comes_after_its_end_is_ignored() {
    let mut bench = connected();
    let done = xn(&mut bench, OTHER_GNB, stop(None));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    let done = xn(&mut bench, OTHER_GNB, request(vec![to_add(5)]));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    assert_forgotten(&mut bench);

    let mut bench = serving();
    let done = xn(&mut bench, OTHER_GNB, request(vec![to_add(5)]));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    // It means the phone of another gNB, or one with another number.
    let done = xn(&mut bench, THIRD_GNB, stop(Some(HERE)));
    assert_eq!(done, [unexpected(THIRD_GNB)]);
    let wrong = SNodeReleaseRequest {
        first_id: UeXnapId(8),
        ..stop(Some(HERE))
    };
    let done = xn(&mut bench, OTHER_GNB, wrong);
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    assert_eq!(
        xn(&mut bench, OTHER_GNB, MAY_FORGET),
        [unexpected(OTHER_GNB)]
    );
    assert_serves(&bench, &[5, 6]);

    let mut bench = not_connected(None);
    let done = xn(&mut bench, OTHER_GNB, stop(None));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    let done = xn(&mut bench, OTHER_GNB, stop(None));
    assert_eq!(done, [unexpected(OTHER_GNB)]);
}

/// TS 38.423 §8.3.7.2.
#[test]
fn the_gnb_ends_it() {
    let normal = CauseRadioNetwork::NormalRelease;
    let release = || Command::ReleaseSecond { phone: PHONE };
    let mut bench = serving();
    let done = operator(&mut bench, release());
    assert_eq!(done, [LEFT, to_first(stops(normal))]);
    assert_eq!(operator(&mut bench, release()), [IGNORED]);
    assert_eq!(xn(&mut bench, THIRD_GNB, MAY_STOP), [unexpected(THIRD_GNB)]);
    assert_eq!(xn(&mut bench, OTHER_GNB, MAY_STOP), []);
    assert_eq!(bench.gnb().known_guests(), 1);
    assert_eq!(xn(&mut bench, OTHER_GNB, MAY_STOP), [unexpected(OTHER_GNB)]);
    assert_eq!(xn(&mut bench, OTHER_GNB, MAY_FORGET), []);
    assert_forgotten(&mut bench);

    // The gNB does not wait for that for ever.
    let mut bench = serving();
    operator(&mut bench, release());
    bench.run_until(after(10));
    xn(&mut bench, OTHER_GNB, MAY_STOP);
    assert_eq!(bench.run_until(after(49)), []);
    assert_eq!(bench.gnb().known_guests(), 1);
    assert_eq!(bench.run_until(after(50)), []);
    assert_forgotten(&mut bench);
}

fn change(change: PhoneChange) -> SNodeModificationRequest {
    SNodeModificationRequest {
        first_id: FIRST,
        second_id: HERE,
        cause: Some(radio(CauseRadioNetwork::Unspecified)),
        change: Some(change),
    }
}

fn to_release(number: u8) -> RefusedSession {
    RefusedSession {
        session: session(number),
        cause: None,
    }
}

fn to_change(number: u8) -> SessionToChange {
    SessionToChange {
        session: session(number),
        ambr: None,
        uplink: None,
        flows: vec![flow(1, 8)],
        released: vec![],
    }
}

fn is_changed(changed: Changed) -> SNodeModificationRequestAcknowledge {
    SNodeModificationRequestAcknowledge {
        first_id: FIRST,
        second_id: HERE,
        changed: Some(changed),
        not_changed: None,
        container: None,
        diagnostics: None,
    }
}

fn no_change(cause: Cause) -> Did {
    to_first(SNodeModificationRequestReject {
        first_id: FIRST,
        second_id: HERE,
        cause: Some(cause),
        diagnostics: None,
    })
}

/// The two gNBs would have different flows.
#[test]
fn a_flow_that_the_guest_does_not_have_cannot_be_changed() {
    let mut bench = serving();
    let request = change(PhoneChange {
        to_change: vec![SessionToChange {
            flows: vec![flow(1, 8), flow(2, 8)],
            ..to_change(5)
        }],
        ..PhoneChange::default()
    });
    let unknown = radio(CauseRadioNetwork::UnknownPduSessionId);
    let before: Vec<_> = data(&bench);
    assert_eq!(xn(&mut bench, OTHER_GNB, request), [no_change(unknown)]);
    assert_eq!(data(&bench), before);
}

/// The runtime asks for flows to find out what goes first in a full cell.
#[test]
fn knows_the_flows_of_a_guest() {
    let bench = serving();
    let known = |phone, number, id| bench.gnb().flow(phone, session(number), flow(id, 9).id);
    assert_eq!(known(PHONE, 5, 1), Some(&flow(1, 9)));
    assert_eq!(known(PHONE, 5, 2), None);
    assert_eq!(known(PHONE, 9, 1), None);
    assert_eq!(known(OTHER_PHONE, 5, 1), None);
}

fn data(bench: &Bench) -> Vec<DataSession> {
    let sessions = bench.gnb().guest_sessions(PHONE);
    sessions.map(|(_, data)| data.clone()).collect()
}

/// TS 38.423 §8.3.3.2.
#[test]
fn the_first_gnb_changes_the_sessions() {
    let mut bench = serving();
    let request = change(PhoneChange {
        to_add: vec![to_add(7), to_add(5)],
        to_change: vec![to_change(5), to_change(8)],
        to_release: vec![to_release(6), to_release(9)],
        ..PhoneChange::default()
    });
    let done = xn(&mut bench, OTHER_GNB, request);
    let answer = SNodeModificationRequestAcknowledge {
        not_changed: Some(NotChanged(some(&[8]))),
        ..is_changed(Changed {
            added: vec![added(7, 3), added(5, 1)],
            changed: some(&[5]),
            released: some(&[6, 9]),
        })
    };
    assert_eq!(done, [to_first(answer), CHANGED]);
    assert_serves(&bench, &[5, 7]);
    assert_eq!(bench.run_until(after(60)), []);
}

/// TS 38.423 §8.3.3.3.
#[test]
fn a_change_that_does_not_work_at_all_is_refused() {
    let mut bench = serving();
    let new = |change: PhoneChange| change;
    let changes = [
        (
            new(PhoneChange {
                to_change: vec![to_change(8)],
                ..PhoneChange::default()
            }),
            UNKNOWN,
        ),
        (
            new(PhoneChange {
                to_add: vec![impossible(7)],
                ..PhoneChange::default()
            }),
            NO_SLICE,
        ),
    ];
    for (request, cause) in changes {
        let done = xn(&mut bench, OTHER_GNB, change(request));
        assert_eq!(done, [no_change(cause)]);
    }
    assert_serves(&bench, &[5, 6]);
    // This gNB cannot reach a UPF at such an address.
    let no_upf = [
        TunnelAddress::V6([0; 16].into()),
        TunnelAddress::V4([203, 0, 113, 9].into()),
    ];
    for address in no_upf {
        let uplink = Some(Tunnel {
            address,
            teid: Teid(1),
        });
        let there = PhoneChange {
            to_change: vec![SessionToChange {
                uplink,
                ..to_change(5)
            }],
            ..PhoneChange::default()
        };
        let done = xn(&mut bench, OTHER_GNB, change(there));
        assert_eq!(done, [no_change(UNKNOWN)]);
    }
    // It is no refusal if one part of it works.
    let parts = [
        PhoneChange {
            to_add: vec![to_add(7)],
            ..PhoneChange::default()
        },
        PhoneChange {
            to_release: vec![to_release(7)],
            ..PhoneChange::default()
        },
        PhoneChange {
            to_change: vec![to_change(5)],
            ..PhoneChange::default()
        },
    ];
    for mut part in parts {
        part.to_change.push(to_change(8));
        let done = xn(&mut bench, OTHER_GNB, change(part));
        assert_eq!(done[1..], [CHANGED]);
    }
    // Nothing to do is no failure.
    let done = xn(&mut bench, OTHER_GNB, change(PhoneChange::default()));
    let answer = is_changed(Changed {
        added: vec![],
        changed: vec![],
        released: vec![],
    });
    assert_eq!(done, [to_first(answer), CHANGED]);

    // The phone is not here any more.
    operator(&mut bench, Command::ReleaseSecond { phone: PHONE });
    let done = xn(&mut bench, OTHER_GNB, change(PhoneChange::default()));
    assert_eq!(done, [no_change(WRONG_STATE)]);
}

#[test]
fn a_gnb_does_not_change_the_key_of_a_guest() {
    let mut bench = serving();
    let new_key = PhoneChange {
        key: Some(KGnb::from_bytes(NEXT_KEY)),
        to_release: vec![to_release(5)],
        ..PhoneChange::default()
    };
    let done = xn(&mut bench, OTHER_GNB, change(new_key));
    let unspecified = radio(CauseRadioNetwork::Unspecified);
    assert_eq!(done, [no_change(unspecified)]);
    assert_serves(&bench, &[5, 6]);
}

fn give_back(bench: &mut Bench, sessions: &[u8]) -> Vec<Did> {
    let command = Command::MoveSessions {
        phone: PHONE,
        to_second: vec![],
        to_first: some(sessions),
    };
    operator(bench, command)
}

fn takes_back(sessions: &[u8]) -> Did {
    to_first(SNodeModificationRequired {
        first_id: FIRST,
        second_id: HERE,
        cause: Some(radio(CauseRadioNetwork::ReduceLoad)),
        released: Some(ReleasedSessions(some(sessions))),
    })
}

const TAKEN_BACK: SNodeModificationConfirm = SNodeModificationConfirm {
    released: None,
    first_id: FIRST,
    second_id: HERE,
    diagnostics: None,
};

const NOT_TAKEN_BACK: SNodeModificationRefuse = SNodeModificationRefuse {
    first_id: FIRST,
    second_id: HERE,
    cause: Some(WRONG_STATE),
    diagnostics: None,
};

/// TS 38.423 §8.3.4.2, §8.3.4.3.
#[test]
fn the_gnb_gives_sessions_back() {
    let mut bench = serving();
    assert_eq!(give_back(&mut bench, &[6, 6]), [takes_back(&[6])]);
    assert_eq!(give_back(&mut bench, &[5]), [IGNORED]);
    // It still has the session.
    assert_serves(&bench, &[5, 6]);
    bench.save_and_load();
    let done = xn(&mut bench, OTHER_GNB, NOT_TAKEN_BACK);
    assert_eq!(done, [not_changed(WRONG_STATE)]);
    assert_serves(&bench, &[5, 6]);
    give_back(&mut bench, &[6]);
    let done = xn(&mut bench, OTHER_GNB, TAKEN_BACK);
    assert_eq!(done, [CHANGED]);
    assert_serves(&bench, &[5]);
    assert_eq!(bench.run_until(after(60)), []);

    // None, and one that is not here.
    assert_eq!(give_back(&mut bench, &[]), [IGNORED]);
    assert_eq!(give_back(&mut bench, &[5, 6]), [IGNORED]);
}

/// The first gNB finds out by itself when the phone sends something there.
#[test]
fn the_gnb_gives_back_what_the_upf_lost() {
    let mut bench = serving();
    let lost = || Did::Reported(Event::TunnelLost(Teid(500)));
    let gives_back = || {
        to_first(SNodeModificationRequired {
            first_id: FIRST,
            second_id: HERE,
            cause: Some(Cause::Transport(
                CauseTransport::TransportResourceUnavailable,
            )),
            released: Some(ReleasedSessions(some(&[5]))),
        })
    };
    let again = || [lost(), gives_back()];
    assert_eq!(bench.send(UPF, unknown_tunnel()), again());
    // The answer is on its way.
    assert_eq!(bench.send(UPF, unknown_tunnel()), [lost()]);
    // The first gNB is busy, so this one asks again after the next packet.
    xn(&mut bench, OTHER_GNB, NOT_TAKEN_BACK);
    assert_eq!(bench.send(UPF, unknown_tunnel()), again());
    xn(&mut bench, OTHER_GNB, TAKEN_BACK);
    assert_serves(&bench, &[6]);
}

fn in_doubt() -> [Did; 3] {
    let unspecified = CauseRadioNetwork::Unspecified;
    [unexpected(OTHER_GNB), LEFT, to_first(stops(unspecified))]
}

/// Then a message was lost or came twice, and the two may not mean the same sessions.
#[test]
fn an_answer_that_nobody_waits_for_ends_it() {
    let answers = [
        xnap::Message::from(NOT_TAKEN_BACK),
        xnap::Message::from(TAKEN_BACK),
    ];
    for answer in answers {
        let mut bench = serving();
        let done = xn(&mut bench, OTHER_GNB, answer.clone());
        assert_eq!(done, in_doubt());
        // Now it has nothing to do with that any more.
        let done = xn(&mut bench, OTHER_GNB, answer);
        assert_eq!(done, [unexpected(OTHER_GNB)]);
    }
}

/// The confirmation is late or lost, so what the first gNB asks for next did not cross anything.
#[test]
fn a_confirmation_that_comes_after_the_next_change_ends_it() {
    let request = || {
        change(PhoneChange {
            to_release: vec![to_release(5)],
            ..PhoneChange::default()
        })
    };
    let mut bench = serving();
    give_back(&mut bench, &[6]);
    xn(&mut bench, OTHER_GNB, request());
    bench.save_and_load();
    let done = xn(&mut bench, OTHER_GNB, TAKEN_BACK);
    assert_eq!(done, in_doubt());

    let mut bench = serving();
    give_back(&mut bench, &[6]);
    xn(&mut bench, OTHER_GNB, request());
    // It cannot want anything else before it knows.
    assert_eq!(give_back(&mut bench, &[6]), [IGNORED]);
    let done = bench.run_until(after(15));
    let overall = CauseRadioNetwork::TxnDcOverallExpiry;
    assert_eq!(done, [LEFT, to_first(stops(overall))]);
}

/// TS 38.423 §8.3.4.4.
#[test]
fn a_change_by_the_first_gnb_comes_first() {
    let mut bench = serving();
    give_back(&mut bench, &[6]);
    let request = change(PhoneChange {
        to_release: vec![to_release(5)],
        ..PhoneChange::default()
    });
    xn(&mut bench, OTHER_GNB, request);
    // The first gNB refuses, because it was busy itself.
    let done = xn(&mut bench, OTHER_GNB, NOT_TAKEN_BACK);
    assert_eq!(done, [not_changed(WRONG_STATE)]);
    assert_serves(&bench, &[6]);
    assert_eq!(bench.run_until(after(60)), []);

    // Without any answer, the two may not agree any more.
    give_back(&mut bench, &[6]);
    let done = bench.run_until(after(75));
    let overall = CauseRadioNetwork::TxnDcOverallExpiry;
    assert_eq!(done, [LEFT, to_first(stops(overall))]);
}

fn replace(bench: &mut Bench, gnb: NodeId) -> Vec<Did> {
    operator(bench, Command::ReplaceSecond { phone: PHONE, gnb })
}

/// A change does not end that, so it still has its time.
#[test]
fn a_change_by_the_first_gnb_does_not_stop_a_replacement() {
    let mut bench = serving();
    replace(&mut bench, THIRD_GNB);
    xn(&mut bench, OTHER_GNB, change(PhoneChange::default()));
    assert_eq!(replace(&mut bench, THIRD_GNB), [IGNORED]);
    let overall = CauseRadioNetwork::TxnDcOverallExpiry;
    let done = bench.run_until(after(15));
    assert_eq!(done, [LEFT, to_first(stops(overall))]);
}

const REPLACED: SNodeChangeConfirm = SNodeChangeConfirm {
    moved: None,
    first_id: FIRST,
    second_id: HERE,
    diagnostics: None,
};

/// TS 38.423 §8.3.5.2, §8.3.5.3.
#[test]
fn the_gnb_wants_another_one_in_its_place() {
    let (target, ..) = about(3);
    let request = || SNodeChangeRequired {
        first_id: FIRST,
        second_id: HERE,
        target,
        cause: Some(radio(CauseRadioNetwork::SnMobility)),
        container: Transfer(rrc::SECOND_GNB_STATE.to_vec()),
    };
    let mut bench = serving();
    let done = replace(&mut bench, THIRD_GNB);
    assert_eq!(done, [to_first(request())]);
    assert_eq!(replace(&mut bench, THIRD_GNB), [IGNORED]);
    let refusal = SNodeChangeRefuse {
        first_id: FIRST,
        second_id: HERE,
        cause: Some(WRONG_STATE),
        diagnostics: None,
    };
    let done = xn(&mut bench, OTHER_GNB, refusal.clone());
    assert_eq!(done, [not_changed(WRONG_STATE)]);
    let done = xn(&mut bench, OTHER_GNB, refusal);
    assert_eq!(done, [unexpected(OTHER_GNB)]);
    assert_eq!(bench.run_until(after(60)), []);
    assert_serves(&bench, &[5, 6]);

    replace(&mut bench, THIRD_GNB);
    assert_eq!(xn(&mut bench, OTHER_GNB, REPLACED), [LEFT]);
    assert_eq!(xn(&mut bench, OTHER_GNB, REPLACED), [unexpected(OTHER_GNB)]);
    assert_eq!(xn(&mut bench, OTHER_GNB, MAY_FORGET), []);
    assert_forgotten(&mut bench);

    let mut bench = serving();
    assert_eq!(replace(&mut bench, NodeId::new(1, 9)), [IGNORED]);
    replace(&mut bench, THIRD_GNB);
    let done = bench.run_until(after(15));
    let overall = CauseRadioNetwork::TxnDcOverallExpiry;
    assert_eq!(done, [LEFT, to_first(stops(overall))]);
}

#[test]
fn a_first_gnb_that_started_anew_has_no_guests_here() {
    let restart = |bench: &mut Bench, gnb| {
        let (sender, tracking_areas, amf_regions) = about(if gnb == OTHER_GNB { 2 } else { 3 });
        let request = XnSetupRequest {
            gnb: sender,
            tracking_areas,
            amf_regions,
        };
        xn(bench, gnb, request)
    };
    let mut bench = serving();
    assert!(!restart(&mut bench, THIRD_GNB).contains(&LEFT));
    assert_serves(&bench, &[5, 6]);
    assert!(restart(&mut bench, OTHER_GNB).contains(&LEFT));
    assert_forgotten(&mut bench);
    // It begins to count from the start.
    let done = xn(&mut bench, OTHER_GNB, request(vec![to_add(5)]));
    assert!(done.contains(&EXPECTED));
}

/// A phone cannot use one gNB twice.
#[test]
fn a_phone_that_makes_this_its_first_gnb_is_no_guest() {
    let lost = CauseRadioNetwork::RadioConnectionWithUeLost;
    let mut bench = serving();
    let done = bench.phone(PHONE, connect());
    assert_eq!(done[..2], [LEFT, to_first(stops(lost))]);
    assert!(matches!(
        done.last(),
        Some(Did::Reported(Event::PhoneConnected { .. }))
    ));

    let mut bench = serving();
    let done = bench.phone(PHONE, Uplink::Release);
    assert_eq!(done, [LEFT, to_first(stops(lost))]);
    assert_eq!(bench.phone(PHONE, Uplink::Release), []);

    // It comes from its first gNB for good.
    let mut bench = connected();
    let identity = accept_handover(&mut bench);
    let request = SNodeAdditionRequest {
        first_id: UeXnapId(10),
        ..request(vec![to_add(5)])
    };
    xn(&mut bench, OTHER_GNB, request);
    let done = bench.phone(PHONE, arrive(identity + 1, KEY));
    assert_eq!(done, [welcome(), ARRIVED]);
    let done = bench.phone(PHONE, arrive_for_good(identity));
    assert_eq!(done[0], LEFT);
    assert_eq!(bench.gnb().guests().count(), 0);
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 1);
}

/// The first gNB may have asked again before this one has heard that the phone left.
#[test]
fn a_phone_that_comes_a_second_time_is_one_guest() {
    let mut bench = serving();
    let request = SNodeAdditionRequest {
        first_id: UeXnapId(10),
        ..request(vec![to_add(5)])
    };
    xn(&mut bench, OTHER_GNB, request);
    let done = bench.phone(PHONE, arrive(2, KEY));
    let old = to_first(stops(CauseRadioNetwork::Unspecified));
    assert_eq!(done, [LEFT, old, welcome(), ARRIVED]);
    assert_serves(&bench, &[5]);
    assert_eq!(bench.gnb().known_guests(), 2);
    xn(&mut bench, OTHER_GNB, MAY_STOP);
    xn(&mut bench, OTHER_GNB, MAY_FORGET);
    assert_serves(&bench, &[5]);
}

/// Both at once: a phone of this gNB, and a guest.
#[test]
fn guests_have_their_own_numbers() {
    let mut bench = with_session();
    let done = xn(&mut bench, OTHER_GNB, request(vec![to_add(5)]));
    assert_eq!(done, [to_first(accepted(vec![added(5, 2)])), EXPECTED]);
    let done = bench.phone(OTHER_PHONE, arrive(1, KEY));
    let phone = OTHER_PHONE;
    let expected = [
        Did::ToPhone(OTHER_PHONE, Downlink::Arrived),
        Did::Reported(Event::GuestArrived { phone }),
    ];
    assert_eq!(done, expected);
    assert_eq!(bench.gnb().known_phones(), 1);
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 1);
}

fn dropped(reason: DropReason) -> Did {
    Did::Reported(Event::PacketDropped(reason))
}

/// TS 37.340 §4.2.2: the second gNB has a tunnel of its own and does not need the first.
#[test]
fn a_guest_sends_and_gets_packets() {
    let mut bench = serving();
    let done = bench.phone(PHONE, from_phone(6));
    let [Did::ToUpf(datagram)] = &done[..] else {
        panic!("{done:?}");
    };
    let sent = Packet::decode(&datagram.octets).unwrap();
    // The tunnel that the first gNB named.
    assert_eq!(sent.teid, Teid(500));
    assert_eq!(bench.send(UPF, from_upf(1)), [for_the_phone(5)]);
    assert_eq!(bench.send(UPF, from_upf(2)), [for_the_phone(6)]);

    // The first gNB has that session, and the phone does not know it yet.
    let done = bench.phone(PHONE, from_phone(7));
    assert_eq!(done, [dropped(DropReason::UnknownSession)]);
}

#[test]
fn only_a_guest_that_is_here_sends_and_gets_packets() {
    let unknown = [
        Did::ToPhone(PHONE, Downlink::NoConnection),
        dropped(DropReason::UnknownSession),
    ];
    let mut bench = expecting();
    assert_eq!(bench.phone(PHONE, from_phone(5)), unknown);
    let between = [dropped(DropReason::BetweenGnbs)];
    assert_eq!(bench.send(UPF, from_upf(1)), between);

    // The first gNB ends it, but the phone and the core do not know that yet.
    let mut bench = serving();
    xn(&mut bench, OTHER_GNB, stop(Some(HERE)));
    let done = bench.phone(PHONE, from_phone(5));
    assert!(matches!(done[..], [Did::ToUpf(_)]), "{done:?}");
    assert_eq!(bench.send(UPF, from_upf(1)), [for_the_phone(5)]);
    xn(&mut bench, OTHER_GNB, MAY_FORGET);
    assert_eq!(bench.phone(PHONE, from_phone(5)), unknown);
    let done = bench.send(UPF, from_upf(1));
    assert!(!done.contains(&for_the_phone(5)), "{done:?}");
}

fn says(activity: Activity) -> Did {
    to_first(ActivityNotification {
        first_id: FIRST,
        second_id: HERE,
        activity: Some(activity),
    })
}

/// The first gNB decides whether the phone rests, so it has to know (TS 38.423 §8.3.11.2).
#[test]
fn the_first_gnb_hears_early_enough_to_let_a_guest_rest() {
    let limits = [(None, 2), (Some(10), 2), (Some(1), 1)];
    for (inactivity_timer, quiet_after) in limits {
        let config = Config {
            inactivity_timer: inactivity_timer.map(Duration::from_secs),
            rest_after: Some(Duration::from_secs(2)),
            ..config()
        };
        let mut bench = expecting_in(connected_as(config));
        bench.phone(PHONE, arrive(1, KEY));
        xn(&mut bench, OTHER_GNB, complete(Outcome::Applied(None)));
        assert_eq!(bench.run_until(after(quiet_after - 1)), []);
        let done = bench.run_until(after(quiet_after));
        assert_eq!(done, [says(Activity::Inactive)]);
        // It says so once, and does not let the phone rest itself.
        assert_eq!(bench.run_until(after(60)), []);
    }
}

/// TS 38.423 §8.3.11.2.
#[test]
fn the_first_gnb_hears_when_a_guest_is_quiet() {
    let quiet = [says(Activity::Inactive)];
    let mut bench = expecting_in(connected_with(Some(Duration::from_secs(10))));
    // It has not come yet, so it cannot be quiet.
    bench.run_until(after(1));
    // The first gNB knows that it is awake now.
    let done = bench.phone(PHONE, arrive(1, KEY));
    assert_eq!(done, [welcome(), ARRIVED]);
    xn(&mut bench, OTHER_GNB, complete(Outcome::Applied(None)));
    // One that never sends anything is quiet too.
    let mut silent = Bench(bench.0.clone());
    assert_eq!(silent.run_until(after(10)), []);
    assert_eq!(silent.run_until(after(11)), quiet);
    assert_eq!(bench.run_until(after(5)), []);
    assert_eq!(bench.phone(PHONE, from_phone(5)).len(), 1);
    assert_eq!(bench.run_until(after(14)), []);
    assert_eq!(bench.run_until(after(15)), quiet);
    // It says so once.
    assert_eq!(bench.run_until(after(60)), []);
    bench.save_and_load();

    let done = bench.phone(PHONE, from_phone(5));
    assert!(matches!(done[0], Did::ToUpf(_)), "{done:?}");
    assert_eq!(done[1..], [says(Activity::Reactivated)]);
    assert_eq!(bench.phone(PHONE, from_phone(5)).len(), 1);
    assert_eq!(bench.run_until(after(69)), []);
    assert_eq!(bench.run_until(after(70)), quiet);
    // A packet for the phone counts too.
    let expected = [for_the_phone(5), says(Activity::Reactivated)];
    assert_eq!(bench.send(UPF, from_upf(1)), expected);

    // Nobody hears that one is quiet that is gone, even if its first gNB has not said yet that it
    // may be forgotten.
    let done = xn(&mut bench, OTHER_GNB, stop(Some(HERE)));
    assert!(done.contains(&LEFT), "{done:?}");
    let state = serde_json::to_value(bench.gnb()).unwrap();
    assert_eq!(state["connections"]["last_used"], json!([]));
    // Also if a late packet comes.
    assert_eq!(bench.send(UPF, from_upf(1)), [for_the_phone(5)]);
    assert_eq!(bench.run_until(after(100)), []);
}

/// Something for the guest left its full cell at this moment.
struct LeftCell(Time);

impl Underway for LeftCell {
    fn last_with(&self, peer: NodeId) -> Option<Time> {
        (peer == PHONE).then_some(self.0)
    }
}

#[test]
fn a_guest_is_not_quiet_while_something_for_it_waits_in_the_cell() {
    let mut bench = expecting_in(connected_with(Some(Duration::from_secs(10))));
    bench.phone(PHONE, arrive(1, KEY));
    xn(&mut bench, OTHER_GNB, complete(Outcome::Applied(None)));
    let id = Timer::Inactivity(RanUeNgapId(0));
    for (left_cell, is_quiet) in [(after(0), true), (after(7), false)] {
        let mut gnb = bench.gnb().clone();
        let mut effects = vec![];
        let mut random = Seed(1).stream(GNB);
        let mut next_id = EventId::default();
        let underway = LeftCell(left_cell);
        let mut ctx = Ctx::new(
            after(10),
            GNB,
            Seed::draw(&mut random),
            &mut next_id,
            &mut effects,
            true,
        )
        .with_underway(&underway);
        gnb.handle(Input::Timer(id), &mut ctx);
        let set = effects.iter().find_map(|effect| match effect {
            Effect::SetTimer { id, .. } => Some(id.at()),
            _ => None,
        });
        assert_eq!(set, (!is_quiet).then_some(after(17)));
        assert_eq!(effects.len(), 1, "{effects:?}");
    }
}

/// It can have been handed over to this gNB since then, and a release would end that (#1000). If not, it gives up
/// by itself.
#[test]
fn what_a_second_gnb_does_not_expect_gets_no_answer() {
    let Uplink::Arrive { identity, code, .. } = arrive(2, KEY) else {
        panic!("not an arrival");
    };
    let mut bench = expecting();
    let stays = |stays| Uplink::Arrive {
        identity,
        code,
        stays,
    };
    assert_eq!(bench.phone(PHONE, stays(true)), [unexpected(PHONE)]);
    let refusal = Did::ToPhone(PHONE, Downlink::Release);
    let done = bench.phone(PHONE, stays(false));
    assert_eq!(done, [refusal, unexpected(PHONE)]);
}

/// Session 5 with a flow that is guaranteed so many megabits each second.
fn guaranteed(megabits: u64) -> (SessionToAdd, QosFlow) {
    let rate = BitRate::new(megabits * 1_000_000).unwrap();
    let call = QosFlow {
        rates: Some(FlowRates {
            guaranteed_downlink: rate,
            guaranteed_uplink: rate,
            maximum_downlink: rate,
            maximum_uplink: rate,
        }),
        ..flow(2, 1)
    };
    let SessionToAdd(mut session) = to_add(5);
    session.flows.push(call);
    (SessionToAdd(session), call)
}

fn carry(bench: &mut Bench, megabits: u64) -> Vec<Did> {
    let capacity = Capacity {
        downlink: NonZeroU64::new(megabits * 1_000_000),
        uplink: None,
    };
    operator(bench, Command::Carry(capacity))
}

/// A guest with a guaranteed rate of 6 Mbit/s in a cell of 10, and with session 6.
fn with_guarantee() -> Bench {
    let mut bench = connected();
    carry(&mut bench, 10);
    xn(
        &mut bench,
        OTHER_GNB,
        request(vec![guaranteed(6).0, to_add(6)]),
    );
    bench.phone(PHONE, arrive(1, KEY));
    xn(&mut bench, OTHER_GNB, complete(Outcome::Applied(None)));
    assert_serves(&bench, &[5, 6]);
    bench
}

fn reported(done: &[Did]) -> Vec<&'static str> {
    let names = done.iter().filter_map(|did| match did {
        Did::Reported(Event::FlowRefused { stays: true, .. }) => Some("no more room"),
        Did::Reported(Event::FlowRefused { .. }) => Some("no room"),
        Did::Reported(Event::RateNotKept { phone: PHONE, .. }) => Some("not kept"),
        Did::Reported(Event::RateKeptAgain { phone: PHONE, .. }) => Some("kept"),
        _ => None,
    });
    names.collect()
}

/// The others can come nevertheless. A session does not take a place that it cannot use.
#[test]
fn a_session_needs_room_for_all_its_flows() {
    let mut bench = connected();
    carry(&mut bench, 5);
    let done = xn(
        &mut bench,
        OTHER_GNB,
        request(vec![guaranteed(6).0, to_add(6)]),
    );
    assert_eq!(reported(&done), ["no room"]);
    let no_room = radio(CauseRadioNetwork::NoRadioResourcesAvailable);
    let answer = SNodeAdditionRequestAcknowledge {
        not_added: Some(NotAdded(vec![RefusedSession {
            session: session(5),
            cause: Some(no_room),
        }])),
        ..accepted(vec![added(6, 1)])
    };
    assert!(done.contains(&to_first(answer)), "{done:?}");
}

/// The first gNB may have room. If it is busy, this one asks again.
#[test]
fn a_session_goes_back_if_the_gnb_cannot_keep_its_rate() {
    let gives_back = || {
        to_first(SNodeModificationRequired {
            first_id: FIRST,
            second_id: HERE,
            cause: Some(radio(CauseRadioNetwork::NoRadioResourcesAvailable)),
            released: Some(ReleasedSessions(some(&[5]))),
        })
    };
    let mut bench = with_guarantee();
    let done = carry(&mut bench, 5);
    assert_eq!(reported(&done), ["not kept"]);
    assert_eq!(done.last(), Some(&gives_back()));
    let done = xn(&mut bench, OTHER_GNB, NOT_TAKEN_BACK);
    assert_eq!(done, [not_changed(WRONG_STATE)]);
    bench.save_and_load();
    // Nobody hears the same news twice.
    assert_eq!(bench.run_until(after(3)), [gives_back()]);
    let done = xn(&mut bench, OTHER_GNB, TAKEN_BACK);
    assert_eq!(done, [CHANGED]);
    assert_serves(&bench, &[6]);

    // What has gone back takes no room, although it is still known here for a while.
    let again = PhoneChange {
        to_add: vec![guaranteed(5).0],
        ..PhoneChange::default()
    };
    let done = xn(&mut bench, OTHER_GNB, change(again));
    assert_eq!(reported(&done), [""; 0]);
    assert_serves(&bench, &[5, 6]);
}

/// Then there is nothing more to ask for.
#[test]
fn a_rate_can_be_kept_again_before_the_session_is_back() {
    let mut bench = with_guarantee();
    carry(&mut bench, 5);
    xn(&mut bench, OTHER_GNB, NOT_TAKEN_BACK);
    assert_eq!(reported(&carry(&mut bench, 6)), ["kept"]);
    assert_eq!(bench.run_until(after(60)), []);
    assert_serves(&bench, &[5, 6]);
}

/// The core can want more for a flow, or end it.
#[test]
fn a_guest_gets_a_higher_rate_only_if_there_is_room() {
    let mut bench = with_guarantee();
    let ask = |bench: &mut Bench, flows: Vec<QosFlow>, released| {
        let to_change = vec![SessionToChange {
            flows,
            released,
            ..to_change(5)
        }];
        let done = xn(
            bench,
            OTHER_GNB,
            change(PhoneChange {
                to_change,
                ..PhoneChange::default()
            }),
        );
        (reported(&done), done.contains(&CHANGED))
    };
    let raised = |megabits| vec![flow(1, 8), guaranteed(megabits).1];
    assert_eq!(
        ask(&mut bench, raised(11), vec![]),
        (vec!["no more room"], false)
    );
    assert_eq!(ask(&mut bench, raised(9), vec![]), (vec![], true));
    let ended = vec![guaranteed(1).1.id];
    assert_eq!(ask(&mut bench, vec![flow(1, 8)], ended), (vec![], true));
    assert_eq!(data(&bench)[0].flows, [flow(1, 8)]);
    // Its place is free.
    assert_eq!(reported(&carry(&mut bench, 1)), [""; 0]);
}
