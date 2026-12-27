//! An SMF restarts and has lost its sessions (TS 23.527 §6.3.2), or the AMF itself does.

use std::time::Duration;

use rusty_core_amf::{Amf, Event, Message as Sent};
use rusty_core_codec::{
    nas::{self, SecurityContext, UlNasTransport},
    ngap::{self, AmfUeNgapId, Cause, CauseNas, HandoverCancel, NasPdu, Transfer},
    sbi::{
        RecoveryTime, Request, RequestId,
        namf::{self, N1N2MessageTransfer, Transferred},
        nausf,
        nsmf::{
            self, CreateError, CreateSmContext, Error, ReleaseError, SmContextCreated,
            SmContextRef, ToGnb, UpdateError, UpdateSmContext, Updated,
        },
    },
};
use rusty_core_types::PduSessionId;

use crate::{
    data_sessions::*,
    handover::{answer_all, arrived, commanded, required, updates},
    network::*,
    path_switch::{done, moved, says},
    recovery::protected,
    service,
    update::changed,
};

const RESTARTED: RecoveryTime = RecoveryTime(Duration::from_secs(9));
const THIRD: SmContextRef = SmContextRef(3);

/// A phone whose gNB has the sessions 5 and 6 of one SMF, and 7 of another.
fn with_two_smfs() -> (Network, SecurityContext) {
    let (mut network, mut phone) = registered_in(&["1", "3"]);
    for (number, context) in [(5, FIRST), (6, SECOND)] {
        open(&mut network, &mut phone, number, context);
        offer(&mut network, number);
        let log = gnb_set_up(&mut network, &[number], &[]);
        answer_update(&mut network, update(&log.smf), Ok(Updated::default()));
    }
    let message = UlNasTransport {
        slice: Some("3".parse().unwrap()),
        ..wish(7)
    };
    let log = say(&mut network, &mut phone, message);
    let asked = creation(&log.other_smf);
    answer_creation(&mut network, OTHER_SMF, asked, Ok(THIRD));
    transfer(&mut network, OTHER_SMF, 7, ToGnb::SetUp(Transfer(vec![1])));
    let log = gnb_set_up(&mut network, &[7], &[]);
    let answer = update(&log.other_smf).respond(Ok(Updated::default()));
    let answer = nsmf::Message::UpdateSmContextResponse(answer);
    network.send(OTHER_SMF, Sent::Nsmf(answer));
    assert_eq!(known(&network), [5, 6, 7].map(session));
    (network, phone)
}

fn known(network: &Network) -> Vec<PduSessionId> {
    let sessions = network.amf().data_sessions();
    sessions.map(|(_, session)| session).collect()
}

/// An SMF that restarted does not know the session.
fn lost() -> Result<Updated, UpdateError> {
    Err(UpdateError {
        error: Error::ContextNotFound,
        nas: None,
        gnb: None,
        recovery_time: RESTARTED,
    })
}

fn released(number: u8) -> Event {
    Event::SessionReleased {
        supi: supi(),
        session: session(number),
    }
}

/// The answer of an SMF that started then.
fn answer_creation_in(
    network: &mut Network,
    asked: &Request<CreateSmContext>,
    context: Result<SmContextRef, Error>,
    recovery_time: RecoveryTime,
) -> Log {
    let result = match context {
        Ok(context) => Ok(SmContextCreated {
            context,
            recovery_time,
        }),
        Err(error) => Err(CreateError {
            error,
            nas: None,
            recovery_time,
        }),
    };
    let answer = nsmf::Message::CreateSmContextResponse(asked.respond(result));
    network.send(SMF, Sent::Nsmf(answer))
}

#[test]
fn an_update_shows_that_an_smf_lost_all_sessions() {
    let (mut network, mut phone) = with_two_smfs();
    let asked = say(&mut network, &mut phone, later(5, 0xD1));
    let log = answer_update(&mut network, update(&asked.smf), lost());
    let releases = [5, 6].map(|number| own_release(&network, number));
    assert_eq!(log.n2, releases);
    let expected = [Event::PeerRestarted(SMF), released(5), released(6)];
    assert_eq!(log.reported, expected);
    assert_eq!(known(&network), [session(7)]);

    // The next one works like the first, and the SMF is only once found to have restarted.
    let asked = say(&mut network, &mut phone, wish(5));
    let log = answer_creation_in(&mut network, creation(&asked.smf), Ok(FIRST), RESTARTED);
    log.assert_silent();
    assert_eq!(log.reported, []);
    assert_eq!(known(&network), [5, 7].map(session));
}

/// Whether the SMF accepts the new session or not.
#[test]
fn a_new_session_shows_that_an_smf_lost_the_others() {
    for (result, stay) in [
        (Ok(THIRD), &[7, 8][..]),
        (Err(Error::DnnNotSupported), &[7]),
    ] {
        let (mut network, mut phone) = with_two_smfs();
        let asked = say(&mut network, &mut phone, wish(8));
        let log = answer_creation_in(&mut network, creation(&asked.smf), result, RESTARTED);
        let expected = [Event::PeerRestarted(SMF), released(5), released(6)];
        assert_eq!(log.reported[..3], expected);
        assert!(
            log.n2
                .starts_with(&[5, 6].map(|number| own_release(&network, number)))
        );
        let stay: Vec<_> = stay.iter().copied().map(session).collect();
        assert_eq!(known(&network), stay);
    }
}

/// The SMF accepted a session and restarted, and the answer about another one was faster.
#[test]
fn an_smf_has_lost_what_it_accepted_in_its_former_life() {
    let (mut network, mut phone) = with_two_smfs();
    let late = say(&mut network, &mut phone, wish(8));
    let asked = say(&mut network, &mut phone, wish(9));
    answer_creation_in(&mut network, creation(&asked.smf), Ok(FIRST), RESTARTED);
    let before = RecoveryTime::ZERO;
    let log = answer_creation_in(&mut network, creation(&late.smf), Ok(THIRD), before);
    // Nobody has to release anything.
    log.assert_silent();
    assert_eq!(known(&network), [7, 9].map(session));
}

/// The phone wants to send, and says no more than that.
fn wants(network: &mut Network, phone: &mut SecurityContext, number: u8) -> Log {
    let request = nas::ServiceRequest {
        kind: nas::ServiceType::Data,
        uplink_data: Some([session(number)].into()),
        ..service::wish(network, None)
    };
    network.uplink(protected(phone, request))
}

/// TS 24.501 §5.6.1.4.1. Otherwise the phone would believe for ever that it has the session.
#[test]
fn a_phone_learns_what_is_gone_when_it_wants_to_use_it() {
    let (mut network, mut phone) = with_two_smfs();
    let asked = say(&mut network, &mut phone, later(5, 0xD1));
    answer_update(&mut network, update(&asked.smf), lost());

    let mut accept = |number| {
        let log = wants(&mut network, &mut phone, number);
        match phone.open(log.nas()) {
            Ok(nas::Message::ServiceAccept(accept)) => accept,
            other => panic!("unexpected {other:?}"),
        }
    };
    let answer = accept(6);
    assert_eq!(answer.sessions, Some([session(7)].into()));
    assert_eq!(answer.not_reactivated, Some([session(6)].into()));
}

/// The answers to questions of before may never come.
#[test]
fn a_restart_answers_all_open_questions() {
    // To a handover, before the new gNB is asked.
    let (mut network, _) = crate::handover::with_sessions();
    let asked = network.n2(required(&network));
    let log = answer_all(&mut network, &asked, [lost()]);
    assert_eq!(updates(&asked.smf).len(), 2);
    let refused =
        |message: &ngap::Message| matches!(message, ngap::Message::HandoverPreparationFailure(_));
    assert_eq!(log.n2.iter().filter(|message| refused(message)).count(), 1);
    assert_eq!(known(&network), []);
    let releases = [5, 6].map(|number| own_release(&network, number));
    assert!(
        releases.iter().all(|release| log.n2.contains(release)),
        "{:?}",
        log.n2
    );
    assert_eq!(network.wait(Duration::from_secs(60)).n2, []);

    // To a path switch.
    let (mut network, _) = crate::handover::with_sessions();
    let asked = network.n2_from(OTHER_GNB, moved(&network, &[5, 6], &[]));
    let log = answer_all(&mut network, &asked, [lost()]);
    let [ngap::Message::PathSwitchRequestFailure(failure), ..] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(failure.released.as_ref().map(Vec::len), Some(2));
    assert_eq!(known(&network), []);
}

/// The new gNB has these sessions although they ended during the handover, and so has the old one if
/// the phone stays, also because it wants something else.
#[test]
fn a_gnb_releases_what_was_lost_during_a_handover() {
    let released_at = |log: &Log, id: AmfUeNgapId| -> Vec<PduSessionId> {
        let numbers = log.n2.iter().filter_map(|message| match message {
            ngap::Message::PduSessionResourceReleaseCommand(command) => {
                assert_eq!((command.amf_ue_id, &command.nas), (id, &None));
                Some(command.sessions[0].session)
            }
            _ => None,
        });
        numbers.collect()
    };
    // The gNB asked for the phone, so it cannot say anything itself. An SMF answers about session 5.
    let lose = |network: &mut Network, asked: &Request<UpdateSmContext>| {
        let log = answer_update(network, asked, lost());
        assert_eq!(released_at(&log, network.id), []);
        assert_eq!(known(network), []);
    };
    for end in ["arrives", "cancelled", "asks for a service"] {
        let (mut network, mut phone) = crate::handover::with_sessions();
        let asked = say(&mut network, &mut phone, later(5, 0xD1));
        let id = commanded(&mut network);
        lose(&mut network, update(&asked.smf));
        let (log, id) = match end {
            "arrives" => (network.n2_from(OTHER_GNB, arrived(id)), id),
            "cancelled" => {
                let cancel = HandoverCancel {
                    amf_ue_id: network.id,
                    ran_ue_id: network.ran_id(),
                    cause: Some(Cause::Nas(CauseNas::Unspecified)),
                };
                (network.n2(cancel), network.id)
            }
            _ => (wants(&mut network, &mut phone, 6), network.id),
        };
        assert_eq!(released_at(&log, id), [5, 6].map(session), "{end}");
    }
}

/// The phone moves over Xn and updates its registration. The gNB does not wait for the end of that.
#[test]
fn a_gnb_releases_what_was_lost_during_a_path_switch_and_an_update() {
    let (mut network, mut phone) = with_two_smfs();
    // Another gNB, but where the phone has its slices.
    let mut request = moved(&network, &[5, 6, 7], &[]);
    request.location = Some(location(1));
    let asked = network.n2_from(OTHER_GNB, request);
    answer_all(&mut network, &asked, [done(1), done(2)]).assert_silent();
    assert_eq!(transfer_in(&mut network, 5, RESTARTED).n2, []);
    let mut update_request = says(&network, &mut phone, changed(&network, None));
    update_request.location = Some(location(1));
    network.n2_from(OTHER_GNB, update_request);
    let answer = update(&asked.other_smf).respond(done(3));
    let answer = nsmf::Message::UpdateSmContextResponse(answer);
    let log = network.send(OTHER_SMF, Sent::Nsmf(answer));
    let released = log.n2.iter().filter_map(|message| match message {
        ngap::Message::PduSessionResourceReleaseCommand(command) => {
            Some(command.sessions[0].session)
        }
        _ => None,
    });
    assert_eq!(released.collect::<Vec<_>>(), [5, 6].map(session));
}

/// An answer to a question of before must not count for another one.
#[test]
fn an_amf_that_restarted_counts_on() {
    let ask = |network: &mut Network| {
        let log = network.connect(request());
        let [nausf::Message::Authenticate(asked)] = &log.ausf[..] else {
            panic!("unexpected {:?}", log.ausf);
        };
        asked.id
    };
    let mut network = Network::new();
    let mut ids = vec![ask(&mut network)];
    for _ in 0..2 {
        let restart = network.sim.now().after(Duration::from_nanos(1));
        network = Network::started_at(restart, Amf::new(config()).unwrap());
        let id = ask(&mut network);
        assert!(!ids.contains(&id));
        ids.push(id);
    }
}

/// A question about a new session can still have an answer, and so can one to another SMF.
#[test]
fn a_restart_leaves_other_questions_open() {
    let (mut network, mut phone) = with_two_smfs();
    let creation_open = say(&mut network, &mut phone, wish(8));
    let other_open = say(&mut network, &mut phone, later(7, 0xD1));
    let asked = say(&mut network, &mut phone, later(5, 0xD1));
    let log = answer_update(&mut network, update(&asked.smf), lost());
    let expected = [Event::PeerRestarted(SMF), released(5), released(6)];
    assert_eq!(log.reported, expected);

    let asked = creation(&creation_open.smf);
    answer_creation_in(&mut network, asked, Ok(FIRST), RESTARTED).assert_silent();
    assert_eq!(known(&network), [7, 8].map(session));
    let content = Updated {
        nas: Some(container(0xD3)),
        gnb: None,
    };
    let answer = update(&other_open.other_smf).respond(Ok(content));
    let answer = nsmf::Message::UpdateSmContextResponse(answer);
    let log = network.send(OTHER_SMF, Sent::Nsmf(answer));
    let nas = read(&mut phone, &NasPdu(log.nas().to_vec()));
    assert_eq!((nas.session, nas.payload), (session(7), container(0xD3)));
}

/// The phone leaves, and the SMF does not know the session that it should release.
#[test]
fn a_release_shows_that_an_smf_lost_all_sessions() {
    for (recovery_time, reported, stay) in [
        (RecoveryTime::ZERO, vec![], &[5, 6, 7][..]),
        (
            RESTARTED,
            vec![Event::PeerRestarted(SMF), released(5), released(6)],
            &[7],
        ),
    ] {
        let (mut network, mut phone) = with_two_smfs();
        // A session with the same number takes the place of this one.
        open(&mut network, &mut phone, 8, THIRD);
        let log = say(&mut network, &mut phone, wish(8));
        let (Sent::Nsmf(nsmf::Message::ReleaseSmContext(asked)), _) =
            log.smf.split_first().unwrap()
        else {
            panic!("unexpected {:?}", log.smf);
        };
        let answer = asked.respond(Err(ReleaseError {
            error: Error::ContextNotFound,
            recovery_time,
        }));
        let answer = nsmf::Message::ReleaseSmContextResponse(answer);
        let log = network.send(SMF, Sent::Nsmf(answer));
        assert_eq!(log.reported, reported);
        let stay: Vec<_> = stay.iter().copied().map(session).collect();
        assert_eq!(known(&network), stay);
    }
}

/// Has a message for a phone with a session of this number, from an SMF that started then.
fn transfer_in(network: &mut Network, number: u8, recovery_time: RecoveryTime) -> Log {
    let operation = N1N2MessageTransfer {
        supi: supi(),
        session: session(number),
        slice: "1".parse().unwrap(),
        nas: None,
        gnb: Some(ToGnb::SetUp(Transfer(vec![3]))),
        skip_if_idle: false,
        notify: None,
        recovery_time,
    };
    let id = RequestId(7);
    let message = namf::Message::N1N2MessageTransfer(Request { id, operation });
    network.send(SMF, Sent::Namf(message))
}

/// It means the session that had the number before.
#[test]
fn a_late_message_of_a_former_smf_does_not_reach_the_new_session() {
    let (mut network, mut phone) = with_two_smfs();
    let asked = say(&mut network, &mut phone, wish(5));
    let (_, others) = releases(&asked.smf);
    answer_creation_in(&mut network, creation(others), Ok(THIRD), RESTARTED);
    let error = namf::Error::ContextNotFound;
    let log = transfer_in(&mut network, 5, RecoveryTime::ZERO);
    assert_eq!(log.n2, []);
    assert_eq!(log.smf, transferred(Err(error)));
    assert_eq!(log.reported, [Event::TransferRefused(error)]);
    // The new one can have the same.
    let log = transfer_in(&mut network, 5, RESTARTED);
    assert_eq!(log.n2.len(), 1);
    assert_eq!(log.smf, transferred(Ok(Transferred::Initiated)));
}

/// The answer about its new session is late.
#[test]
fn a_message_for_a_phone_shows_that_an_smf_lost_all_sessions() {
    let (mut network, _) = with_two_smfs();
    let log = transfer_in(&mut network, 5, RESTARTED);
    let releases = [5, 6].map(|number| own_release(&network, number));
    assert_eq!(log.n2, releases);
    let error = namf::Error::ContextNotFound;
    let expected = [
        Event::PeerRestarted(SMF),
        released(5),
        released(6),
        Event::TransferRefused(error),
    ];
    assert_eq!(log.reported, expected);
    assert_eq!(known(&network), [session(7)]);
}
