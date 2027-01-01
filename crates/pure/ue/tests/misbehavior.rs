//! What a phone sends when it misbehaves.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::time::Duration;

use common::{Bench, CAPABILITY, Did, GNB, PHONE, USER, challenge, guti};
use rusty_core_codec::{
    nas::{Message as Nas, MobileIdentity, OpenError, Pdu, SecurityHeader},
    ngap::NasPdu,
};
use rusty_core_node::{EventKind, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_ue::{Command, Downlink, Event, Message, Misbehavior, Phone, Timer, Uplink};

const EVERY: Duration = Duration::from_millis(10);

/// What the phone sent, with the time, and what it reported.
#[derive(Default)]
struct Log {
    sent: Vec<(Time, Uplink)>,
    reported: Vec<Event>,
}

impl Observer<Phone> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Sent { message, .. } => {
                if let Message::Uplink(uplink) = message.with_keys() {
                    self.sent.push((event.time, uplink.clone()));
                }
            }
            EventKind::Reported(report) => self.reported.push(report.clone()),
            _ => {}
        }
    }
}

impl Log {
    /// The signaling messages, and whether each one starts a connection.
    fn signaling(&self) -> Vec<(bool, &[u8])> {
        let sent = self.sent.iter().filter_map(|(_, uplink)| match uplink {
            Uplink::Connect { nas, .. } => Some((true, &nas.0[..])),
            Uplink::Nas(NasPdu(octets)) => Some((false, &octets[..])),
            Uplink::HearsBetter(_)
            | Uplink::HearsSecond { .. }
            | Uplink::Arrive { .. }
            | Uplink::UsesSecond { .. }
            | Uplink::LostSecond { .. }
            | Uplink::Listen(_)
            | Uplink::Resume { .. }
            | Uplink::StopListening(_)
            | Uplink::Silence
            | Uplink::Release
            | Uplink::ListenForCall(_)
            | Uplink::StopListeningForCall(_)
            | Uplink::Data { .. } => None,
        });
        sent.collect()
    }
}

fn misbehave(sim: &mut Sim<Phone>, how: Misbehavior, count: u32, seconds: u64) -> Log {
    let command = Command::Misbehave {
        how,
        count,
        every: EVERY,
    };
    let mut log = Log::default();
    sim.send(USER, PHONE, Message::Command(command), &mut log);
    let end = sim.now().after(Duration::from_secs(seconds));
    sim.run_until(end, &mut log);
    log
}

/// The phone of a bench, after it was told to remember what it sends.
fn remembering() -> (Bench, Vec<Uplink>) {
    let mut phone = Phone::new(common::config()).unwrap();
    phone.remember();
    let mut sim = Sim::new(1);
    sim.insert(PHONE, phone, Time::ZERO).unwrap();
    let mut log = Log::default();
    sim.send(USER, PHONE, Message::Command(Command::Register), &mut log);
    sim.run_until(Time::ZERO, &mut log);
    let nas = Nas::from(challenge(1).0).encode().unwrap();
    let message = Message::Downlink(Downlink::Nas(NasPdu(nas)));
    sim.send(GNB, PHONE, message, &mut log);
    sim.run_until(Time::ZERO, &mut log);
    let sent = log.sent.into_iter().map(|(_, uplink)| uplink).collect();
    (
        Bench {
            sim,
            network: None,
            listens: None,
            rests_at: None,
            sent: None,
        },
        sent,
    )
}

#[test]
fn messages_go_out_at_their_times_and_no_more_than_asked_for() {
    for how in [
        Misbehavior::Flood,
        Misbehavior::Malformed,
        Misbehavior::WrongKeys,
        Misbehavior::TakeOver,
    ] {
        let mut bench = Bench::registered();
        let start = bench.sim.now();
        let log = misbehave(&mut bench.sim, how, 20, 1);
        assert_eq!(log.reported.first(), Some(&Event::Misbehaves(how)));
        let sent = log.sent.iter();
        let sent = sent.filter(|(_, uplink)| *uplink != Uplink::Release);
        let times: Vec<_> = sent.map(|(time, _)| *time).collect();
        let expected: Vec<_> = (0..20).map(|number| start.after(EVERY * number)).collect();
        assert_eq!(times, expected, "{how:?}");
    }
}

#[test]
fn a_replay_repeats_what_the_phone_sent() {
    let (mut bench, original) = remembering();
    assert_eq!(original.len(), 2, "{original:?}");
    let log = misbehave(&mut bench.sim, Misbehavior::Replay, 50, 1);
    let sent: Vec<_> = log.sent.into_iter().map(|(_, uplink)| uplink).collect();
    assert_eq!(sent.len(), 50);
    for uplink in &original {
        assert!(sent.contains(uplink), "{uplink:?}");
    }
    assert!(sent.iter().all(|uplink| original.contains(uplink)));
}

#[test]
fn a_phone_that_sent_nothing_has_nothing_to_replay() {
    let mut bench = Bench::new();
    let log = misbehave(&mut bench.sim, Misbehavior::Replay, 2, 1);
    assert_eq!(log.sent, []);
    let start = Event::Misbehaves(Misbehavior::Replay);
    let nothing = Event::NothingToReplay;
    assert_eq!(log.reported, [start, nothing.clone(), nothing]);
}

#[test]
fn a_flood_asks_on_new_connections_and_ignores_the_answers() {
    let mut bench = Bench::registered();
    let log = misbehave(&mut bench.sim, Misbehavior::Flood, 5, 0);
    // It dropped the connection that it had.
    assert_eq!(log.sent[0].1, Uplink::Release);
    let Uplink::Connect { nas, .. } = &log.sent[1].1 else {
        panic!("{:?}", log.sent)
    };
    let Ok(Nas::RegistrationRequest(request)) = Nas::decode(&nas.0) else {
        panic!("{nas:?}")
    };
    assert_eq!(request.security_capability, Some(CAPABILITY));

    let did = bench.plain(challenge(2).0);
    assert_eq!(did, [Did::Reported(Event::Unexpected { from: GNB })]);
    assert!(!bench.phone().is_registered());
    let did = bench.wait(Duration::from_secs(1));
    assert_eq!(did.len(), 5, "{did:?}");
    assert_eq!(did.last(), Some(&Did::Left));
}

#[test]
fn malformed_messages_are_of_every_kind() {
    let mut bench = Bench::registered();
    let log = misbehave(&mut bench.sim, Misbehavior::Malformed, 400, 5);
    let network = bench.network.as_mut().unwrap();
    let (mut plain, mut authentic, mut readable) = (0, 0, 0);
    let messages = log.signaling();
    assert_eq!(messages.len(), 400);
    for (connects, octets) in messages {
        assert!(!connects);
        match network.open(octets) {
            Ok(_) => {
                authentic += 1;
                readable += 1;
            }
            Err(OpenError::Decode(_) | OpenError::WrongProtection) => authentic += 1,
            Err(_) => plain += 1,
        }
    }
    assert!(plain > 50, "{plain}");
    assert!(authentic > 220, "{authentic}");
    // Some damage does not make a message unreadable, which only makes it strange.
    assert!(readable > 0 && readable < authentic, "{readable}");
}

/// Each of these messages claims to be from another phone, and none has the same code.
#[test]
fn a_phone_that_wants_a_connection_of_another_tries_every_number() {
    let mut bench = Bench::registered();
    let log = misbehave(&mut bench.sim, Misbehavior::TakeOver, 100, 2);
    let mut codes = rusty_core_types::collections::BTreeSet::new();
    for ((_, uplink), number) in log.sent.iter().zip(1..) {
        let Uplink::Arrive { identity, code, .. } = uplink else {
            panic!("{uplink:?}");
        };
        assert_eq!(*identity, number);
        codes.insert(*code);
    }
    assert_eq!(codes.len(), 100);
}

#[test]
fn nobody_has_the_wrong_keys() {
    let mut bench = Bench::registered();
    let log = misbehave(&mut bench.sim, Misbehavior::WrongKeys, 100, 2);
    let network = bench.network.as_mut().unwrap();
    for (connects, octets) in log.signaling() {
        assert!(!connects);
        assert!(matches!(Pdu::decode(octets), Ok(Pdu::Protected(_))));
        assert!(network.open(octets).is_err());
    }

    // Without a connection, it makes one with each message. The core can read who it is.
    let mut bench = Bench::idle();
    bench.send(USER, Message::Command(Command::SwitchOff));
    let log = misbehave(&mut bench.sim, Misbehavior::WrongKeys, 100, 0);
    let [(true, octets)] = log.signaling()[..] else {
        panic!("{:?}", log.sent)
    };
    assert!(matches!(Pdu::decode(octets), Ok(Pdu::Protected(_))));
    let log = misbehave(&mut bench.sim, Misbehavior::WrongKeys, 100, 2);
    let mut named = 0;
    for (_, octets) in log.signaling() {
        let Ok(Pdu::Protected(envelope)) = Pdu::decode(octets) else {
            panic!("{octets:02x?}")
        };
        if envelope.header() == SecurityHeader::Integrity
            && let Ok(Nas::RegistrationRequest(request)) = Nas::decode(envelope.payload())
        {
            assert_eq!(request.identity, MobileIdentity::Guti(guti()));
            named += 1;
        }
    }
    assert!(named > 10, "{named}");
}

#[test]
fn a_command_to_register_or_leave_ends_it() {
    for command in [Command::Register, Command::Deregister, Command::SwitchOff] {
        let is_register = matches!(command, Command::Register);
        let mut bench = Bench::registered();
        misbehave(&mut bench.sim, Misbehavior::Malformed, 1000, 1);
        let mut log = Log::default();
        let sim = &mut bench.sim;
        sim.send(USER, PHONE, Message::Command(command), &mut log);
        sim.run_until(sim.now(), &mut log);
        let mut log = Log::default();
        sim.run_until(sim.now().after(Duration::from_secs(1)), &mut log);
        // Only its request to register, once the answers to the rest are there.
        let connects: Vec<_> = log.signaling().iter().map(|(new, _)| *new).collect();
        let expected: &[bool] = if is_register { &[true] } else { &[] };
        assert_eq!(connects, expected);
    }
}

/// Its state may say that it had no connection, but answers to what it sent can still be on their way.
#[test]
fn a_phone_that_misbehaved_does_not_take_a_late_answer_for_a_new_one() {
    for how in [
        Misbehavior::Replay,
        Misbehavior::Flood,
        Misbehavior::Malformed,
        Misbehavior::WrongKeys,
    ] {
        let mut bench = Bench::registered();
        misbehave(&mut bench.sim, how, 10, 1);
        // It has no connection, as far as it knows.
        bench.radio(Downlink::Release);
        misbehave(&mut bench.sim, how, 10, 1);
        let mut log = Log::default();
        let sim = &mut bench.sim;
        sim.send(USER, PHONE, Message::Command(Command::Register), &mut log);
        for late in [
            Downlink::NoConnection,
            Downlink::Release,
            Downlink::Reject { wait: None },
        ] {
            sim.send(GNB, PHONE, Message::Downlink(late), &mut log);
        }
        sim.run_until(sim.now(), &mut log);
        let connects = log.sent.iter().filter_map(|(_, uplink)| match uplink {
            Uplink::Connect { attempt, .. } => Some(attempt.is_some()),
            _ => None,
        });
        assert_eq!(connects.collect::<Vec<_>>(), [true], "{how:?}");
        assert_eq!(log.reported, [], "{how:?}");
    }
}

#[test]
fn a_saved_phone_goes_on_misbehaving() {
    let mut bench = Bench::registered();
    misbehave(&mut bench.sim, Misbehavior::Malformed, 100, 0);
    let saved = serde_json::to_string(&bench.sim).unwrap();
    let mut restored: Sim<Phone> = serde_json::from_str(&saved).unwrap();
    let end = bench.sim.now().after(Duration::from_secs(2));
    let mut logs = [Log::default(), Log::default()];
    bench.sim.run_until(end, &mut logs[0]);
    restored.run_until(end, &mut logs[1]);
    assert_eq!(logs[0].sent.len(), 99);
    assert_eq!(logs[0].sent, logs[1].sent);
}
