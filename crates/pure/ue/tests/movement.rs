//! Tests of a phone that moves between two gNBs. The test plays the gNBs.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod moving;
mod online;

use std::time::Duration;

use rusty_core_codec::{
    nas::{
        self, AccessType, ConfigurationUpdateCommand, InitialMessage, Message as Nas,
        NetworkDeregistrationRequest, RefusedSlice, RegistrationAccept, RegistrationKind,
        SecurityModeCommand, SliceRefusal,
    },
    ngap::{ChainingCount, NasPdu, RrcEstablishmentCause},
    rrc::{HandoverCommand, arrival_code},
    session::SessionType,
    traffic::IpPacket,
};
use rusty_core_crypto::{
    NasAlgorithm, TargetCell,
    key::{KGnb, NextHop},
};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_radio::{Area, Mobility, Position};
use rusty_core_sim::Sim;
use rusty_core_ue::{Command, Config, Downlink, Event, Message, Phone, Timer, Uplink};

use rusty_core_types::{Qfi, Snssai};

use common::{
    Bench, Did, KEY_SET, PHONE, UPDATED, USER, accept, accept_update, challenge, command, update,
    updates,
};
use moving::{
    EAST, PRIVATE, WEST, accept_in, area, from_east, moving_config, two_area_config, two_areas,
    until_it_connects,
};
use online::id;

/// What the phone sent and measured.
#[derive(Default)]
struct Log {
    sent: Vec<(NodeId, Uplink)>,
    /// When it measured, how far in the east it was in meters, and its gNB.
    measured: Vec<(u128, i32, NodeId)>,
}

impl Observer<Phone> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Sent { to, message } if event.node == PHONE => {
                if let Message::Uplink(uplink) = message.with_keys() {
                    self.sent.push((to, uplink.clone()));
                }
            }
            EventKind::Reported(Event::Measured { position, gnb, .. }) => {
                let at = event.time.since(Time::ZERO).as_millis();
                self.measured.push((at, position.x / 100, *gnb));
            }
            _ => {}
        }
    }
}

/// A phone that goes from one gNB to the other, which is 1000 m, in 100 s, and back. It
/// measures every ten seconds.
fn moving() -> Sim<Phone> {
    let mut sim = Sim::new(1);
    let phone = Phone::new(moving_config()).unwrap();
    sim.insert(PHONE, phone, Time::ZERO).unwrap();
    sim
}

/// What a gNB says to a phone that comes with its first key.
fn to_cell(identity: u16) -> HandoverCommand {
    HandoverCommand {
        identity,
        chaining_count: ChainingCount::default(),
        has_new_key: false,
    }
}

/// The phone comes to the gNB in the east with its first key.
fn arrive(identity: u16) -> Uplink {
    let k_gnb = KGnb::derive(&challenge(1).1.k_amf, 0);
    arrive_with(identity, &k_gnb.for_target(cell(EAST)))
}

fn arrive_with(identity: u16, key: &KGnb) -> Uplink {
    Uplink::Arrive {
        identity,
        code: *arrival_code(key).as_bytes(),
        stays: false,
    }
}

/// What the keys for a gNB depend on.
fn cell(gnb: NodeId) -> TargetCell {
    TargetCell::new(if gnb == EAST { 3 } else { 1 }, 632_628).unwrap()
}

/// The only connection that the phone made, with the update of its registration.
#[track_caller]
fn assert_updates(bench: &mut Bench, did: &[Did], sessions: &[u8]) {
    let connections = did.iter().filter_map(|did| match did {
        Did::Connected(RrcEstablishmentCause::MoSignalling, _, octets) => Some(octets),
        _ => None,
    });
    let [octets] = connections.collect::<Vec<_>>()[..] else {
        panic!("not one connection: {did:?}");
    };
    let network = bench.network.as_mut().unwrap();
    let request = network.open_initial(octets).unwrap();
    assert_eq!(request, InitialMessage::Registration(update(sessions)));
}

/// TS 24.501 §5.5.1.3.2, case a.
#[test]
fn a_phone_that_comes_to_another_area_says_so() {
    let mut bench = two_areas(10);
    bench.radio(Downlink::Release);
    // It hears the gNB in the east better from the middle on.
    let (seconds, did) = until_it_connects(&mut bench);
    assert_eq!(seconds, 50);
    assert_updates(&mut bench, &did, &[]);
    let did = from_east(&mut bench, accept_in(2, accept_update()));
    assert_eq!(did[1..], [UPDATED]);

    // Now it is registered there, and says it again when it is back in the west.
    bench.send(EAST, Message::Downlink(Downlink::Release));
    let (seconds, did) = until_it_connects(&mut bench);
    assert!((100..=110).contains(&seconds), "{seconds}");
    assert_updates(&mut bench, &did, &[]);
}

/// TS 24.501 §5.5.1.3.2: only a phone that has nothing else to say names the periodic update. It
/// looks where it is before that, because its last measurement can be long ago.
#[test]
fn a_phone_that_has_moved_too_does_not_only_say_that_it_is_there() {
    let idle = |measure_every, update_every| {
        let mut bench = Bench::registering_with(two_area_config(measure_every)).secure();
        bench.protected(RegistrationAccept {
            periodic_update_timer: Some(nas::Timer::Seconds(update_every)),
            ..accept_in(1, accept())
        });
        bench.radio(Downlink::Release);
        bench
    };
    let kind = |bench: &mut Bench, did: &[Did]| {
        let Some(Did::Connected(_, _, octets)) =
            did.iter().find(|did| matches!(did, Did::Connected(..)))
        else {
            panic!("unexpected {did:?}");
        };
        let network = bench.network.as_mut().unwrap();
        match network.open_initial(octets).unwrap() {
            InitialMessage::Registration(request) => request.kind,
            other => panic!("unexpected {other:?}"),
        }
    };
    for measure_every in [10, 1000] {
        let mut bench = idle(measure_every, 40);
        let (seconds, did) = until_it_connects(&mut bench);
        assert_eq!(seconds, 40);
        assert_eq!(kind(&mut bench, &did), RegistrationKind::PeriodicUpdate);
        // It tries again 10 s later, but in the east.
        bench.wait(Duration::from_secs(5));
        bench.radio(Downlink::Reject { wait: None });
        let (_, did) = until_it_connects(&mut bench);
        assert_eq!(kind(&mut bench, &did), RegistrationKind::MobilityUpdate);
    }
    // It is in the east already.
    let mut bench = idle(1000, 60);
    let (seconds, did) = until_it_connects(&mut bench);
    assert_eq!(seconds, 60);
    assert_eq!(kind(&mut bench, &did), RegistrationKind::MobilityUpdate);
}

/// Its last measurement can be long ago. The network does not serve it there before the update.
#[test]
fn a_phone_in_another_area_updates_before_it_asks_for_a_service() {
    let mut bench = two_areas(1000);
    bench.radio(Downlink::Release);
    // It measures only every 1000 s.
    assert_eq!(bench.wait(Duration::from_secs(90)), []);
    let open = Command::OpenSession {
        session: id(1),
        session_type: SessionType::Ipv4,
        dnn: None,
    };
    let did = bench.send(USER, Message::Command(open));
    assert_updates(&mut bench, &did, &[]);
    let did = from_east(&mut bench, accept_in(2, accept_update()));
    assert_eq!(did[1], UPDATED);
    assert!(
        matches!(did[..], [_, _, Did::Said(Nas::UlNasTransport(_))]),
        "{did:?}"
    );
}

/// TS 24.501 §5.2.3.2.3 a, b and g: nor while it waits to try the update again, unless the network
/// calls it.
#[test]
fn a_phone_in_another_area_waits_for_the_update() {
    let mut bench = two_areas(10);
    bench.radio(Downlink::Release);
    until_it_connects(&mut bench);
    let fails = |bench: &mut Bench| {
        let did = bench.send(EAST, Message::Downlink(Downlink::Reject { wait: None }));
        let connects = |did: &Did| matches!(did, Did::Connected(..));
        assert!(!did.iter().any(connects), "{did:?}");
    };
    fails(&mut bench);
    let open = Command::OpenSession {
        session: id(1),
        session_type: SessionType::Ipv4,
        dnn: None,
    };
    assert_eq!(bench.send(USER, Message::Command(open)), []);

    let page = Downlink::Page(common::guti().s_tmsi());
    let did = bench.send(EAST, Message::Downlink(page));
    assert_updates(&mut bench, &did, &[]);
    // It has answered the call with that, also if it fails.
    fails(&mut bench);
    let (seconds, did) = until_it_connects(&mut bench);
    assert_eq!(seconds, 10);
    assert_updates(&mut bench, &did, &[]);
    let did = from_east(&mut bench, accept_in(2, accept_update()));
    let last = did.last();
    assert!(
        matches!(last, Some(Did::Said(Nas::UlNasTransport(_)))),
        "{did:?}"
    );
}

/// TS 24.501 §5.6.1.1: also if it comes back to its old area, whether it measures there or not, and
/// if the update fails there too.
#[test]
fn a_phone_that_comes_back_updates_before_it_asks_for_a_service() {
    let open = |number| {
        Message::Command(Command::OpenSession {
            session: id(number),
            session_type: SessionType::Ipv4,
            dnn: None,
        })
    };
    for measure_every in [10, 70] {
        let mut bench = two_areas(measure_every);
        bench.radio(Downlink::Release);
        until_it_connects(&mut bench);
        for _ in 0..4 {
            bench.send(EAST, Message::Downlink(Downlink::Reject { wait: None }));
            until_it_connects(&mut bench);
        }
        // From now on, it waits for twelve minutes, and wants something meanwhile.
        bench.send(EAST, Message::Downlink(Downlink::Reject { wait: None }));
        assert_eq!(bench.send(USER, open(1)), []);
        let (_, did) = until_it_connects(&mut bench);
        assert_updates(&mut bench, &did, &[]);
        let did = bench.radio(Downlink::Reject { wait: None });
        assert!(did.contains(&Did::Reported(Event::WillRetry {
            after: Duration::from_secs(10)
        })));
        assert_eq!(bench.send(USER, open(2)), []);
        // The network calls it (TS 24.501 §5.2.3.2.3 g), and that fails too.
        let did = bench.radio(Downlink::Page(common::guti().s_tmsi()));
        assert_updates(&mut bench, &did, &[]);
        bench.radio(Downlink::Reject { wait: None });
        let (seconds, did) = until_it_connects(&mut bench);
        assert_eq!(seconds, 10);
        assert_updates(&mut bench, &did, &[]);
        let did = bench.protected(accept_in(1, accept_update()));
        let requests = did.iter().filter(|did| matches!(did, Did::Said(_)));
        assert_eq!(requests.count(), 2, "{did:?}");
    }
}

/// TS 24.501 §5.5.1.3.2 i: the network may have a slice there that it refused in the other area.
#[test]
fn a_phone_asks_for_a_refused_slice_in_another_area() {
    let wanted = vec![Snssai::new(1, None), Snssai::new(3, None)];
    let config = Config {
        slices: wanted.clone(),
        ..two_area_config(10)
    };
    let mut bench = Bench::registering_with(config).secure();
    let refused = RefusedSlice {
        slice: wanted[1],
        reason: SliceRefusal::NotInArea,
    };
    bench.protected(RegistrationAccept {
        allowed_slices: Some(wanted[..1].to_vec()),
        refused_slices: vec![refused],
        ..accept_in(1, accept())
    });
    bench.radio(Downlink::Release);
    let (_, did) = until_it_connects(&mut bench);
    let Some(Did::Connected(_, _, octets)) = did.last() else {
        panic!("unexpected {did:?}");
    };
    let network = bench.network.as_mut().unwrap();
    network.open_initial(octets).unwrap();
    let did = from_east(&mut bench, accept_in(2, accept_update()));
    let Some(Did::Said(Nas::RegistrationRequest(request))) = did.last() else {
        panic!("unexpected {did:?}");
    };
    assert_eq!(request.requested_slices, Some(wanted));
}

/// Also after a handover, once the new gNB has answered.
#[test]
fn a_phone_that_is_handed_over_to_another_area_says_so() {
    let mut bench = two_areas(10);
    let command = Downlink::HandOver {
        to: EAST,
        command: to_cell(7),
        without: vec![],
    };
    assert_eq!(bench.radio(command).len(), 2);
    let arrived = Message::Downlink(Downlink::Arrived);
    assert_eq!(bench.send(EAST, arrived.clone()), [updates(&[])]);
    // The network has not answered yet, so it says so once more afterwards.
    assert_eq!(bench.send(EAST, arrived.clone()), []);
    let did = from_east(&mut bench, accept_in(2, accept_update()));
    assert_eq!(did, [UPDATED, updates(&[])]);
    let did = from_east(&mut bench, accept_in(2, accept_update()));
    assert_eq!(did, [UPDATED]);
    assert_eq!(bench.send(EAST, arrived), []);
}

/// The network can add an area without an update (TS 24.501 §5.4.4.3).
#[test]
fn a_phone_that_got_another_area_does_not_update_there() {
    let mut bench = two_areas(10);
    // A change that names no areas leaves them as they are.
    for tracking_areas in [Some(vec![area(1), area(2)]), None] {
        bench.protected(ConfigurationUpdateCommand {
            tracking_areas,
            ..ConfigurationUpdateCommand::default()
        });
    }
    bench.radio(Downlink::Release);
    let did = bench.wait(Duration::from_secs(90));
    assert!(
        did.iter().all(|did| matches!(did, Did::Reported(_))),
        "{did:?}"
    );
}

/// Then it cannot know where the network expects it.
#[test]
fn a_phone_without_a_list_of_areas_says_nothing() {
    let mut bench = Bench::registered_with(two_area_config(10));
    bench.radio(Downlink::Release);
    let did = bench.wait(Duration::from_secs(200));
    assert!(
        did.iter().all(|did| matches!(did, Did::Reported(_))),
        "{did:?}"
    );
}

/// A gNB says at the end that it heard the phone, if the phone waits for that.
fn run(sim: &mut Sim<Phone>, seconds: u64) -> Log {
    let mut log = Log::default();
    let end = sim.now().after(Duration::from_secs(seconds));
    sim.run_until(end, &mut log);
    if let Some((gnb, Uplink::Connect { attempt, .. })) = log.sent.last()
        && let Some(attempt) = *attempt
    {
        let heard = Message::Downlink(Downlink::Heard(attempt));
        sim.send(*gnb, PHONE, heard, &mut ());
        sim.run_until(end, &mut log);
    }
    log
}

fn tell(sim: &mut Sim<Phone>, command: Command) -> Log {
    sim.send(USER, PHONE, Message::Command(command), &mut ());
    run(sim, 0)
}

fn connected_to(log: &Log) -> Vec<NodeId> {
    let sent = log.sent.iter();
    sent.filter(|(_, uplink)| matches!(uplink, Uplink::Connect { .. }))
        .map(|(to, _)| *to)
        .collect()
}

/// The gNB of the only measurement.
fn measured(did: &[Did]) -> NodeId {
    match did {
        [Did::Reported(Event::Measured { gnb, .. })] => *gnb,
        _ => panic!("unexpected {did:?}"),
    }
}

#[test]
fn registers_with_the_gnb_that_it_hears_best() {
    let mut sim = moving();
    assert_eq!(run(&mut sim, 1).measured, []);

    let log = tell(&mut sim, Command::Register);
    // It only leaves now.
    assert_eq!(log.measured, [(1_000, 0, WEST)]);
    assert_eq!(connected_to(&log), [WEST]);

    // It keeps the gNB of its connection, whatever it hears, until it gives up after 15 s.
    let log = run(&mut sim, 98);
    let places: Vec<_> = log.measured.iter().map(|(_, x, _)| *x).collect();
    assert_eq!(places, [100, 200, 300, 400, 500, 600, 700, 800, 900]);
    assert_eq!(log.measured[0].2, WEST);
    assert_eq!(log.sent[0], (WEST, Uplink::Release));
    assert_eq!(connected_to(&log)[2..], [EAST]);
    assert_eq!(log.measured[8].2, EAST);
}

/// The last measurement can be long ago.
#[test]
fn chooses_the_gnb_again_when_it_connects() {
    let mut config = moving_config();
    let movement = config.movement.as_mut().unwrap();
    movement.measure_every = Duration::from_secs(3600);
    let mut sim = Sim::new(1);
    sim.insert(PHONE, Phone::new(config).unwrap(), Time::ZERO)
        .unwrap();
    let log = tell(&mut sim, Command::Register);
    assert_eq!(connected_to(&log), [WEST]);
    let log = run(&mut sim, 98);
    assert_eq!(log.measured, []);
    assert_eq!(connected_to(&log)[2..], [EAST]);
}

/// The old gNB still has to say that the connection has ended.
#[test]
fn keeps_the_gnb_until_it_has_ended_the_connection() {
    let mut bench = Bench::registered_with(moving_config());
    bench.wait(Duration::from_secs(75));
    let did = bench.protected(NetworkDeregistrationRequest {
        register_again: true,
        access: AccessType::ThreeGpp,
        cause: None,
        wait: None,
    });
    assert_eq!(did.len(), 2, "{did:?}");
    assert_eq!(measured(&bench.wait(Duration::from_secs(9))), WEST);
    let sim = &mut bench.sim;
    sim.send(WEST, PHONE, Message::Downlink(Downlink::Release), &mut ());
    assert_eq!(connected_to(&run(sim, 0)), [EAST]);
}

/// The gNB that has the request also sends the answer.
#[test]
fn keeps_the_gnb_that_it_asks_for_a_service() {
    let mut bench = Bench::registered_with(moving_config());
    bench.wait(Duration::from_secs(46));
    bench.radio(Downlink::Release);
    let open = Command::OpenSession {
        session: id(1),
        session_type: SessionType::Ipv4,
        dnn: None,
    };
    let did = bench.send(USER, Message::Command(open));
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    assert_eq!(measured(&bench.wait(Duration::from_secs(4))), WEST);
    assert_eq!(measured(&bench.wait(Duration::from_secs(10))), WEST);
    bench.radio(Downlink::Reject { wait: None });
    bench.send(USER, Message::Command(Command::CloseSession(id(1))));
    assert_eq!(measured(&bench.wait(Duration::from_secs(10))), EAST);
}

/// Only the old gNB had no room (TS 38.331 §5.3.3.6).
#[test]
fn asks_another_gnb_at_once_if_one_has_no_room() {
    let mut sim = moving();
    // It leaves with the first registration.
    tell(&mut sim, Command::Register);
    tell(&mut sim, Command::SwitchOff);
    run(&mut sim, 45);
    assert_eq!(connected_to(&tell(&mut sim, Command::Register)), [WEST]);
    let full = Message::Downlink(Downlink::Reject { wait: Some(16) });
    sim.send(WEST, PHONE, full, &mut ());
    assert_eq!(connected_to(&run(&mut sim, 5)), []);
    assert_eq!(connected_to(&run(&mut sim, 10)), [EAST]);
}

#[test]
fn drops_the_connection_of_the_old_gnb_before_it_uses_another() {
    let mut sim = moving();
    // It leaves with the first registration.
    tell(&mut sim, Command::Register);
    tell(&mut sim, Command::SwitchOff);
    run(&mut sim, 45);
    assert_eq!(connected_to(&tell(&mut sim, Command::Register)), [WEST]);
    run(&mut sim, 14);
    let log = tell(&mut sim, Command::Register);
    assert_eq!(log.sent[0], (WEST, Uplink::Release));
    assert_eq!(connected_to(&log), [EAST]);
    assert_eq!(log.sent.len(), 2);
}

/// What the first gNB sent may still be on its way when the phone comes back from another one.
#[test]
fn a_connection_has_a_number_at_each_gnb_where_it_dropped_one() {
    let mut sim = moving();
    let mut log = Log::default();
    for seconds in [0, 60, 160] {
        sim.run_until(Time::ZERO.after(Duration::from_secs(seconds)), &mut log);
        sim.send(USER, PHONE, Message::Command(Command::Register), &mut log);
    }
    sim.run_until(sim.now(), &mut log);

    let connections = log.sent.iter().filter_map(|(gnb, uplink)| match uplink {
        Uplink::Connect { attempt, .. } => Some((*gnb, attempt.is_some())),
        _ => None,
    });
    let mut connections: Vec<_> = connections.collect();
    connections.dedup_by_key(|(gnb, _)| *gnb);
    assert_eq!(connections, [(WEST, false), (EAST, false), (WEST, true)]);
}

/// The phone waits for the end of the connection with which it says that it leaves, and that of an earlier one can come
/// first.
#[test]
fn an_older_end_does_not_end_the_connection_to_leave() {
    for older in [Downlink::Release, Downlink::Reject { wait: None }] {
        let mut bench = Bench::registered_with(moving_config());
        bench.radio(Downlink::Release);
        let sim = &mut bench.sim;
        // It drops this connection for the other one, which the gNB has not heard yet when the end arrives.
        let open = Command::OpenSession {
            session: id(1),
            session_type: SessionType::Ipv4,
            dnn: None,
        };
        sim.send(USER, PHONE, Message::Command(open), &mut ());
        sim.send(USER, PHONE, Message::Command(Command::SwitchOff), &mut ());
        sim.send(WEST, PHONE, Message::Downlink(older), &mut ());
        let left = run(sim, 0);
        // So the end of the other one is still to come too, and must not end this one.
        let back = tell(sim, Command::Register);
        for log in [left, back] {
            let last = log.sent.last();
            let is_numbered = matches!(
                last,
                Some((
                    WEST,
                    Uplink::Connect {
                        attempt: Some(_),
                        ..
                    }
                ))
            );
            assert!(is_numbered, "{last:?}");
        }
    }
}

/// The phone may have sent something when the gNB had already ended its connection.
#[test]
fn a_late_answer_does_not_end_a_new_connection() {
    for command in [Command::Register, Command::SwitchOff] {
        let mut bench = Bench::registered_with(moving_config());
        bench.radio(Downlink::Release);
        let registers = matches!(command, Command::Register);
        bench.tell(command);
        assert_eq!(bench.radio(Downlink::NoConnection), []);
        // It still waits for this.
        let failed = bench.radio(Downlink::Release);
        assert_eq!(!failed.is_empty(), registers, "{failed:?}");
        if !registers {
            assert_eq!(bench.wait(Duration::from_secs(20)), []);
        }
    }
}

#[test]
fn a_phone_that_is_switched_off_measures_nothing() {
    let mut sim = moving();
    tell(&mut sim, Command::Register);
    assert_eq!(run(&mut sim, 20).measured.len(), 2);
    tell(&mut sim, Command::SwitchOff);
    assert_eq!(run(&mut sim, 60).measured, []);

    // Told twice at once, it does not measure twice as often.
    tell(&mut sim, Command::Register);
    tell(&mut sim, Command::Register);
    assert_eq!(run(&mut sim, 60).measured.len(), 6);
}

#[test]
fn a_saved_phone_goes_on_in_the_same_way() {
    let mut sim = moving();
    tell(&mut sim, Command::Register);
    run(&mut sim, 42);
    let saved = serde_json::to_string(&sim).unwrap();
    let mut other: Sim<Phone> = serde_json::from_str(&saved).unwrap();
    let (log, copy) = (run(&mut sim, 300), run(&mut other, 300));
    assert_eq!(log.measured.len(), 30);
    assert_eq!(log.measured, copy.measured);
    assert_eq!(log.sent, copy.sent);
}

/// Event A3 of TS 38.331 §5.5.4.4.
#[test]
fn tells_its_gnb_when_another_one_is_better_and_goes_when_told() {
    let mut bench = Bench::registered_with(moving_config());
    let sim = &mut bench.sim;
    // Near its gNB, there is nothing to say.
    assert_eq!(run(sim, 40).sent, []);
    // It says so again and again, and never names the cell that it may not use.
    let reports = run(sim, 50).sent;
    assert!((2..=4).contains(&reports.len()), "{reports:?}");
    let better = (WEST, Uplink::HearsBetter(EAST));
    assert!(reports.iter().all(|sent| *sent == better), "{reports:?}");

    let to = EAST;
    let command = Downlink::HandOver {
        to,
        command: to_cell(7),
        without: vec![],
    };
    sim.send(WEST, PHONE, Message::Downlink(command), &mut ());
    assert_eq!(run(sim, 0).sent, [(EAST, arrive(7))]);
    sim.send(EAST, PHONE, Message::Downlink(Downlink::Arrived), &mut ());
    let log = run(sim, 10);
    assert_eq!(log.sent, []);
    assert_eq!(log.measured[0].2, EAST);
}

/// The command was on its way when the phone left. It still has a connection, which moves with it.
#[test]
fn a_phone_that_left_ends_its_connection_with_the_new_gnb() {
    let release = || Message::Downlink(Downlink::Release);
    // With the new gNB, or if that one says nothing, or if it ends the connection first.
    for (arrives, is_released) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut bench = Bench::registered_with(moving_config());
        let sim = &mut bench.sim;
        tell(sim, Command::SwitchOff);
        let command = Downlink::HandOver {
            to: EAST,
            command: to_cell(7),
            without: vec![],
        };
        sim.send(WEST, PHONE, Message::Downlink(command), &mut ());
        assert_eq!(run(sim, 0).sent, [(EAST, arrive(7))]);
        // The old one has nothing to say about it any more. The new one answers a packet that came
        // before the phone.
        sim.send(WEST, PHONE, release(), &mut ());
        let too_early = Message::Downlink(Downlink::NoConnection);
        sim.send(EAST, PHONE, too_early, &mut ());
        if arrives {
            sim.send(EAST, PHONE, Message::Downlink(Downlink::Arrived), &mut ());
        }
        if is_released {
            sim.send(EAST, PHONE, release(), &mut ());
        }
        let expected = [(EAST, Uplink::Release)];
        assert_eq!(run(sim, 20).sent, expected[usize::from(is_released)..]);
    }
}

/// TS 24.501 §5.6.1.1, case e: the new gNB did not take the session, so the phone asks for it.
#[test]
fn asks_for_a_session_that_did_not_move_with_it() {
    for without in [vec![], vec![id(1)]] {
        let mut bench = Bench::registered_with(moving_config());
        bench.open(1, 1, online::accept());
        let sim = &mut bench.sim;
        let command = Downlink::HandOver {
            to: EAST,
            command: to_cell(7),
            without: without.clone(),
        };
        sim.send(WEST, PHONE, Message::Downlink(command), &mut ());
        sim.send(EAST, PHONE, Message::Downlink(Downlink::Arrived), &mut ());
        run(sim, 0);
        let ping = Command::Ping {
            session: id(1),
            to: online::HOST,
        };
        let sent = tell(sim, ping).sent;
        let is_right = match &sent[..] {
            [(EAST, Uplink::Data { .. })] => without.is_empty(),
            [(EAST, Uplink::Nas(_))] => !without.is_empty(),
            _ => false,
        };
        assert!(is_right, "{sent:?}");
    }
}

/// The core accepts a request of the phone, but brings no user plane. That says nothing about a gNB to
/// which the phone went in the meantime, nor about the first one, because it was leaving.
#[test]
fn asks_again_at_once_after_a_handover() {
    let ping = Command::Ping {
        session: id(1),
        to: online::HOST,
    };
    let asks = |bench: &mut Bench| {
        let sent = tell(&mut bench.sim, ping.clone()).sent;
        assert!(sent.len() < 2, "{sent:?}");
        matches!(sent[..], [(_, Uplink::Nas(_))])
    };
    let accept = |bench: &mut Bench, gnb| {
        let accept = Nas::from(nas::ServiceAccept {
            sessions: None,
            not_reactivated: None,
        });
        let octets = bench.network.as_mut().unwrap().protect(&accept).unwrap();
        bench.send(gnb, Message::Downlink(Downlink::Nas(NasPdu(octets))))
    };
    for moves_first in [true, false] {
        let mut bench = Bench::registered_with(moving_config());
        bench.open(1, 1, online::accept());
        bench.radio(Downlink::SessionReleased { session: id(1) });
        assert!(asks(&mut bench));
        let gnb = if moves_first {
            hand_over(&mut bench, [WEST, EAST], 0, false);
            accept(&mut bench, EAST);
            EAST
        } else {
            accept(&mut bench, WEST);
            assert!(!asks(&mut bench));
            hand_over(&mut bench, [WEST, EAST], 0, false);
            hand_over(&mut bench, [EAST, WEST], 0, false);
            WEST
        };
        assert!(asks(&mut bench), "{moves_first}");
        // Now the phone stays, so it waits.
        accept(&mut bench, gnb);
        assert!(!asks(&mut bench));
    }
}

/// Its last measurement is long ago, so it has not noticed yet that it is at another gNB.
#[test]
fn asks_another_gnb_at_once_without_a_connection() {
    for (seconds, expected) in [(20, vec![]), (45, vec![EAST])] {
        let mut config = moving_config();
        config.movement.as_mut().unwrap().measure_every = Duration::from_secs(70);
        let mut bench = Bench::registered_with(config);
        bench.open(1, 1, online::accept());
        run(&mut bench.sim, seconds);
        bench.radio(Downlink::SessionReleased { session: id(1) });
        let ping = || Command::Ping {
            session: id(1),
            to: online::HOST,
        };
        assert_eq!(tell(&mut bench.sim, ping()).sent.len(), 1);
        bench.protected(nas::ServiceAccept {
            sessions: None,
            not_reactivated: None,
        });
        bench.radio(Downlink::Release);
        run(&mut bench.sim, 9);
        assert_eq!(bench.phone().gnb(), WEST);
        assert_eq!(connected_to(&tell(&mut bench.sim, ping())), expected);
    }
}

/// The old gNB is gone, so what the radio had not sent there goes to the new one.
#[test]
fn takes_along_what_was_not_sent() {
    let data = |session| Uplink::Data {
        session: id(session),
        flow: Qfi::new(1).unwrap(),
        packet: IpPacket {
            octets: vec![1],
            stands_for: None,
            departure: None,
        },
    };
    let nas = Uplink::Nas(NasPdu(vec![2]));
    let mut bench = Bench::registered_with(moving_config());
    bench.open(1, 1, online::accept());
    let sim = &mut bench.sim;
    let give_back = |sim: &mut Sim<Phone>, uplink: &Uplink| {
        sim.send(WEST, PHONE, Message::NotSent(uplink.clone()), &mut ());
        run(sim, 0).sent
    };
    // Without another gNB, nobody takes it.
    assert_eq!(give_back(sim, &nas), []);
    let command = Downlink::HandOver {
        to: EAST,
        command: to_cell(7),
        without: vec![],
    };
    sim.send(WEST, PHONE, Message::Downlink(command), &mut ());
    run(sim, 0);
    for uplink in [nas.clone(), data(1)] {
        assert_eq!(give_back(sim, &uplink), [(EAST, uplink)]);
    }
    // There is no second session, and the new gNB hears for itself.
    for uplink in [data(2), Uplink::HearsBetter(EAST)] {
        assert_eq!(give_back(sim, &uplink), []);
    }
    sim.send(EAST, PHONE, Message::Downlink(Downlink::Release), &mut ());
    run(sim, 0);
    assert_eq!(give_back(sim, &nas), []);
}

/// T304 (TS 38.331 §5.3.5.8.3).
#[test]
fn gives_up_a_new_gnb_that_does_not_answer() {
    let to = EAST;
    let command = Message::Downlink(Downlink::HandOver {
        to,
        command: to_cell(7),
        without: vec![],
    });
    let mut bench = Bench::registered_with(moving_config());
    let sim = &mut bench.sim;
    sim.send(WEST, PHONE, command.clone(), &mut ());
    let log = run(sim, 2);
    let sent = [(EAST, arrive(7)), (EAST, Uplink::Release)];
    assert_eq!(log.sent[..2], sent);
    let listens = |(_, uplink): &(NodeId, Uplink)| matches!(uplink, Uplink::Listen(_));
    assert!(log.sent[2..].iter().all(listens), "{:?}", log.sent);

    let mut bench = Bench::registered_with(moving_config());
    let sim = &mut bench.sim;
    sim.send(WEST, PHONE, command, &mut ());
    run(sim, 0);
    sim.send(EAST, PHONE, Message::Downlink(Downlink::Arrived), &mut ());
    assert_eq!(run(sim, 5).sent, []);
}

/// A packet can overtake the phone on its way to the new gNB, which does not know it then.
#[test]
fn a_phone_that_arrives_waits_for_the_answer_to_that() {
    let to = EAST;
    let command = Downlink::HandOver {
        to,
        command: to_cell(7),
        without: vec![],
    };
    let mut bench = Bench::registered_with(moving_config());
    let sim = &mut bench.sim;
    sim.send(WEST, PHONE, Message::Downlink(command), &mut ());
    run(sim, 0);
    let unknown = Message::Downlink(Downlink::NoConnection);
    sim.send(EAST, PHONE, unknown.clone(), &mut ());
    assert_eq!(run(sim, 0).sent, []);
    sim.send(EAST, PHONE, Message::Downlink(Downlink::Arrived), &mut ());
    assert_eq!(run(sim, 5).sent, []);
    // Now it means the phone.
    sim.send(EAST, PHONE, unknown, &mut ());
    let sent = run(sim, 0).sent;
    assert!(matches!(sent[..], [(EAST, Uplink::Listen(_))]), "{sent:?}");
}

/// Only its new gNB still talks to it.
#[test]
fn listens_to_its_new_gnb_after_a_handover() {
    let mut bench = Bench::registered_with(moving_config());
    let sim = &mut bench.sim;
    let to = Downlink::HandOver {
        to: EAST,
        command: to_cell(7),
        without: vec![],
    };
    sim.send(WEST, PHONE, Message::Downlink(to.clone()), &mut ());
    assert_eq!(run(sim, 0).sent, [(EAST, arrive(7))]);
    // The old gNB is not its gNB any more.
    sim.send(WEST, PHONE, Message::Downlink(to), &mut ());
    assert_eq!(run(sim, 0).sent, []);

    // It has no connection, so nobody can hand it over.
    sim.send(EAST, PHONE, Message::Downlink(Downlink::Release), &mut ());
    run(sim, 0);
    let to = Downlink::HandOver {
        to: WEST,
        command: to_cell(8),
        without: vec![],
    };
    sim.send(EAST, PHONE, Message::Downlink(to), &mut ());
    let sent = run(sim, 0).sent;
    assert!(!sent.contains(&(WEST, arrive(8))), "{sent:?}");
}

/// The gNB of the phone sends it to another one. Returns what it says there.
fn hand_over(bench: &mut Bench, [from, to]: [NodeId; 2], count: u8, has_new_key: bool) -> Uplink {
    let command = HandoverCommand {
        identity: 7,
        chaining_count: count.try_into().unwrap(),
        has_new_key,
    };
    let command = Downlink::HandOver {
        to,
        command,
        without: vec![],
    };
    let sim = &mut bench.sim;
    sim.send(from, PHONE, Message::Downlink(command), &mut ());
    let mut sent = run(sim, 0).sent;
    sim.send(to, PHONE, Message::Downlink(Downlink::Arrived), &mut ());
    run(sim, 0);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let (receiver, uplink) = sent.remove(0);
    assert_eq!(receiver, to);
    let saved = serde_json::to_string(sim).unwrap();
    *sim = serde_json::from_str(&saved).unwrap();
    uplink
}

/// The key that the last message of the phone started.
fn first_key(bench: &Bench, number: u64) -> KGnb {
    let count = bench.network.as_ref().unwrap().last_received().unwrap();
    KGnb::derive(&challenge(number).1.k_amf, count.into())
}

/// TS 33.501 §6.9.2.3.4.
#[test]
fn the_key_of_each_gnb_follows_from_the_count() {
    let mut bench = Bench::registered_with(moving_config());
    let k_amf = challenge(1).1.k_amf;
    let first = KGnb::derive(&k_amf, 0);
    let (away, back) = ([WEST, EAST], [EAST, WEST]);

    // The same count: it comes from the present key.
    let key = first.for_target(cell(EAST));
    assert_eq!(hand_over(&mut bench, away, 0, false), arrive_with(7, &key));
    let key = key.for_target(cell(WEST));
    assert_eq!(hand_over(&mut bench, back, 0, false), arrive_with(7, &key));

    // Another one: it comes from a next hop. The first of those depends on the first key.
    let mut hop = NextHop::first(&k_amf, &first).next(&k_amf);
    let key = hop.for_target(cell(EAST));
    assert_eq!(hand_over(&mut bench, away, 2, false), arrive_with(7, &key));
    let key = key.for_target(cell(WEST));
    assert_eq!(hand_over(&mut bench, back, 2, false), arrive_with(7, &key));
    hop = hop.next(&k_amf);
    let key = hop.for_target(cell(EAST));
    assert_eq!(hand_over(&mut bench, away, 3, false), arrive_with(7, &key));
    // After 7 comes 0.
    for _ in 3..9 {
        hop = hop.next(&k_amf);
    }
    let key = hop.for_target(cell(WEST));
    assert_eq!(hand_over(&mut bench, back, 1, false), arrive_with(7, &key));
}

/// TS 33.501 §6.8.1.2.2: its first message says from which count.
#[test]
fn each_connection_starts_with_a_key_of_its_own() {
    let mut bench = Bench::registered_with(moving_config());
    hand_over(&mut bench, [WEST, EAST], 2, false);
    bench.send(EAST, Message::Downlink(Downlink::Release));

    // A request for a service.
    let open = Command::OpenSession {
        session: id(1),
        session_type: SessionType::Ipv4,
        dnn: None,
    };
    let did = bench.send(USER, Message::Command(open));
    let [Did::Connected(_, _, octets)] = &did[..] else {
        panic!("unexpected {did:?}");
    };
    let network = bench.network.as_mut().unwrap();
    network.open_initial(octets).unwrap();
    let key = first_key(&bench, 1).for_target(cell(EAST));
    bench.protected(nas::ServiceAccept::default());
    assert_eq!(
        hand_over(&mut bench, [WEST, EAST], 0, false),
        arrive_with(7, &key)
    );

    // Another registration.
    bench.send(USER, Message::Command(Command::SwitchOff));
    bench.send(EAST, Message::Downlink(Downlink::Release));
    let did = bench.register();
    let Some(Did::Connected(_, _, octets)) = did.last() else {
        panic!("unexpected {did:?}");
    };
    let network = bench.network.as_mut().unwrap();
    network.open_initial(octets).unwrap();
    let key = first_key(&bench, 1).for_target(cell(EAST));
    bench.protected(accept());
    assert_eq!(
        hand_over(&mut bench, [WEST, EAST], 0, false),
        arrive_with(7, &key)
    );
}

/// The same for an update of the registration.
#[test]
fn an_update_starts_with_a_key_of_its_own() {
    let mut bench = two_areas(10);
    bench.radio(Downlink::Release);
    let (_, did) = until_it_connects(&mut bench);
    assert_updates(&mut bench, &did, &[]);
    let key = first_key(&bench, 1).for_target(cell(WEST));
    from_east(&mut bench, accept_in(2, accept_update()));
    // The phone is in another area again, and says so at once.
    let command = HandoverCommand {
        identity: 7,
        chaining_count: ChainingCount::default(),
        has_new_key: false,
    };
    let command = Downlink::HandOver {
        to: WEST,
        command,
        without: vec![],
    };
    bench
        .sim
        .send(EAST, PHONE, Message::Downlink(command), &mut ());
    let sent = run(&mut bench.sim, 0).sent;
    assert_eq!(sent, [(WEST, arrive_with(7, &key))]);
}

/// The network authenticates the phone again.
fn give_new_keys(bench: &mut Bench) {
    let (mut request, expected) = challenge(2);
    let key_set = nas::KeySet::native(KEY_SET + 1).unwrap();
    request.key_set = key_set;
    bench.protected(request);
    bench.network = Some(expected.security(NasAlgorithm::Aes));
    bench.protected(SecurityModeCommand {
        key_set,
        ..command(NasAlgorithm::Aes)
    });
}

/// TS 33.501 §6.9.2.3.4 and §6.9.4.4: the gNB goes on with the old ones until it says otherwise.
#[test]
fn new_keys_count_once_the_gnb_says_so() {
    let (away, back) = ([WEST, EAST], [EAST, WEST]);
    let (old, new) = (challenge(1).1.k_amf, challenge(2).1.k_amf);
    let (first, second) = (KGnb::derive(&old, 0), KGnb::derive(&new, 0));

    let mut bench = Bench::registered_with(moving_config());
    give_new_keys(&mut bench);
    let hop = NextHop::first(&old, &first).next(&old);
    let key = hop.for_target(cell(EAST));
    assert_eq!(hand_over(&mut bench, away, 2, false), arrive_with(7, &key));
    let key = second.for_target(cell(WEST));
    assert_eq!(hand_over(&mut bench, back, 0, true), arrive_with(7, &key));
    let hop = NextHop::first(&new, &second).next(&new);
    let key = hop.for_target(cell(EAST));
    assert_eq!(hand_over(&mut bench, away, 2, false), arrive_with(7, &key));

    // The phone has moved before, and the gNB says it without another handover.
    let mut bench = Bench::registered_with(moving_config());
    hand_over(&mut bench, away, 2, false);
    hand_over(&mut bench, back, 2, false);
    give_new_keys(&mut bench);
    let new_key = Downlink::NewKey(ChainingCount::default());
    assert_eq!(bench.radio(new_key), []);
    let key = second.for_target(cell(WEST)).for_target(cell(EAST));
    assert_eq!(hand_over(&mut bench, away, 0, false), arrive_with(7, &key));
}

/// Then the gNB gets its first key only afterwards.
#[test]
fn new_keys_count_at_once_before_the_network_accepts() {
    let mut bench = Bench::registered_with(moving_config());
    bench.radio(Downlink::Release);
    let open = Command::OpenSession {
        session: id(1),
        session_type: SessionType::Ipv4,
        dnn: None,
    };
    let did = bench.send(USER, Message::Command(open));
    let [Did::Connected(_, _, octets)] = &did[..] else {
        panic!("unexpected {did:?}");
    };
    let network = bench.network.as_mut().unwrap();
    network.open_initial(octets).unwrap();
    give_new_keys(&mut bench);
    bench.protected(nas::ServiceAccept::default());
    let key = KGnb::derive(&challenge(2).1.k_amf, 0).for_target(cell(EAST));
    assert_eq!(
        hand_over(&mut bench, [WEST, EAST], 0, false),
        arrive_with(7, &key)
    );
}

/// The network did not get the answer, so the next one counts.
#[test]
fn a_repeated_command_changes_the_first_key() {
    let mut bench = Bench::registering_with(moving_config()).secure();
    bench.protected(command(NasAlgorithm::Aes));
    let key = first_key(&bench, 1).for_target(cell(EAST));
    bench.protected(accept());
    let said = hand_over(&mut bench, [WEST, EAST], 0, false);
    assert_eq!(said, arrive_with(7, &key));
    assert_ne!(said, arrive(7));
}

#[test]
fn a_phone_that_can_have_no_key_stays() {
    let unexpected = [Did::Reported(Event::Unexpected { from: WEST })];
    let new_key = Downlink::NewKey(ChainingCount::default());
    // It may not go there.
    let mut bench = Bench::registered_with(moving_config());
    let elsewhere = Downlink::HandOver {
        to: PRIVATE,
        command: to_cell(7),
        without: vec![],
    };
    assert_eq!(bench.radio(elsewhere), unexpected);
    // It has no connection.
    bench.radio(Downlink::Release);
    assert_eq!(bench.radio(new_key.clone()), unexpected);
    // It does not move.
    let mut bench = Bench::registered();
    assert_eq!(bench.radio(new_key.clone()), unexpected);
    // It has not proved who it is.
    let mut bench = Bench::registering_with(moving_config());
    assert_eq!(bench.radio(new_key), unexpected);
}

fn go(x: i32) -> Message {
    let place = Position { x: x * 100, y: 0 };
    let mobility = Mobility::To {
        area: Area {
            from: place,
            to: place,
        },
        speed: 100_000,
    };
    Message::Command(Command::Move { mobility, key: 1 })
}

fn leaves(from: i32, to: i32) -> Did {
    let place = |x| Position { x: x * 100, y: 0 };
    let (from, to) = (place(from), place(to));
    Did::Reported(Event::Moves { from, to })
}

/// Its next measurement says what it hears there.
#[test]
fn a_phone_goes_where_it_is_told() {
    let mut bench = Bench::registered_with(moving_config());
    assert_eq!(bench.send(USER, go(900)), [leaves(0, 900)]);
    bench.radio(Downlink::Release);
    bench.wait(Duration::from_secs(20));
    assert_eq!(bench.phone().gnb(), EAST);
    // It stays there.
    assert_eq!(bench.send(USER, go(0)), [leaves(900, 0)]);
}

/// Somebody carries it, whether it is on or not.
#[test]
fn a_phone_that_is_off_moves_too() {
    let mut bench = Bench::with(moving_config());
    // It has not been on, so it is still where its way begins.
    bench.wait(Duration::from_secs(5));
    assert_eq!(bench.send(USER, go(1000)), [leaves(0, 1000)]);
    bench.wait(Duration::from_secs(5));
    assert_eq!(bench.send(USER, go(0)), [leaves(500, 0)]);
    assert_eq!(bench.send(USER, go(1000)), [leaves(500, 1000)]);
    bench.wait(Duration::from_secs(60));
    bench.register();
    assert_eq!(bench.phone().gnb(), EAST);

    for command in [Command::SwitchOff, Command::Vanish { keeps_keys: true }] {
        let mut bench = Bench::registered_with(moving_config());
        bench.send(USER, Message::Command(command));
        assert_eq!(bench.send(USER, go(1000)), [leaves(0, 1000)]);
        bench.wait(Duration::from_secs(60));
        bench.register();
        assert_eq!(bench.phone().gnb(), EAST);
    }
}

#[test]
fn a_phone_without_a_place_cannot_move() {
    let mut bench = Bench::registered();
    assert_eq!(bench.send(USER, go(9)), [Did::Reported(Event::NotMoved)]);
}
