//! A phone moves to another gNB over N2 (TS 23.502 §4.9.1.3). What gNBs and SMFs say about a
//! session is made up here, because the AMF does not read it.

use std::{collections::VecDeque, time::Duration};

use rusty_core_amf::{Event, Message as Sent};
use rusty_core_codec::{
    nas::{self, RegistrationComplete, SecurityContext, SecurityModeComplete},
    ngap::{
        self, AmfUeNgapId, BearerStatus, Cause, CauseRadioNetwork, CriticalityDiagnostics,
        DownlinkRanStatusTransfer, ErrorIndication, GlobalGnbId, HandoverCancel, HandoverFailure,
        HandoverNotify, HandoverRefusedTransfer, HandoverRequest, HandoverRequestAcknowledge,
        HandoverRequired, HandoverTarget, HandoverType, IeDiagnostics, IeError,
        NasNonDeliveryIndication, NasPdu, RanUeNgapId, SessionItem, SessionToTakeOver, Transfer,
        UeContextReleaseComplete, UeContextReleaseRequest, UeNgapIds, UplinkRanStatusTransfer,
    },
    sbi::{
        RecoveryTime, Request, Response,
        namf::{self, Transferred},
        nsmf::{
            self, Error, FromGnb, HandoverState, SmContextRef, ToGnb, UpdateError, UpdateSmContext,
            Updated, UserPlaneState,
        },
    },
};
use rusty_core_crypto::key::{KGnb, NextHop};
use rusty_core_node::NodeId;
use rusty_core_types::{GnbId, PduSessionId, collections::BTreeSet};

use crate::{
    data_sessions::{
        FIRST, SECOND, accept, activated, answer, answer_update, gnb_set_up, items, later, notify,
        offer, open, say, sent_to_phone, session, transfer, transferred, update,
    },
    network::*,
    recovery::{age, offer_new_keys, protected},
    service,
    update::changed,
};

/// What the new gNB calls the phone.
pub(crate) const NEW_RAN_ID: RanUeNgapId = RanUeNgapId(70);
const FAILED: Cause =
    Cause::RadioNetwork(CauseRadioNetwork::HoFailureInTarget5gcNgranNodeOrTargetSystem);
const BETTER_CELL: Cause = Cause::RadioNetwork(CauseRadioNetwork::HandoverDesirableForRadioReason);

/// A phone whose gNB has the sessions 5 and 6.
pub(crate) fn with_sessions() -> (Network, SecurityContext) {
    with_sessions_in(Network::new())
}

pub(crate) fn with_sessions_in(network: Network) -> (Network, SecurityContext) {
    let (mut network, mut phone) = network.register();
    for (number, context) in [(5, FIRST), (6, SECOND)] {
        open(&mut network, &mut phone, number, context);
        offer(&mut network, number);
        let log = gnb_set_up(&mut network, &[number], &[]);
        answer_update(&mut network, update(&log.smf), Ok(Updated::default())).assert_silent();
    }
    (network, phone)
}

pub(crate) fn target(number: u32, area: u32) -> HandoverTarget {
    HandoverTarget {
        gnb: GlobalGnbId {
            plmn: "999-70".parse().unwrap(),
            gnb: GnbId::new(number, 24).unwrap(),
        },
        tai: location(area).tai,
    }
}

/// The old gNB wants the other one to take the phone.
pub(crate) fn required(network: &Network) -> HandoverRequired {
    HandoverRequired {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        handover_type: HandoverType::Within5g,
        cause: Some(BETTER_CELL),
        target: target(2, 2),
        has_direct_path: false,
        sessions: items(&[5, 6]).unwrap(),
        container: Transfer(vec![1, 1]),
    }
}

/// What the SMF is told about handovers: the session, how far it is, and what a gNB said.
fn told(sent: &[Sent]) -> Vec<(u64, HandoverState, Option<FromGnb>)> {
    let about = |request: &Request<UpdateSmContext>| {
        let UpdateSmContext {
            context,
            nas,
            gnb,
            user_plane,
            handover,
            location,
            release,
            after: _,
        } = request.operation.clone();
        assert_eq!((nas, user_plane, release), (None, None, None));
        assert_eq!(location, None);
        (context.0, handover.unwrap(), gnb)
    };
    updates(sent).iter().map(about).collect()
}

pub(crate) fn updates(sent: &[Sent]) -> Vec<Request<UpdateSmContext>> {
    let request = |sent: &Sent| match sent {
        Sent::Nsmf(nsmf::Message::UpdateSmContext(request)) => request.clone(),
        other => panic!("unexpected {other:?}"),
    };
    sent.iter().map(request).collect()
}

#[expect(clippy::unnecessary_wraps, reason = "answers of an SMF can be errors")]
pub(crate) const fn for_gnb(gnb: ToGnb) -> Result<Updated, UpdateError> {
    Ok(Updated {
        nas: None,
        gnb: Some(gnb),
    })
}

fn stays() -> Result<Updated, UpdateError> {
    Err(UpdateError {
        error: Error::HandoverRefused,
        nas: None,
        gnb: Some(ToGnb::DoNotHandOver(Transfer(vec![9]))),
        recovery_time: RecoveryTime::ZERO,
    })
}

/// The SMF answers these questions in turn. Returns what the AMF does after the last one.
pub(crate) fn answer_all(
    network: &mut Network,
    asked: &Log,
    answers: impl IntoIterator<Item = Result<Updated, UpdateError>>,
) -> Log {
    let mut last = Log::default();
    for (request, answer) in updates(&asked.smf).iter().zip(answers) {
        last.assert_silent();
        last = answer_update(network, request, answer);
    }
    last
}

/// What the new gNB is asked, from the first message of the old one.
pub(crate) fn prepare(network: &mut Network) -> HandoverRequest {
    let asked = network.n2(required(network));
    let answers = [1, 2].map(|octet| for_gnb(ToGnb::SetUp(Transfer(vec![octet]))));
    let log = answer_all(network, &asked, answers);
    let [ngap::Message::HandoverRequest(request)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(request.slice_rates, slice_rates());
    request.clone()
}

/// The new gNB takes these sessions, and not those.
fn accepted(id: AmfUeNgapId, admitted: &[u8], failed: &[u8]) -> HandoverRequestAcknowledge {
    HandoverRequestAcknowledge {
        amf_ue_id: id,
        ran_ue_id: NEW_RAN_ID,
        admitted: items(admitted),
        failed: items(failed),
        container: Transfer(vec![2, 2]),
        diagnostics: None,
    }
}

/// The phone was told to go to the new gNB, with all sessions. Returns its number there.
pub(crate) fn commanded(network: &mut Network) -> AmfUeNgapId {
    commanded_with(network, &[5, 6])
}

/// The same with these sessions.
pub(crate) fn commanded_with(network: &mut Network, sessions: &[u8]) -> AmfUeNgapId {
    let asked = network.n2(HandoverRequired {
        sessions: items(sessions).unwrap(),
        ..required(network)
    });
    let answers = sessions
        .iter()
        .map(|octet| for_gnb(ToGnb::SetUp(Transfer(vec![*octet]))));
    let log = answer_all(network, &asked, answers);
    let [ngap::Message::HandoverRequest(request)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let id = request.amf_ue_id;
    let asked = network.n2_from(OTHER_GNB, accepted(id, sessions, &[]));
    let answers = sessions
        .iter()
        .map(|octet| for_gnb(ToGnb::HandOver(Transfer(vec![*octet]))));
    let log = answer_all(network, &asked, answers);
    assert!(matches!(log.n2[..], [ngap::Message::HandoverCommand(_)]));
    id
}

pub(crate) fn arrived(id: AmfUeNgapId) -> HandoverNotify {
    HandoverNotify {
        amf_ue_id: id,
        ran_ue_id: NEW_RAN_ID,
        location: Some(location(2)),
    }
}

/// The old gNB is told that the phone does not move.
#[track_caller]
fn assert_refused(log: &Log, network: &Network, cause: Cause) {
    let is_refusal = |message: &&ngap::Message| {
        matches!(message, ngap::Message::HandoverPreparationFailure(failure)
            if (failure.amf_ue_id, failure.ran_ue_id) == (network.id, network.ran_id())
                && failure.cause == Some(cause))
    };
    assert_eq!(log.n2.iter().filter(is_refusal).count(), 1, "{:?}", log.n2);
}

/// The SMF is told that both sessions stay.
#[track_caller]
fn assert_taken_back(log: &Log) {
    let state = HandoverState::Cancelled;
    assert_eq!(told(&log.smf), [(1, state, None), (2, state, None)]);
}

/// The new gNB is told to forget the phone.
fn assert_target_released(log: &Log, id: AmfUeNgapId) {
    let is_release = |message: &ngap::Message| {
        matches!(message, ngap::Message::UeContextReleaseCommand(command)
            if command.ue_ids == UeNgapIds::Pair { amf: id, ran: NEW_RAN_ID })
    };
    assert!(log.n2.iter().any(is_release), "{:?}", log.n2);
}

/// The phone still uses its old gNB, and could move later.
fn assert_works(network: &mut Network, phone: &mut SecurityContext) {
    let log = say(network, phone, later(5, 0xD1));
    let answer = answer_update(network, update(&log.smf), Ok(Updated::default()));
    answer.assert_silent();
    let asked = network.n2(required(network));
    assert_eq!(told(&asked.smf).len(), 2);
}

/// The first one, from start to end.
#[test]
fn a_phone_moves_with_its_sessions() {
    let (mut network, mut phone) = with_sessions();
    let old = network.id;
    let asked = network.n2(required(&network));
    assert_eq!(asked.n2, []);
    let started = Event::HandoverStarted {
        phone: old,
        gnb: OTHER_GNB,
    };
    assert_eq!(asked.reported, [started]);
    let said = |octet| Some(FromGnb::HandoverRequired(Transfer(vec![octet])));
    let state = HandoverState::Preparing;
    assert_eq!(told(&asked.smf), [(1, state, said(5)), (2, state, said(6))]);

    let answers = [1, 2].map(|octet| for_gnb(ToGnb::SetUp(Transfer(vec![octet]))));
    let log = answer_all(&mut network, &asked, answers);
    let [ngap::Message::HandoverRequest(request)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let new = request.amf_ue_id;
    assert_ne!(new, old);
    let to_take = |number, octet| SessionToTakeOver {
        session: session(number),
        slice: "1".parse().unwrap(),
        transfer: Transfer(vec![octet]),
    };
    assert_eq!(request.sessions, [to_take(5, 1), to_take(6, 2)]);
    assert_eq!(request.cause, Some(BETTER_CELL));
    assert_eq!(request.container, Transfer(vec![1, 1]));
    assert_eq!(request.allowed_slices, slices(&["1"]));
    // TS 33.501 §6.9.2.3.3. The first key was made with the count of the first message. The next
    // one, with the count 1, is never used.
    let unused = NextHop::first(&k_amf(), &KGnb::derive(&k_amf(), 0));
    let next_hop = unused.next(&k_amf());
    let security = &request.security_context;
    assert!(!request.has_new_key);
    assert_eq!(security.chaining_count.get(), 2);
    assert_eq!(security.next_hop.as_bytes(), next_hop.as_bytes());

    let asked = network.n2_from(OTHER_GNB, accepted(new, &[5, 6], &[]));
    let said = |octet| Some(FromGnb::HandoverAccepted(Transfer(vec![octet])));
    let state = HandoverState::Prepared;
    assert_eq!(told(&asked.smf), [(1, state, said(5)), (2, state, said(6))]);
    let answers = [5, 6].map(|octet| for_gnb(ToGnb::HandOver(Transfer(vec![octet]))));
    let log = answer_all(&mut network, &asked, answers);
    let [ngap::Message::HandoverCommand(command)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(
        (command.amf_ue_id, command.ran_ue_id),
        (old, network.ran_id())
    );
    assert_eq!(
        (&command.moving, &command.released),
        (&items(&[5, 6]), &None)
    );
    assert_eq!(command.container, Transfer(vec![2, 2]));
    assert_eq!(network.amf().connected_phones(), 1);

    // It belongs to the new gNB from now on.
    let log = network.n2_from(OTHER_GNB, arrived(new));
    let moved = Event::HandedOver {
        phone: old,
        new_number: new,
        gnb: OTHER_GNB,
    };
    assert_eq!(log.reported, [moved]);
    assert_eq!(network.amf().connected_phones(), 1);
    let state = HandoverState::Completed;
    assert_eq!(told(&log.smf), [(1, state, None), (2, state, None)]);
    // Steps 6a and 14a: the old gNB has a second for the last packets.
    assert_eq!(log.n2, []);
    network.wait(Duration::from_millis(999)).assert_silent();
    let log = network.wait(Duration::from_millis(1));
    let successful = Cause::RadioNetwork(CauseRadioNetwork::SuccessfulHandover);
    assert_eq!(log.release_cause(), successful);
    network.leave();
    network.wait(Duration::from_secs(60)).assert_silent();
    assert!(network.amf().registration(supi()).is_some());
    let message = ngap::UplinkNasTransport {
        amf_ue_id: new,
        ran_ue_id: NEW_RAN_ID,
        nas: ngap::NasPdu(phone.protect(&later(5, 0xD1).into()).unwrap()),
        location: Some(location(2)),
    };
    let log = network.n2_from(OTHER_GNB, message);
    assert_eq!(update(&log.smf).operation.context, FIRST);

    // The next gNB gets the next key.
    let back = HandoverRequired {
        amf_ue_id: new,
        ran_ue_id: NEW_RAN_ID,
        target: target(1, 1),
        ..required(&network)
    };
    let asked = network.n2_from(OTHER_GNB, back);
    let answers = [1, 2].map(|octet| for_gnb(ToGnb::SetUp(Transfer(vec![octet]))));
    let log = answer_all(&mut network, &asked, answers);
    let [ngap::Message::HandoverRequest(request)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let security = &request.security_context;
    assert_eq!(security.chaining_count.get(), 3);
    let next_hop = next_hop.next(&k_amf());
    assert_eq!(security.next_hop.as_bytes(), next_hop.as_bytes());
}

/// It does not have to wait for the time that it did not need, and is told again if it does not
/// answer.
#[test]
fn the_old_gnb_can_forget_the_phone_earlier() {
    let (mut network, _) = with_sessions();
    let request = UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: None,
        cause: Some(FAILED),
    };
    let new = commanded(&mut network);
    let log = network.n2_from(OTHER_GNB, arrived(new));
    assert_eq!(log.n2, []);
    let successful = Cause::RadioNetwork(CauseRadioNetwork::SuccessfulHandover);
    assert_eq!(network.n2(request.clone()).release_cause(), successful);
    // The command is on its way.
    network.n2(request).assert_silent();
    network.wait(Duration::from_secs(1)).assert_silent();
    let log = network.wait(Duration::from_secs(60));
    assert_eq!(log.n2.len(), 3);
    assert_eq!(network.amf().connected_phones(), 1);
}

/// TS 23.502 §4.9.1.3.3, step 2: only between the command to go and the arrival.
#[test]
fn the_new_gnb_learns_how_far_the_old_one_got() {
    let (mut network, _) = with_sessions();
    let old = network.id;
    let status = BearerStatus(vec![3, 2, 1]);
    let reached = UplinkRanStatusTransfer {
        amf_ue_id: old,
        ran_ue_id: network.ran_id(),
        status: status.clone(),
    };
    let ignored = |log: &Log| {
        assert_eq!(
            (&log.n2[..], &log.reported[..]),
            (&[][..], &[Event::Ignored][..])
        );
    };
    ignored(&network.n2(reached.clone()));
    let (mut early, _) = with_sessions();
    let new = prepare(&mut early).amf_ue_id;
    ignored(&early.n2(reached.clone()));
    early.n2_from(OTHER_GNB, accepted(new, &[5, 6], &[]));
    ignored(&early.n2(reached.clone()));
    let new = commanded(&mut network);
    let log = network.n2(reached.clone());
    let passed_on = DownlinkRanStatusTransfer {
        amf_ue_id: new,
        ran_ue_id: NEW_RAN_ID,
        status,
    };
    assert_eq!(log.n2, [passed_on.clone().into()]);
    assert_eq!(log.reported, []);
    // Only an AMF sends that.
    let log = network.n2(passed_on);
    let [ngap::Message::ErrorIndication(error)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let diagnostics = error.diagnostics.as_ref().unwrap();
    assert_eq!(diagnostics.procedure_code, Some(7));
    network.n2_from(OTHER_GNB, arrived(new));
    ignored(&network.n2(reached));
}

/// A request that comes twice, at any time, leaves the handover alone (TS 38.413 §8.4.1.1).
#[test]
fn a_repeated_request_changes_nothing() {
    let (mut network, _) = with_sessions();
    let first = required(&network);
    let repeat = |network: &mut Network| {
        let log = network.n2(first.clone());
        assert_eq!((&log.n2[..], &log.smf[..]), (&[][..], &[][..]));
        assert_eq!(log.reported, [Event::HandoverUnderWay(first.amf_ue_id)]);
    };
    let asked = network.n2(first.clone());
    repeat(&mut network);
    let answers = [1, 2].map(|octet| for_gnb(ToGnb::SetUp(Transfer(vec![octet]))));
    let log = answer_all(&mut network, &asked, answers);
    let [ngap::Message::HandoverRequest(request)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let id = request.amf_ue_id;
    repeat(&mut network);
    let asked = network.n2_from(OTHER_GNB, accepted(id, &[5, 6], &[]));
    repeat(&mut network);
    let answers = [5, 6].map(|octet| for_gnb(ToGnb::HandOver(Transfer(vec![octet]))));
    let log = answer_all(&mut network, &asked, answers);
    assert!(matches!(log.n2[..], [ngap::Message::HandoverCommand(_)]));
    repeat(&mut network);
    let log = network.n2_from(OTHER_GNB, arrived(id));
    assert!(matches!(log.reported[..], [Event::HandedOver { .. }]));
}

/// TS 23.502 §4.9.1.3.3, step 7: a session that does not move has no user plane any more.
#[test]
fn a_phone_moves_without_a_session_that_stays() {
    let (mut network, _) = with_sessions();
    let id = prepare(&mut network).amf_ue_id;
    let asked = network.n2_from(OTHER_GNB, accepted(id, &[5], &[6]));
    let state = HandoverState::Prepared;
    let expected = [
        (1, state, Some(FromGnb::HandoverAccepted(Transfer(vec![5])))),
        (2, state, Some(FromGnb::HandoverRefused(Transfer(vec![6])))),
    ];
    assert_eq!(told(&asked.smf), expected);
    let answers = [for_gnb(ToGnb::HandOver(Transfer(vec![5]))), stays()];
    let log = answer_all(&mut network, &asked, answers);
    let [ngap::Message::HandoverCommand(command)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let refused = SessionItem {
        session: session(6),
        transfer: Transfer(vec![9]),
    };
    assert_eq!(command.moving, items(&[5]));
    assert_eq!(command.released, Some(vec![refused]));

    let log = network.n2_from(OTHER_GNB, arrived(id));
    let [completed, suspended] = &updates(&log.smf)[..] else {
        panic!("unexpected {:?}", log.smf);
    };
    assert_eq!(completed.operation.handover, Some(HandoverState::Completed));
    let UpdateSmContext {
        context,
        user_plane,
        ..
    } = suspended.operation;
    let down = Some(nsmf::UserPlaneState::Deactivated);
    assert_eq!((context, user_plane), (SECOND, down));
    // The new gNB has nothing to let go of.
    assert_eq!(log.n2, []);
}

/// The sessions that the new gNB is told to let go of.
fn released_by_new_gnb(log: &Log) -> Vec<PduSessionId> {
    let sessions = |message: &ngap::Message| match message {
        ngap::Message::PduSessionResourceReleaseCommand(command) => {
            assert_eq!(command.ran_ue_id, NEW_RAN_ID);
            command.sessions.iter().map(|it| it.session).collect()
        }
        _ => Vec::new(),
    };
    log.n2.iter().flat_map(sessions).collect()
}

/// Its SMF knows nothing of the handover (TS 23.502 §4.9.1.3.3).
#[test]
fn a_new_session_with_the_number_of_one_that_moved_did_not_move() {
    let (mut network, mut phone) = with_sessions();
    let id = commanded(&mut network);
    open(&mut network, &mut phone, 6, SmContextRef(9));
    let log = network.n2_from(OTHER_GNB, arrived(id));
    let completed: Vec<_> = (updates(&log.smf).iter())
        .filter(|it| it.operation.handover == Some(HandoverState::Completed))
        .map(|it| it.operation.context)
        .collect();
    assert_eq!(completed, [FIRST]);
    // The new gNB still has the one before.
    assert_eq!(released_by_new_gnb(&log), [session(6)]);
}

/// The new gNB lets go of what it took if it does not move, or has ended meanwhile. Else it would
/// refuse it later (TS 38.413 §8.2.1.4).
#[test]
fn the_new_gnb_releases_what_did_not_move() {
    // Its SMF refuses after the new gNB took it.
    let (mut network, _) = with_sessions();
    let id = prepare(&mut network).amf_ue_id;
    let asked = network.n2_from(OTHER_GNB, accepted(id, &[5, 6], &[]));
    let answers = [for_gnb(ToGnb::HandOver(Transfer(vec![5]))), stays()];
    answer_all(&mut network, &asked, answers);
    let log = network.n2_from(OTHER_GNB, arrived(id));
    assert_eq!(released_by_new_gnb(&log), [session(6)]);
    assert_eq!(updates(&log.smf).len(), 2);
    // So it can get the session again.
    let log = transfer(&mut network, SMF, 6, ToGnb::SetUp(Transfer(vec![4])));
    assert!(matches!(
        log.n2[..],
        [ngap::Message::PduSessionResourceSetupRequest(_)]
    ));

    // It ends while the phone moves.
    let gone = |network: &mut Network| notify(network, SMF, 6, SECOND).unwrap();
    let (mut network, _) = with_sessions();
    let id = commanded(&mut network);
    gone(&mut network);
    let log = network.n2_from(OTHER_GNB, arrived(id));
    assert_eq!(released_by_new_gnb(&log), [session(6)]);
    assert_eq!(told(&log.smf), [(1, HandoverState::Completed, None)]);

    // Its SMF has it released already.
    let (mut network, _) = with_sessions();
    let id = commanded(&mut network);
    transfer(&mut network, SMF, 6, ToGnb::Release(Transfer(vec![3])));
    gone(&mut network);
    let log = network.n2_from(OTHER_GNB, arrived(id));
    assert_eq!(released_by_new_gnb(&log), [session(6)]);
}

/// Nothing is left of a handover that did not get far.
#[test]
fn a_phone_stays_if_it_cannot_move() {
    let (mut network, mut phone) = with_sessions();
    let unknown = Cause::RadioNetwork(CauseRadioNetwork::UnknownTargetId);
    // An unknown gNB, one that does not have the area, and a move to 4G.
    for (gnb, area, kind, cause) in [
        (3, 1, HandoverType::Within5g, unknown),
        (2, 3, HandoverType::Within5g, unknown),
        (2, 1, HandoverType::To4g, FAILED),
    ] {
        let wanted = HandoverRequired {
            handover_type: kind,
            target: target(gnb, area),
            ..required(&network)
        };
        let log = network.n2(wanted);
        assert_refused(&log, &network, cause);
        assert_eq!((&log.smf[..], &log.reported[..]), (&[][..], &[][..]));
    }

    // The SMF says no to one session after the other, the AMF does not know the third, and one
    // is there twice.
    let wanted = HandoverRequired {
        sessions: items(&[5, 6, 7, 5]).unwrap(),
        ..required(&network)
    };
    let asked = network.n2(wanted);
    assert_eq!(told(&asked.smf).len(), 2);
    let log = answer_all(&mut network, &asked, [stays(), stays()]);
    assert_refused(&log, &network, FAILED);
    assert_eq!(log.smf, []);
    let failed = |cause| Event::HandoverFailed {
        phone: network.id,
        cause,
    };
    assert_eq!(log.reported, [failed(FAILED)]);

    // The new gNB says no.
    let cause = Cause::RadioNetwork(CauseRadioNetwork::NoRadioResourcesAvailableInTargetCell);
    let refusal = HandoverFailure {
        amf_ue_id: prepare(&mut network).amf_ue_id,
        cause: Some(cause),
        diagnostics: None,
    };
    let log = network.n2_from(OTHER_GNB, refusal);
    assert_refused(&log, &network, cause);
    assert_taken_back(&log);
    // It takes the phone, but the SMF cannot use what it says about the sessions.
    let answer = accepted(prepare(&mut network).amf_ue_id, &[5, 6], &[]);
    let asked = network.n2_from(OTHER_GNB, answer);
    let log = answer_all(&mut network, &asked, [stays(), stays()]);
    assert_refused(&log, &network, FAILED);
    assert_works(&mut network, &mut phone);
}

/// TS 38.413 §10.3.4.2: the answers say what was not understood, whichever they are.
#[test]
fn a_gnb_learns_what_was_not_understood() {
    // The cause becomes an unknown element 999 that has to be reported.
    let with_unknown = |message: ngap::Message| {
        let mut octets = message.encode().unwrap();
        let cause = [0x00, 15, 0x40];
        let at = octets.windows(3).position(|part| part == cause).unwrap();
        octets[at..at + 3].copy_from_slice(&[0x03, 0xE7, 0x80]);
        Sent::N2(octets)
    };
    let expected = Some(CriticalityDiagnostics {
        elements: vec![IeDiagnostics {
            criticality: ngap::Criticality::Notify,
            id: 999,
            error: IeError::NotUnderstood,
        }],
        ..CriticalityDiagnostics::default()
    });
    let refusal = |log: &Log| match &log.n2[..] {
        [ngap::Message::HandoverPreparationFailure(failure)] => failure.diagnostics.clone(),
        other => panic!("unexpected {other:?}"),
    };

    let (mut network, _) = with_sessions();
    let asked = network.send(GNB, with_unknown(required(&network).into()));
    // While it goes on, one to another gNB is refused at once.
    let other = HandoverRequired {
        target: target(1, 1),
        ..required(&network)
    };
    let log = network.send(GNB, with_unknown(other.into()));
    assert_eq!(refusal(&log), expected);
    let log = answer_all(&mut network, &asked, [stays(), stays()]);
    assert_eq!(refusal(&log), expected);

    let asked = network.send(GNB, with_unknown(required(&network).into()));
    let answers = [1, 2].map(|octet| for_gnb(ToGnb::SetUp(Transfer(vec![octet]))));
    let log = answer_all(&mut network, &asked, answers);
    let [ngap::Message::HandoverRequest(request)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let asked = network.n2_from(OTHER_GNB, accepted(request.amf_ue_id, &[5, 6], &[]));
    let answers = [5, 6].map(|octet| for_gnb(ToGnb::HandOver(Transfer(vec![octet]))));
    let log = answer_all(&mut network, &asked, answers);
    let [ngap::Message::HandoverCommand(command)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(command.diagnostics, expected);

    let cancel = HandoverCancel {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        cause: Some(BETTER_CELL),
    };
    let log = network.send(GNB, with_unknown(cancel.into()));
    let is_answer = |message: &&ngap::Message| {
        matches!(message, ngap::Message::HandoverCancelAcknowledge(answer)
            if answer.diagnostics == expected)
    };
    assert_eq!(log.n2.iter().filter(is_answer).count(), 1);
}

/// TS 23.502 §4.9.1.3.1: what has nothing to do with the handover waits for its end.
#[test]
fn what_an_smf_has_for_the_phone_waits_until_it_arrived() {
    let (mut network, _) = with_sessions();
    let id = commanded(&mut network);
    let release = ToGnb::Release(Transfer(vec![3]));
    let log = transfer(&mut network, SMF, 5, release);
    log.assert_silent();
    let log = network.n2_from(OTHER_GNB, arrived(id));
    let Some(ngap::Message::PduSessionResourceReleaseCommand(command)) = log.n2.last() else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!((command.amf_ue_id, command.ran_ue_id), (id, NEW_RAN_ID));
    let answers = log.smf.iter().filter(|sent| matches!(sent, Sent::Namf(_)));
    assert!(answers.eq(&transferred(Ok(Transferred::Initiated))));
}

/// The AMF sends a message of an SMF to the phone, but it does not get there. This is what the gNB says then.
pub(crate) fn not_delivered(network: &mut Network, octet: u8) -> NasNonDeliveryIndication {
    let cause = CauseRadioNetwork::NgIntraSystemHandoverTriggered;
    NasNonDeliveryIndication {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        nas: Some(sent_to_phone(network, octet)),
        cause: Some(Cause::RadioNetwork(cause)),
    }
}

/// The messages of an SMF that the phone gets, with its number at the gNB. It refuses every count but later ones.
pub(crate) fn repeated(phone: &mut SecurityContext, log: &Log) -> Vec<(RanUeNgapId, u8)> {
    let messages = log.n2.iter().filter_map(|message| match message {
        ngap::Message::DownlinkNasTransport(it) => {
            let Ok(nas::Message::DlNasTransport(nas)) = phone.open(&it.nas.0) else {
                panic!("unexpected {it:?}");
            };
            Some((it.ran_ue_id, nas.payload.0[1]))
        }
        _ => None,
    });
    messages.collect()
}

/// TS 24.501 §5.4.2.7 e, for example.
#[test]
fn a_message_that_missed_the_phone_is_sent_again_after_the_handover() {
    let (mut network, mut phone) = with_sessions();
    let missed = [1, 2, 3].map(|octet| not_delivered(&mut network, octet));
    let id = commanded(&mut network);
    // The gNB can tell in any order.
    let [first, second, third] = missed;
    for told in [third, first.clone(), second] {
        network.n2(told).assert_silent();
    }
    // Once is enough.
    let told = network.n2(first.clone()).reported;
    assert_eq!(told, [Event::NotRepeated(network.id)]);
    // The handover takes longer than such a message would wait otherwise.
    network.wait(Duration::from_secs(9));
    let log = network.n2_from(OTHER_GNB, arrived(id));
    let expected = [1, 2, 3].map(|octet| (NEW_RAN_ID, octet));
    assert_eq!(repeated(&mut phone, &log), expected);
    assert_eq!(network.n2(first).reported, [Event::NotRepeated(id)]);
}

/// It waits for six seconds until the handover begins, and then for as long as that takes.
#[test]
fn a_message_that_missed_the_phone_before_the_handover_waits_for_its_end() {
    for (before, during) in [(4, 1), (4, 4), (1, 6)] {
        let (mut network, mut phone) = with_sessions();
        let told = not_delivered(&mut network, 1);
        network.n2(told).assert_silent();
        network.wait(Duration::from_secs(before));
        let id = commanded(&mut network);
        network.wait(Duration::from_secs(during));
        let log = network.n2_from(OTHER_GNB, arrived(id));
        assert_eq!(repeated(&mut phone, &log), [(NEW_RAN_ID, 1)]);
    }
    // The AMF says so if that is too late.
    let (mut network, _) = with_sessions();
    let told = not_delivered(&mut network, 1);
    network.n2(told).assert_silent();
    network.wait(Duration::from_millis(6001));
    let log = network.n2(required(&network));
    assert!(log.reported.contains(&Event::NotRepeated(network.id)));
}

/// The phone is lost before it moves.
#[test]
fn a_message_that_missed_a_phone_which_is_lost_is_not_repeated() {
    let (mut network, _) = with_sessions();
    let told = not_delivered(&mut network, 1);
    network.n2(told).assert_silent();
    let log = network.n2(UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: None,
        cause: Some(Cause::RadioNetwork(
            CauseRadioNetwork::RadioConnectionWithUeLost,
        )),
    });
    let mut reported = log.reported;
    let complete = UeContextReleaseComplete {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        location: None,
        sessions: None,
        diagnostics: None,
    };
    reported.extend(network.n2(complete).reported);
    let expected = [
        Event::NotRepeated(network.id),
        Event::PhoneReleased(network.id),
    ];
    assert_eq!(reported, expected);
}

/// Otherwise a gNB could have a phone handle an old message of an SMF for as long as it likes.
#[test]
fn a_gnb_can_have_a_message_sent_again_only_once() {
    let wait = Duration::from_millis(6001);
    let (mut network, mut phone) = with_sessions();
    let told = not_delivered(&mut network, 1);
    let id = commanded(&mut network);
    let log = network.n2_from(OTHER_GNB, arrived(id));
    assert_eq!(repeated(&mut phone, &log), []);
    // The old gNB does not confirm that it let the phone go.
    let log = network.n2(told.clone());
    assert_eq!(repeated(&mut phone, &log), [(NEW_RAN_ID, 1)]);
    for _ in 0..3 {
        network.wait(wait);
        let log = network.n2(told.clone());
        assert_eq!(repeated(&mut phone, &log), []);
    }

    // The gNB of the phone prepares handovers and cancels them. It also got the copy.
    let (mut network, mut phone) = with_sessions();
    let mut told = not_delivered(&mut network, 1);
    let cancel = HandoverCancel {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        cause: Some(BETTER_CELL),
    };
    for round in 0..4 {
        commanded(&mut network);
        let log = network.n2(told.clone());
        assert_eq!(log.reported.len(), usize::from(round > 0));
        let log = network.n2(cancel.clone());
        let copies = log.n2.iter().find_map(|message| match message {
            ngap::Message::DownlinkNasTransport(it) => Some(it.nas.clone()),
            _ => None,
        });
        assert_eq!(copies.is_some(), round == 0);
        assert_eq!(repeated(&mut phone, &log).len(), usize::from(round == 0));
        if let Some(copy) = copies {
            let copy = NasNonDeliveryIndication {
                nas: Some(copy),
                ..told.clone()
            };
            commanded(&mut network);
            let log = network.n2(copy.clone());
            assert_eq!(log.reported, [Event::NotRepeated(network.id)]);
            network.n2(cancel.clone());
            told = copy;
        }
        network.wait(wait);
    }
}

#[test]
fn a_message_that_missed_the_phone_is_sent_again_if_it_stays() {
    let (mut network, mut phone) = with_sessions();
    let told = not_delivered(&mut network, 1);
    commanded(&mut network);
    network.n2(told).assert_silent();
    let ran_id = network.ran_id();
    let cancel = HandoverCancel {
        amf_ue_id: network.id,
        ran_ue_id: ran_id,
        cause: Some(BETTER_CELL),
    };
    let log = network.n2(cancel);
    assert_eq!(repeated(&mut phone, &log), [(ran_id, 1)]);
}

/// The new gNB can be faster than the old one, which knows the phone by its old number. The phone has a later
/// message by then.
#[test]
fn a_message_that_missed_the_phone_is_sent_again_also_after_the_phone_arrived() {
    let (mut network, mut phone) = with_sessions();
    let told = not_delivered(&mut network, 1);
    let id = commanded(&mut network);
    let release = ToGnb::Release(Transfer(vec![3]));
    transfer(&mut network, SMF, 5, release).assert_silent();
    let log = network.n2_from(OTHER_GNB, arrived(id));
    let Some(ngap::Message::PduSessionResourceReleaseCommand(command)) = log.n2.last() else {
        panic!("unexpected {:?}", log.n2);
    };
    assert!(phone.open(&command.nas.as_ref().unwrap().0).is_ok());
    let log = network.n2(told);
    assert_eq!(repeated(&mut phone, &log), [(NEW_RAN_ID, 1)]);
}

/// Otherwise any gNB could have messages sent to any phone.
#[test]
fn only_a_gnb_that_had_the_phone_can_say_that_a_message_missed_it() {
    let (mut network, mut phone) = with_sessions();
    let told = NasNonDeliveryIndication {
        ran_ue_id: RanUeNgapId(4242),
        ..not_delivered(&mut network, 1)
    };
    let log = network.n2_from(OTHER_GNB, told);
    let [ngap::Message::ErrorIndication(ErrorIndication { cause, .. })] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let unknown = Cause::RadioNetwork(CauseRadioNetwork::UnknownLocalUeNgapId);
    assert_eq!(*cause, Some(unknown));
    // Nothing was kept either.
    let id = commanded(&mut network);
    let log = network.n2_from(OTHER_GNB, arrived(id));
    assert_eq!(repeated(&mut phone, &log), []);
}

#[test]
fn only_what_the_amf_sent_and_the_handover_stopped_is_sent_again() {
    let (mut network, mut phone) = with_sessions();
    let told = not_delivered(&mut network, 1);
    let lost = CauseRadioNetwork::RadioConnectionWithUeLost;
    let for_another_reason = NasNonDeliveryIndication {
        cause: Some(Cause::RadioNetwork(lost)),
        ..told.clone()
    };
    let changed = NasNonDeliveryIndication {
        nas: told.nas.clone().map(|mut nas| {
            nas.0[8] ^= 1;
            nas
        }),
        ..told.clone()
    };
    let made_up = NasNonDeliveryIndication {
        nas: Some(NasPdu(vec![0x66])),
        ..told
    };
    let id = commanded(&mut network);
    for told in [for_another_reason, changed, made_up] {
        let log = network.n2(told);
        assert_eq!(log.reported, [Event::NotRepeated(network.id)]);
    }
    let log = network.n2_from(OTHER_GNB, arrived(id));
    assert_eq!(repeated(&mut phone, &log), []);
}

/// TS 38.413 §8.4.5: before and after the new gNB is ready.
#[test]
fn the_old_gnb_can_cancel() {
    let (mut network, mut phone) = with_sessions();
    let cancel = HandoverCancel {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        cause: Some(BETTER_CELL),
    };
    let id = prepare(&mut network).amf_ue_id;
    let log = network.n2(cancel.clone());
    assert_taken_back(&log);
    assert!(matches!(
        log.n2[..],
        [ngap::Message::HandoverCancelAcknowledge(_)]
    ));
    // The answer of the new gNB crossed it.
    let log = network.n2_from(OTHER_GNB, accepted(id, &[5, 6], &[]));
    let [ngap::Message::ErrorIndication(ErrorIndication { cause, .. })] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let unknown = Cause::RadioNetwork(CauseRadioNetwork::UnknownLocalUeNgapId);
    assert_eq!(*cause, Some(unknown));
    assert_eq!(log.smf, []);

    let id = commanded(&mut network);
    let log = network.n2(cancel.clone());
    assert_taken_back(&log);
    assert_target_released(&log, id);
    // There is nothing left to cancel.
    let log = network.n2(cancel);
    assert_eq!(log.smf, []);
    assert!(matches!(
        log.n2[..],
        [ngap::Message::HandoverCancelAcknowledge(_)]
    ));
    // The phone comes too late.
    let log = network.n2_from(OTHER_GNB, arrived(id));
    assert_eq!(log.reported, [Event::Ignored]);
    assert_works(&mut network, &mut phone);
}

#[test]
fn a_handover_does_not_wait_forever() {
    let (mut network, mut phone) = with_sessions();
    let time = Duration::from_secs(10);
    prepare(&mut network);
    let log = network.wait(time);
    assert_refused(&log, &network, FAILED);
    assert_taken_back(&log);
    // The phone was sent away, but never arrived. The old gNB waits for no answer.
    let id = commanded(&mut network);
    let log = network.wait(time);
    assert_taken_back(&log);
    assert_target_released(&log, id);
    assert_eq!(log.n2.len(), 1);
    assert_works(&mut network, &mut phone);
}

/// TS 23.502 §4.9.1.3.2, steps 8 and 12: the phone moves without the session of an SMF that does
/// not answer.
#[test]
fn a_slow_smf_does_not_stop_a_handover() {
    let time = Duration::from_secs(1);
    let (mut network, _) = with_sessions();
    let asked = network.n2(required(&network));
    let ready = |octet| for_gnb(ToGnb::SetUp(Transfer(vec![octet])));
    answer_all(&mut network, &asked, [ready(1)]).assert_silent();
    let log = network.wait(time);
    let [ngap::Message::HandoverRequest(request)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(request.sessions.len(), 1);
    assert_eq!(told(&log.smf), [(2, HandoverState::Cancelled, None)]);
    // Now it answers.
    let log = answer_update(&mut network, &updates(&asked.smf)[1], ready(2));
    assert_eq!((log.n2, log.smf), (vec![], vec![]));
    let asked = network.n2_from(OTHER_GNB, accepted(request.amf_ue_id, &[5], &[]));
    let log = answer_all(
        &mut network,
        &asked,
        [for_gnb(ToGnb::HandOver(Transfer(vec![5])))],
    );
    let [ngap::Message::HandoverCommand(command)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(command.moving, items(&[5]));
    assert_eq!(command.released.as_ref().map(Vec::len), Some(1));

    // The same once the new gNB is ready. Without any session, the phone stays.
    let (mut network, mut phone) = with_sessions();
    let id = prepare(&mut network).amf_ue_id;
    let asked = network.n2_from(OTHER_GNB, accepted(id, &[5, 6], &[]));
    let log = network.wait(time);
    assert_refused(&log, &network, FAILED);
    assert_taken_back(&log);
    assert_target_released(&log, id);
    // What comes too late is for no gNB any more.
    let late = [5, 6].map(|octet| for_gnb(ToGnb::HandOver(Transfer(vec![octet]))));
    let log = answer_all(&mut network, &asked, late);
    log.assert_silent();
    assert_eq!(log.reported, []);
    assert_works(&mut network, &mut phone);
}

/// TS 33.501 §6.9.2.3.3: the old gNB has a key from old keys, so the phone has to start anew with
/// its new ones.
#[test]
fn a_phone_with_new_keys_moves_with_a_key_from_them() {
    let (mut network, mut old) = with_sessions();
    age(&mut network, &mut old, (1 << 24) - 1000);
    let asked = network.uplink(protected(&mut old, RegistrationComplete));
    let mut new = offer_new_keys(&mut network, &mut old, &asked);
    network.uplink(protected(&mut new, SecurityModeComplete::default()));

    let k_gnb = KGnb::derive(&new_k_amf(), 0);
    // While the phone stays, its gNB still has the old key.
    for _ in 0..2 {
        let request = prepare(&mut network);
        assert!(request.has_new_key);
        let security = &request.security_context;
        assert_eq!(security.chaining_count.get(), 0);
        assert_eq!(security.next_hop.as_bytes(), k_gnb.as_bytes());
        network.wait(Duration::from_secs(10));
    }
    let id = commanded(&mut network);
    network.n2_from(OTHER_GNB, arrived(id));
    let back = HandoverRequired {
        amf_ue_id: id,
        ran_ue_id: NEW_RAN_ID,
        target: target(1, 1),
        ..required(&network)
    };
    let asked = network.n2_from(OTHER_GNB, back);
    let answers = [1, 2].map(|octet| for_gnb(ToGnb::SetUp(Transfer(vec![octet]))));
    let log = answer_all(&mut network, &asked, answers);
    let [ngap::Message::HandoverRequest(request)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert!(!request.has_new_key);
    let next_hop = NextHop::first(&new_k_amf(), &k_gnb).next(&new_k_amf());
    let security = &request.security_context;
    assert_eq!(security.chaining_count.get(), 2);
    assert_eq!(security.next_hop.as_bytes(), next_hop.as_bytes());
}

/// What waited is sent before the phone does something else.
#[test]
fn a_registration_update_ends_a_handover() {
    let (mut network, mut phone) = with_sessions();
    prepare(&mut network);
    let release = ToGnb::Release(Transfer(vec![3]));
    transfer(&mut network, SMF, 5, release).assert_silent();
    let update = changed(&network, None);
    let log = network.uplink(protected(&mut phone, update));
    let is_release = |message: &ngap::Message| {
        matches!(message, ngap::Message::PduSessionResourceReleaseCommand(_))
    };
    assert!(log.n2.iter().any(is_release));
    let answers = log.smf.iter().filter(|sent| matches!(sent, Sent::Namf(_)));
    assert!(answers.eq(&transferred(Ok(Transferred::Initiated))));
    let is_failure =
        |message: &ngap::Message| matches!(message, ngap::Message::HandoverPreparationFailure(_));
    assert!(log.n2.iter().any(is_failure));
}

/// The user plane comes back at the old gNB, before the phone gets its answer.
#[test]
fn a_service_request_ends_a_handover() {
    let (mut network, mut phone) = with_sessions();
    open(&mut network, &mut phone, 7, SmContextRef(3));
    prepare(&mut network);
    let request = nas::ServiceRequest {
        kind: nas::ServiceType::Data,
        uplink_data: Some([session(7)].into()),
        ..service::wish(&network, Some(&[5, 6, 7]))
    };
    let log = network.uplink(protected(&mut phone, request));
    let [ngap::Message::HandoverPreparationFailure(_)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let asked = updates(&log.smf);
    let [taken_back @ .., activation] = &asked[..] else {
        panic!("nothing was asked");
    };
    assert_eq!(taken_back.len(), 2);
    let log = answer_update(&mut network, activation, Ok(activated(7)));
    let [
        ngap::Message::PduSessionResourceSetupRequest(_),
        ngap::Message::DownlinkNasTransport(_),
    ] = &log.n2[..]
    else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(answer(&mut phone, &log), accept(&[]));
}

/// Its radio link failed during the move. The release of a session reaches it there, but the new
/// gNB does not have the session.
#[test]
fn a_phone_that_comes_back_gets_what_waited() {
    for updates in [false, true] {
        let (mut network, mut phone) = with_sessions();
        commanded(&mut network);
        network.connections += 1;
        let release = ToGnb::Release(Transfer(vec![3]));
        transfer(&mut network, SMF, 5, release).assert_silent();
        let message: nas::InitialMessage = if updates {
            changed(&network, None).into()
        } else {
            service::wish(&network, Some(&[5, 6])).into()
        };
        let mut log = network.connect_in(1, phone.protect_initial(message).unwrap());
        // Both gNBs let the phone go, and one of them gets it back.
        let setup = log.n2.iter().find_map(|message| match message {
            ngap::Message::InitialContextSetupRequest(setup) => setup.nas.clone(),
            _ => None,
        });
        let accept = phone.open(&setup.unwrap().0).unwrap();
        if updates {
            assert!(matches!(accept, nas::Message::RegistrationAccept(_)));
            assert!(!log.smf.iter().any(|sent| matches!(sent, Sent::Namf(_))));
            log = network.uplink(protected(&mut phone, RegistrationComplete));
        } else {
            assert!(matches!(accept, nas::Message::ServiceAccept(_)));
        }
        let [initiated] = transferred(Ok(Transferred::Initiated));
        assert!(log.smf.contains(&initiated));
        let message = answer(&mut phone, &log);
        assert!(matches!(message, nas::Message::DlNasTransport(_)));
    }
}

/// Each gNB can lose the phone, or be lost itself.
#[test]
fn a_handover_ends_with_either_connection() {
    let release = |id, ran_id| UeContextReleaseRequest {
        amf_ue_id: id,
        ran_ue_id: ran_id,
        cause: Some(FAILED),
        sessions: None,
    };
    let (mut network, mut phone) = with_sessions();
    let id = commanded(&mut network);
    let log = network.n2_from(OTHER_GNB, release(id, NEW_RAN_ID));
    assert_taken_back(&log);
    assert_target_released(&log, id);
    // Also before the release is over.
    assert_eq!(network.amf().connected_phones(), 1);
    let log = network.n2_from(
        OTHER_GNB,
        UeContextReleaseComplete {
            amf_ue_id: id,
            ran_ue_id: NEW_RAN_ID,
            location: None,
            sessions: None,
            diagnostics: None,
        },
    );
    assert_eq!(log.reported, [Event::PhoneReleased(id)]);
    assert_works(&mut network, &mut phone);

    let lose = |network: &mut Network, gnb: NodeId| network.send(gnb, Sent::N2Lost);
    // The new one, before it has answered.
    let (mut network, mut phone) = with_sessions();
    prepare(&mut network);
    let log = lose(&mut network, OTHER_GNB);
    assert_refused(&log, &network, FAILED);
    assert_taken_back(&log);
    network.n2_from(OTHER_GNB, setup(2, "999-70"));
    assert_works(&mut network, &mut phone);
    let (mut network, mut phone) = with_sessions();
    let id = commanded(&mut network);
    let log = lose(&mut network, OTHER_GNB);
    assert_taken_back(&log);
    assert!(log.reported.contains(&Event::PhoneReleased(id)));
    network.n2_from(OTHER_GNB, setup(2, "999-70"));
    assert_works(&mut network, &mut phone);

    // Without the old one, the phone has no connection any more.
    for is_gnb_lost in [false, true] {
        let (mut network, _) = with_sessions();
        let id = commanded(&mut network);
        let log = if is_gnb_lost {
            lose(&mut network, GNB)
        } else {
            network.n2(release(network.id, network.ran_id()))
        };
        assert_target_released(&log, id);
        let [first, second, others @ ..] = &updates(&log.smf)[..] else {
            panic!("unexpected {:?}", log.smf);
        };
        for request in [first, second] {
            let state = request.operation.handover;
            assert_eq!(state, Some(HandoverState::Cancelled));
        }
        assert_eq!(others.len(), 2);
        let log = network.n2_from(OTHER_GNB, arrived(id));
        assert_eq!(log.smf, []);
    }
}

/// The session of the first message has to exist when the answers come, and a request for
/// another gNB does not disturb the first.
#[test]
fn a_handover_copes_with_changes() {
    let (mut network, _) = with_sessions();
    let asked = network.n2(required(&network));
    let busy = Cause::RadioNetwork(CauseRadioNetwork::HoTargetNotAllowed);
    let other = HandoverRequired {
        target: target(1, 1),
        ..required(&network)
    };
    let log = network.n2(other);
    assert_refused(&log, &network, busy);
    assert_eq!(log.smf, []);
    let gone = Err(UpdateError {
        error: Error::ContextNotFound,
        nas: None,
        gnb: None,
        recovery_time: RecoveryTime::ZERO,
    });
    let answers = [gone, for_gnb(ToGnb::SetUp(Transfer(vec![2])))];
    let log = answer_all(&mut network, &asked, answers);
    let [ngap::Message::HandoverRequest(request)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(request.sessions.len(), 1);
    // The new gNB forgets to mention a session, and takes one that it was not given.
    let asked = network.n2_from(OTHER_GNB, accepted(request.amf_ue_id, &[7], &[]));
    let [(2, HandoverState::Prepared, Some(FromGnb::HandoverRefused(transfer)))] =
        &told(&asked.smf)[..]
    else {
        panic!("unexpected {:?}", asked.smf);
    };
    let transfer = HandoverRefusedTransfer::decode(&transfer.0);
    transfer.unwrap();
    let log = answer_all(&mut network, &asked, [stays()]);
    assert_refused(&log, &network, FAILED);
}

/// The gNB of the phone let sessions go by itself.
pub(crate) fn let_go(network: &Network, released: Option<Vec<SessionItem>>) -> ngap::Message {
    let notify = ngap::PduSessionResourceNotify {
        notified: None,
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        released,
        location: None,
    };
    notify.into()
}

/// A gNB should cancel the handover first, but need not.
#[test]
fn a_session_that_the_old_gnb_let_go_does_not_move() {
    let (mut network, _) = with_sessions();
    let asked = network.n2(required(&network));
    answer_all(
        &mut network,
        &asked,
        [
            for_gnb(ToGnb::SetUp(Transfer(vec![1]))),
            for_gnb(ToGnb::SetUp(Transfer(vec![2]))),
        ],
    );
    let log = network.n2(let_go(&network, items(&[5])));
    let states: Vec<_> = (log.smf.iter())
        .map(|sent| {
            let told = &update(std::slice::from_ref(sent)).operation;
            (told.context, told.handover, told.gnb.clone())
        })
        .collect();
    let cancelled = Some(HandoverState::Cancelled);
    let let_go = Some(FromGnb::LetGo(Transfer(vec![5])));
    let expected = [
        (FIRST, cancelled, None),
        (SECOND, cancelled, None),
        (FIRST, None, let_go),
    ];
    assert_eq!(states, expected);
    assert!(matches!(
        log.n2[..],
        [ngap::Message::HandoverPreparationFailure(_)]
    ));
}

/// The gNBs may send such a notice about something else, or twice.
#[test]
fn a_notice_that_changes_nothing_stops_no_handover() {
    let (mut network, _) = with_sessions();
    let id = commanded(&mut network);
    for (released, ignored) in [(None, 0), (items(&[7, 8]), 2)] {
        let log = network.n2(let_go(&network, released));
        assert_eq!((&log.n2[..], &log.smf[..]), (&[][..], &[][..]));
        assert_eq!(log.reported, vec![Event::Ignored; ignored]);
    }
    let log = network.n2_from(OTHER_GNB, arrived(id));
    assert!(matches!(log.reported[..], [Event::HandedOver { .. }]));
}

/// The gNB has let the session go to get it anew, and the SMF does not know that it had it.
#[test]
fn an_smf_learns_that_a_session_that_waits_for_a_handover_is_not_set_up() {
    let ask = |network: &mut Network| {
        transfer(network, SMF, 5, ToGnb::SetUp(Transfer(vec![5])));
    };
    // With a notice before, one that comes late, and more than one release.
    for (has_early, has_late, releases) in [
        (false, false, 1),
        (true, false, 1),
        (false, true, 1),
        (false, false, 2),
    ] {
        let (mut network, mut phone) = with_sessions();
        open(&mut network, &mut phone, 7, SmContextRef(3));
        gnb_set_up(&mut network, &[6], &[]);
        if has_early {
            network.n2(let_go(&network, items(&[5])));
            // The gNB does not answer this one.
            ask(&mut network);
        }
        for _ in 0..releases {
            ask(&mut network);
        }
        network.n2(required(&network));
        for _ in 0..releases {
            let released = ngap::PduSessionResourceReleaseResponse {
                amf_ue_id: network.id,
                ran_ue_id: network.ran_id(),
                released: items(&[5]),
                location: None,
                diagnostics: None,
            };
            network.n2(released).assert_silent();
        }
        if has_late {
            let log = network.n2(let_go(&network, items(&[5])));
            assert_eq!((log.smf, log.reported), (vec![], vec![Event::Ignored]));
        }
        // This one fails for the SMF in the answer to its request.
        transfer(&mut network, SMF, 7, ToGnb::SetUp(Transfer(vec![7]))).assert_silent();
        let mut log = network.disconnect();
        let refused = transferred(Err(namf::Error::UeNotReachable));
        assert_eq!(log.smf.pop().as_slice(), refused);
        let told = updates(&log.smf).into_iter().map(|sent| sent.operation);
        let suspended = told.filter(|told| told.user_plane == Some(UserPlaneState::Deactivated));
        let contexts: BTreeSet<_> = suspended.map(|told| told.context.0).collect();
        let expected = [FIRST.0, SECOND.0].into();
        assert_eq!(contexts, expected, "{has_early} {has_late} {releases}");
    }
}

/// The SMF and two gNBs, one of which has the phone, seen from the lines between them and the AMF.
/// The lines keep the order, apart from copies of what the gNB says about a session that it let go.
#[derive(Default)]
struct Around {
    /// Whether the gNB has the session.
    is_there: bool,
    to_gnb: VecDeque<ngap::Message>,
    to_amf: VecDeque<ngap::Message>,
    copies: Vec<ngap::Message>,
    /// Whether the SMF believes that the gNB has the session, or waits to hear whether it does.
    is_active: bool,
    is_moving: bool,
}

impl Around {
    fn read(&mut self, log: Log) {
        for sent in log.smf {
            let told = match sent {
                Sent::Nsmf(nsmf::Message::UpdateSmContext(request))
                    if request.operation.context == FIRST =>
                {
                    request.operation
                }
                Sent::Namf(
                    namf::Message::NotifyTransferFailure(_)
                    | namf::Message::N1N2MessageTransferResponse(Response { result: Err(_), .. }),
                ) => {
                    self.is_active = false;
                    continue;
                }
                _ => continue,
            };
            match told.gnb {
                Some(FromGnb::SetUp(_)) => self.is_active = true,
                Some(FromGnb::NotSetUp(_) | FromGnb::LetGo(_)) => self.is_active = false,
                _ if told.user_plane == Some(UserPlaneState::Deactivated) => self.is_active = false,
                _ => {}
            }
        }
        self.to_gnb.extend(log.n2.into_iter().filter(|message| {
            matches!(
                message,
                ngap::Message::PduSessionResourceSetupRequest(_)
                    | ngap::Message::PduSessionResourceReleaseCommand(_)
            )
        }));
    }

    fn ask(&mut self, network: &mut Network) {
        self.is_active = true;
        self.read(transfer(network, SMF, 5, ToGnb::SetUp(Transfer(vec![5]))));
    }

    fn work(&mut self, network: &Network) {
        let (amf_ue_id, ran_ue_id) = (network.id, network.ran_id());
        let answer = match self.to_gnb.pop_front() {
            Some(ngap::Message::PduSessionResourceSetupRequest(_)) => {
                let (set_up, failed) = if self.is_there {
                    (None, items(&[5]))
                } else {
                    (items(&[5]), None)
                };
                self.is_there = true;
                ngap::PduSessionResourceSetupResponse {
                    amf_ue_id,
                    ran_ue_id,
                    set_up,
                    failed,
                    diagnostics: None,
                }
                .into()
            }
            Some(_) => {
                self.is_there = false;
                ngap::PduSessionResourceReleaseResponse {
                    amf_ue_id,
                    ran_ue_id,
                    released: items(&[5]),
                    location: None,
                    diagnostics: None,
                }
                .into()
            }
            None => return,
        };
        self.to_amf.push_back(answer);
    }

    fn deliver(&mut self, network: &mut Network) {
        if let Some(message) = self.to_amf.pop_front() {
            self.read(network.n2(message));
        }
    }

    fn move_or_stay(&mut self, network: &mut Network) {
        let log = if self.is_moving {
            network.n2(HandoverCancel {
                amf_ue_id: network.id,
                ran_ue_id: network.ran_id(),
                cause: Some(BETTER_CELL),
            })
        } else {
            network.n2(required(network))
        };
        self.is_moving = !self.is_moving;
        self.read(log);
    }
}

/// Whatever is late, lost or repeated, the SMF hears it when the gNB does not have a session any more
/// that the SMF wants there, and a session that it wants again comes back.
#[test]
fn a_notice_never_leaves_an_smf_waiting() {
    let mut random: u32 = 1;
    let mut seen = [0, 0];
    for run in 0..3_000 {
        let (mut network, _) = with_sessions();
        let mut around = Around {
            is_there: true,
            is_active: true,
            ..Around::default()
        };
        for _ in 0..25 {
            random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let number = random >> 16;
            match number % 12 {
                0 => around.ask(&mut network),
                1 | 2 if around.is_there => {
                    around.is_there = false;
                    let notice = let_go(&network, items(&[5]));
                    around.copies.push(notice.clone());
                    around.to_amf.push_back(notice);
                }
                3 => {
                    if let Some(notice) = around.copies.pop() {
                        around.read(network.n2(notice));
                    }
                }
                4 => around.move_or_stay(&mut network),
                5 if number.is_multiple_of(5) => drop(around.to_gnb.pop_front()),
                6 if number.is_multiple_of(5) => drop(around.to_amf.pop_front()),
                7 => around.read(network.wait(Duration::from_secs(1))),
                8 | 9 => around.work(&network),
                _ => around.deliver(&mut network),
            }
        }
        if random.is_multiple_of(2) {
            around.read(network.disconnect());
            assert!(!around.is_active, "{run}");
            seen[0] += 1;
            continue;
        }
        // It goes well in the end. The first time can show that the gNB still has the session.
        around.read(network.wait(Duration::from_secs(30)));
        if around.is_moving {
            around.move_or_stay(&mut network);
        }
        (around.to_gnb, around.to_amf) = Default::default();
        for _ in 0..2 {
            around.ask(&mut network);
            for _ in 0..4 {
                around.work(&network);
                around.deliver(&mut network);
            }
        }
        assert!(around.is_active && around.is_there, "{run}");
        seen[1] += 1;
    }
    assert!(seen.iter().all(|count| *count > 500), "{seen:?}");
}
