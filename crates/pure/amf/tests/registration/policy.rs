//! How much all sessions of a phone may use together, after the subscription or the PCF (TS 23.501
//! §5.7.2.6, TS 29.507 §4.2).

use core::time::Duration;

use rusty_core_amf::{Config, Event, Message as Sent, PERIODIC_UPDATE, Rest};
use rusty_core_codec::{
    nas::{
        RegistrationComplete, RegistrationRequest, SecurityContext, SecurityModeComplete,
        ServiceRequest,
    },
    ngap::{
        self, Cause, CauseRadioNetwork, HandoverCancel, HandoverRequestAcknowledge, RanUeNgapId,
        UeContextModificationFailure, UeContextModificationRequest, UeContextModificationResponse,
    },
    sbi::{
        RecoveryTime, Request, RequestId, Response,
        npcf::{
            AmError, AmPolicy, AmPolicyRef, CreateAmPolicy, DeleteAmPolicy, DeleteSmPolicy,
            Message, SmPolicyRef, UpdateAmPolicy,
        },
        nsmf::{ToGnb, Updated},
    },
    session::{Ambr, BitRate},
};

use rusty_core_node::NodeId;

use crate::{
    data_sessions::{self, FIRST, SECOND, activations, answer_update, open, transfer},
    deregistration,
    handover::{NEW_RAN_ID, answer_all, arrived, for_gnb, prepare},
    network::*,
    path_switch::{done, moved, says},
    recovery::protected,
    service, update,
};

const REFERENCE: u64 = 40;
const ID: RequestId = RequestId(8);

/// So much each way, in megabits per second.
fn limit(rate: u64) -> Ambr {
    let rate = BitRate::new(rate * 1_000_000).unwrap();
    Ambr {
        downlink: rate,
        uplink: rate,
    }
}

const fn policy(supi: rusty_core_types::Supi, number: u64) -> AmPolicyRef {
    AmPolicyRef { supi, number }
}

/// Registers a phone whose subscription has this limit. Returns what happened at the accept.
fn register(network: Network, subscribed: Option<Ambr>) -> (Network, SecurityContext, Log) {
    let (mut network, mut phone) = network.secure();
    let complete = SecurityModeComplete::default();
    let asked = network.uplink(protected(&mut phone, complete));
    let asked = network.answer_registration(&asked, Ok(()));
    let log = network.answer_with_limit(&asked, subscribed);
    open_accept(&mut phone, &log);
    network.uplink(protected(&mut phone, RegistrationComplete));
    (network, phone, log)
}

fn question(log: &Log) -> &Request<CreateAmPolicy> {
    match &log.pcf[..] {
        [Message::CreateAmPolicy(request)] => request,
        other => panic!("unexpected {other:?}"),
    }
}

fn decide(network: &mut Network, asked: &Log, result: Result<Ambr, AmError>) -> Log {
    let result = result.map(|ambr| AmPolicy {
        reference: policy(supi(), REFERENCE),
        ue_ambr: Some(ambr),
    });
    let answer = Message::CreateAmPolicyResponse(question(asked).respond(result));
    network.send(PCF, Sent::Npcf(answer))
}

/// A registered phone with 100 Mbit/s in its subscription, for which the PCF decided on 50.
fn decided() -> (Network, SecurityContext) {
    decided_in(Network::with_pcf())
}

fn decided_in(network: Network) -> (Network, SecurityContext) {
    let (mut network, phone, asked) = register(network, Some(limit(100)));
    let log = decide(&mut network, &asked, Ok(limit(50)));
    log.assert_silent();
    assert_eq!(log.reported, []);
    (network, phone)
}

fn notify(network: &mut Network, number: u64, rate: Option<u64>) -> Log {
    notify_as(network, ID, number, rate)
}

fn notify_as(network: &mut Network, id: RequestId, number: u64, rate: Option<u64>) -> Log {
    let operation = UpdateAmPolicy {
        policy: policy(supi(), number),
        ue_ambr: rate.map(limit),
    };
    let notice = Message::UpdateAmPolicy(Request { id, operation });
    network.send(PCF, Sent::Npcf(notice))
}

/// The PCF changes its mind, and the AMF agrees. Returns what the gNB is told.
fn change(network: &mut Network, rate: u64) -> Vec<ngap::Message> {
    let log = notify(network, REFERENCE, Some(rate));
    let result = Ok(());
    let answer = Message::UpdateAmPolicyResponse(Response {
        overload: None,
        id: ID,
        result,
    });
    assert_eq!(log.pcf, [answer]);
    assert_eq!(log.reported, []);
    log.n2
}

/// The same with the number of the notice and of the policy.
fn change_as(network: &mut Network, id: u64, number: u64, rate: u64) -> Vec<ngap::Message> {
    let id = RequestId(id);
    let log = notify_as(network, id, number, Some(rate));
    let result = Ok(());
    let answer = Message::UpdateAmPolicyResponse(Response {
        overload: None,
        id,
        result,
    });
    assert_eq!(log.pcf, [answer]);
    log.n2
}

/// What the gNB gets if it has another limit.
fn told(network: &Network, rate: u64) -> [ngap::Message; 1] {
    let request = UeContextModificationRequest {
        assistance: None,
        reports: None,
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        ue_ambr: Some(limit(rate)),
    };
    [request.into()]
}

/// The limit in the only message, with which a gNB sets a session up.
fn with_session(log: &Log) -> Option<Ambr> {
    match &log.n2[..] {
        [ngap::Message::PduSessionResourceSetupRequest(request)] => request.ue_ambr,
        other => panic!("unexpected {other:?}"),
    }
}

fn set_up(network: &mut Network, number: u8) -> Option<Ambr> {
    let gnb = ToGnb::SetUp(ngap::Transfer(vec![1]));
    let log = transfer(network, SMF, number, gnb);
    data_sessions::gnb_set_up(network, &[number], &[]);
    with_session(&log)
}

/// With a session that the gNB knows.
fn with_first_session() -> (Network, SecurityContext) {
    with_first_session_in(Network::with_pcf())
}

fn with_first_session_in(network: Network) -> (Network, SecurityContext) {
    let (mut network, mut phone) = decided_in(network);
    open(&mut network, &mut phone, 5, FIRST);
    assert_eq!(set_up(&mut network, 5), Some(limit(50)));
    (network, phone)
}

/// TS 23.502 §4.2.2.2.2, step 16.
#[test]
fn asks_the_pcf_about_a_phone_that_registers() {
    let (network, _, log) = register(Network::with_pcf(), Some(limit(100)));
    let guami = "999-70-010041".parse().unwrap();
    let expected = CreateAmPolicy {
        supi: supi(),
        plmn: "999-70".parse().unwrap(),
        guami,
        allowed_slices: slices(&["1"]),
        ue_ambr: Some(limit(100)),
        originated: question(&log).operation.originated,
        recovery_time: RecoveryTime::ZERO,
    };
    assert_eq!(question(&log).operation, expected);
    // The phone does not wait for the answer.
    assert!(network.amf().registration(supi()).is_some());
}

#[test]
fn the_gnb_gets_the_limit_with_the_first_session() {
    let (mut network, mut phone) = with_first_session();
    open(&mut network, &mut phone, 6, SECOND);
    assert_eq!(set_up(&mut network, 6), None);
}

/// A limit does not outlive the registration, and another subscription can have none.
#[test]
fn keeps_no_limit_of_a_phone_that_is_gone() {
    let (mut network, mut phone, _) = register(Network::new(), Some(limit(100)));
    let kept = |network: &Network| {
        let state = serde_json::to_value(network.amf()).unwrap();
        let policies = &state["policies"];
        [&policies["subscribed"], &policies["by_supi"]].map(|it| it.as_object().unwrap().len())
    };
    assert_eq!(kept(&network), [1, 0]);
    let wish = deregistration::wish(&network, true);
    assert_eq!(network.uplink(protected(&mut phone, wish)).pcf, []);
    assert_eq!(kept(&network), [0, 0]);
}

#[test]
fn the_subscription_counts_without_a_pcf_and_until_it_answers() {
    for network in [Network::new(), Network::with_pcf()] {
        let (mut network, mut phone, log) = register(network, Some(limit(100)));
        open(&mut network, &mut phone, 5, FIRST);
        assert_eq!(set_up(&mut network, 5), Some(limit(100)));
        if !log.pcf.is_empty() {
            let log = decide(&mut network, &log, Ok(limit(50)));
            assert_eq!(log.n2, told(&network, 50));
        }
    }
}

#[test]
fn a_phone_can_have_no_limit() {
    let (mut network, mut phone, log) = register(Network::with_pcf(), None);
    assert_eq!(question(&log).operation.ue_ambr, None);
    let answer = AmPolicy {
        reference: policy(supi(), REFERENCE),
        ue_ambr: None,
    };
    let answer = Message::CreateAmPolicyResponse(question(&log).respond(Ok(answer)));
    network.send(PCF, Sent::Npcf(answer)).assert_silent();
    open(&mut network, &mut phone, 5, FIRST);
    assert_eq!(set_up(&mut network, 5), None);
}

/// TS 23.502 §4.16.2.2, TS 38.413 §8.3.4.
#[test]
fn a_change_reaches_the_gnb() {
    let (mut network, _) = with_first_session();
    let sent = change(&mut network, 20);
    assert_eq!(sent, told(&network, 20));
    let (amf_ue_id, ran_ue_id) = (network.id, network.ran_id());
    let log = network.n2(UeContextModificationResponse {
        state: None,
        amf_ue_id,
        ran_ue_id,
        location: None,
        diagnostics: None,
    });
    log.assert_silent();
    assert_eq!(log.reported, [Event::LimitChanged(network.id)]);

    // It knows that already.
    assert_eq!(change(&mut network, 20), []);
    let log = notify(&mut network, REFERENCE, None);
    assert_eq!((log.n2.len(), log.pcf.len()), (0, 1));

    let sent = change(&mut network, 30);
    assert_eq!(sent, told(&network, 30));
    let cause = Some(Cause::RadioNetwork(CauseRadioNetwork::Unspecified));
    let log = network.n2(UeContextModificationFailure {
        amf_ue_id,
        ran_ue_id,
        cause,
        diagnostics: None,
    });
    log.assert_silent();
    let phone = network.id;
    assert_eq!(log.reported, [Event::LimitNotChanged { phone, cause }]);
}

#[test]
fn answers_about_other_phones_change_nothing() {
    let answers: [fn(&Network) -> ngap::Message; 2] = [
        |network| {
            UeContextModificationResponse {
                state: None,
                amf_ue_id: network.id,
                ran_ue_id: NEW_RAN_ID,
                location: None,
                diagnostics: None,
            }
            .into()
        },
        |network| {
            UeContextModificationFailure {
                amf_ue_id: network.id,
                ran_ue_id: NEW_RAN_ID,
                cause: Some(Cause::RadioNetwork(CauseRadioNetwork::Unspecified)),
                diagnostics: None,
            }
            .into()
        },
    ];
    for answer in answers {
        let (mut network, _) = with_first_session();
        change(&mut network, 20);
        let answer = answer(&network);
        let log = network.n2(answer);
        assert!(matches!(
            log.n2[..],
            [ngap::Message::ErrorIndication(_), ..]
        ));
        assert!(!log.reported.iter().any(|event| matches!(
            event,
            Event::LimitChanged(_) | Event::LimitNotChanged { .. }
        )));
    }
}

#[test]
fn a_gnb_without_sessions_of_the_phone_waits_for_the_first() {
    let (mut network, mut phone) = decided();
    assert_eq!(change(&mut network, 20), []);
    open(&mut network, &mut phone, 5, FIRST);
    assert_eq!(set_up(&mut network, 5), Some(limit(20)));
}

#[test]
fn an_idle_phone_gets_the_change_when_it_is_back() {
    let (mut network, mut phone) = with_first_session();
    let request = ServiceRequest {
        uplink_data: Some([data_sessions::session(5)].into()),
        ..service::wish(&network, Some(&[5]))
    };
    network.disconnect();
    assert_eq!(change(&mut network, 20), []);

    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let [asked] = &activations(&log.smf)[..] else {
        panic!("unexpected {:?}", log.smf);
    };
    let log = answer_update(&mut network, asked, Ok(data_sessions::activated(5)));
    let limits = log.n2.iter().filter_map(|message| match message {
        ngap::Message::PduSessionResourceSetupRequest(request) => Some(request.ue_ambr),
        _ => None,
    });
    assert_eq!(limits.collect::<Vec<_>>(), [Some(limit(20))]);
}

/// The new gNB learns the limit with the phone, and what changed on the way after that.
#[test]
fn a_phone_that_moves_keeps_its_limit() {
    let (mut network, mut phone) = with_first_session();
    open(&mut network, &mut phone, 6, SECOND);
    set_up(&mut network, 6);
    let request = prepare(&mut network);
    assert_eq!(request.ue_ambr, limit(50));
    // Neither gNB can follow now.
    assert_eq!(change(&mut network, 20), []);

    let id = request.amf_ue_id;
    let asked = network.n2_from(
        OTHER_GNB,
        HandoverRequestAcknowledge {
            amf_ue_id: id,
            ran_ue_id: NEW_RAN_ID,
            admitted: data_sessions::items(&[5, 6]),
            failed: None,
            container: ngap::Transfer(vec![2, 2]),
            diagnostics: None,
        },
    );
    let answers = [5, 6].map(|octet| for_gnb(ToGnb::HandOver(ngap::Transfer(vec![octet]))));
    answer_all(&mut network, &asked, answers);
    let asked = network.n2_from(OTHER_GNB, arrived(id));
    let mut sent = asked.n2.clone();
    let log = answer_all(
        &mut network,
        &asked,
        [(); 2].map(|()| Ok(Updated::default())),
    );
    sent.extend(log.n2);
    let expected = UeContextModificationRequest {
        assistance: None,
        reports: None,
        amf_ue_id: id,
        ran_ue_id: NEW_RAN_ID,
        ue_ambr: Some(limit(20)),
    };
    let is_change =
        |message: &ngap::Message| matches!(message, ngap::Message::UeContextModificationRequest(_));
    sent.retain(is_change);
    assert_eq!(sent, [expected.into()]);
}

/// What the old gNB does, what the PCF wants in the meantime, and what the new gNB is told.
type Case<'a> = (&'a dyn Fn(&mut Network), Option<u64>, Option<u64>);

fn confirm(network: &mut Network, gnb: NodeId, ran_ue_id: RanUeNgapId) {
    let answer = UeContextModificationResponse {
        state: None,
        amf_ue_id: network.id,
        ran_ue_id,
        location: None,
        diagnostics: None,
    };
    let log = network.n2_from(gnb, answer);
    assert_eq!(log.reported, [Event::LimitChanged(network.id)]);
}

/// The new gNB gets this limit after the path switch.
fn move_over_xn(network: &mut Network, sessions: &[u8], expected: Option<u64>) {
    let moved = moved(network, sessions, &[]);
    let asked = network.n2_from(OTHER_GNB, moved);
    let log = answer_all(network, &asked, [done(1)]);
    let expected = expected.map(|rate| UeContextModificationRequest {
        assistance: None,
        reports: None,
        amf_ue_id: network.id,
        ran_ue_id: NEW_RAN_ID,
        ue_ambr: Some(limit(rate)),
    });
    let expected: Vec<_> = expected.into_iter().map(ngap::Message::from).collect();
    assert_eq!(log.n2[1..], expected);
}

/// The old gNB passes the limit on. The new one hears of a change that the old one did not confirm.
#[test]
fn a_phone_that_moved_over_xn_gets_the_change() {
    let confirmed = |network: &mut Network| {
        network.n2(UeContextModificationResponse {
            state: None,
            amf_ue_id: network.id,
            ran_ue_id: network.ran_id(),
            location: None,
            diagnostics: None,
        });
    };
    let refused = |network: &mut Network| {
        network.n2(UeContextModificationFailure {
            amf_ue_id: network.id,
            ran_ue_id: network.ran_id(),
            cause: Some(Cause::RadioNetwork(CauseRadioNetwork::XnHandoverTriggered)),
            diagnostics: None,
        });
    };
    let silent = |_: &mut Network| ();
    let cases: [Case<'_>; 5] = [
        (&confirmed, None, None),
        (&refused, None, Some(20)),
        (&silent, None, Some(20)),
        (&confirmed, Some(30), Some(30)),
        // The old one may have followed, and only its answer is missing.
        (&silent, Some(50), Some(50)),
    ];
    for (answer, meanwhile, expected) in cases {
        let (mut network, _) = with_first_session();
        change(&mut network, 20);
        answer(&mut network);
        let moved = moved(&network, &[5], &[]);
        let asked = network.n2_from(OTHER_GNB, moved);
        if let Some(rate) = meanwhile {
            assert_eq!(change(&mut network, rate), [], "waits for the path switch");
        }
        let log = answer_all(&mut network, &asked, [done(1)]);
        let expected = expected.map(|rate| UeContextModificationRequest {
            assistance: None,
            reports: None,
            amf_ue_id: network.id,
            ran_ue_id: NEW_RAN_ID,
            ue_ambr: Some(limit(rate)),
        });
        let expected: Vec<_> = expected.into_iter().map(ngap::Message::from).collect();
        assert_eq!(log.n2[1..], expected);
    }
}

/// The phone updates its registration there before the SMF has answered. The gNB does not wait for that.
#[test]
fn a_change_follows_a_path_switch_during_an_update() {
    let (mut network, mut phone) = with_first_session();
    let mut request = moved(&network, &[5], &[]);
    // Another gNB, but where the phone has its slices.
    request.location = Some(location(1));
    let asked = network.n2_from(OTHER_GNB, request);
    assert_eq!(change(&mut network, 20), []);
    let mut update = says(&network, &mut phone, update::changed(&network, None));
    update.location = Some(location(1));
    network.n2_from(OTHER_GNB, update);
    let log = answer_all(&mut network, &asked, [done(1)]);
    let expected = UeContextModificationRequest {
        assistance: None,
        reports: None,
        amf_ue_id: network.id,
        ran_ue_id: NEW_RAN_ID,
        ue_ambr: Some(limit(20)),
    };
    assert_eq!(log.n2[1..], [expected.into()]);
}

/// The gNB confirms the first of two changes, and hears of the second when the phone has left.
#[test]
fn an_answer_to_the_first_of_two_changes_says_nothing_about_the_second() {
    let (mut network, _) = with_first_session();
    assert_eq!(change(&mut network, 20), told(&network, 20));
    assert_eq!(change(&mut network, 30), told(&network, 30));
    let ran_id = network.ran_id();
    confirm(&mut network, GNB, ran_id);
    move_over_xn(&mut network, &[5], Some(30));

    // It confirms that one, so the next gNB needs nothing.
    confirm(&mut network, OTHER_GNB, NEW_RAN_ID);
    let again = network.n2_from(GNB, moved(&network, &[5], &[]));
    let log = answer_all(&mut network, &again, [done(1)]);
    assert_eq!(log.n2.len(), 1);
}

/// The phone does something else instead of moving. Its gNB keeps it, and learns the limit.
#[test]
fn a_limit_follows_a_request_that_ends_a_handover() {
    for updates in [false, true] {
        let (mut network, mut phone) = with_first_session();
        prepare(&mut network);
        assert_eq!(change(&mut network, 20), []);
        let log = if updates {
            network.uplink(protected(&mut phone, update::changed(&network, None)))
        } else {
            let wish = service::wish(&network, Some(&[5]));
            network.uplink(protected(&mut phone, wish))
        };
        let [expected] = told(&network, 20);
        let limits = (log.n2.iter())
            .filter(|message| matches!(message, ngap::Message::UeContextModificationRequest(_)));
        assert_eq!(limits.collect::<Vec<_>>(), [&expected]);
    }
}

/// The limits in the requests that tell a gNB something about a phone.
fn modified(log: &Log) -> Vec<Option<Ambr>> {
    let request = |message: &ngap::Message| match message {
        ngap::Message::UeContextModificationRequest(request) => {
            assert!(request.assistance.is_some());
            Some(request.ue_ambr)
        }
        _ => None,
    };
    log.n2.iter().filter_map(request).collect()
}

/// With a session, in a network in which phones may rest.
fn restful() -> (Network, SecurityContext) {
    with_first_session_in(Network::with_config(Config {
        rest: Rest::Yes,
        pcf: Some(PCF),
        ..config()
    }))
}

/// After an update, the gNB learns the new identity of the phone. No answer says what it is about, so that
/// request repeats the limit (TS 38.413 §8.3.4).
#[test]
fn a_repeated_limit_is_no_change() {
    let updated = || {
        let (mut network, mut phone) = restful();
        let log = network.uplink(protected(&mut phone, update::changed(&network, None)));
        assert_eq!(modified(&log), [Some(limit(50))]);
        network
    };
    let answer = |network: &Network| UeContextModificationResponse {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        state: None,
        location: None,
        diagnostics: None,
    };
    let refusal = |network: &Network| UeContextModificationFailure {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        cause: Some(Cause::RadioNetwork(CauseRadioNetwork::Unspecified)),
        diagnostics: None,
    };
    let mut network = updated();
    let log = network.n2(refusal(&network));
    assert_eq!(log.reported, []);
    let log = network.n2(answer(&network));
    assert_eq!(log.reported, []);
    // From now on, answers are about changes again.
    assert_eq!(change(&mut network, 20), told(&network, 20));
    let log = network.n2(answer(&network));
    assert_eq!(log.reported, [Event::LimitChanged(network.id)]);
    move_over_xn(&mut network, &[5], None);

    // Two updates, before the gNB has answered.
    let (mut network, mut phone) = restful();
    for _ in 0..2 {
        let log = network.uplink(protected(&mut phone, update::changed(&network, None)));
        assert_eq!(modified(&log), [Some(limit(50))]);
        network.uplink(protected(&mut phone, RegistrationComplete));
    }
    for _ in 0..2 {
        let log = network.n2(answer(&network));
        assert_eq!(log.reported, []);
    }
    move_over_xn(&mut network, &[5], None);

    // The limit changes before the gNB has answered, so nobody knows which answer comes first.
    let mut network = updated();
    assert_eq!(change(&mut network, 20), told(&network, 20));
    let log = network.n2(answer(&network));
    assert_eq!(log.reported, [Event::LimitChanged(network.id)]);
    move_over_xn(&mut network, &[5], Some(20));

    // Or right before the update.
    let (mut network, mut phone) = restful();
    change(&mut network, 20);
    let log = network.uplink(protected(&mut phone, update::changed(&network, None)));
    assert_eq!(modified(&log), [Some(limit(20))]);
    let log = network.n2(answer(&network));
    assert_eq!(log.reported, [Event::LimitChanged(network.id)]);
    move_over_xn(&mut network, &[5], Some(20));

    // A gNB without sessions of the phone has no limit yet.
    let (mut network, mut phone) = decided_in(Network::with_config(Config {
        rest: Rest::Yes,
        pcf: Some(PCF),
        ..config()
    }));
    let log = network.uplink(protected(&mut phone, update::changed(&network, None)));
    assert_eq!(modified(&log), [None]);
    let log = network.n2(answer(&network));
    assert_eq!(log.reported, []);
}

/// The new gNB may not know the limit yet, and learns it with the identity.
#[test]
fn a_new_gnb_learns_the_limit_with_the_identity() {
    let (mut network, mut phone) = restful();
    change(&mut network, 20);
    let mut request = moved(&network, &[5], &[]);
    request.location = Some(location(1));
    let asked = network.n2_from(OTHER_GNB, request);
    let mut update = says(&network, &mut phone, update::changed(&network, None));
    update.location = Some(location(1));
    let log = network.n2_from(OTHER_GNB, update);
    let mut limits = modified(&log);
    let log = answer_all(&mut network, &asked, [done(1)]);
    limits.extend(modified(&log));
    assert_eq!(limits, [Some(limit(20))]);
    confirm(&mut network, OTHER_GNB, NEW_RAN_ID);
}

/// A session waits for the end of a handover, and its set-up brings a limit that changed meanwhile.
/// The phone may leave before that arrives.
#[test]
fn a_limit_that_came_with_a_later_session_is_told_again() {
    let (mut network, mut phone) = with_first_session();
    open(&mut network, &mut phone, 6, SECOND);
    prepare(&mut network);
    assert_eq!(change(&mut network, 20), []);
    let set_up = ToGnb::SetUp(ngap::Transfer(vec![1]));
    assert_eq!(transfer(&mut network, SMF, 6, set_up).n2, []);
    let log = network.n2(HandoverCancel {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        cause: Some(Cause::RadioNetwork(CauseRadioNetwork::HandoverCancelled)),
    });
    let limits = log.n2.iter().filter_map(|message| match message {
        ngap::Message::PduSessionResourceSetupRequest(request) => Some(request.ue_ambr),
        _ => None,
    });
    assert_eq!(limits.collect::<Vec<_>>(), [Some(limit(20))]);
    data_sessions::gnb_set_up(&mut network, &[], &[6]);
    move_over_xn(&mut network, &[5], Some(20));
}

#[test]
fn the_pcf_forgets_a_phone_that_leaves() {
    let (mut network, mut phone) = decided();
    let wish = deregistration::wish(&network, true);
    let log = network.uplink(protected(&mut phone, wish));
    let [Message::DeleteAmPolicy(request)] = &log.pcf[..] else {
        panic!("unexpected {:?}", log.pcf);
    };
    let policy = policy(supi(), REFERENCE);
    assert_eq!(request.operation, DeleteAmPolicy { policy });
    let answer = Message::DeleteAmPolicyResponse(request.respond(Ok(())));
    let log = network.send(PCF, Sent::Npcf(answer));
    log.assert_silent();
    assert_eq!(log.reported, []);

    // It may not know that yet.
    let log = notify(&mut network, REFERENCE, Some(20));
    let result = Err(AmError::ResourceContextNotFound);
    let refused = Message::UpdateAmPolicyResponse(Response {
        overload: None,
        id: ID,
        result,
    });
    assert_eq!(log.pcf, [refused]);
}

/// It does not say any more that it is still there (TS 24.501 §5.3.7).
#[test]
fn the_pcf_forgets_a_phone_that_is_silent() {
    let (mut network, _) = decided();
    network.disconnect();
    assert_eq!(network.wait(PERIODIC_UPDATE).pcf, []);
    let log = network.wait(PERIODIC_UPDATE + Duration::from_mins(8));
    let policy = policy(supi(), REFERENCE);
    assert!(
        matches!(&log.pcf[..], [Message::DeleteAmPolicy(request)]
            if request.operation == DeleteAmPolicy { policy }),
        "{:?}",
        log.pcf
    );
}

#[test]
fn a_notice_about_an_older_policy_does_not_count() {
    let (mut network, _) = with_first_session();
    let log = notify(&mut network, REFERENCE - 1, Some(20));
    assert_eq!(log.n2, []);
    let result = Err(AmError::ResourceContextNotFound);
    let refused = Message::UpdateAmPolicyResponse(Response {
        overload: None,
        id: ID,
        result,
    });
    assert_eq!(log.pcf, [refused]);
}

/// The PCF decides twice, and the first decision, which is its answer, arrives last.
#[test]
fn a_change_can_overtake_the_answer() {
    for (number, expected) in [(REFERENCE, 20), (REFERENCE - 1, 50)] {
        let (mut network, mut phone, asked) = register(Network::with_pcf(), Some(limit(100)));
        assert_eq!(change_as(&mut network, 12, number, 20), []);
        // Even older.
        assert_eq!(change_as(&mut network, 11, number, 30), []);
        decide(&mut network, &asked, Ok(limit(50))).assert_silent();
        open(&mut network, &mut phone, 5, FIRST);
        assert_eq!(set_up(&mut network, 5), Some(limit(expected)));
    }
}

/// No answer ever arrives, but what the PCF decides later still counts.
#[test]
fn a_change_counts_also_if_the_answer_is_lost() {
    let (mut network, mut phone, _) = register(Network::with_pcf(), Some(limit(100)));
    open(&mut network, &mut phone, 5, FIRST);
    assert_eq!(set_up(&mut network, 5), Some(limit(100)));
    let expected = told(&network, 20);
    assert_eq!(change_as(&mut network, 11, REFERENCE, 20), expected);
    let expected = told(&network, 30);
    assert_eq!(change_as(&mut network, 12, REFERENCE, 30), expected);

    let wish = deregistration::wish(&network, true);
    let log = network.uplink(protected(&mut phone, wish));
    let policy = policy(supi(), REFERENCE);
    assert!(
        matches!(&log.pcf[..], [Message::DeleteAmPolicy(request)]
            if request.operation == DeleteAmPolicy { policy }),
        "{:?}",
        log.pcf
    );
}

/// The PCF decided this before what the AMF has already heard.
#[test]
fn a_late_notice_does_not_bring_an_old_limit_back() {
    let (mut network, _) = with_first_session();
    let expected = told(&network, 20);
    assert_eq!(change_as(&mut network, 12, REFERENCE, 20), expected);
    assert_eq!(change_as(&mut network, 11, REFERENCE, 30), []);
}

/// Without a decision there is nothing that it could change.
#[test]
fn a_notice_after_a_refusal_does_not_count() {
    let (mut network, mut phone, asked) = register(Network::with_pcf(), Some(limit(100)));
    // Not one before that either.
    assert_eq!(change(&mut network, 30), []);
    decide(&mut network, &asked, Err(AmError::UserUnknown));
    let log = notify(&mut network, REFERENCE, Some(20));
    let result = Err(AmError::ResourceContextNotFound);
    let refused = Message::UpdateAmPolicyResponse(Response {
        overload: None,
        id: ID,
        result,
    });
    assert_eq!(log.pcf, [refused]);
    open(&mut network, &mut phone, 5, FIRST);
    assert_eq!(set_up(&mut network, 5), Some(limit(100)));
}

/// The answer to the first question comes when the phone has left.
#[test]
fn a_policy_for_a_phone_that_is_gone_ends_at_once() {
    let (mut network, mut phone, asked) = register(Network::with_pcf(), Some(limit(100)));
    let wish = deregistration::wish(&network, true);
    let log = network.uplink(protected(&mut phone, wish));
    assert_eq!(log.pcf, []);
    let log = decide(&mut network, &asked, Ok(limit(50)));
    let policy = policy(supi(), REFERENCE);
    assert!(
        matches!(&log.pcf[..], [Message::DeleteAmPolicy(request)]
            if request.operation == DeleteAmPolicy { policy }),
        "{:?}",
        log.pcf
    );
}

#[test]
fn without_a_decision_the_subscription_counts() {
    let (mut network, mut phone, asked) = register(Network::with_pcf(), Some(limit(100)));
    let error = AmError::UserUnknown;
    let log = decide(&mut network, &asked, Err(error));
    log.assert_silent();
    let supi = supi();
    assert_eq!(log.reported, [Event::NoPolicy { supi, error }]);
    // There is only one answer to a question.
    let log = decide(&mut network, &asked, Ok(limit(50)));
    log.assert_silent();
    open(&mut network, &mut phone, 5, FIRST);
    assert_eq!(set_up(&mut network, 5), Some(limit(100)));
}

/// A phone that registers again gets the decision that counts, and the PCF is asked again only if
/// it did not answer.
#[test]
fn asks_again_only_without_an_answer() {
    for is_answered in [true, false] {
        let (mut network, mut phone, asked) = register(Network::with_pcf(), Some(limit(100)));
        if is_answered {
            decide(&mut network, &asked, Ok(limit(50))).assert_silent();
        }
        let request = RegistrationRequest {
            requested_slices: Some(slices(&["1"])),
            ..returning(&network)
        };
        network.disconnect();
        network.wait(Duration::from_secs(1));
        let log = network.connect_in(1, phone.protect_initial(request).unwrap());
        let log = network.answer_registration(&log, Ok(()));
        let log = network.answer_with_limit(&log, Some(limit(70)));
        open_accept(&mut phone, &log);
        network.uplink(protected(&mut phone, RegistrationComplete));
        let expected = if is_answered {
            assert_eq!(log.pcf, []);
            50
        } else {
            assert_eq!(question(&log).operation.ue_ambr, Some(limit(70)));
            let originated = |log| question(log).operation.originated;
            assert_eq!(
                originated(&log),
                originated(&asked) + Duration::from_secs(1)
            );
            // The first one does not count any more.
            decide(&mut network, &asked, Ok(limit(60))).assert_silent();
            decide(&mut network, &log, Ok(limit(40))).assert_silent();
            40
        };
        open(&mut network, &mut phone, 5, FIRST);
        assert_eq!(set_up(&mut network, 5), Some(limit(expected)));
    }
}

#[test]
fn ignores_what_no_pcf_says() {
    let (mut network, _) = with_first_session();
    let ignored = |log: Log| {
        log.assert_silent();
        assert_eq!(log.reported, [Event::Ignored]);
    };
    let operation = UpdateAmPolicy {
        policy: policy(supi(), REFERENCE),
        ue_ambr: Some(limit(20)),
    };
    let notice = Message::UpdateAmPolicy(Request { id: ID, operation });
    ignored(network.send(UDM, Sent::Npcf(notice)));
    let policy = SmPolicyRef {
        supi: supi(),
        session: data_sessions::session(5),
        number: 1,
    };
    let operation = DeleteSmPolicy {
        policy,
        used: vec![],
    };
    let other = Message::DeleteSmPolicy(Request { id: ID, operation });
    ignored(network.send(PCF, Sent::Npcf(other)));
    let result = Ok(());
    let other = Message::DeleteSmPolicyResponse(Response {
        overload: None,
        id: ID,
        result,
    });
    ignored(network.send(PCF, Sent::Npcf(other)));
}
