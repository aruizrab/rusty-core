//! A phone moved to another gNB over Xn, and the new one tells the AMF (TS 23.502 §4.9.1.2). What
//! gNBs and SMFs say about a session is made up here, because the AMF does not read it.

use std::time::Duration;

use rusty_core_amf::{Event, Message as Sent};
use rusty_core_codec::{
    nas::{
        AuthenticationResponse, Message, RegistrationComplete, SecurityContext,
        SecurityModeComplete, ServiceRequest,
    },
    ngap::{
        self, Cause, CauseRadioNetwork, HandoverRequest, NasPdu, PathNotSwitchedTransfer,
        PathSwitchRequest, PathSwitchRequestAcknowledge, PduSessionResourceNotify, SessionItem,
        Transfer, UeSecurityCapabilities, UplinkNasTransport,
    },
    sbi::{
        RecoveryTime, Request,
        namf::Transferred,
        nsmf::{
            self, Error, FromGnb, SmContextRef, ToGnb, UpdateError, UpdateSmContext, Updated,
            UserPlaneState,
        },
    },
};
use rusty_core_crypto::{
    NasAlgorithm,
    key::{KGnb, NextHop},
};
use rusty_core_types::GnbId;

use crate::{
    data_sessions::{
        self, FIRST, SECOND, answer_update, gnb_set_up, items, later, notify, offer, open, session,
        transfer, transferred, update,
    },
    handover::{
        NEW_RAN_ID, answer_all, arrived, commanded_with, for_gnb, not_delivered, prepare, repeated,
        required, target, updates, with_sessions,
    },
    network::*,
    recovery::{age, offer_new_keys, protected},
    service,
    update::changed,
};

const UNSPECIFIED: Cause = Cause::RadioNetwork(CauseRadioNetwork::Unspecified);

fn capabilities() -> UeSecurityCapabilities {
    (&capability()).into()
}

/// The phone is at the other gNB, which has these sessions, and not those.
pub(crate) fn moved(network: &Network, sessions: &[u8], failed: &[u8]) -> PathSwitchRequest {
    PathSwitchRequest {
        ran_ue_id: NEW_RAN_ID,
        amf_ue_id: network.id,
        location: Some(location(2)),
        security_capabilities: Some(capabilities()),
        sessions: items(sessions).unwrap(),
        failed: items(failed),
    }
}

/// What the SMFs are asked: about which session, what the gNB said, and what has to become of the
/// tunnel.
fn asked(log: &Log) -> Vec<(SmContextRef, Option<FromGnb>, Option<UserPlaneState>)> {
    let about = |request: Request<UpdateSmContext>| {
        let UpdateSmContext {
            context,
            nas,
            gnb,
            user_plane,
            handover,
            location,
            release,
            after: _,
        } = request.operation;
        assert_eq!((nas, handover, release), (None, None, None));
        assert_eq!(location, None);
        (context, gnb, user_plane)
    };
    updates(&log.smf).into_iter().map(about).collect()
}

fn switch(octet: u8) -> FromGnb {
    FromGnb::PathSwitch(Transfer(vec![octet]))
}

pub(crate) fn done(octet: u8) -> Result<Updated, UpdateError> {
    for_gnb(ToGnb::PathSwitched(Transfer(vec![octet])))
}

const fn failed(gnb: Option<ToGnb>) -> Result<Updated, UpdateError> {
    Err(UpdateError {
        error: Error::SystemFailure,
        nas: None,
        gnb,
        recovery_time: RecoveryTime::ZERO,
    })
}

/// What the AMF says itself about a session that no SMF switched.
fn released(number: u8, cause: Cause) -> SessionItem {
    SessionItem {
        session: session(number),
        transfer: PathNotSwitchedTransfer { cause }.encode().unwrap(),
    }
}

#[track_caller]
fn acknowledged(log: &Log) -> &PathSwitchRequestAcknowledge {
    let [ngap::Message::PathSwitchRequestAcknowledge(answer)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    answer
}

/// The new gNB is told that it has none of these sessions.
#[track_caller]
fn assert_refused(log: &Log, network: &Network, sessions: &[SessionItem]) {
    let [ngap::Message::PathSwitchRequestFailure(failure), ..] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let ids = (failure.amf_ue_id, failure.ran_ue_id);
    assert_eq!(ids, (network.id, NEW_RAN_ID));
    assert_eq!(failure.released.as_deref(), Some(sessions));
    let event = Event::PathNotSwitched {
        phone: network.id,
        gnb: OTHER_GNB,
    };
    assert!(log.reported.contains(&event));
}

/// The phone says something at its new gNB, which reaches the SMF of a session.
#[track_caller]
fn assert_is_there(network: &mut Network, phone: &mut SecurityContext) {
    let log = network.n2_from(OTHER_GNB, says(network, phone, later(5, 0xD1)));
    assert_eq!(update(&log.smf).operation.context, FIRST);
}

#[test]
fn the_sessions_follow_a_phone_that_moved() {
    let (mut network, mut phone) = with_sessions();
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    assert_eq!((&log.n2[..], &log.reported[..]), (&[][..], &[][..]));
    let expected = [
        (FIRST, Some(switch(5)), None),
        (SECOND, Some(switch(6)), None),
    ];
    assert_eq!(asked(&log), expected);

    let log = answer_all(&mut network, &log, [done(1), done(2)]);
    let switched = Event::PathSwitched {
        phone: network.id,
        gnb: OTHER_GNB,
    };
    assert_eq!(
        (&log.smf[..], &log.reported[..]),
        (&[][..], &[switched][..])
    );
    let answer = acknowledged(&log);
    let ids = (answer.amf_ue_id, answer.ran_ue_id);
    assert_eq!(ids, (network.id, NEW_RAN_ID));
    let item = |number, octet| SessionItem {
        session: session(number),
        transfer: Transfer(vec![octet]),
    };
    assert_eq!(answer.switched, Some(vec![item(5, 1), item(6, 2)]));
    assert_eq!(answer.released, None);
    assert_eq!(answer.security_capabilities, None);
    assert_eq!(answer.allowed_slices, slices(&["1"]));
    // TS 33.501 §6.9.2.3.2. The key with the count 1 is never used.
    let unused = NextHop::first(&k_amf(), &KGnb::derive(&k_amf(), 0));
    let next_hop = unused.next(&k_amf());
    let security = &answer.security_context;
    assert!(!answer.has_new_key);
    assert_eq!(security.chaining_count.get(), 2);
    assert_eq!(security.next_hop.as_bytes(), next_hop.as_bytes());

    // The old gNB does not have it any more, and cannot harm it.
    let request = ngap::UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: None,
        cause: Some(UNSPECIFIED),
    };
    let log = network.n2(request);
    assert!(matches!(log.n2[..], [ngap::Message::ErrorIndication(_)]));
    assert_eq!(network.amf().connected_phones(), 1);
    assert_is_there(&mut network, &mut phone);

    // It moves on, and the third gNB gets the next key.
    let log = network.n2(moved(&network, &[5, 6], &[]));
    let log = answer_all(&mut network, &log, [done(1), done(2)]);
    let security = &acknowledged(&log).security_context;
    assert_eq!(security.chaining_count.get(), 3);
    let next_hop = next_hop.next(&k_amf());
    assert_eq!(security.next_hop.as_bytes(), next_hop.as_bytes());
}

/// Three sessions of a phone lose their user planes in different ways. The phone keeps them.
#[test]
fn a_phone_moves_without_some_sessions() {
    let (mut network, mut phone) = with_sessions();
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5], &[6, 5]));
    let said = Some(FromGnb::NoPathSwitch(Transfer(vec![6])));
    let expected = [(SECOND, said, None), (FIRST, Some(switch(5)), None)];
    assert_eq!(asked(&log), expected);
    let log = answer_update(&mut network, &updates(&log.smf)[1], done(1));
    assert_eq!(acknowledged(&log).switched.as_ref().map(Vec::len), Some(1));
    assert_eq!(acknowledged(&log).released, None);
    assert_is_there(&mut network, &mut phone);

    // The new gNB says nothing about one that the old one had.
    let (mut network, _) = with_sessions();
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5], &[]));
    let down = Some(UserPlaneState::Deactivated);
    let expected = [(SECOND, None, down), (FIRST, Some(switch(5)), None)];
    assert_eq!(asked(&log), expected);

    // The SMF refuses one, and the AMF does not know another.
    let (mut network, _) = with_sessions();
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6, 7], &[]));
    let refusal = ToGnb::PathNotSwitched(Transfer(vec![9]));
    let asked_again = answer_update(&mut network, &updates(&log.smf)[1], failed(Some(refusal)));
    assert_eq!(asked(&asked_again), [(SECOND, None, down)]);
    let log = answer_update(&mut network, &updates(&log.smf)[0], done(1));
    let refused = SessionItem {
        session: session(6),
        transfer: Transfer(vec![9]),
    };
    let expected = vec![released(7, UNSPECIFIED), refused];
    assert_eq!(acknowledged(&log).released, Some(expected));
}

/// Its SMF can try again there, and is told so once. It is the same for each way to get there.
#[test]
fn an_smf_hears_that_the_phone_left_the_gnb_that_failed() {
    type Way = fn(&mut Network, &mut SecurityContext) -> Log;
    let over_xn: Way = |network, _| {
        let log = network.n2_from(OTHER_GNB, moved(network, &[5], &[]));
        answer_update(network, &updates(&log.smf)[0], done(1))
    };
    let over_n2: Way = |network, _| {
        let id = commanded_with(network, &[5]);
        network.n2_from(OTHER_GNB, arrived(id))
    };
    let without_a_connection: Way = |network, phone| {
        let request = service::wish(network, Some(&[5, 6]));
        network.disconnect();
        let nas = phone.protect_initial(request).unwrap();
        network.n2_from(OTHER_GNB, first_message(1, nas))
    };
    let where_it_was: Way = |network, phone| {
        let request = service::wish(network, Some(&[5, 6]));
        network.disconnect();
        network.connect_in(1, phone.protect_initial(request).unwrap())
    };
    let elsewhere = GnbId::new(2, 24).ok();
    for (way, expected) in [
        (over_xn, vec![(SECOND, elsewhere)]),
        (over_n2, vec![(SECOND, elsewhere)]),
        (without_a_connection, vec![(SECOND, elsewhere)]),
        (where_it_was, vec![]),
    ] {
        // The gNB has the fifth, and has not answered about the sixth.
        let (mut network, mut phone) = data_sessions::with_sessions();
        gnb_set_up(&mut network, &[], &[6]);
        let log = way(&mut network, &mut phone);
        let told: Vec<_> = log.smf.iter().filter_map(place).collect();
        assert_eq!(told, expected);
    }
}

/// The failure belongs to the session that had it, and not to the next one with its number.
#[test]
fn an_smf_hears_nothing_of_a_failure_before_its_session() {
    const THIRD: SmContextRef = SmContextRef(3);
    for ends_first in [true, false] {
        let (mut network, mut phone) = data_sessions::with_sessions();
        gnb_set_up(&mut network, &[], &[6]);
        if ends_first {
            assert_eq!(notify(&mut network, SMF, 6, SECOND), Ok(()));
        }
        open(&mut network, &mut phone, 6, THIRD);
        let log = network.n2_from(OTHER_GNB, moved(&network, &[5], &[]));
        let log = answer_update(&mut network, &updates(&log.smf)[0], done(1));
        assert_eq!(log.smf.iter().filter_map(place).count(), 0, "{ends_first}");
    }
}

/// Which session the SMF is told a new place of, and which.
fn place(sent: &Sent) -> Option<(SmContextRef, Option<GnbId>)> {
    let Sent::Nsmf(nsmf::Message::UpdateSmContext(request)) = sent else {
        return None;
    };
    let UpdateSmContext {
        context, location, ..
    } = request.operation;
    location.map(|gnb| (context, Some(gnb)))
}

/// An SMF that does not answer does not hold the others up.
#[test]
fn a_slow_smf_does_not_stop_a_path_switch() {
    let (mut network, mut phone) = with_sessions();
    let first = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    answer_all(&mut network, &first, [done(1)]).assert_silent();
    let log = network.wait(Duration::from_secs(1));
    assert_eq!(
        acknowledged(&log).released,
        Some(vec![released(6, UNSPECIFIED)])
    );
    let down = Some(UserPlaneState::Deactivated);
    assert_eq!(asked(&log), [(SECOND, None, down)]);
    // Now it answers.
    let log = answer_update(&mut network, &updates(&first.smf)[1], done(2));
    log.assert_silent();
    assert_is_there(&mut network, &mut phone);
}

/// TS 38.413 §8.4.4.3. The phone keeps its sessions and can come back.
#[test]
fn a_phone_without_any_session_there_loses_its_connection() {
    let (mut network, _) = with_sessions();
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    let refusal = ToGnb::PathNotSwitched(Transfer(vec![9]));
    answer_update(&mut network, &updates(&log.smf)[0], failed(Some(refusal)));
    let log = answer_update(&mut network, &updates(&log.smf)[1], failed(None));
    let refused = SessionItem {
        session: session(5),
        transfer: Transfer(vec![9]),
    };
    assert_refused(&log, &network, &[refused, released(6, UNSPECIFIED)]);
    assert!(log.reported.contains(&Event::PhoneReleased(network.id)));
    assert_eq!(network.amf().connected_phones(), 0);
    assert_eq!(network.amf().registered_phones(), 1);
}

/// The AMF cannot do anything with these. If it serves the phone, that loses its connection to the
/// old gNB too, because it is not there any more.
#[test]
fn some_requests_are_refused_at_once() {
    let (mut network, _) = with_sessions();
    // TS 38.413 §8.4.4.4.
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6, 5], &[]));
    let cause = Cause::RadioNetwork(CauseRadioNetwork::MultiplePduSessionIdInstances);
    let sessions = [5, 6, 5].map(|number| released(number, cause));
    assert_refused(&log, &network, &sessions);
    let old = ngap::UeNgapIds::Pair {
        amf: network.id,
        ran: network.ran_id(),
    };
    assert!(
        matches!(&log.n2[1..], [ngap::Message::UeContextReleaseCommand(command)]
        if command.ue_ids == old)
    );
    let down = Some(UserPlaneState::Deactivated);
    assert_eq!(asked(&log), [(FIRST, None, down), (SECOND, None, down)]);

    let mut unknown = moved(&network, &[5], &[]);
    unknown.amf_ue_id = 77.try_into().unwrap();
    let log = network.n2_from(OTHER_GNB, unknown);
    let [ngap::Message::ErrorIndication(error)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let cause = Cause::RadioNetwork(CauseRadioNetwork::UnknownLocalUeNgapId);
    assert_eq!(error.cause, Some(cause));
    assert_eq!(error.ran_ue_id, Some(NEW_RAN_ID));

    // The phone waits for a user plane.
    let (mut network, mut phone) = with_sessions();
    open(&mut network, &mut phone, 7, SmContextRef(3));
    let request = ServiceRequest {
        uplink_data: Some([session(7)].into()),
        ..service::wish(&network, Some(&[5, 6, 7]))
    };
    network.uplink(protected(&mut phone, request));
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5], &[]));
    assert_refused(&log, &network, &[released(5, UNSPECIFIED)]);

    // A phone that is not registered yet has no session that could move.
    let (mut network, _) = Network::secured();
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5], &[]));
    assert_refused(&log, &network, &[released(5, UNSPECIFIED)]);

    // It was told to leave its old gNB.
    let (mut network, _) = with_sessions();
    network.n2(ngap::UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: None,
        cause: Some(UNSPECIFIED),
    });
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5], &[]));
    assert_refused(&log, &network, &[released(5, UNSPECIFIED)]);
}

/// TS 33.501 §6.7.3.1: a gNB could try to have the phone use weaker algorithms.
#[test]
fn the_new_gnb_gets_the_right_capabilities() {
    let weak = UeSecurityCapabilities {
        nr_encryption: 0,
        ..capabilities()
    };
    let (mut network, _) = with_sessions();
    let request = PathSwitchRequest {
        security_capabilities: Some(weak),
        ..moved(&network, &[5, 6], &[])
    };
    let log = network.n2_from(OTHER_GNB, request);
    assert_eq!(log.reported, [Event::WrongCapabilities(network.id)]);
    let log = answer_all(&mut network, &log, [done(1), done(2)]);
    let answer = acknowledged(&log);
    assert_eq!(answer.security_capabilities, Some(capabilities()));
}

/// TS 33.501 §6.9.2.3.2: the phone has new keys that its gNB does not know.
#[test]
fn a_phone_with_new_keys_gets_a_key_from_them() {
    let (mut network, mut old) = with_sessions();
    age(&mut network, &mut old, (1 << 24) - 1000);
    let asked = network.uplink(protected(&mut old, RegistrationComplete));
    let mut new = offer_new_keys(&mut network, &mut old, &asked);
    network.uplink(protected(&mut new, SecurityModeComplete::default()));

    let k_gnb = KGnb::derive(&new_k_amf(), 0);
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    let log = answer_all(&mut network, &log, [done(1), done(2)]);
    let answer = acknowledged(&log);
    assert!(answer.has_new_key);
    assert_eq!(answer.security_context.chaining_count.get(), 0);
    assert_eq!(
        answer.security_context.next_hop.as_bytes(),
        k_gnb.as_bytes()
    );

    let log = network.n2(moved(&network, &[5, 6], &[]));
    let log = answer_all(&mut network, &log, [done(1), done(2)]);
    let answer = acknowledged(&log);
    assert!(!answer.has_new_key);
    assert_eq!(answer.security_context.chaining_count.get(), 2);
    let next_hop = NextHop::first(&new_k_amf(), &k_gnb).next(&new_k_amf());
    assert_eq!(
        answer.security_context.next_hop.as_bytes(),
        next_hop.as_bytes()
    );
}

/// What an SMF has for the phone waits until the new gNB has its answer.
#[test]
fn what_an_smf_has_waits_for_the_path_switch() {
    let (mut network, _) = with_sessions();
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    let release = ToGnb::Release(Transfer(vec![3]));
    transfer(&mut network, SMF, 5, release).assert_silent();
    let log = answer_all(&mut network, &log, [done(1), done(2)]);
    let [
        ngap::Message::PathSwitchRequestAcknowledge(_),
        ngap::Message::PduSessionResourceReleaseCommand(command),
    ] = &log.n2[..]
    else {
        panic!("unexpected {:?}", log.n2);
    };
    let ids = (command.amf_ue_id, command.ran_ue_id);
    assert_eq!(ids, (network.id, NEW_RAN_ID));
    assert_eq!(log.smf, transferred(Ok(Transferred::Initiated)));
}

/// The old gNB says so before the new one has the phone, or later.
#[test]
fn a_message_that_missed_the_phone_is_sent_again_after_the_path_switch() {
    let (mut network, mut phone) = with_sessions();
    let told = [1, 2, 3, 4].map(|octet| not_delivered(&mut network, octet));
    let [first, early, meanwhile, late] = told;
    network.n2(early).assert_silent();
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    assert_eq!(repeated(&mut phone, &log), []);
    network.n2(meanwhile).assert_silent();
    let log = answer_all(&mut network, &log, [done(1), done(2)]);
    let expected = [(NEW_RAN_ID, 2), (NEW_RAN_ID, 3)];
    assert_eq!(repeated(&mut phone, &log), expected);
    // The phone has got later ones since.
    for (told, octet) in [(late, 4), (first, 1)] {
        let log = network.n2(told.clone());
        assert_eq!(repeated(&mut phone, &log), [(NEW_RAN_ID, octet)]);
        // The gNB cannot have it sent again and again.
        let log = network.n2(told);
        assert_eq!(log.reported, [Event::NotRepeated(network.id)]);
        assert_eq!(log.n2, []);
    }
}

/// By then the AMF has sent again whatever needs an answer.
#[test]
fn a_message_that_missed_the_phone_long_ago_is_not_sent_again() {
    let (mut network, mut phone) = with_sessions();
    let [early, late] = [1, 2].map(|octet| not_delivered(&mut network, octet));
    network.n2(early).assert_silent();
    network.wait(Duration::from_millis(6001));
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    let log = answer_all(&mut network, &log, [done(1), done(2)]);
    assert_eq!(repeated(&mut phone, &log), []);
    network.wait(Duration::from_millis(6001));
    // The old gNB should not know the phone any more.
    let log = network.n2(late);
    assert!(matches!(log.n2[..], [ngap::Message::ErrorIndication(_)]));
}

/// The SMFs can take their time after the phone has moved soon enough.
#[test]
fn a_message_that_missed_the_phone_waits_for_the_end_of_the_path_switch() {
    let (mut network, mut phone) = with_sessions();
    let told = not_delivered(&mut network, 1);
    network.n2(told).assert_silent();
    network.wait(Duration::from_millis(5500));
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    network.wait(Duration::from_millis(900));
    let log = answer_all(&mut network, &log, [done(1), done(2)]);
    assert_eq!(repeated(&mut phone, &log), [(NEW_RAN_ID, 1)]);
}

/// The old gNB is the phone's gNB again, but means the time before.
#[test]
fn a_phone_that_comes_back_gets_what_missed_it() {
    let (mut network, mut phone) = with_sessions();
    let late = not_delivered(&mut network, 1);
    let there = moved(&network, &[5, 6], &[]);
    let log = network.n2_from(OTHER_GNB, there.clone());
    answer_all(&mut network, &log, [done(1), done(2)]);
    let log = network.n2(there);
    answer_all(&mut network, &log, [done(1), done(2)]);
    let log = network.n2(late);
    assert_eq!(repeated(&mut phone, &log), [(NEW_RAN_ID, 1)]);
}

/// The phone reads nothing with the old keys once it was told to use new ones (TS 24.501 §5.4.2.3).
#[test]
fn a_message_that_missed_the_phone_is_not_sent_again_while_it_changes_its_keys() {
    let (mut network, mut old) = with_sessions();
    // Two messages are left before the AMF asks for new keys.
    let count = (1 << 24) - SecurityContext::RENEW_AT - 2;
    age(&mut network, &mut old, count);
    let late = not_delivered(&mut network, 1);
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    answer_all(&mut network, &log, [done(1), done(2)]);
    let says = |network: &mut Network, nas| {
        let transport = UplinkNasTransport {
            amf_ue_id: network.id,
            ran_ue_id: NEW_RAN_ID,
            nas: NasPdu(nas),
            location: Some(location(1)),
        };
        network.n2_from(OTHER_GNB, transport)
    };
    says(&mut network, protected(&mut old, RegistrationComplete)).assert_silent();
    let asked = says(&mut network, protected(&mut old, RegistrationComplete));
    network.give_challenge(&asked);
    let answer = AuthenticationResponse::ResStar(RES_STAR);
    let asked = says(&mut network, protected(&mut old, answer));
    let log = network.confirm(&asked, Ok(genuine_again()));
    let mut new = phone_with(&new_k_amf(), NasAlgorithm::Aes);
    let told = new.open(log.nas());
    assert!(
        matches!(told, Ok(Message::SecurityModeCommand(_))),
        "{told:?}"
    );

    let log = network.n2(late);
    assert_eq!(log.reported, [Event::NotRepeated(network.id)]);
    assert_eq!(log.n2, []);
}

/// The phone says something at its new gNB.
pub(crate) fn says(
    network: &Network,
    phone: &mut SecurityContext,
    message: impl Into<Message>,
) -> ngap::UplinkNasTransport {
    ngap::UplinkNasTransport {
        amf_ue_id: network.id,
        ran_ue_id: NEW_RAN_ID,
        nas: ngap::NasPdu(protected(phone, message)),
        location: Some(location(2)),
    }
}

/// The phone asks at its new gNB for the user plane of a session that did not move with it. That
/// gNB hears of it after the path switch, and the phone after that.
#[test]
fn a_service_request_waits_for_the_path_switch() {
    let (mut network, mut phone) = with_sessions();
    let first = network.n2_from(OTHER_GNB, moved(&network, &[5], &[]));
    let request = ServiceRequest {
        uplink_data: Some([session(6)].into()),
        ..service::wish(&network, Some(&[5, 6]))
    };
    let log = network.n2_from(OTHER_GNB, says(&network, &mut phone, request));
    let up = Some(UserPlaneState::Activating);
    assert_eq!(asked(&log), [(SECOND, None, up)]);
    let set_up = for_gnb(ToGnb::SetUp(Transfer(vec![4])));
    answer_all(&mut network, &log, [set_up]).assert_silent();

    let switch = updates(&first.smf).pop().unwrap();
    let log = answer_update(&mut network, &switch, done(1));
    let [
        ngap::Message::PathSwitchRequestAcknowledge(_),
        ngap::Message::PduSessionResourceSetupRequest(_),
        ngap::Message::DownlinkNasTransport(answer),
    ] = &log.n2[..]
    else {
        panic!("unexpected {:?}", log.n2);
    };
    let Message::ServiceAccept(accept) = phone.open(&answer.nas.0).unwrap() else {
        panic!("unexpected {answer:?}");
    };
    assert_eq!(accept.not_reactivated, Some([].into()));
}

/// The phone moves on, or its gNB repeats the request, while a service request waits as well.
#[test]
fn a_service_request_survives_another_path_switch() {
    for (gnb, ran_ue_id) in [(GNB, RAN_ID), (OTHER_GNB, NEW_RAN_ID)] {
        for answers_first in [true, false] {
            let (mut network, mut phone) = with_sessions();
            network.n2_from(OTHER_GNB, moved(&network, &[5], &[]));
            let request = ServiceRequest {
                uplink_data: Some([session(6)].into()),
                ..service::wish(&network, Some(&[5, 6]))
            };
            let activation = network.n2_from(OTHER_GNB, says(&network, &mut phone, request));
            let set_up = || [for_gnb(ToGnb::SetUp(Transfer(vec![4])))];
            if answers_first {
                answer_all(&mut network, &activation, set_up()).assert_silent();
            }
            let again = PathSwitchRequest {
                ran_ue_id,
                ..moved(&network, &[5], &[])
            };
            let second = network.n2_from(gnb, again);
            assert_eq!((&second.n2[..], &second.reported[..]), (&[][..], &[][..]));
            if !answers_first {
                answer_all(&mut network, &activation, set_up()).assert_silent();
            }
            let log = answer_all(&mut network, &second, [done(1)]);
            let [
                ngap::Message::PathSwitchRequestAcknowledge(_),
                ngap::Message::PduSessionResourceSetupRequest(request),
                ngap::Message::DownlinkNasTransport(_),
            ] = &log.n2[..]
            else {
                panic!("unexpected {:?}", log.n2);
            };
            assert_eq!(request.ran_ue_id, ran_ue_id);
        }
    }
}

/// The phone is in another tracking area, and says so before the SMFs have answered. What they have
/// for it goes out once it has confirmed the update.
#[test]
fn what_an_smf_has_waits_for_an_update_during_the_path_switch() {
    let (mut network, mut phone) = with_sessions();
    // Another gNB, but where the phone has its slices.
    let mut request = moved(&network, &[5, 6], &[]);
    request.location = Some(location(1));
    let first = network.n2_from(OTHER_GNB, request);
    let release = ToGnb::Release(Transfer(vec![3]));
    transfer(&mut network, SMF, 5, release).assert_silent();
    let mut update = says(&network, &mut phone, changed(&network, None));
    update.location = Some(location(1));
    network.n2_from(OTHER_GNB, update);
    let log = answer_all(&mut network, &first, [done(1), done(2)]);
    acknowledged(&log);
    assert_eq!((log.n2.len(), &log.smf[..]), (1, &[][..]));
    let mut confirmed = says(&network, &mut phone, RegistrationComplete);
    confirmed.location = Some(location(1));
    let log = network.n2_from(OTHER_GNB, confirmed);
    let [ngap::Message::PduSessionResourceReleaseCommand(command)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(command.ran_ue_id, NEW_RAN_ID);
    assert_eq!(log.smf, transferred(Ok(Transferred::Initiated)));
}

/// The old gNB asked the AMF for a handover, and did not wait for it. What an SMF has for the phone
/// goes to the new gNB.
#[test]
fn a_path_switch_ends_a_handover() {
    let (mut network, _) = with_sessions();
    let HandoverRequest { amf_ue_id, .. } = prepare(&mut network);
    assert_ne!(amf_ue_id, network.id);
    let release = ToGnb::Release(Transfer(vec![3]));
    transfer(&mut network, SMF, 5, release).assert_silent();
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    assert!(matches!(
        log.n2[..],
        [ngap::Message::HandoverPreparationFailure(_)]
    ));
    let asked = updates(&log.smf);
    let is_switch = |request: &&Request<UpdateSmContext>| request.operation.gnb.is_some();
    let mut last = Log::default();
    for (request, octet) in asked.iter().filter(is_switch).zip(1..) {
        last = answer_update(&mut network, request, done(octet));
    }
    let [
        ngap::Message::PathSwitchRequestAcknowledge(_),
        ngap::Message::PduSessionResourceReleaseCommand(command),
    ] = &last.n2[..]
    else {
        panic!("unexpected {:?}", last.n2);
    };
    assert_eq!(command.ran_ue_id, NEW_RAN_ID);
    // Meanwhile, it cannot be handed over again.
    let (mut network, _) = with_sessions();
    network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    let mut onward = required(&network);
    onward.ran_ue_id = NEW_RAN_ID;
    let log = network.n2_from(OTHER_GNB, onward);
    assert!(matches!(
        log.n2[..],
        [ngap::Message::HandoverPreparationFailure(_)]
    ));
}

/// The new gNB loses the phone before it has an answer. The SMFs take the user planes down.
#[test]
fn a_lost_connection_ends_a_path_switch() {
    let (mut network, _) = with_sessions();
    let first = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    let log = network.send(OTHER_GNB, Sent::N2Lost);
    let down = Some(UserPlaneState::Deactivated);
    assert_eq!(asked(&log), [(FIRST, None, down), (SECOND, None, down)]);
    assert_eq!(network.amf().connected_phones(), 0);
    answer_all(&mut network, &first, [done(1), done(2)]).assert_silent();
    network.wait(Duration::from_secs(2)).assert_silent();
}

/// The phone moves on before the SMFs have answered, or the new gNB says the same twice. Only the
/// last request counts, and it has as much time as any.
#[test]
fn another_request_replaces_a_path_switch() {
    for (gnb, ran_ue_id) in [(GNB, RAN_ID), (OTHER_GNB, NEW_RAN_ID)] {
        let (mut network, _) = with_sessions();
        let first = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
        network.wait(Duration::from_millis(900)).assert_silent();
        let again = PathSwitchRequest {
            ran_ue_id,
            ..moved(&network, &[5, 6], &[])
        };
        let second = network.n2_from(gnb, again);
        assert_eq!((&second.n2[..], &second.reported[..]), (&[][..], &[][..]));
        answer_all(&mut network, &first, [done(1), done(2)]).assert_silent();
        network.wait(Duration::from_millis(900)).assert_silent();
        let log = answer_all(&mut network, &second, [done(1), done(2)]);
        assert_eq!(acknowledged(&log).ran_ue_id, ran_ue_id);
        network.wait(Duration::from_secs(2)).assert_silent();
        assert_eq!(network.amf().connected_phones(), 1);
    }
}

/// The gNB asks again if the answer takes too long. What has changed since the first time holds.
#[test]
fn a_repeated_request_only_confirms() {
    let there = || {
        let (mut network, phone) = with_sessions();
        let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
        let log = answer_all(&mut network, &log, [done(1), done(2)]);
        acknowledged(&log);
        (network, phone)
    };
    let ignored = |log: &Log| {
        assert_eq!((&log.n2[..], &log.smf[..]), (&[][..], &[][..]));
        assert_eq!(log.reported, [Event::Ignored]);
    };

    // It does not name a session that the phone opened since, or says that it does not work.
    let (mut network, _) = there();
    let again = network.n2_from(OTHER_GNB, moved(&network, &[5], &[6]));
    assert_eq!(asked(&again), [(FIRST, Some(switch(5)), None)]);
    let log = answer_all(&mut network, &again, [done(1)]);
    assert_eq!(acknowledged(&log).switched.as_ref().map(Vec::len), Some(1));
    assert_eq!(acknowledged(&log).released, None);
    let notice = PduSessionResourceNotify {
        amf_ue_id: network.id,
        ran_ue_id: NEW_RAN_ID,
        released: items(&[6]),
        notified: None,
        location: None,
    };
    // The AMF knows that the gNB has it.
    let log = network.n2_from(OTHER_GNB, notice.clone());
    assert_eq!(update(&log.smf).operation.context, SECOND);

    // Now it is gone, and the request still names it.
    let again = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    assert_eq!(asked(&again), [(FIRST, Some(switch(5)), None)]);
    let log = answer_all(&mut network, &again, [done(1)]);
    assert_eq!(
        acknowledged(&log).released,
        Some(vec![released(6, UNSPECIFIED)])
    );
    // There is nothing to confirm, which is no reason to lose the phone.
    let log = network.n2_from(OTHER_GNB, moved(&network, &[6], &[]));
    ignored(&log);
    // A new session has the number, with another tunnel than the request says. It stays as it is.
    offer(&mut network, 6);
    let again = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    assert_eq!(asked(&again), [(FIRST, Some(switch(5)), None)]);
    let log = answer_all(&mut network, &again, [done(1)]);
    assert_eq!(acknowledged(&log).switched.as_ref().map(Vec::len), Some(1));
    assert_eq!(acknowledged(&log).released, None);
    let log = network.n2_from(OTHER_GNB, moved(&network, &[6], &[]));
    ignored(&log);

    // The phone is about to go on.
    let (mut network, _) = there();
    let mut onward = required(&network);
    onward.ran_ue_id = NEW_RAN_ID;
    onward.target = target(1, 1);
    let log = network.n2_from(OTHER_GNB, onward);
    assert_eq!(updates(&log.smf).len(), 2);
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    ignored(&log);

    // It has to leave.
    let (mut network, _) = there();
    network.n2_from(
        OTHER_GNB,
        ngap::UeContextReleaseRequest {
            amf_ue_id: network.id,
            ran_ue_id: NEW_RAN_ID,
            sessions: None,
            cause: Some(UNSPECIFIED),
        },
    );
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    ignored(&log);

    // TS 38.413 §8.4.4.4 holds for each request.
    let (mut network, _) = there();
    let log = network.n2_from(OTHER_GNB, moved(&network, &[5, 5], &[]));
    let cause = Cause::RadioNetwork(CauseRadioNetwork::MultiplePduSessionIdInstances);
    assert_refused(&log, &network, &[released(5, cause), released(5, cause)]);
}
