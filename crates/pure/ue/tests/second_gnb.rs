//! Tests of a phone that uses a second gNB. The test plays the gNBs.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
#[expect(dead_code, reason = "the tests of phones that move use the rest")]
mod moving;
mod online;

use std::sync::Arc;
use std::time::Duration;

use rusty_core_codec::{
    icmp::Echo,
    nas::sm::{ReleaseCommand, SmCause},
    ngap::ChainingCount,
    rrc::{HandoverCommand, InactiveRnti, SecondGnbCommand, arrival_code},
    stream::{First, Size, Stream},
    traffic::IpPacket,
};
use rusty_core_crypto::{TargetCell, key::KGnb};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_radio::{Level, SecondCellEvents};
use rusty_core_types::{PduSessionId, Qfi, Random, collections::BTreeSet};
use rusty_core_ue::{
    App, Command, Config, Downlink, Event, Message, Misbehavior, Phone, Timer, Traffic, Uplink,
};

use common::{Bench, PHONE, USER, challenge};
use moving::{EAST, PRIVATE, WEST, moving_config};
use online::{HOST, accept, id};

/// Some gNB that the phone has left.
const BEFORE: NodeId = NodeId::new(1, 9);

/// What the phone sent, and what it reported.
#[derive(Default, Debug, PartialEq)]
struct Log(Vec<(NodeId, Uplink)>, Vec<Event>);

impl Observer<Phone> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Sent { to, message } if event.node == PHONE => {
                if let Message::Uplink(uplink) = message.with_keys() {
                    self.0.push((to, uplink.clone()));
                }
            }
            EventKind::Reported(Event::Measured { .. }) => {}
            EventKind::Reported(event) => self.1.push(event.clone()),
            _ => {}
        }
    }
}

/// A gNB says this, or nobody anything. Then some time passes.
fn hear(bench: &mut Bench, said: Option<(NodeId, Downlink)>, millis: u64) -> Log {
    let mut log = Log::default();
    if let Some((from, downlink)) = said {
        let message = Message::Downlink(downlink);
        bench.sim.send(from, PHONE, message, &mut log);
    }
    let end = bench.sim.now().after(Duration::from_millis(millis));
    bench.sim.run_until(end, &mut log);
    let saved = serde_json::to_string(&bench.sim).unwrap();
    bench.sim = serde_json::from_str(&saved).unwrap();
    log
}

fn registered() -> Bench {
    Bench::registered_with(moving_config())
}

fn sessions(numbers: &[u8]) -> Vec<PduSessionId> {
    let numbers = numbers.iter();
    numbers.map(|it| PduSessionId::new(*it).unwrap()).collect()
}

fn use_second(gnb: NodeId, identity: u16, counter: u16) -> Downlink {
    Downlink::UseSecond {
        gnb,
        command: SecondGnbCommand { identity },
        counter,
        sessions: sessions(&[1]),
    }
}

/// The key that the phone has with its gNB after it has registered.
fn first_key() -> KGnb {
    KGnb::derive(&challenge(1).1.k_amf, 0)
}

/// The phone answers its gNB and goes to the second one.
fn goes([first, second]: [NodeId; 2], identity: u16, key: &KGnb) -> Log {
    let code = *arrival_code(key).as_bytes();
    let sent = vec![
        (first, Uplink::UsesSecond { identity }),
        (
            second,
            Uplink::Arrive {
                identity,
                code,
                stays: true,
            },
        ),
    ];
    Log(sent, vec![])
}

const fn arrived(gnb: NodeId) -> (NodeId, Downlink) {
    (gnb, Downlink::Arrived)
}

/// The gNB in the west is the first one, and that in the east the second.
fn with_both() -> Bench {
    let mut bench = registered();
    let log = hear(&mut bench, Some((WEST, use_second(EAST, 7, 3))), 0);
    let key = first_key().for_second_gnb(3);
    assert_eq!(log, goes([WEST, EAST], 7, &key));
    assert_eq!(bench.phone().second_gnb(), None);
    let log = hear(&mut bench, Some(arrived(EAST)), 5000);
    let uses = Event::UsesSecondGnb { gnb: EAST };
    assert_eq!(log, Log(vec![], vec![uses]));
    assert_eq!(second(&bench), Some((EAST, sessions(&[1]))));
    bench
}

fn second(bench: &Bench) -> Option<(NodeId, Vec<PduSessionId>)> {
    let (gnb, sessions) = bench.phone().second_gnb()?;
    Some((gnb, sessions.to_vec()))
}

/// The phone goes from the west to the east in 100 s, with these limits in dBm.
fn listening(add_above: i32, drop_below: i32, can_use_two: bool) -> Bench {
    // It never hears another one so much better that it goes there.
    listening_with(add_above, drop_below, can_use_two, 200)
}

/// The same, and it hears another gNB better if the difference is more than `offset` dB.
fn listening_with(add_above: i32, drop_below: i32, can_use_two: bool, offset: i32) -> Bench {
    let level = |dbm: i32| Level::from_hundredths(dbm * 100);
    let mut config = moving_config();
    let movement = config.movement.as_mut().unwrap();
    movement.can_use_two = can_use_two;
    movement.second = Some(SecondCellEvents {
        add_above: level(add_above),
        drop_below: level(drop_below),
        swap_offset: level(3),
        hysteresis: 0,
        time_to_trigger: Duration::ZERO,
    });
    movement.handover.offset = level(offset);
    movement.handover.time_to_trigger = Duration::ZERO;
    Bench::registered_with(config)
}

/// What a phone says to its gNB in 50 s, on half of its way.
fn says(bench: &mut Bench) -> Vec<(NodeId, Uplink)> {
    hear(bench, None, 50_000).0
}

fn hears(others: &[NodeId], is_weak: bool) -> (NodeId, Uplink) {
    let others = others.to_vec();
    (WEST, Uplink::HearsSecond { others, is_weak })
}

/// Events A4 and A2 of TS 38.331 §5.5.4.5 and §5.5.4.3.
#[test]
fn tells_its_gnb_how_it_hears_a_second_one() {
    // Whatever it hears, that is good enough. It never names the cell that it may not use.
    let good = hears(&[EAST], false);
    assert_eq!(says(&mut listening(-156, -156, true)), vec![good; 5]);
    // Nothing is good enough.
    assert_eq!(says(&mut listening(-30, -156, true)), []);
    // It could not use it.
    assert_eq!(says(&mut listening(-156, -156, false)), []);

    let with_second = |mut bench: Bench| {
        hear(&mut bench, Some((WEST, use_second(EAST, 7, 3))), 0);
        hear(&mut bench, Some(arrived(EAST)), 0);
        assert!(second(&bench).is_some());
        says(&mut bench)
    };
    // It has the only one that there is.
    assert_eq!(with_second(listening(-156, -156, true)), []);
    let weak = hears(&[], true);
    assert_eq!(with_second(listening(-30, -30, true)), vec![weak; 5]);
}

/// Each event counts by itself (TS 38.331 §5.5.4.1), because the better gNB can refuse the phone.
#[test]
fn a_better_gnb_does_not_hide_what_the_phone_hears_of_a_second_one() {
    let bench = |can_use_two| {
        let mut bench = listening_with(-30, -30, can_use_two, -200);
        hear(&mut bench, Some((WEST, use_second(EAST, 7, 3))), 0);
        hear(&mut bench, Some(arrived(EAST)), 0);
        bench
    };
    let better = (WEST, Uplink::HearsBetter(EAST));
    assert_eq!(says(&mut bench(false)), vec![better.clone(); 5]);
    let both = [better, hears(&[], true)];
    assert_eq!(says(&mut bench(true)), vec![both; 5].concat());
}

/// A phone says nothing about gNBs while it has no connection.
#[test]
fn a_phone_without_a_connection_does_not_look_for_a_second_gnb() {
    let mut bench = listening(-156, -156, true);
    hear(&mut bench, Some((WEST, Downlink::Release)), 0);
    let said = says(&mut bench);
    let reports = said.iter();
    let mut reports = reports.filter(|(_, it)| matches!(it, Uplink::HearsSecond { .. }));
    assert_eq!(reports.next(), None);
}

/// TS 37.340 §10.2.2.
#[test]
fn uses_two_gnbs() {
    let mut bench = with_both();
    assert_eq!(bench.phone().gnb(), WEST);
    let serves = Downlink::SecondServes(sessions(&[2, 3]));
    let nothing = Log::default();
    assert_eq!(hear(&mut bench, Some((WEST, serves.clone())), 0), nothing);
    assert_eq!(second(&bench), Some((EAST, sessions(&[2, 3]))));
    // Only the first one can say so.
    let unexpected = Log(vec![], vec![Event::Unexpected { from: EAST }]);
    assert_eq!(
        hear(&mut bench, Some((EAST, serves.clone())), 0),
        unexpected
    );
    assert_eq!(hear(&mut bench, Some(arrived(EAST)), 0), unexpected);
    let done = hear(&mut bench, Some((WEST, Downlink::LeaveSecond)), 0);
    assert_eq!(done, nothing);
    assert_eq!(second(&bench), None);
    assert_eq!(hear(&mut bench, Some(arrived(EAST)), 0), unexpected);
    let unexpected = Log(vec![], vec![Event::Unexpected { from: WEST }]);
    assert_eq!(hear(&mut bench, Some((WEST, serves)), 0), unexpected);
}

/// TS 33.501 §6.10.3.1: the key comes from that which the first gNB has at the moment.
#[test]
fn the_key_for_the_second_gnb_follows_the_first() {
    let mut bench = with_both();
    let hand_over = Downlink::HandOver {
        to: EAST,
        command: HandoverCommand {
            identity: 1,
            chaining_count: ChainingCount::default(),
            has_new_key: false,
        },
        without: vec![],
    };
    hear(&mut bench, Some((WEST, hand_over)), 0);
    // It has left the second one with the first.
    assert_eq!(second(&bench), None);
    hear(&mut bench, Some(arrived(EAST)), 0);
    let cell = TargetCell::new(3, 632_628).unwrap();
    let key = first_key().for_target(cell).for_second_gnb(0);
    let log = hear(&mut bench, Some((EAST, use_second(WEST, 2, 0))), 0);
    assert_eq!(log, goes([EAST, WEST], 2, &key));
}

/// The first gNB has another key, or takes another second gNB.
#[test]
fn a_later_command_replaces_the_earlier_one() {
    for gnb in [EAST, PRIVATE] {
        let mut bench = registered();
        hear(&mut bench, Some((WEST, use_second(EAST, 7, 3))), 500);
        let log = hear(&mut bench, Some((WEST, use_second(gnb, 8, 4))), 900);
        let key = first_key().for_second_gnb(4);
        assert_eq!(log, goes([WEST, gnb], 8, &key));
        hear(&mut bench, Some(arrived(gnb)), 5000);
        assert_eq!(second(&bench), Some((gnb, sessions(&[1]))));
    }
}

/// TS 38.331 §5.7.3.
#[test]
fn tells_the_first_gnb_that_the_second_one_is_lost() {
    let lost = Log(
        vec![(WEST, Uplink::LostSecond { identity: 7 })],
        vec![Event::LostSecondGnb],
    );
    // T304 expires.
    let mut bench = registered();
    hear(&mut bench, Some((WEST, use_second(EAST, 7, 3))), 999);
    assert_eq!(hear(&mut bench, None, 1), lost);
    assert_eq!(hear(&mut bench, None, 5000), Log::default());
    // The second gNB does not know the phone, or not any more.
    for refusal in [Downlink::Release, Downlink::NoConnection] {
        let mut bench = registered();
        hear(&mut bench, Some((WEST, use_second(EAST, 7, 3))), 0);
        let log = hear(&mut bench, Some((EAST, refusal.clone())), 5000);
        assert_eq!(log, lost);
        let mut bench = with_both();
        let log = hear(&mut bench, Some((EAST, refusal)), 5000);
        assert_eq!(log, lost);
        assert_eq!(second(&bench), None);
        assert!(bench.phone().is_registered());
    }
}

#[test]
fn a_phone_that_cannot_have_a_second_gnb_says_so() {
    let refusal = Log(
        vec![(WEST, Uplink::LostSecond { identity: 7 })],
        vec![Event::Unexpected { from: WEST }],
    );
    let mut idle = registered();
    idle.radio(Downlink::Release);
    // One that does not move, one without a connection, and one that has no key yet.
    let still = Bench::registered();
    let unknown = Bench::registering_with(moving_config());
    for mut bench in [still, idle, unknown] {
        let log = hear(&mut bench, Some((WEST, use_second(EAST, 7, 3))), 0);
        assert_eq!(log, refusal);
        assert_eq!(second(&bench), None);
    }
}

#[test]
fn without_a_connection_there_is_no_second_gnb() {
    let mut bench = with_both();
    bench.radio(Downlink::Release);
    assert_eq!(second(&bench), None);
    // It drops the connection and makes another one at once.
    let mut bench = with_both();
    bench.send(USER, Message::Command(Command::Register));
    assert_eq!(second(&bench), None);
    let log = hear(&mut bench, None, 5000);
    assert!(!log.1.contains(&Event::LostSecondGnb), "{log:?}");
}

/// The gNB in the west has the session 1, and that in the east the session 2.
fn with_a_session_at_each() -> Bench {
    with_sessions(moving_config())
}

/// Session 1 goes through the first gNB, and session 2 through the second.
fn with_sessions(config: Config) -> Bench {
    let mut bench = Bench::registered_with(config);
    bench.open(1, 1, accept());
    bench.open(2, 2, accept());
    let use_east = Downlink::UseSecond {
        gnb: EAST,
        command: SecondGnbCommand { identity: 7 },
        counter: 0,
        sessions: sessions(&[2]),
    };
    hear(&mut bench, Some((WEST, use_east)), 0);
    bench
}

/// The phone pings a host in a session. Returns the gNB that gets that, and the ping.
fn ping(bench: &mut Bench, session: u8) -> (NodeId, IpPacket) {
    let session = id(session);
    let mut log = Log::default();
    let command = Message::Command(Command::Ping { session, to: HOST });
    bench.sim.send(USER, PHONE, command, &mut log);
    bench.sim.run_until(bench.sim.now(), &mut log);
    match log.0.pop() {
        Some((
            gnb,
            Uplink::Data {
                session: of,
                packet,
                ..
            },
        )) if of == session => (gnb, packet),
        other => panic!("{other:?}"),
    }
}

/// TS 37.340 §4.2.2. Each session goes over the gNB that has it.
#[test]
fn sends_and_gets_packets_over_both_gnbs() {
    let mut bench = with_a_session_at_each();
    // The second gNB does not know the phone yet.
    assert_eq!(ping(&mut bench, 2).0, WEST);
    hear(&mut bench, Some(arrived(EAST)), 0);
    for (session, gnb) in [(1, WEST), (2, EAST)] {
        let (to, packet) = ping(&mut bench, session);
        assert_eq!(to, gnb);
        // It takes the answer from both, because the way can change meanwhile.
        for from in [WEST, EAST] {
            let answer = Echo::decode(&packet.octets).unwrap().reply();
            let answer = Downlink::Data {
                session: id(session),
                flow: Qfi::new(1).unwrap(),
                packet: IpPacket {
                    octets: answer.encode().unwrap(),
                    stands_for: None,
                    departure: None,
                },
            };
            let log = hear(&mut bench, Some((from, answer)), 0);
            // Only the first of the two counts.
            let is_answer = matches!(log.1[..], [Event::PingAnswered { .. }]);
            assert_eq!(is_answer, from == WEST, "{log:?}");
            assert!(is_answer || matches!(log.1[..], [Event::PacketDropped { .. }]));
        }
    }
    hear(
        &mut bench,
        Some((WEST, Downlink::SecondServes(sessions(&[1])))),
        0,
    );
    assert_eq!(ping(&mut bench, 1).0, EAST);
    assert_eq!(ping(&mut bench, 2).0, WEST);
    hear(&mut bench, Some((WEST, Downlink::LeaveSecond)), 0);
    assert_eq!(ping(&mut bench, 1).0, WEST);
}

/// What still waits for its turn in the cell of the second gNB when that one lets the phone go.
#[test]
fn sends_what_the_second_gnb_did_not_get_to_the_first() {
    let mut bench = with_a_session_at_each();
    hear(&mut bench, Some(arrived(EAST)), 0);
    let (to, packet) = ping(&mut bench, 2);
    assert_eq!(to, EAST);
    hear(&mut bench, Some((EAST, Downlink::Release)), 0);
    let session = id(2);
    let flow = Qfi::new(1).unwrap();
    let data = Uplink::Data {
        session,
        flow,
        packet,
    };
    let back = Message::NotSent(data.clone());
    bench.sim.send(EAST, PHONE, back, &mut ());
    let mut log = Log::default();
    bench.sim.run_until(bench.sim.now(), &mut log);
    assert_eq!(log.0, [(WEST, data)]);
}

/// The same when the phone has left another first gNB meanwhile.
#[test]
fn sends_what_an_earlier_gnb_did_not_get_to_the_second() {
    let mut bench = with_a_session_at_each();
    hear(&mut bench, Some(arrived(EAST)), 0);
    let (_, packet) = ping(&mut bench, 1);
    for (number, gnb) in [(1, WEST), (2, EAST)] {
        let data = Uplink::Data {
            session: id(number),
            flow: Qfi::new(1).unwrap(),
            packet: packet.clone(),
        };
        let mut log = Log::default();
        bench
            .sim
            .send(BEFORE, PHONE, Message::NotSent(data.clone()), &mut ());
        bench.sim.run_until(bench.sim.now(), &mut log);
        assert_eq!(log.0, [(gnb, data)]);
    }
}

/// The second gNB has only the one with the same number that has ended.
#[test]
fn sends_packets_of_a_new_session_to_the_first_gnb() {
    let mut bench = with_a_session_at_each();
    hear(&mut bench, Some(arrived(EAST)), 0);
    assert_eq!(ping(&mut bench, 2).0, EAST);
    let command = ReleaseCommand {
        cause: SmCause::RegularDeactivation,
        back_off: None,
    };
    bench.smf(2, 0, command);
    bench.open(2, 3, accept());
    assert_eq!(ping(&mut bench, 2).0, WEST);
    hear(
        &mut bench,
        Some((WEST, Downlink::SecondServes(sessions(&[2])))),
        0,
    );
    assert_eq!(ping(&mut bench, 2).0, EAST);
}

/// The core had the gNBs release it without a word to the phone, which then asks for it again.
#[test]
fn a_session_that_comes_back_is_at_the_first_gnb() {
    let mut bench = with_a_session_at_each();
    hear(&mut bench, Some(arrived(EAST)), 0);
    let session = id(2);
    hear(
        &mut bench,
        Some((WEST, Downlink::SessionReleased { session })),
        0,
    );
    hear(
        &mut bench,
        Some((WEST, Downlink::SessionReady { session })),
        0,
    );
    assert_eq!(ping(&mut bench, 2).0, WEST);
}

/// What a data network answers to a ping, on its way to the phone.
fn answer(session: u8, packet: &IpPacket) -> Downlink {
    Downlink::Data {
        session: id(session),
        flow: Qfi::new(1).unwrap(),
        packet: IpPacket {
            octets: Echo::decode(&packet.octets)
                .unwrap()
                .reply()
                .encode()
                .unwrap(),
            stands_for: None,
            departure: None,
        },
    }
}

fn is_answered(log: &Log) -> bool {
    matches!(log.1[..], [Event::PingAnswered { .. }])
}

/// Packets can still be on their way when the phone leaves a gNB. It takes nothing else from there.
#[test]
fn takes_late_packets_of_the_gnb_that_it_left() {
    let mut bench = with_a_session_at_each();
    hear(&mut bench, Some(arrived(EAST)), 0);
    let (_, first) = ping(&mut bench, 2);
    let (_, second) = ping(&mut bench, 2);
    hear(&mut bench, Some((WEST, Downlink::LeaveSecond)), 0);

    let serves = Downlink::SecondServes(sessions(&[1]));
    let mut other = with_a_session_at_each();
    hear(&mut other, Some(arrived(EAST)), 0);
    hear(&mut other, Some((WEST, Downlink::LeaveSecond)), 0);
    hear(&mut other, Some((EAST, Downlink::Release)), 0);
    hear(&mut other, Some((EAST, serves)), 0);
    assert_eq!(ping(&mut other, 1).0, WEST);

    hear(&mut bench, None, 999);
    let log = hear(&mut bench, Some((EAST, answer(2, &first))), 0);
    assert!(is_answered(&log), "{log:?}");
    hear(&mut bench, None, 1);
    let log = hear(&mut bench, Some((EAST, answer(2, &second))), 0);
    assert!(!is_answered(&log), "{log:?}");
}

/// A gNB hears later than the phone that another one takes its place, and that one can be gone by then.
#[test]
fn takes_late_packets_of_several_gnbs() {
    let mut bench = with_a_session_at_each();
    hear(&mut bench, Some(arrived(EAST)), 0);
    let packets = [(); 4].map(|()| ping(&mut bench, 2).1);
    let use_third = Downlink::UseSecond {
        gnb: BEFORE,
        command: SecondGnbCommand { identity: 8 },
        counter: 1,
        sessions: sessions(&[2]),
    };
    hear(&mut bench, Some((WEST, use_third)), 0);
    hear(&mut bench, None, 500);
    hear(&mut bench, Some((WEST, Downlink::LeaveSecond)), 0);
    hear(&mut bench, None, 499);
    let [first, second, third, fourth] = &packets;
    for (gnb, packet) in [(EAST, first), (BEFORE, second)] {
        let log = hear(&mut bench, Some((gnb, answer(2, packet))), 0);
        assert!(is_answered(&log), "{gnb:?}: {log:?}");
    }
    // Each has its own end.
    hear(&mut bench, None, 1);
    let log = hear(&mut bench, Some((EAST, answer(2, third))), 0);
    assert!(!is_answered(&log), "{log:?}");
    let log = hear(&mut bench, Some((BEFORE, answer(2, third))), 0);
    assert!(is_answered(&log), "{log:?}");
    hear(&mut bench, None, 500);
    let log = hear(&mut bench, Some((BEFORE, answer(2, fourth))), 0);
    assert!(!is_answered(&log), "{log:?}");

    // It does not keep them for ever.
    let mut command = Some((WEST, use_second(EAST, 9, 2)));
    for _ in 0..2 {
        hear(&mut bench, command.take(), 0);
        hear(&mut bench, Some((WEST, Downlink::LeaveSecond)), 0);
    }
    let saved = serde_json::to_value(bench.phone()).unwrap();
    let former = &saved["moving"]["former_seconds"];
    assert_eq!(former.as_array().map(Vec::len), Some(1), "{former}");
}

/// A phone without a connection has no radio on, so nothing reaches it.
#[test]
fn takes_no_late_packets_without_a_connection() {
    let mut bench = with_a_session_at_each();
    hear(&mut bench, Some(arrived(EAST)), 0);
    let (_, packet) = ping(&mut bench, 2);
    bench.radio(Downlink::Release);
    let log = hear(&mut bench, Some((EAST, answer(2, &packet))), 0);
    assert_eq!(log.1, [Event::Unexpected { from: EAST }]);
}

/// Traffic takes the same way as a ping.
#[test]
fn sends_bursts_over_both_gnbs() {
    let size = Size::Packets(Random::Fixed(1), Random::Fixed(100));
    let apps = [1, 2].map(|session| App {
        name: Arc::from("app"),
        key: 1,
        session: id(session),
        stream: Stream {
            every: Random::Fixed(100_000_000),
            first: First::Every,
            uplink: Some(size),
            downlink: None,
        },
        on_failure: None,
    });
    let traffic = Traffic {
        host: HOST,
        apps: apps.into(),
        key: 7,
        real: false,
        until: Time::ZERO.after(Duration::from_secs(60)),
    };
    let mut bench = with_sessions(Config {
        traffic: Some(traffic),
        ..moving_config()
    });
    let log = hear(&mut bench, Some(arrived(EAST)), 1000);
    let sent = log.0.iter().filter_map(|(gnb, uplink)| match uplink {
        Uplink::Data { session, .. } => Some((*session, *gnb)),
        _ => None,
    });
    let ways = BTreeSet::from_iter(sent);
    assert_eq!(ways, BTreeSet::from([(id(1), WEST), (id(2), EAST)]));
}

/// TS 38.331 §5.6.1.3.
#[test]
fn says_whether_it_can_use_two_gnbs() {
    let mut cannot = moving_config();
    cannot.movement.as_mut().unwrap().can_use_two = false;
    for (config, expected) in [
        (moving_config(), true),
        (cannot, false),
        (common::config(), false),
    ] {
        let session = id(1);
        let flood = Command::Misbehave {
            how: Misbehavior::Flood,
            count: 1,
            every: Duration::from_secs(1),
        };
        // The phone connects in a way of its own for each. After it has left, it registers anew.
        for commands in [
            &[Command::Ping { session, to: HOST }][..],
            &[Command::Register],
            &[Command::Deregister],
            &[Command::SwitchOff, Command::Register],
            &[flood],
            // Only the periodic update (TS 24.501 §5.5.1.3.2).
            &[],
        ] {
            let mut bench = Bench::registered_with(config.clone());
            bench.open(1, 1, accept());
            bench.radio(Downlink::Release);
            let mut log = Log::default();
            for command in commands {
                let message = Message::Command(command.clone());
                bench.sim.send(USER, PHONE, message, &mut log);
                let end = bench.sim.now().after(Duration::from_secs(5));
                bench.sim.run_until(end, &mut log);
            }
            if commands.is_empty() {
                let end = bench.sim.now().after(Duration::from_hours(1));
                bench.sim.run_until(end, &mut log);
            }
            let connects = log.0.iter().filter_map(|(_, uplink)| match uplink {
                Uplink::Connect { can_use_two, .. } => Some(*can_use_two),
                _ => None,
            });
            let said: Vec<_> = connects.collect();
            assert!(
                said.len() >= commands.len().max(1),
                "{commands:?}: {said:?}"
            );
            assert!(said.iter().all(|it| *it == expected), "{commands:?}");
        }
    }
}

/// Our gNBs end the use of the second one before the phone rests.
#[test]
fn a_phone_that_rests_uses_no_second_gnb() {
    let mut bench = with_both();
    let rest = Downlink::Rest {
        identity: InactiveRnti::new(1, 7),
        update_every: Duration::from_mins(30),
        neighbors: vec![],
        chaining_count: ChainingCount::default(),
    };
    let log = hear(&mut bench, Some((WEST, rest)), 0);
    assert!(matches!(log.0[..], [(WEST, Uplink::Listen(_))]));
    assert_eq!(log.1, [Event::Rests]);
    assert_eq!(bench.phone().second_gnb(), None);
}
