//! Tests of a phone that rests: its gNB lets it go of the radio, and for the core it is still connected.
//! The test plays the gNB and the core.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
#[expect(dead_code, reason = "the tests of phones that move use the rest")]
mod moving;
mod online;

use std::time::Duration;

use rusty_core_codec::{
    icmp::Echo,
    nas::{
        DeregistrationAccept, GmmCause, InitialMessage, Message as Nas, RegistrationReject,
        ServiceAccept, ServiceRequest, ServiceType,
    },
    ngap::{ChainingCount, NasPdu},
    rrc::{HandoverCommand, InactiveRnti, arrival_code, resume_code},
};
use rusty_core_crypto::{
    TargetCell,
    key::{KGnb, NextHop},
};
use rusty_core_node::NodeId;
use rusty_core_types::{Guti, PduSessionId};
use rusty_core_ue::{
    Command, Departure, Downlink, Event, Failure, Message, ResumeCause, SendFailure, Uplink,
};

use common::{Bench, Did, GNB, accept_update, challenge, guti, update};
use moving::{EAST, EAST_CELL, WEST, moving_config};
use online::{HOST, accept, id};

const NOTHING: [Did; 0] = [];
const RESTS: Did = Did::Reported(Event::Rests);
const RESUMED: Did = Did::Reported(Event::Resumed);
const NOT_RESUMED: Did = Did::Reported(Event::NotResumed);
const UPDATE_EVERY: Duration = Duration::from_mins(30);
/// T319.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);
const MOMENT: Duration = Duration::from_nanos(1);
const LONG: Duration = Duration::from_hours(100);

fn me() -> InactiveRnti {
    InactiveRnti::new(1, 7)
}

fn rest_as(identity: InactiveRnti) -> Downlink {
    Downlink::Rest {
        identity,
        update_every: UPDATE_EVERY,
        neighbors: vec![],
        chaining_count: ChainingCount::default(),
    }
}

fn rest() -> Downlink {
    rest_as(me())
}

fn resumes(cause: ResumeCause) -> Did {
    Did::Resumes(me(), cause)
}

fn unexpected() -> Did {
    Did::Reported(Event::Unexpected { from: GNB })
}

fn almost(time: Duration) -> Duration {
    time.checked_sub(MOMENT).unwrap()
}

/// The sessions of the pings that the phone sent.
fn pings(did: &[Did]) -> Vec<PduSessionId> {
    let ping = |did: &Did| match did {
        Did::Packet(session, _, packet) => Echo::decode(&packet.octets).map(|_| *session),
        _ => None,
    };
    did.iter().filter_map(ping).collect()
}

const fn served() -> ServiceAccept {
    ServiceAccept {
        sessions: None,
        not_reactivated: None,
    }
}

/// Whether the phone only asks the core to close this session.
fn closes(did: &[Did]) -> bool {
    matches!(did, [Did::Said(Nas::UlNasTransport(it))] if it.session == id(1))
}

impl Bench {
    /// A phone with the session 1 that rests.
    fn resting() -> Self {
        Self::online().rests()
    }

    fn rests(mut self) -> Self {
        assert_eq!(self.radio(rest()), [RESTS]);
        self
    }

    /// The phone wants to come back, and the gNB does not take it. Returns the rest of what it does then.
    fn is_not_taken_back(&mut self, answer: Downlink) -> Vec<Did> {
        let mut did = self.radio(answer);
        assert_eq!(did.remove(0), NOT_RESUMED);
        did
    }

    fn ping(&mut self) -> Vec<Did> {
        self.tell(Command::Ping {
            session: id(1),
            to: HOST,
        })
    }

    fn close(&mut self) -> Vec<Did> {
        self.tell(Command::CloseSession(id(1)))
    }

    /// What the phone starts a new connection with.
    fn starts_with(&mut self, did: &[Did]) -> InitialMessage {
        let [Did::Connected(_, s_tmsi, octets)] = did else {
            panic!("not one connection: {did:?}");
        };
        assert_eq!(*s_tmsi, Some(guti().s_tmsi()));
        self.network.as_mut().unwrap().open_initial(octets).unwrap()
    }

    /// Checks that the phone starts anew with an update of its registration.
    fn assert_updates(&mut self, did: &[Did]) {
        let expected = InitialMessage::Registration(update(&[1]));
        assert_eq!(self.starts_with(did), expected);
    }

    /// Checks that the phone starts anew and asks for the user plane of session 1.
    fn assert_asks_for_service(&mut self, did: &[Did]) -> ServiceRequest {
        let InitialMessage::Service(request) = self.starts_with(did) else {
            panic!("no service request");
        };
        assert_eq!(request.uplink_data, Some([id(1)].into()));
        request
    }
}

#[test]
fn a_quiet_phone_rests() {
    let mut bench = Bench::online();
    assert_eq!(bench.listens, None);
    bench = bench.rests();
    assert!(bench.phone().is_registered());
    // The core may look for it if it does not answer its gNB.
    assert_eq!(bench.listens, Some(guti().s_tmsi()));
    // It hears nothing but calls.
    for downlink in [
        rest(),
        Downlink::Resumed,
        Downlink::CannotResume,
        Downlink::Release,
        Downlink::Reject { wait: None },
        Downlink::Nas(NasPdu(vec![1])),
        Downlink::SessionReleased { session: id(1) },
        Downlink::CallResting(InactiveRnti::new(1, 8)),
    ] {
        assert_eq!(bench.radio(downlink), [unexpected()]);
    }
    assert_eq!(bench.packet(1, vec![0x45]), [unexpected()]);
    assert_eq!(bench.wait(almost(UPDATE_EVERY)), NOTHING);
}

#[test]
fn only_a_connected_phone_can_rest_or_come_back() {
    let mut idle = Bench::online();
    idle.radio(Downlink::Release);
    for bench in [&mut idle, &mut Bench::new()] {
        assert_eq!(bench.radio(rest()), [unexpected()]);
        assert_eq!(bench.wait(UPDATE_EVERY), NOTHING);
    }
    let mut bench = Bench::online();
    assert_eq!(bench.radio(Downlink::Resumed), [unexpected()]);
    assert_eq!(bench.radio(Downlink::CannotResume), [unexpected()]);
    // It may have come back by itself when its gNB called.
    assert_eq!(bench.radio(Downlink::CallResting(me())), NOTHING);
    assert!(closes(&bench.close()));
}

/// TS 38.331 §5.3.13.
#[test]
fn it_comes_back_when_it_is_called() {
    let mut bench = Bench::resting();
    let call = Downlink::CallResting(me());
    assert_eq!(bench.radio(call.clone()), [resumes(ResumeCause::Called)]);
    assert_eq!(bench.listens, None);
    // It asks once.
    assert_eq!(bench.radio(call), NOTHING);
    assert_eq!(bench.radio(Downlink::Resumed), [RESUMED]);
    assert_eq!(bench.wait(UPDATE_EVERY), NOTHING);
    // It can rest again.
    assert_eq!(bench.radio(rest()), [RESTS]);
}

/// T380.
#[test]
fn it_says_from_time_to_time_that_it_is_there() {
    let mut bench = Bench::resting();
    for number in 1..4 {
        assert_eq!(bench.wait(almost(UPDATE_EVERY)), NOTHING);
        let before = InactiveRnti::new(1, 6 + number);
        let asks = Did::Resumes(before, ResumeCause::Update);
        assert_eq!(bench.wait(MOMENT), [asks]);
        // It goes on resting, with another identity.
        let next = InactiveRnti::new(1, 7 + number);
        assert_eq!(bench.radio(rest_as(next)), NOTHING);
        assert_eq!(bench.listens, Some(guti().s_tmsi()));
    }
}

#[test]
fn it_says_what_waited_when_it_is_back() {
    let mut bench = Bench::online();
    bench.open(2, 2, accept());
    let mut bench = bench.rests();
    assert_eq!(bench.close(), [resumes(ResumeCause::Signaling)]);
    assert_eq!(bench.tell(Command::CloseSession(id(2))), NOTHING);
    let did = bench.radio(Downlink::Resumed);
    assert_eq!(did[0], RESUMED);
    let session = |did: &Did| match did {
        Did::Said(Nas::UlNasTransport(it)) => it.session,
        other => panic!("unexpected {other:?}"),
    };
    let said: Vec<_> = did[1..].iter().map(session).collect();
    assert_eq!(said, [id(1), id(2)]);
}

#[test]
fn it_sends_what_waited_when_it_is_back() {
    let mut bench = Bench::resting();
    assert_eq!(bench.ping(), [resumes(ResumeCause::Data)]);
    assert_eq!(bench.ping(), NOTHING);
    let did = bench.radio(Downlink::Resumed);
    assert_eq!(did[0], RESUMED);
    assert_eq!(did.len(), 3, "{did:?}");
    assert_eq!(pings(&did), [id(1), id(1)]);
    assert_eq!(pings(&bench.ping()), [id(1)]);
}

/// The gNB released the session's part of the radio before the phone rested.
#[test]
fn it_asks_for_the_user_plane_that_was_missing() {
    let mut bench = Bench::online();
    let released = Downlink::SessionReleased { session: id(1) };
    assert_eq!(bench.radio(released), NOTHING);
    let mut bench = bench.rests();
    assert_eq!(bench.ping(), [resumes(ResumeCause::Data)]);
    let did = bench.radio(Downlink::Resumed);
    let [RESUMED, Did::Said(Nas::ServiceRequest(request))] = &did[..] else {
        panic!("unexpected {did:?}");
    };
    assert_eq!(request.uplink_data, Some([id(1)].into()));
}

/// The core said that it serves the phone, but its gNB did not bring the user plane back. So the phone does
/// not ask again for each packet, whether its gNB still knows it or not.
#[test]
fn it_does_not_ask_too_soon_for_the_user_plane_that_was_missing() {
    let failed = || {
        Did::Reported(Event::PingNotSent {
            session: id(1),
            reason: SendFailure::NoUserPlane,
        })
    };
    let not_brought = || {
        let mut bench = Bench::online();
        bench.radio(Downlink::SessionReleased { session: id(1) });
        assert_eq!(bench.ping().len(), 1);
        bench.protected(served());
        bench.rests()
    };
    let mut bench = not_brought();
    assert_eq!(bench.ping(), [resumes(ResumeCause::Data)]);
    assert_eq!(bench.radio(Downlink::Resumed), [RESUMED, failed()]);
    let mut bench = bench.rests();
    bench.wait(Duration::from_secs(10));
    bench.ping();
    let did = bench.radio(Downlink::Resumed);
    assert!(
        matches!(did[..], [RESUMED, Did::Said(Nas::ServiceRequest(_))]),
        "{did:?}"
    );

    let mut bench = not_brought();
    bench.ping();
    let mut did = bench.is_not_taken_back(Downlink::CannotResume);
    did.retain(|did| *did != failed());
    bench.assert_updates(&did);
}

/// The phone asked at another gNB, and rested before the core answered.
#[test]
fn it_asks_at_once_where_it_has_not_asked() {
    for (seconds, asks_at_once) in [(10, false), (60, true)] {
        let mut config = moving_config();
        config.movement.as_mut().unwrap().measure_every = Duration::from_secs(70);
        let mut bench = Bench::online_with(config);
        bench.wait(Duration::from_secs(seconds - 1));
        bench.radio(Downlink::SessionReleased { session: id(1) });
        assert_eq!(bench.ping().len(), 1);
        bench.wait(Duration::from_secs(1));
        bench.radio(rest());
        let gnb = bench.phone().gnb();
        assert_eq!(gnb, if asks_at_once { EAST } else { WEST });
        bench.send(gnb, Message::Downlink(Downlink::Resumed));
        let octets = bench.network.as_mut().unwrap().protect(&served().into());
        let accept = Downlink::Nas(NasPdu(octets.unwrap()));
        bench.send(gnb, Message::Downlink(accept));
        let did = bench.ping();
        let asks = matches!(did[..], [Did::Said(Nas::ServiceRequest(_))]);
        assert_eq!(asks, asks_at_once, "{did:?}");
    }
}

/// TS 24.501 §5.3.1.4, NOTE 1.
#[test]
fn it_comes_back_at_once_if_the_core_owes_it_an_answer() {
    let owed = [RESTS, resumes(ResumeCause::Signaling)];
    // To open or to close a session.
    let mut bench = Bench::online();
    bench.close();
    assert_eq!(bench.radio(rest()), owed);
    // To a service request.
    let mut bench = Bench::online();
    bench.radio(Downlink::Release);
    let did = bench.ping();
    bench.assert_asks_for_service(&did);
    assert_eq!(bench.radio(rest()), owed);
    // To an update.
    let mut bench = Bench::resting();
    bench.radio(Downlink::CallResting(me()));
    let did = bench.is_not_taken_back(Downlink::CannotResume);
    bench.assert_updates(&did);
    assert_eq!(bench.radio(rest()), owed);
    // To a registration, and to the end of one.
    assert_eq!(Bench::registering().radio(rest()), owed);
    let mut bench = Bench::online();
    bench.tell(Command::Deregister);
    assert_eq!(bench.radio(rest()), owed);
}

/// The time counts from when it last rested.
#[test]
fn it_says_that_it_is_there_only_as_often_as_it_must() {
    let mut bench = Bench::resting();
    bench.wait(Duration::from_mins(10));
    bench.radio(Downlink::CallResting(me()));
    bench.radio(Downlink::Resumed);
    let mut bench = bench.rests();
    assert_eq!(bench.wait(almost(UPDATE_EVERY)), NOTHING);
    assert_eq!(bench.wait(MOMENT), [resumes(ResumeCause::Update)]);
}

/// The gNB had it rest on before it heard why the phone came, or it did not want to know.
#[test]
fn it_asks_again_if_something_still_waits() {
    let mut bench = Bench::resting();
    bench.radio(Downlink::CallResting(me()));
    bench.close();
    assert_eq!(bench.radio(rest()), [resumes(ResumeCause::Signaling)]);
    let did = bench.radio(Downlink::Resumed);
    assert!(did[0] == RESUMED && closes(&did[1..]), "{did:?}");

    let mut bench = Bench::resting();
    bench.radio(Downlink::CallResting(me()));
    bench.ping();
    assert_eq!(bench.radio(rest()), [resumes(ResumeCause::Data)]);
    assert_eq!(pings(&bench.radio(Downlink::Resumed)), [id(1)]);

    // It is switched off, and waits for nobody.
    let mut bench = Bench::resting();
    bench.tell(Command::SwitchOff);
    for _ in 0..2 {
        bench.wait(almost(ANSWER_TIMEOUT));
        assert_eq!(bench.radio(rest()), [resumes(ResumeCause::Signaling)]);
    }
    // It has 5 s for that in all.
    assert_eq!(bench.wait(ANSWER_TIMEOUT), [Did::Left]);
    assert_eq!(bench.wait(LONG), NOTHING);
}

/// The core has refused it and should end the connection. T3540 runs.
#[test]
fn it_does_not_rest_when_its_connection_should_end() {
    let mut bench = Bench::secured();
    bench.protected(RegistrationReject::new(GmmCause::IllegalUe));
    assert_eq!(bench.radio(rest()), [Did::Left]);
    assert_eq!(bench.wait(LONG), NOTHING);
}

/// A fallback indication (TS 24.501 §5.3.1.4).
#[test]
fn a_phone_that_its_gnb_does_not_know_starts_anew() {
    // It had nothing to say.
    let mut bench = Bench::resting();
    bench.radio(Downlink::CallResting(me()));
    let did = bench.is_not_taken_back(Downlink::CannotResume);
    bench.assert_updates(&did);

    // It wants to send a packet.
    let mut bench = Bench::resting();
    bench.ping();
    let did = bench.is_not_taken_back(Downlink::CannotResume);
    let request = bench.assert_asks_for_service(&did);
    assert_eq!(request.kind, ServiceType::Data);
    let accepted = ServiceAccept {
        sessions: None,
        not_reactivated: None,
    };
    let did = bench.radio(Downlink::SessionReady { session: id(1) });
    assert_eq!(pings(&did), [id(1)]);
    bench.protected(accepted.clone());

    // It wants to say something to the core. That a session had its user plane is part of it.
    let mut bench = Bench::resting();
    bench.close();
    let did = bench.is_not_taken_back(Downlink::CannotResume);
    bench.assert_asks_for_service(&did);
    let did = bench.protected(accepted);
    assert!(closes(&did[did.len() - 1..]), "{did:?}");
}

/// It asks for the user plane of all sessions that had it, and of those that want to send
/// (TS 24.501 §5.3.1.4 and §5.6.1.2.1).
#[test]
fn a_phone_that_starts_anew_asks_for_what_it_had() {
    let released = |session| Downlink::SessionReleased {
        session: id(session),
    };
    let asks_for = |bench: &mut Bench, sessions: &[u8]| {
        let did = bench.is_not_taken_back(Downlink::CannotResume);
        let InitialMessage::Service(request) = bench.starts_with(&did) else {
            panic!("no service request");
        };
        let expected = sessions.iter().copied().map(id).collect();
        assert_eq!(request.uplink_data, Some(expected));
    };
    let with_three = |without: u8| {
        let mut bench = Bench::online();
        bench.open(2, 2, accept());
        bench.open(3, 3, accept());
        assert_eq!(bench.radio(released(without)), NOTHING);
        bench
    };
    // The packet is for one that has it, or for one that lacks it.
    let mut bench = with_three(2).rests();
    bench.ping();
    asks_for(&mut bench, &[1, 3]);
    let mut bench = with_three(1).rests();
    bench.ping();
    asks_for(&mut bench, &[1, 2, 3]);

    // The core called it, and brought back one session before it answered.
    let mut bench = Bench::online();
    bench.radio(Downlink::Release);
    bench.radio(Downlink::Page(guti().s_tmsi()));
    bench.radio(Downlink::SessionReady { session: id(1) });
    bench.radio(rest());
    asks_for(&mut bench, &[1]);
}

/// Case f of TS 24.501 §5.5.1.3.2.
#[test]
fn a_phone_that_gets_no_answer_updates_first() {
    let mut late = Bench::resting();
    late.ping();
    assert_eq!(late.wait(almost(ANSWER_TIMEOUT)), NOTHING);
    let mut did = late.wait(MOMENT);
    assert_eq!(did.remove(0), NOT_RESUMED);
    let mut cases = vec![(late, did)];
    for answer in [
        Downlink::Release,
        Downlink::Reject { wait: None },
        Downlink::NoConnection,
    ] {
        let mut bench = Bench::resting();
        bench.ping();
        let did = bench.is_not_taken_back(answer);
        cases.push((bench, did));
    }
    // What it sent before it rested came too late for the gNB, which let it go.
    let mut bench = Bench::resting();
    let did = bench.is_not_taken_back(Downlink::NoConnection);
    bench.ping();
    cases.push((bench, did));
    for (mut bench, did) in cases {
        let InitialMessage::Registration(request) = bench.starts_with(&did) else {
            panic!("no update");
        };
        assert_eq!(request.kind, update(&[1]).kind);
        // The packet waits until the network has accepted that.
        let did = bench.protected(accept_update());
        let last = did.last();
        let asks = matches!(last, Some(Did::Said(Nas::ServiceRequest(_))));
        assert!(asks || pings(&did) == [id(1)], "{did:?}");
    }
}

/// What the phone was about to do goes on, on another connection.
#[test]
fn it_goes_on_with_what_it_was_doing() {
    let lose = |bench: &mut Bench| {
        bench.radio(rest());
        bench.is_not_taken_back(Downlink::CannotResume)
    };
    // It asked for a service.
    let mut bench = Bench::online();
    bench.radio(Downlink::Release);
    bench.ping();
    let did = lose(&mut bench);
    bench.assert_asks_for_service(&did);
    // It asked for one to open a session.
    let mut bench = Bench::online();
    bench.radio(Downlink::Release);
    bench.tell(Command::OpenSession {
        session: id(2),
        session_type: accept().session_type,
        dnn: None,
    });
    let did = lose(&mut bench);
    let request = bench.starts_with(&did);
    assert!(matches!(request, InitialMessage::Service(_)));
    // It updated.
    let mut bench = Bench::resting();
    bench.radio(Downlink::CallResting(me()));
    bench.is_not_taken_back(Downlink::CannotResume);
    let did = lose(&mut bench);
    bench.assert_updates(&did);
    // It is leaving.
    let mut bench = Bench::online();
    bench.tell(Command::Deregister);
    let did = lose(&mut bench);
    let request = bench.starts_with(&did);
    assert!(matches!(&request, InitialMessage::Deregistration(it) if !it.switch_off));
    let did = bench.protected(DeregistrationAccept);
    let left = Did::Reported(Event::Deregistered(Departure::Wanted));
    assert_eq!(did.last(), Some(&left));
    // It registers, and does that again after T3511.
    let mut bench = Bench::registering();
    let did = lose(&mut bench);
    assert!(
        matches!(
            did[..],
            [
                Did::Reported(Event::RegistrationFailed(Failure::ConnectionLost)),
                Did::Reported(Event::WillRetry { .. })
            ]
        ),
        "{did:?}"
    );
    let did = bench.wait(Duration::from_secs(10));
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
}

#[test]
fn a_phone_can_be_switched_off_while_it_rests() {
    let off = Did::Reported(Event::Deregistered(Departure::SwitchedOff));
    let mut bench = Bench::resting();
    let did = bench.tell(Command::SwitchOff);
    assert_eq!(did.len(), 3, "{did:?}");
    assert!(did.contains(&resumes(ResumeCause::Signaling)) && did.contains(&off));
    let did = bench.radio(Downlink::Resumed);
    assert!(
        matches!(&did[..], [RESUMED, Did::Said(Nas::DeregistrationRequest(it))] if it.switch_off),
        "{did:?}"
    );
    assert_eq!(bench.radio(Downlink::Release), NOTHING);

    // Its gNB does not know it.
    let mut bench = Bench::resting();
    bench.tell(Command::SwitchOff);
    let did = bench.is_not_taken_back(Downlink::CannotResume);
    let request = bench.starts_with(&did);
    assert!(matches!(&request, InitialMessage::Deregistration(it) if it.switch_off));
    // It waits only for some time that somebody ends the connection.
    assert_eq!(bench.wait(almost(Duration::from_secs(5))), NOTHING);
    assert_eq!(bench.wait(MOMENT), [Did::Left]);

    // Its gNB does not answer.
    let mut bench = Bench::resting();
    bench.tell(Command::SwitchOff);
    let did = bench.wait(ANSWER_TIMEOUT);
    assert_eq!(did.len(), 2, "{did:?}");
    assert_eq!(did[0], NOT_RESUMED);
    assert!(matches!(did[1], Did::Connected(..)));
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    assert_eq!(bench.wait(LONG), NOTHING);
}

/// No message can prove any more who it is (TS 24.501 §4.4.3.1).
#[test]
fn a_phone_without_counts_does_not_say_goodbye_again() {
    let mut bench = Bench::registered().rests();
    bench.leave_counts(1);
    bench.tell(Command::SwitchOff);
    let did = bench.is_not_taken_back(Downlink::CannotResume);
    assert_eq!(did, NOTHING);
    assert_eq!(bench.wait(LONG), NOTHING);
}

/// What its gNB said before the phone gave up can still arrive.
#[test]
fn a_late_answer_does_not_count() {
    let mut bench = Bench::resting();
    bench.ping();
    let end = bench.sim.now().after(ANSWER_TIMEOUT);
    bench.sim.run_until(end, &mut ());
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    assert_eq!(bench.radio(Downlink::Heard(1)), NOTHING);
    assert_ne!(bench.radio(Downlink::Release), NOTHING);
}

/// The gNB did not reach it, so the core does not take it for connected any more (TS 24.501 §5.3.1.4).
#[test]
fn it_answers_when_the_core_calls() {
    let mut bench = Bench::resting();
    let page = |tmsi| Downlink::Page(tmsi);
    let other: Guti = "5g-guti-9997001004100000002".parse().unwrap();
    assert_eq!(bench.radio(page(other.s_tmsi())), NOTHING);
    let mut did = bench.radio(page(guti().s_tmsi()));
    assert_eq!(did.remove(0), Did::Reported(Event::Paged));
    let InitialMessage::Service(request) = bench.starts_with(&did) else {
        panic!("no service request");
    };
    assert_eq!(request.kind, ServiceType::MobileTerminated);
    // T380 and the call belong to the past.
    assert_eq!(bench.radio(Downlink::CallResting(me())), NOTHING);

    // One that comes back already does not need to be called.
    let mut bench = Bench::resting();
    bench.ping();
    assert_eq!(bench.radio(page(guti().s_tmsi())), NOTHING);
    assert_eq!(bench.radio(Downlink::Resumed)[0], RESUMED);
}

#[test]
fn it_vanishes_without_a_word() {
    let mut bench = Bench::resting();
    let vanish = Command::Vanish { keeps_keys: true };
    let did = bench.tell(vanish);
    assert_eq!(did[0], Did::Reported(Event::Vanished));
    assert_eq!(bench.wait(LONG), NOTHING);
    let call = bench.radio(Downlink::CallResting(me()));
    assert_eq!(call, [Did::Reported(Event::NotHeard)]);
}

/// It registers anew while it rests, so its gNB can't hear that the old connection is over.
#[test]
fn it_can_register_anew() {
    let mut bench = Bench::resting();
    let did = bench.register();
    assert!(!did.contains(&Did::Left), "{did:?}");
    assert!(matches!(did.last(), Some(Did::Connected(..))), "{did:?}");
    let mut bench = Bench::resting();
    bench.ping();
    let did = bench.register();
    assert!(did.contains(&Did::Left), "{did:?}");
    let did = bench.wait(ANSWER_TIMEOUT);
    assert!(!did.contains(&NOT_RESUMED), "{did:?}");
}

/// It moves to the cell that it hears best by itself, and tells nobody before it hears another gNB better.
#[test]
fn it_moves_without_its_gnb() {
    let mut bench = Bench::online_with(moving_config()).rests();
    for _ in 0..4 {
        let did = bench.wait(Duration::from_secs(10));
        assert!(
            matches!(did[..], [Did::Reported(Event::Measured { .. })]),
            "{did:?}"
        );
        assert_eq!(bench.phone().gnb(), WEST);
    }
    let did = bench.wait(Duration::from_secs(10));
    assert_eq!(did.last(), Some(&resumes(ResumeCause::Update)));
    assert_eq!(bench.phone().gnb(), EAST);
    // The gNB there does not know it.
    let mut did = bench.send(EAST, Message::Downlink(Downlink::CannotResume));
    assert_eq!(did.remove(0), NOT_RESUMED);
    bench.assert_updates(&did);

    // What it says between two measurements goes to the gNB that it hears best by then.
    let mut config = moving_config();
    config.movement.as_mut().unwrap().measure_every = Duration::from_secs(70);
    let mut bench = Bench::online_with(config).rests();
    bench.wait(Duration::from_secs(69));
    assert_eq!(bench.phone().gnb(), WEST);
    assert_eq!(bench.ping().last(), Some(&resumes(ResumeCause::Data)));
    assert_eq!(bench.phone().gnb(), EAST);
}

/// The first key of the phone, and what those for the gNBs of [`moving_config`] depend on.
fn first_key() -> KGnb {
    KGnb::derive(&challenge(1).1.k_amf, 0)
}

fn cell(gnb: NodeId) -> TargetCell {
    TargetCell::new(if gnb == EAST { 3 } else { 1 }, 632_628).unwrap()
}

/// A phone that rests and may go to the gNB in the east, and has gone there.
fn resting_in_the_east(chaining_count: u8) -> Bench {
    let mut bench = Bench::online_with(moving_config());
    let rest = Downlink::Rest {
        identity: me(),
        update_every: UPDATE_EVERY,
        neighbors: vec![EAST],
        chaining_count: chaining_count.try_into().unwrap(),
    };
    assert_eq!(bench.radio(rest), [RESTS]);
    let did = bench.wait(Duration::from_secs(60));
    let is_measured = |did: &Did| matches!(did, Did::Reported(Event::Measured { .. }));
    assert!(did.iter().all(is_measured), "{did:?}");
    assert_eq!(bench.phone().gnb(), EAST);
    let saved = serde_json::to_string(&bench.sim).unwrap();
    bench.sim = serde_json::from_str(&saved).unwrap();
    bench
}

fn from_east(bench: &mut Bench, downlink: Downlink) -> Vec<Did> {
    bench.send(EAST, Message::Downlink(downlink))
}

/// Has the gNB in the east send the phone back, which shows which key it has there.
#[track_caller]
fn assert_has_key_in_the_east(bench: &mut Bench, key: &KGnb, chaining_count: u8) {
    let command = Downlink::HandOver {
        to: WEST,
        command: HandoverCommand {
            identity: 9,
            chaining_count: chaining_count.try_into().unwrap(),
            has_new_key: false,
        },
        without: vec![],
    };
    from_east(bench, command);
    let expected = Uplink::Arrive {
        identity: 9,
        code: *arrival_code(&key.for_target(cell(WEST))).as_bytes(),
        stays: false,
    };
    assert_eq!(bench.sent, Some(expected));
}

/// TS 38.300 §9.2.2.3: within the area that its gNB told it, nobody has to know where it is.
#[test]
fn it_goes_to_another_gnb_without_a_word() {
    let mut bench = resting_in_the_east(0);
    // Only so that the gNB there can call it.
    assert_eq!(bench.rests_at, Some((EAST, me())));
    // It hears no call from where it was.
    assert_eq!(bench.radio(Downlink::CallResting(me())), NOTHING);
    let call = Downlink::CallResting(me());
    assert_eq!(from_east(&mut bench, call), [resumes(ResumeCause::Called)]);
    assert_eq!(bench.rests_at, None);
    // TS 38.331 §5.3.13.3: it shows who it is with its present key.
    let there = EAST_CELL.try_into().unwrap();
    let code = *resume_code(&first_key(), 1, there, me()).as_bytes();
    let resume = Uplink::Resume {
        identity: me(),
        cause: ResumeCause::Called,
        code: Some(code),
    };
    assert_eq!(bench.sent, Some(resume));
    assert_eq!(from_east(&mut bench, Downlink::Resumed), [RESUMED]);
    // It has a new one from now on (TS 33.501 §6.8.2.1.3).
    let key = first_key().for_target(cell(EAST));
    assert_has_key_in_the_east(&mut bench, &key, 0);
}

/// The gNB can also let it rest on at once (TS 38.300 §9.2.2.5).
#[test]
fn it_rests_on_at_another_gnb() {
    // With the next key of the AMF.
    let mut bench = resting_in_the_east(1);
    bench.ping();
    bench.wait(Duration::ZERO);
    assert_eq!(from_east(&mut bench, rest()), [resumes(ResumeCause::Data)]);
    // This one let it rest, and knows it.
    assert_eq!(bench.rests_at, None);
    let resume = Uplink::Resume {
        identity: me(),
        cause: ResumeCause::Data,
        code: None,
    };
    assert_eq!(bench.sent, Some(resume));
    from_east(&mut bench, Downlink::Resumed);
    let k_amf = challenge(1).1.k_amf;
    let key = NextHop::first(&k_amf, &first_key()).for_target(cell(EAST));
    assert_has_key_in_the_east(&mut bench, &key, 1);
}

/// While it waits for the answer of a gNB, it stays there.
#[test]
fn it_does_not_move_while_it_comes_back() {
    let mut bench = Bench::online_with(moving_config());
    bench.wait(Duration::from_secs(59));
    bench.radio(rest());
    bench.radio(Downlink::CallResting(me()));
    let gnb = bench.phone().gnb();
    let did = bench.wait(Duration::from_secs(1));
    assert!(!did.contains(&Did::Left), "{did:?}");
    assert_eq!(bench.phone().gnb(), gnb);
}

#[test]
fn a_saved_phone_rests_on() {
    let save = |bench: &mut Bench| {
        let saved = serde_json::to_string(&bench.sim).unwrap();
        bench.sim = serde_json::from_str(&saved).unwrap();
    };
    let mut bench = Bench::resting();
    save(&mut bench);
    assert_eq!(bench.close(), [resumes(ResumeCause::Signaling)]);
    save(&mut bench);
    let did = bench.radio(Downlink::Resumed);
    assert!(did[0] == RESUMED && closes(&did[1..]), "{did:?}");
}
