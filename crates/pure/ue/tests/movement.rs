//! Tests of a phone that moves between two gNBs. The test plays the gNBs.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod online;

use std::sync::Arc;
use std::time::Duration;

use rusty_core_codec::{
    nas::{AccessType, NetworkDeregistrationRequest},
    session::SessionType,
};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_radio::{A3Event, Cell, Environment, Level, Mobility, Position, RadioMap, Route};
use rusty_core_sim::Sim;
use rusty_core_ue::{
    Cells, Command, Config, Downlink, Event, Message, Movement, Phone, Timer, Uplink,
};

use common::{Bench, Did, GNB, PHONE, USER, config};
use online::id;

const WEST: NodeId = GNB;
const EAST: NodeId = NodeId::new(1, 2);
/// It has a cell on the way, but the phone may not use it.
const PRIVATE: NodeId = NodeId::new(1, 3);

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

fn moving_config() -> Config {
    let place = |x: i32| Position { x: x * 100, y: 0 };
    let cell = |id, x| Cell {
        id,
        position: place(x),
        height: 25,
        arfcn: 632_628,
        power: 46,
        resource_blocks: 106,
        subcarrier_spacing: 30,
    };
    let cells = vec![cell(1, 0), cell(2, 500), cell(3, 1000)];
    let mobility = Mobility::Path {
        places: vec![place(0), place(1000)],
        speed: 10_000,
    };
    let movement = Movement {
        route: Route::new(mobility, 1, Time::ZERO),
        cells: Arc::new(Cells {
            map: RadioMap::new(1, Environment::UrbanMacro, cells).unwrap(),
            gnbs: vec![Some(WEST), None, Some(EAST)],
        }),
        measure_every: Duration::from_secs(10),
        handover: A3Event {
            offset: Level::from_hundredths(300),
            hysteresis: 100,
            time_to_trigger: Duration::from_secs(10),
        },
    };
    Config {
        gnb: PRIVATE,
        movement: Some(movement),
        ..config()
    }
}

fn run(sim: &mut Sim<Phone>, seconds: u64) -> Log {
    let mut log = Log::default();
    let end = sim.now().after(Duration::from_secs(seconds));
    sim.run_until(end, &mut log);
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
    });
    assert_eq!(did.len(), 2, "{did:?}");
    assert_eq!(measured(&bench.wait(Duration::from_secs(10))), WEST);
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
    let did = bench.tell(Command::OpenSession {
        session: id(1),
        session_type: SessionType::Ipv4,
        dnn: None,
    });
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    assert_eq!(measured(&bench.wait(Duration::from_secs(4))), WEST);
    assert_eq!(measured(&bench.wait(Duration::from_secs(10))), WEST);
    bench.radio(Downlink::Reject);
    assert_eq!(measured(&bench.wait(Duration::from_secs(10))), EAST);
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
        identity: 7,
        without: vec![],
    };
    sim.send(WEST, PHONE, Message::Downlink(command), &mut ());
    assert_eq!(run(sim, 0).sent, [(EAST, Uplink::Arrive(7))]);
    sim.send(EAST, PHONE, Message::Downlink(Downlink::Arrived), &mut ());
    let log = run(sim, 10);
    assert_eq!(log.sent, []);
    assert_eq!(log.measured[0].2, EAST);
}

/// TS 24.501 §5.6.1.1, case d: the new gNB did not take the session, so the phone asks for it.
#[test]
fn asks_for_a_session_that_did_not_move_with_it() {
    for without in [vec![], vec![id(1)]] {
        let mut bench = Bench::registered_with(moving_config());
        bench.open(1, 1, online::accept());
        let sim = &mut bench.sim;
        let command = Downlink::HandOver {
            to: EAST,
            identity: 7,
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

/// T304 (TS 38.331 §5.3.5.8.3).
#[test]
fn gives_up_a_new_gnb_that_does_not_answer() {
    let to = EAST;
    let command = Message::Downlink(Downlink::HandOver {
        to,
        identity: 7,
        without: vec![],
    });
    let mut bench = Bench::registered_with(moving_config());
    let sim = &mut bench.sim;
    sim.send(WEST, PHONE, command.clone(), &mut ());
    let log = run(sim, 2);
    let sent = [(EAST, Uplink::Arrive(7)), (EAST, Uplink::Release)];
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
        identity: 7,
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
        identity: 7,
        without: vec![],
    };
    sim.send(WEST, PHONE, Message::Downlink(to.clone()), &mut ());
    assert_eq!(run(sim, 0).sent, [(EAST, Uplink::Arrive(7))]);
    // The old gNB is not its gNB any more.
    sim.send(WEST, PHONE, Message::Downlink(to), &mut ());
    assert_eq!(run(sim, 0).sent, []);

    // It has no connection, so nobody can hand it over.
    sim.send(EAST, PHONE, Message::Downlink(Downlink::Release), &mut ());
    run(sim, 0);
    let to = Downlink::HandOver {
        to: WEST,
        identity: 8,
        without: vec![],
    };
    sim.send(EAST, PHONE, Message::Downlink(to), &mut ());
    let sent = run(sim, 0).sent;
    assert!(!sent.contains(&(WEST, Uplink::Arrive(8))), "{sent:?}");
}
