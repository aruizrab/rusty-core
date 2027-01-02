//! The SMF controls the real UPF, over a network that does not always work.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::{net::Ipv4Addr, time::Duration};

use common::*;
use proptest::prelude::*;
use rusty_core_codec::{
    gtpu,
    pfcp::{
        AssociationUpdateFlags, AssociationUpdateRequest, Body, Cause, FailedRuleId, FarId,
        HeartbeatRequest, LocalTunnel, Message, NodeId as Name, PdrId, ReleaseRequest, RemoveFar,
        ReportType, Seid, SessionReportRequest, Timer, Timestamp,
        delivery::{
            ANSWER_LIFETIME, BUSY_FOR, Datagram, Failure, GIVE_UP_AFTER, LONGEST_PAUSE, RETRIES,
        },
    },
    traffic::{IpPacket, TunnelDatagram},
};
use rusty_core_node::NodeId;
use rusty_core_smf::{self as smf, Loss, NotSent, Operation};
use rusty_core_upf::{self as upf, End};

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);
/// Longer than a request is tried, and than the SMF waits for a new association.
const LONG: Duration = Duration::from_secs(20);

/// Both have an association, and everything that led to it is over.
fn associated() -> Network {
    let mut network = Network::new();
    let (smf, upf) = network.settle();
    assert_eq!(smf, [smf::Event::Associated(UPF)]);
    assert_eq!(upf, [upf::Event::Associated(SMF)]);
    network
}

fn with_session() -> (Network, Seid) {
    let mut network = associated();
    let session = network.establish(new_session()).unwrap();
    network.settle();
    assert_eq!(network.sessions_of_upf(), [session]);
    (network, session)
}

fn modify(network: &mut Network, session: Seid, teid: u32) -> Result<(), NotSent> {
    network.smf_does(|smf, ctx| smf.modify(session, towards(teid), ctx))
}

/// The tunnel that the packets for the phone go to.
fn downlink(network: &Network) -> Option<u32> {
    let (_, session) = network.upf.sessions().next()?;
    let forwarding = session.rules().fars[&FarId(2)].forwarding.as_ref()?;
    Some(forwarding.outer_header?.0.teid.0)
}

fn count(network: &Network, kind: u8) -> usize {
    network
        .sent
        .iter()
        .map(|&sent| usize::from(sent == kind))
        .sum()
}

#[test]
fn both_sides_send_heartbeats() {
    let mut network = associated();
    let (smf, upf) = network.after(5 * MINUTE);
    assert_eq!((smf, upf), (vec![], vec![]));
    // One at the start and one every minute, from each side.
    assert_eq!(count(&network, HEARTBEAT), 2 * 6);
    assert_eq!(count(&network, SETUP), 1);
}

#[test]
fn a_session_is_created_changed_and_deleted() {
    let mut network = associated();
    let session = network.establish(new_session()).unwrap();
    let (smf, upf) = network.settle();
    let [
        smf::Event::SessionEstablished {
            session: id,
            created,
        },
    ] = &smf[..]
    else {
        panic!("{smf:?}");
    };
    assert_eq!(*id, session);
    let (name, stored) = network.upf.sessions().next().unwrap();
    assert_eq!(upf, [upf::Event::SessionEstablished(name)]);
    assert_eq!((stored.smf(), stored.remote()), (SMF, session));

    // The rules are stored as they were sent, with the tunnel that was chosen.
    let [chosen] = &created[..] else {
        panic!("{created:?}");
    };
    let tunnel = chosen.tunnel.unwrap();
    assert_eq!(chosen.id, PdrId(1));
    assert_eq!(network.upf.session_of_tunnel(tunnel.teid), Some(name));
    let mut expected = new_session();
    expected.pdrs[0].detection.tunnel = Some(LocalTunnel::Given(tunnel));
    let rules = stored.rules();
    assert!(rules.pdrs.values().eq(&expected.pdrs));
    assert!(rules.fars.values().eq(&expected.fars));
    assert!(rules.qers.values().eq(&expected.qers));

    modify(&mut network, session, 77).unwrap();
    let (smf, upf) = network.settle();
    let created = Vec::new();
    assert_eq!(smf, [smf::Event::SessionModified { session, created }]);
    assert_eq!(upf, [upf::Event::SessionModified(name)]);
    assert_eq!(downlink(&network), Some(77));

    network.delete(session).unwrap();
    let (smf, upf) = network.settle();
    assert_eq!(smf, [smf::Event::SessionDeleted(session)]);
    assert_eq!(upf, [upf::Event::SessionDeleted(name)]);
    assert_eq!(network.sessions_of_upf(), []);
    assert_eq!(network.sessions_of_smf(), []);
    assert_eq!(network.upf.session_of_tunnel(tunnel.teid), None);
    assert_eq!(network.delete(session), Err(NotSent::UnknownSession));
}

/// Each step works although all tries but the last one, or their answers, get lost, and
/// the UPF does it only once.
#[test]
fn lost_messages_are_repeated_without_a_second_effect() {
    for lost in [0, 1] {
        let retries = usize::from(RETRIES);
        let mut network = Network::with(lose_first(SETUP + lost, retries));
        let (_, upf) = network.after(LONG);
        assert_eq!(upf, [upf::Event::Associated(SMF)]);
        assert_eq!(count(&network, SETUP), 1 + retries);

        network.fate = lose_first(ESTABLISHMENT + lost, retries);
        let session = network.establish(new_session()).unwrap();
        let (smf, upf) = network.after(LONG);
        let [smf::Event::SessionEstablished { created, .. }] = &smf[..] else {
            panic!("{smf:?}");
        };
        let [upf::Event::SessionEstablished(name)] = upf[..] else {
            panic!("{upf:?}");
        };
        // The answer that arrived is the one to the first request.
        let tunnel = created[0].tunnel.unwrap();
        assert_eq!(network.upf.session_of_tunnel(tunnel.teid), Some(name));
        assert_eq!(network.sessions_of_upf(), [session]);

        network.fate = lose_first(MODIFICATION + lost, retries);
        modify(&mut network, session, 77).unwrap();
        let (_, upf) = network.after(LONG);
        assert_eq!(upf, [upf::Event::SessionModified(name)]);

        network.fate = lose_first(DELETION + lost, retries);
        network.delete(session).unwrap();
        let (smf, upf) = network.after(LONG);
        assert_eq!(smf, [smf::Event::SessionDeleted(session)]);
        assert_eq!(upf, [upf::Event::SessionDeleted(name)]);

        network.fate = lose_first(RELEASE + lost, retries);
        network.smf_does(|smf, ctx| smf.release(UPF, ctx));
        let (smf, upf) = network.after(LONG);
        assert_eq!(smf, [smf::Event::AssociationReleased(UPF)]);
        let reason = End::Released;
        let sessions = 0;
        let ended = upf::Event::AssociationEnded {
            smf: SMF,
            reason,
            sessions,
        };
        assert_eq!(upf, [ended]);
    }
}

/// The copy arrives after a newer change, which it must not undo.
#[test]
fn a_late_copy_gets_the_same_answer_and_changes_nothing() {
    let (mut network, session) = with_session();
    // As long as the SMF waits for a busy UPF, and some seconds more.
    let late = Duration::from_secs(75);
    network.fate = Box::new(move |_, octets| match octets[1] {
        MODIFICATION => vec![Duration::ZERO, late],
        _ => vec![Duration::ZERO],
    });
    modify(&mut network, session, 77).unwrap();
    network.settle();
    network.fate = Box::new(deliver);
    modify(&mut network, session, 78).unwrap();
    let (_, upf) = network.after(late);
    assert_eq!(upf.len(), 1);
    assert_eq!(downlink(&network), Some(78));
    // The SMF discards the second answer to the first request.
    assert_eq!(count(&network, MODIFICATION + 1), 3);
}

#[test]
fn a_restart_of_the_upf_is_detected() {
    let (mut network, session) = with_session();
    network.run(Duration::from_secs(10));
    network.restart_upf(Duration::ZERO);
    let (smf, _) = network.after(MINUTE);
    let reason = Loss::Restarted;
    let expected = [
        smf::Event::AssociationLost { upf: UPF, reason },
        smf::Event::SessionLost(session),
        smf::Event::Associated(UPF),
    ];
    assert_eq!(smf, expected);
    assert_eq!(network.sessions_of_smf(), []);

    let again = network.establish(new_session()).unwrap();
    network.settle();
    assert_ne!(again, session);
    assert_eq!(network.sessions_of_upf(), [again]);
}

/// Also if no heartbeat got through since the setup.
#[test]
fn a_restart_right_after_the_setup_is_detected() {
    let mut network = Network::new();
    network.run(Duration::ZERO);
    let session = network.establish(new_session()).unwrap();
    network.settle();
    network.fate = Box::new(|_, _| Vec::new());
    network.run(Duration::from_secs(5));
    network.restart_upf(Duration::ZERO);
    network.fate = Box::new(deliver);
    let (smf, _) = network.after(2 * MINUTE);
    let reason = Loss::Restarted;
    let lost = smf::Event::AssociationLost { upf: UPF, reason };
    assert_eq!(smf[..2], [lost, smf::Event::SessionLost(session)]);
}

/// The other side then hears of a start that is earlier than the one it knows.
#[test]
fn a_restart_with_a_clock_that_went_back_is_detected() {
    let (mut network, _) = with_session();
    network.run(Duration::from_secs(10));
    let mut config = smf_config();
    config.epoch.0 -= 3600;
    network.restart_smf(config, Duration::ZERO);
    network.run(2 * MINUTE);
    assert_eq!(network.sessions_of_upf(), []);
    let session = network.establish(new_session()).unwrap();
    network.settle();
    assert_eq!(network.sessions_of_upf(), [session]);

    network.restart_upf_with(earlier_upf_config(), Duration::ZERO);
    let (smf, _) = network.after(2 * MINUTE);
    let reason = Loss::Restarted;
    let lost = smf::Event::AssociationLost { upf: UPF, reason };
    let associated = smf::Event::Associated(UPF);
    assert_eq!(smf, [lost, smf::Event::SessionLost(session), associated]);
}

/// An old heartbeat must not count as news after the restart.
#[test]
fn a_late_heartbeat_does_not_look_like_a_restart() {
    let (mut network, _) = with_session();
    network.run(Duration::from_millis(59_900));
    network.fate = Box::new(|from, octets| {
        let is_late = from == SMF && octets[1] == HEARTBEAT;
        vec![Duration::from_secs(if is_late { 2 } else { 0 })]
    });
    network.run(Duration::from_millis(1_100));
    // The UPF does not learn at once when the new SMF started.
    let mut is_first = true;
    network.fate = Box::new(move |from, octets| {
        if from == UPF && octets[1] == HEARTBEAT && std::mem::take(&mut is_first) {
            return Vec::new();
        }
        vec![Duration::ZERO]
    });
    network.restart_smf(smf_config(), Duration::ZERO);
    network.settle();
    let session = network.establish(new_session()).unwrap();
    network.run(10 * MINUTE);
    assert_eq!(network.sessions_of_smf(), [session]);
    assert_eq!(network.sessions_of_upf(), [session]);
}

/// Before the next heartbeat, the answer to any other request shows it.
#[test]
fn a_upf_that_forgot_the_smf_is_set_up_again() {
    let (mut network, session) = with_session();
    network.run(Duration::from_secs(10));
    network.restart_upf(Duration::ZERO);
    modify(&mut network, session, 77).unwrap();
    let (smf, _) = network.after(LONG);
    let reason = Loss::Forgotten;
    let lost = smf::Event::AssociationLost { upf: UPF, reason };
    assert!(smf.contains(&lost), "{smf:?}");
    assert!(smf.contains(&smf::Event::SessionLost(session)), "{smf:?}");
    assert_eq!(smf.last(), Some(&smf::Event::Associated(UPF)));
}

#[test]
fn a_restart_of_the_smf_removes_its_sessions() {
    // It asks for a new association.
    let (mut network, _) = with_session();
    network.run(Duration::from_secs(10));
    network.restart_smf(smf_config(), Duration::ZERO);
    let (_, upf) = network.settle();
    let ended = |reason| upf::Event::AssociationEnded {
        smf: SMF,
        reason,
        sessions: 1,
    };
    // The setup came before the answer to the heartbeat that the UPF sent to be sure.
    let associated = upf::Event::Associated(SMF);
    let expected = [ended(End::Replaced), associated, upf::Event::Ignored];
    assert_eq!(upf, expected);
    assert_eq!(network.sessions_of_upf(), []);
    assert_eq!(network.after(5 * MINUTE), (vec![], vec![]));

    // It does not, so only the heartbeat shows it.
    let (mut network, _) = with_session();
    network.run(Duration::from_secs(10));
    let mut config = smf_config();
    config.upfs.clear();
    network.restart_smf(config, Duration::ZERO);
    let (_, upf) = network.after(MINUTE);
    assert_eq!(upf, [ended(End::Restarted)]);
    assert_eq!(network.sessions_of_upf(), []);
}

/// The first time soon, and then after longer pauses, but not after more than 3 seconds.
#[test]
fn a_request_is_repeated_less_and_less_often() {
    let (mut network, session) = with_session();
    network.settle();
    let before = count(&network, MODIFICATION);
    network.fate = Box::new(|_, _| Vec::new());
    modify(&mut network, session, 77).unwrap();
    let half = Duration::from_millis(500);
    let mut tries = Vec::new();
    for _ in 0..26 {
        network.run(half);
        tries.push(count(&network, MODIFICATION) - before);
    }
    // After 0.5, 1.5, 3.5, 6.5 and 9.5 seconds.
    let times: Vec<_> = (1..=6)
        .map(|n| tries.iter().position(|it| *it == n))
        .collect();
    assert_eq!(times, [None, Some(0), Some(2), Some(6), Some(12), Some(18)]);
    assert_eq!(tries.last(), Some(&6));
}

/// Requests to create a session arrive this late, or never. Everything else takes no time.
fn slow_to_create(delay: Option<Duration>) -> Fate {
    Box::new(move |_, octets| match octets[1] {
        ESTABLISHMENT => delay.into_iter().collect(),
        _ => vec![Duration::ZERO],
    })
}

/// Changes the session every second, which the UPF answers, for as long as the association lasts. Returns how long
/// that was, and what the SMF reported except for these changes.
fn keep_changing(
    network: &mut Network,
    session: Seid,
    most: Duration,
) -> (Duration, Vec<smf::Event>) {
    let mut events = Vec::new();
    let mut time = Duration::ZERO;
    while time < most && modify(network, session, 77).is_ok() {
        events.extend(network.after(SECOND).0);
        time += SECOND;
    }
    // Copies of an answer that came before are ignored.
    events.retain(|event| {
        !matches!(
            event,
            smf::Event::SessionModified { .. } | smf::Event::Ignored
        )
    });
    (time, events)
}

/// Its answer comes long after the last try (issue #1104).
#[test]
fn a_upf_that_answers_others_is_busy_and_not_given_up() {
    let (mut network, session) = with_session();
    network.fate = slow_to_create(Some(BUSY_FOR / 2));
    let late = network.establish(new_session()).unwrap();
    let (time, events) = keep_changing(&mut network, session, BUSY_FOR);
    assert_eq!(time, BUSY_FOR);
    let [
        smf::Event::SessionEstablished {
            session: created, ..
        },
    ] = events[..]
    else {
        panic!("{events:?}");
    };
    assert_eq!(created, late);
    assert_eq!(network.sessions_of_upf(), [session, late]);
    // It was not asked more often than one that is silent.
    let tries = 1 + usize::from(RETRIES);
    assert_eq!(count(&network, ESTABLISHMENT), 1 + tries);
}

/// It is so busy that it still answers copies of a request that the SMF has an answer to (issue #1104).
#[test]
fn a_upf_that_answers_copies_is_busy_too() {
    let (mut network, session) = with_session();
    // The change is answered after 9.6 seconds, and its five copies after 10, 14, 18, 22 and 26. So without them, the UPF
    // would be silent for too long.
    let mut delays = [9600, 9500, 12_500, 14_500, 15_500, 16_500].into_iter();
    network.fate = Box::new(move |_, octets| match octets[1] {
        ESTABLISHMENT => vec![SECOND * 28],
        MODIFICATION => delays
            .next()
            .map(Duration::from_millis)
            .into_iter()
            .collect(),
        _ => vec![Duration::ZERO],
    });
    let late = network.establish(new_session()).unwrap();
    modify(&mut network, session, 77).unwrap();
    let (events, _) = network.after(SECOND * 29);
    let lost = |event: &smf::Event| matches!(event, smf::Event::AssociationLost { .. });
    assert!(!events.iter().any(lost), "{events:?}");
    assert_eq!(network.sessions_of_upf(), [session, late]);
}

/// It cannot be busy for ever, and once it answers nobody any more, it is gone.
#[test]
fn a_request_without_an_answer_is_given_up_in_the_end() {
    let lost = smf::Event::AssociationLost {
        upf: UPF,
        reason: Loss::Failed(Failure::Silence),
    };
    let (mut network, session) = with_session();
    network.fate = slow_to_create(None);
    network.establish(new_session()).unwrap();
    let (time, events) = keep_changing(&mut network, session, 2 * BUSY_FOR);
    assert_eq!(events[0], lost);
    assert!(
        (BUSY_FOR..=BUSY_FOR + LONGEST_PAUSE).contains(&time),
        "{time:?}"
    );

    let (mut network, session) = with_session();
    network.fate = slow_to_create(None);
    network.establish(new_session()).unwrap();
    let (_, events) = keep_changing(&mut network, session, BUSY_FOR / 2);
    assert_eq!(events, []);
    network.fate = Box::new(|_, _| Vec::new());
    let (smf, _) = network.after(GIVE_UP_AFTER + LONGEST_PAUSE);
    assert_eq!(smf[0], lost);
}

/// For some seconds, it has only messages to work off that need no answer.
#[test]
fn a_busy_upf_can_be_silent_for_a_while() {
    let (mut network, session) = with_session();
    network.fate = slow_to_create(Some(SECOND * 20));
    let late = network.establish(new_session()).unwrap();
    // It answers this one, and then nothing for 12 seconds.
    network.after(SECOND * 8);
    modify(&mut network, session, 77).unwrap();
    let (events, _) = network.after(SECOND * 12);
    let lost = |event: &smf::Event| matches!(event, smf::Event::AssociationLost { .. });
    assert!(!events.iter().any(lost), "{events:?}");
    assert_eq!(network.sessions_of_upf(), [session, late]);
}

#[test]
fn a_peer_that_stays_silent_is_given_up() {
    let (mut network, session) = with_session();
    network.fate = Box::new(|_, _| Vec::new());
    let failed = MINUTE + GIVE_UP_AFTER;
    let (smf, upf) = network.after(failed);
    let reason = Loss::Failed(Failure::Silence);
    let expected = [
        smf::Event::AssociationLost { upf: UPF, reason },
        smf::Event::SessionLost(session),
    ];
    assert_eq!(smf, expected);
    assert_eq!(
        network.establish(new_session()),
        Err(NotSent::NotAssociated)
    );

    // The UPF needs to be sure, but the SMF goes on trying.
    assert_eq!(upf, []);
    let (smf, upf) = network.after(failed);
    let ended = upf::Event::AssociationEnded {
        smf: SMF,
        reason: End::Failed(Failure::Silence),
        sessions: 1,
    };
    assert_eq!(upf, [ended]);
    assert_eq!(network.sessions_of_upf(), []);
    let reason = Failure::Silence;
    assert!(smf.contains(&smf::Event::NotAssociated { upf: UPF, reason }));
    network.fate = Box::new(deliver);
    let (smf, _) = network.after(LONG);
    assert_eq!(smf, [smf::Event::Associated(UPF)]);
}

/// The SMF would not notice if the UPF gave up, because its own heartbeats still work.
#[test]
fn a_upf_keeps_the_sessions_while_it_hears_from_the_smf() {
    let (mut network, session) = with_session();
    network.fate = Box::new(|from, octets| {
        let is_lost = from == UPF && octets[1] == HEARTBEAT;
        if is_lost {
            Vec::new()
        } else {
            deliver(from, octets)
        }
    });
    network.run(10 * MINUTE);
    assert_eq!(network.sessions_of_upf(), [session]);
}

/// The UPF did what it was asked for, but the SMF never learns that.
#[test]
fn no_session_stays_behind_when_every_answer_gets_lost() {
    let mut network = associated();
    network.fate = lose_first(ESTABLISHMENT + 1, usize::MAX);
    let session = network.establish(new_session()).unwrap();
    network.settle();
    assert_eq!(network.sessions_of_upf(), [session]);
    let (smf, _) = network.after(LONG);
    assert!(smf.contains(&smf::Event::SessionLost(session)));
    assert_eq!(smf.last(), Some(&smf::Event::Associated(UPF)));
    assert_eq!(network.sessions_of_upf(), []);
}

#[test]
fn a_released_association_stays_released() {
    let (mut network, session) = with_session();
    network.smf_does(|smf, ctx| smf.release(UPF, ctx));
    let (smf, upf) = network.settle();
    let released = smf::Event::AssociationReleased(UPF);
    assert_eq!(smf, [released, smf::Event::SessionLost(session)]);
    let ended = upf::Event::AssociationEnded {
        smf: SMF,
        reason: End::Released,
        sessions: 1,
    };
    assert_eq!(upf, [ended]);
    network.sent.clear();
    assert_eq!(network.after(5 * MINUTE), (vec![], vec![]));
    assert_eq!(network.sent, [0_u8; 0]);

    network.smf_does(|smf, ctx| smf.associate(UPF, ctx));
    let (smf, _) = network.settle();
    assert_eq!(smf, [smf::Event::Associated(UPF)]);
}

#[test]
fn a_session_stays_untouched_while_its_association_ends() {
    let (mut network, session) = with_session();
    network.fate = Box::new(|_, _| Vec::new());
    network.smf_does(|smf, ctx| smf.release(UPF, ctx));
    let refused = Err(NotSent::NotAssociated);
    assert_eq!(modify(&mut network, session, 77), refused);
    assert_eq!(network.delete(session), refused);
    let (smf, _) = network.after(MINUTE);
    let released = smf::Event::AssociationReleased(UPF);
    assert_eq!(smf, [released, smf::Event::SessionLost(session)]);
}

#[test]
fn a_session_can_be_deleted_while_the_upf_is_busy_with_it() {
    let mut network = associated();
    let session = network.establish(new_session()).unwrap();
    assert_eq!(modify(&mut network, session, 77), Err(NotSent::Busy));
    network.delete(session).unwrap();
    let (smf, _) = network.settle();
    assert_eq!(smf, [smf::Event::SessionDeleted(session)]);
    assert_eq!(network.sessions_of_upf(), []);

    let session = network.establish(new_session()).unwrap();
    network.settle();
    modify(&mut network, session, 77).unwrap();
    network.delete(session).unwrap();
    // Twice is the same as once.
    network.delete(session).unwrap();
    let (smf, _) = network.settle();
    assert_eq!(smf, [smf::Event::SessionDeleted(session)]);
    assert_eq!(network.sessions_of_upf(), []);
}

#[test]
fn a_refusal_leaves_everything_as_it_was() {
    let mut network = associated();
    let mut bad = new_session();
    bad.pdrs[1].far = Some(FarId(3));
    let session = network.establish(bad).unwrap();
    let (smf, _) = network.settle();
    let refused = |session, operation, rule| smf::Event::SessionRefused {
        session,
        operation,
        cause: Cause::RuleCreationModificationFailure,
        rule: Some(rule),
    };
    let rule = FailedRuleId::Pdr(PdrId(2));
    assert_eq!(smf, [refused(session, Operation::Establish, rule)]);
    assert_eq!(network.sessions_of_smf(), []);
    assert_eq!(network.sessions_of_upf(), []);

    let session = network.establish(new_session()).unwrap();
    network.settle();
    let before = network.upf.clone();
    // The first part would work.
    let mut changes = towards(77);
    changes.remove_fars = vec![RemoveFar { id: FarId(3) }];
    let result = network.smf_does(|smf, ctx| smf.modify(session, changes, ctx));
    assert_eq!(result, Ok(()));
    let (smf, _) = network.settle();
    let rule = FailedRuleId::Far(FarId(3));
    assert_eq!(smf, [refused(session, Operation::Modify, rule)]);
    assert!(network.upf.sessions().eq(before.sessions()));
    // It can still be changed.
    modify(&mut network, session, 78).unwrap();
    network.settle();
    assert_eq!(downlink(&network), Some(78));
}

#[test]
fn what_cannot_be_sent_changes_nothing() {
    let mut network = associated();
    let mut empty = new_session();
    empty.pdrs.clear();
    let error = network.establish(empty).unwrap_err();
    assert!(matches!(error, NotSent::Invalid(_)), "{error:?}");
    assert_eq!(network.sessions_of_smf(), []);
}

/// A message of a peer that is not our UPF.
fn send(network: &mut Network, from: NodeId, message: &Message) -> Vec<smf::Event> {
    network.fate = Box::new(|_, _| Vec::new());
    network.arrive_at_smf(from, Datagram(message.encode().unwrap()));
    network.fate = Box::new(deliver);
    network.settle().0
}

fn update(release: ReleaseRequest, graceful_period: Option<Timer>) -> AssociationUpdateRequest {
    AssociationUpdateRequest {
        node: Name::Name("upf.example".into()),
        up_features: None,
        cp_features: None,
        release,
        graceful_period,
        flags: AssociationUpdateFlags::default(),
    }
}

#[test]
fn a_upf_can_ask_for_the_end_of_the_association() {
    let (mut network, session) = with_session();
    // Nothing happens if it only tells something about itself.
    let harmless = update(ReleaseRequest::default(), None);
    assert_eq!(send(&mut network, UPF, &Message::node(1, harmless)), []);

    let (_, flag) = ReleaseRequest::ALL[0];
    let request = Message::node(2, update(flag, None));
    let octets = Datagram(request.encode().unwrap());
    network.arrive_at_smf(UPF, octets);
    let (smf, upf) = network.after(LONG);
    let expected = [
        smf::Event::AssociationReleased(UPF),
        smf::Event::SessionLost(session),
        smf::Event::Associated(UPF),
    ];
    assert_eq!(smf, expected);
    assert_eq!(upf.last(), Some(&upf::Event::Associated(SMF)));
}

#[test]
fn reports_reach_the_right_session_only() {
    let (mut network, session) = with_session();
    let report = SessionReportRequest {
        kind: ReportType::ERIR,
        downlink_data: None,
        usage: Vec::new(),
        error_indication: Some(rusty_core_codec::pfcp::ErrorIndicationReport {
            tunnels: vec![rusty_core_codec::pfcp::Tunnel {
                teid: rusty_core_types::Teid(77),
                addresses: rusty_core_codec::pfcp::Addresses::V4([192, 0, 2, 1].into()),
            }],
        }),
        more_reports: None,
        overload: None,
    };
    let message = |id| Message::session(id, 1, report.clone());
    let stranger = NodeId::new(9, 9);
    let refused = |cause| [smf::Event::Refused(cause)];
    assert_eq!(
        send(&mut network, stranger, &message(session)),
        refused(Cause::NoEstablishedPfcpAssociation)
    );
    assert_eq!(
        send(&mut network, UPF, &message(Seid(5))),
        refused(Cause::SessionContextNotFound)
    );
    let report = Box::new(report.clone());
    assert_eq!(
        send(&mut network, UPF, &message(session)),
        [smf::Event::SessionReport { session, report }]
    );
}

#[test]
fn strangers_only_get_heartbeats() {
    let (mut network, session) = with_session();
    let stranger = NodeId::new(9, 9);
    network.sent.clear();
    // Also if they claim to have started later than our UPF.
    for started in [0, u32::MAX / 2] {
        let started = Timestamp(started);
        let heartbeat = Message::node(started.0 & 0xFF, HeartbeatRequest { started });
        assert_eq!(send(&mut network, stranger, &heartbeat), []);
    }
    assert_eq!(network.sent, [HEARTBEAT + 1; 2]);
    let garbage = Datagram(vec![0x20, 5]);
    network.arrive_at_smf(stranger, garbage);
    assert_eq!(network.settle().0, [smf::Event::Ignored]);
    assert_eq!(network.sessions_of_smf(), [session]);
}

/// An answer from somebody else must not end a request, even with the right number.
#[test]
fn answers_of_others_do_not_count() {
    let mut network = associated();
    let caught = std::rc::Rc::new(std::cell::RefCell::new(None));
    let copy = std::rc::Rc::clone(&caught);
    network.fate = Box::new(move |_, octets| {
        if octets[1] == ESTABLISHMENT + 1 {
            *copy.borrow_mut() = Some(octets.to_vec());
            return Vec::new();
        }
        vec![Duration::ZERO]
    });
    let session = network.establish(new_session()).unwrap();
    network.settle();
    let answer = Datagram(caught.borrow().clone().unwrap());
    network.arrive_at_smf(NodeId::new(9, 9), answer.clone());
    assert_eq!(network.settle().0, [smf::Event::Ignored]);
    // Nor an answer to something else.
    let mut other = answer.clone();
    other.0[1] = DELETION + 1;
    network.arrive_at_smf(UPF, other);
    assert_eq!(network.settle().0, [smf::Event::Ignored]);
    network.arrive_at_smf(UPF, answer.clone());
    let (smf, _) = network.settle();
    assert!(
        matches!(&smf[..], [smf::Event::SessionEstablished { session: id, .. }] if *id == session),
        "{smf:?}"
    );
    // Nobody waits for it now, and nothing about a stranger is kept.
    let before = network.smf.clone();
    network.arrive_at_smf(NodeId::new(9, 9), answer);
    assert_eq!(network.settle().0, [smf::Event::Ignored]);
    assert_eq!(network.smf, before);
}

/// The request ended, but nobody knows how.
#[test]
fn an_answer_that_cannot_be_read_ends_the_association() {
    let (mut network, session) = with_session();
    let caught = std::rc::Rc::new(std::cell::RefCell::new(None));
    let copy = std::rc::Rc::clone(&caught);
    network.fate = Box::new(move |_, octets| {
        if octets[1] == MODIFICATION + 1 {
            *copy.borrow_mut() = Some(octets.to_vec());
            return Vec::new();
        }
        vec![Duration::ZERO]
    });
    modify(&mut network, session, 77).unwrap();
    network.settle();
    let mut answer = caught.borrow().clone().unwrap();
    let decoded = Message::decode(&answer).unwrap().message.body;
    assert!(matches!(decoded, Body::SessionModificationResponse(_)));
    answer.pop();
    network.arrive_at_smf(UPF, Datagram(answer));
    let (smf, _) = network.settle();
    let [smf::Event::AssociationLost { reason, .. }, lost] = &smf[..] else {
        panic!("{smf:?}");
    };
    assert!(matches!(reason, Loss::Failed(Failure::Unreadable(_))));
    assert_eq!(*lost, smf::Event::SessionLost(session));
}

/// A copy of a request arrives when the UPF does not know its answer any more.
#[test]
fn a_very_late_copy_does_not_leave_a_second_session() {
    let mut network = associated();
    let caught = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let copies = std::rc::Rc::clone(&caught);
    network.fate = Box::new(move |from, octets| {
        if [ESTABLISHMENT, ESTABLISHMENT + 1].contains(&octets[1]) {
            copies.borrow_mut().push((from, octets.to_vec()));
        }
        vec![Duration::ZERO]
    });
    let session = network.establish(new_session()).unwrap();
    network.settle();
    network.after(ANSWER_LIFETIME);
    let [(SMF, request), (UPF, answer)] = &caught.borrow().clone()[..] else {
        panic!("{caught:?}");
    };
    // The same answer again is about the session that works.
    network.arrive_at_smf(UPF, Datagram(answer.clone()));
    let (smf, upf) = network.settle();
    assert_eq!((smf, upf), (vec![smf::Event::Ignored], vec![]));

    let first = network.sessions_of_upf();
    network.arrive_at_upf(SMF, upf::Message::N4(Datagram(request.clone())));
    let (smf, upf) = network.settle();
    assert_eq!(smf, []);
    let [
        upf::Event::SessionEstablished(second),
        upf::Event::SessionDeleted(deleted),
    ] = upf[..]
    else {
        panic!("{upf:?}");
    };
    assert_eq!(second, deleted);
    assert_eq!(network.sessions_of_upf(), first);
    assert_eq!(network.sessions_of_smf(), [session]);
}

/// What a test does next.
#[derive(Clone, Debug)]
enum Step {
    Establish,
    Modify(prop::sample::Index, u32),
    Delete(prop::sample::Index),
    Wait(u64),
    /// Whether its clock goes back.
    RestartSmf(bool),
    /// The same.
    RestartUpf(bool),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => Just(Step::Establish),
        4 => (any::<prop::sample::Index>(), 1..u32::MAX).prop_map(|(i, t)| Step::Modify(i, t)),
        2 => any::<prop::sample::Index>().prop_map(Step::Delete),
        8 => (0..8_000_u64).prop_map(Step::Wait),
        1 => any::<bool>().prop_map(Step::RestartSmf),
        1 => any::<bool>().prop_map(Step::RestartUpf),
    ]
}

/// Up to two copies of each datagram arrive, each up to five seconds late, which is
/// longer than the time between two tries.
fn copies() -> impl Strategy<Value = Vec<u64>> {
    prop_oneof![
        3 => Just(vec![0]),
        1 => Just(vec![]),
        1 => prop::collection::vec(0..5_000_u64, 1..=2),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// Whatever happens on the way, once the network works again both have the same
    /// sessions, with the last change that the SMF knows was made.
    #[test]
    fn both_agree_in_the_end(
        steps in prop::collection::vec(step(), 1..60),
        fates in prop::collection::vec(copies(), 1..80),
    ) {
        let mut fates = fates.into_iter().cycle();
        let mut network = Network::with(Box::new(move |_, _| {
            let delays = fates.next().unwrap_or_default();
            delays.into_iter().map(Duration::from_millis).collect()
        }));
        let mut wanted = rusty_core_types::collections::BTreeMap::new();
        for step in steps {
            let sessions = network.sessions_of_smf();
            let pick = |index: prop::sample::Index| {
                (!sessions.is_empty()).then(|| sessions[index.index(sessions.len())])
            };
            match step {
                Step::Establish => {
                    let _busy = network.establish(new_session());
                }
                Step::Modify(index, teid) => {
                    if let Some(session) = pick(index)
                        && modify(&mut network, session, teid).is_ok()
                    {
                        wanted.insert(session, teid);
                    }
                }
                Step::Delete(index) => {
                    if let Some(session) = pick(index) {
                        network.delete(session).unwrap();
                    }
                }
                Step::Wait(millis) => network.run(Duration::from_millis(millis)),
                // A restart takes longer than any datagram is under way. Nothing in PFCP
                // tells a UPF that a late request is from before a new association.
                Step::RestartSmf(goes_back) => {
                    let mut config = smf_config();
                    config.epoch.0 -= if goes_back { 3600 } else { 0 };
                    network.restart_smf(config, Duration::from_secs(6));
                }
                Step::RestartUpf(false) => network.restart_upf(Duration::from_secs(6)),
                Step::RestartUpf(true) => {
                    network.restart_upf_with(earlier_upf_config(), Duration::from_secs(6));
                }
            }
        }
        network.fate = Box::new(deliver);
        network.run(3 * MINUTE);
        prop_assert_eq!(network.sessions_of_smf(), network.sessions_of_upf());
        for (_, session) in network.upf.sessions() {
            let far = &session.rules().fars[&FarId(2)];
            let teid = far.forwarding.as_ref().and_then(|f| f.outer_header).map(|h| h.0.teid.0);
            prop_assert_eq!(teid, wanted.get(&session.remote()).copied());
        }
        // Both are ready for more.
        let session = network.establish(new_session());
        prop_assert!(session.is_ok(), "{:?}", session);
        network.run(Duration::ZERO);
        prop_assert!(network.sessions_of_upf().contains(&session.unwrap()));
    }
}

/// The rules that the SMF sends let packets through: from the phone at once, and to the
/// phone once the tunnel of the gNB is known.
#[test]
fn the_rules_carry_traffic() {
    let (mut network, session) = with_session();
    // ICMP echo requests without content, one from the phone and one for it.
    let ping = |from: Ipv4Addr, to: Ipv4Addr| {
        let mut octets = vec![0x45, 0, 0, 28, 0, 0, 0, 0, 64, 1, 0, 0];
        octets.extend(from.octets());
        octets.extend(to.octets());
        octets.extend([8, 0, 0xF7, 0xFF, 0, 0, 0, 0]);
        octets
    };
    let server = Ipv4Addr::new(198, 51, 100, 7);
    let (request, answer) = (ping(PHONE, server), ping(server, PHONE));

    let (_, rules) = network.upf.sessions().next().unwrap();
    let detection = &rules.rules().pdrs[&PdrId(1)].detection;
    let Some(LocalTunnel::Given(tunnel)) = detection.tunnel else {
        panic!("{detection:?}");
    };
    let in_tunnel = gtpu::Packet {
        teid: tunnel.teid,
        sequence: None,
        container: None,
        message: gtpu::Message::Data(&request),
    };
    let datagram = TunnelDatagram::new(in_tunnel.encode().unwrap());
    network.arrive_at_upf(GNB, upf::Message::N3(datagram));
    let on_n6 = |octets| {
        let stands_for = None;
        upf::Message::N6(IpPacket {
            octets,
            stands_for,
            departure: None,
        })
    };
    let sent = std::mem::take(&mut network.user_traffic);
    assert_eq!(sent, [(INTERNET, on_n6(request))]);

    let answer = on_n6(answer);
    network.arrive_at_upf(INTERNET, answer.clone());
    assert_eq!(network.user_traffic, []);
    modify(&mut network, session, 77).unwrap();
    network.settle();
    network.arrive_at_upf(INTERNET, answer);
    let [(GNB, upf::Message::N3(datagram))] = &network.user_traffic[..] else {
        panic!("{:?}", network.user_traffic);
    };
    let packet = gtpu::Packet::decode(&datagram.octets).unwrap();
    assert_eq!(packet.teid.0, 77);
    assert_eq!(packet.container.unwrap().qfi().get(), 9);
}
