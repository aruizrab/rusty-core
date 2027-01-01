//! A phone whose traffic changes, against a scripted network.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod online;

use std::net::SocketAddrV4;
use std::sync::Arc;
use std::time::Duration;

use common::{Bench, Did, config};
use online::{HOST, PHONE_ADDRESS, accept, id};
use rusty_core_codec::{
    load::{Burst, LoadPacket, PORT, port_of},
    nas::sm::{ReleaseCommand, SmCause},
    stream::{First, Order, Schedule, Size, Stream},
    traffic::Amount,
};
use rusty_core_node::Time;
use rusty_core_types::Random;
use rusty_core_ue::{App, Command, Config, Event, NewTraffic, Traffic};

const SECOND: Duration = Duration::from_secs(1);
const STEP: Duration = Duration::from_millis(1);

/// A burst every second.
const REGULAR: Random = Random::Fixed(1_000_000_000);
/// A burst every 50 ms to 1.5 s.
const IRREGULAR: Random = Random::Uniform {
    from: 50_000_000,
    to: 1_500_000_000,
};

fn stream(every: Random, is_begun_by_phone: bool) -> Stream {
    let size = |packets| {
        Size::Packets(
            Random::Uniform {
                from: packets,
                to: 9,
            },
            Random::Fixed(100),
        )
    };
    Stream {
        every,
        first: First::Within,
        uplink: is_begun_by_phone.then(|| size(1)),
        downlink: Some(size(2)),
    }
}

/// Streams with these names, each with its data session.
fn traffic(streams: &[(&str, u8, Stream)]) -> Traffic {
    let apps = streams.iter().map(|&(name, session, stream)| App {
        name: Arc::from(name),
        key: name.bytes().map(u64::from).sum(),
        session: id(session),
        stream,
        on_failure: None,
    });
    Traffic {
        host: HOST,
        apps: apps.collect(),
        key: 7,
        real: true,
        until: Time::ZERO.after(3600 * SECOND),
    }
}

fn change(change: u32, streams: &[(&str, u8, Stream)]) -> Command {
    Command::ChangeTraffic {
        change,
        to: NewTraffic::Streams(Box::new(traffic(streams))),
    }
}

const fn end(change: Option<u32>) -> Command {
    Command::EndTraffic { change }
}

fn with(traffic: Option<Traffic>) -> Bench {
    Bench::registered_with(Config {
        traffic,
        ..config()
    })
}

/// How the bursts that the phone sends until then are called, when they come, and how much they are.
fn bursts(bench: &mut Bench, until: Duration) -> Vec<(Duration, String, Amount)> {
    let mut found = Vec::new();
    while bench.sim.now().since(Time::ZERO) < until {
        let did = bench.wait(STEP);
        let now = bench.sim.now().since(Time::ZERO);
        found.extend(did.into_iter().filter_map(|did| match did {
            Did::Reported(Event::BurstSent { stream, amount, .. }) => {
                Some((now, stream.to_string(), amount))
            }
            _ => None,
        }));
    }
    found
}

fn changed(did: &[Did]) -> Vec<Vec<String>> {
    let changes = did.iter().filter_map(|did| match did {
        Did::Reported(Event::TrafficChanged { streams }) => {
            Some(streams.iter().map(ToString::to_string).collect())
        }
        _ => None,
    });
    changes.collect()
}

fn orders(did: &[Did]) -> Vec<Order> {
    let packets = did.iter().filter_map(|did| match did {
        Did::Packet(_, _, packet) => Order::decode(&packet.octets),
        _ => None,
    });
    packets.collect()
}

fn end_session(bench: &mut Bench) {
    let release = ReleaseCommand {
        cause: SmCause::RegularDeactivation,
        back_off: None,
    };
    bench.smf(1, 0, release);
    bench.wait(Duration::ZERO);
}

/// Everything before and after a change is as if there had been none.
#[test]
fn a_stream_goes_on_where_it_would_be_without_the_change() {
    for every in [REGULAR, IRREGULAR] {
        let own = [("own", 1, stream(every, true))];
        let run = |changes: &[(u32, Command)]| {
            let mut bench = with(Some(traffic(&own)));
            bench.open(1, 1, accept());
            let mut found = Vec::new();
            for (at, command) in changes {
                found.extend(bursts(&mut bench, *at * SECOND));
                bench.tell(command.clone());
            }
            found.extend(bursts(&mut bench, 60 * SECOND));
            found
        };
        let all = run(&[]);
        let other = [("other", 1, stream(IRREGULAR, true))];
        for changes in [
            vec![(20, change(1, &other)), (40, end(Some(1)))],
            vec![(20, change(1, &[])), (40, end(None))],
            // The one below ends while nobody sees it.
            vec![
                (20, change(1, &[])),
                (25, change(2, &other)),
                (30, end(Some(1))),
                (40, end(Some(2))),
            ],
            // The same one again takes its own place.
            vec![
                (20, change(1, &[])),
                (25, change(2, &other)),
                (30, change(1, &other)),
                (35, end(Some(2))),
                (40, end(Some(1))),
            ],
        ] {
            let found = run(&changes);
            let own: Vec<_> = found.iter().filter(|(_, name, _)| name == "own").collect();
            let hidden = 20 * SECOND..40 * SECOND;
            let expected: Vec<_> = (all.iter())
                .filter(|(at, ..)| !hidden.contains(&at.saturating_sub(STEP)))
                .collect();
            assert!(all.len() > expected.len() + 10);
            assert_eq!(own, expected, "{changes:?}");
            let others = found.iter().filter(|(_, name, _)| name == "other");
            for (at, ..) in others {
                assert!(hidden.contains(&at.saturating_sub(STEP)));
            }
        }
    }
}

/// A change of a change shows the first again, also in the middle of its streams.
#[test]
fn what_an_earlier_change_says_holds_again() {
    let mut bench = Bench::busy(traffic(&[("own", 1, stream(REGULAR, true))]));
    let names = |did: Vec<Did>| changed(&did);
    let one = [
        ("a", 1, stream(REGULAR, true)),
        ("b", 1, stream(REGULAR, true)),
    ];
    assert_eq!(names(bench.tell(change(1, &one))), [["a", "b"]]);
    assert_eq!(names(bench.tell(change(2, &one[..1]))), [["a"]]);
    assert_eq!(names(bench.tell(end(Some(2)))), [["a", "b"]]);
    assert_eq!(names(bench.tell(change(3, &[]))), [[""; 0]]);
    // Nothing to see.
    assert_eq!(names(bench.tell(end(Some(1)))), [[""; 0]; 0]);
    assert_eq!(names(bench.tell(end(Some(1)))), [[""; 0]; 0]);
    assert_eq!(names(bench.tell(change(4, &one))), [["a", "b"]]);
    assert_eq!(names(bench.tell(end(None))), [["own"]]);
    assert_eq!(names(bench.tell(end(None))), [[""; 0]; 0]);
}

/// The answer to what was asked before still counts, once, for its own stream.
#[test]
fn what_is_on_its_way_counts_for_the_stream_that_asked() {
    let own = Stream {
        first: First::After(500_000_000),
        ..stream(REGULAR, true)
    };
    let mut bench = Bench::busy(traffic(&[("own", 1, own)]));
    let did = bench.wait(SECOND / 2);
    let asked = did.iter().find_map(|did| match did {
        Did::Packet(_, _, packet) => LoadPacket::decode(&packet.octets),
        _ => None,
    });
    let asked = asked.unwrap();
    let answer = LoadPacket {
        source: asked.destination,
        destination: asked.source,
        wanted: None,
        number: asked.number,
    };
    let wanted = asked.wanted.unwrap();
    bench.tell(change(1, &[("own", 1, own)]));
    let did = bench.load(1, wanted, answer, false);
    let received = Event::TrafficReceived {
        session: id(1),
        stream: "own".into(),
        amount: wanted.amount(),
    };
    assert_eq!(did, [Did::Reported(received)]);
    let did = bench.load(1, wanted, answer, false);
    assert!(matches!(
        did[..],
        [Did::Reported(Event::TrafficRepeated { .. })]
    ));
    let counts = bench.counts();
    assert_eq!(
        (counts.wanted, counts.received),
        (wanted.amount(), wanted.amount())
    );

    // The new one has a port of its own, and asks for something else.
    let did = bench.wait(SECOND / 2);
    let asked = did.iter().find_map(|did| match did {
        Did::Packet(_, _, packet) => LoadPacket::decode(&packet.octets),
        _ => None,
    });
    assert_eq!(asked.unwrap().source.port(), port_of(1));
}

/// All bursts of a schedule until this time, with their times.
fn all(schedule: Schedule, until: Duration) -> Vec<(Duration, Burst)> {
    let mut place = schedule.beginning();
    let mut found = Vec::new();
    loop {
        place.at += schedule.stream.wait(schedule.key, place.burst);
        if place.at >= schedule.until.min(until) {
            return found;
        }
        let burst = schedule.stream.downlink(schedule.key, place.burst);
        found.push((place.at, burst.unwrap()));
        place.burst += 1;
    }
}

fn total(bursts: &[(Duration, Burst)]) -> Amount {
    let bursts = bursts.iter();
    bursts.fold(Amount::default(), |all, (_, burst)| {
        all.plus(burst.amount())
    })
}

#[test]
fn a_host_hears_when_its_stream_ends_and_goes_on() {
    let often = Random::Uniform {
        from: 1_000_000,
        to: 5_000_000,
    };
    for every in [REGULAR, IRREGULAR, often] {
        let mut bench = with(Some(traffic(&[("own", 1, stream(every, false))])));
        bench.tell(Command::OpenSession {
            session: id(1),
            session_type: accept().session_type,
            dnn: None,
        });
        let [first] = orders(&bench.smf_says(1, 1, accept()))[..] else {
            panic!("no order");
        };
        bench.wait(20 * SECOND + STEP / 3);
        let from = bench.sim.now().since(Time::ZERO);
        let [ends] = orders(&bench.tell(change(1, &[])))[..] else {
            panic!("no end");
        };
        assert_eq!(ends.source, first.source);
        assert_eq!(ends.schedule.key, first.schedule.key);
        assert_eq!(ends.schedule.revision, 1);
        assert_eq!(all(ends.schedule, Duration::MAX), []);
        let before = all(first.schedule, from);
        assert_eq!(bench.counts().wanted, total(&before), "{every:?}");

        // What the host sent before it knew that counts when it comes, and copies do not.
        let burst = Burst::new(3, 200).unwrap();
        let late = LoadPacket {
            source: SocketAddrV4::new(HOST, PORT),
            destination: SocketAddrV4::new(PHONE_ADDRESS, first.source.port()),
            wanted: None,
            number: first.schedule.number + total(&before).packets,
        };
        for _ in 0..2 {
            bench.load(1, burst, late, false);
            let expected = total(&before).plus(burst.amount());
            assert_eq!(bench.counts().wanted, expected);
            assert_eq!(bench.counts().received, burst.amount());
        }

        bench.wait(20 * SECOND);
        let now = bench.sim.now().since(Time::ZERO);
        let [again] = orders(&bench.tell(end(None)))[..] else {
            panic!("no order");
        };
        assert_eq!(again.schedule.key, first.schedule.key);
        assert_eq!(again.schedule.revision, 2);
        let far = 80 * SECOND;
        let expected: Vec<_> = (all(first.schedule, far).into_iter())
            .filter(|(at, _)| *at >= now)
            .collect();
        assert_eq!(all(again.schedule, far), expected, "{every:?}");
    }
}

/// Without the session, nobody can tell the host. So the phone does it with the next one, unless it
/// orders the stream again anyway.
#[test]
fn a_host_hears_of_an_end_as_soon_as_possible() {
    for stays in [true, false] {
        let own = traffic(&[("own", 1, stream(REGULAR, false))]);
        let mut bench = Bench::busy(own);
        end_session(&mut bench);
        assert_eq!(orders(&bench.tell(change(1, &[]))), []);
        if !stays {
            assert_eq!(orders(&bench.tell(end(Some(1)))), []);
        }
        bench.tell(Command::OpenSession {
            session: id(1),
            session_type: accept().session_type,
            dnn: None,
        });
        let [order] = orders(&bench.smf_says(1, 2, accept()))[..] else {
            panic!("not one order");
        };
        assert_eq!(all(order.schedule, 60 * SECOND).is_empty(), stays);
        assert_eq!(order.schedule.key.turn, u64::from(!stays));
        assert_eq!(orders(&bench.wait(10 * SECOND)), []);
    }
}

/// A phone without traffic of its own can get some, before or after it has a session.
#[test]
fn a_phone_without_traffic_can_get_some() {
    let video = [("video", 1, stream(REGULAR, true))];
    for is_early in [true, false] {
        let mut bench = with(None);
        if is_early {
            bench.tell(change(5, &video));
        }
        bench.open(1, 1, accept());
        if !is_early {
            bench.tell(change(5, &video));
        }
        let now = bench.sim.now().since(Time::ZERO);
        assert_eq!(bursts(&mut bench, now + 10 * SECOND).len(), 10);
        bench.tell(end(None));
        let now = bench.sim.now().since(Time::ZERO);
        assert_eq!(bursts(&mut bench, now + 10 * SECOND), []);
    }
}

/// Neither ports nor memory run out.
#[test]
fn a_phone_can_change_its_traffic_again_and_again() {
    let streams: Vec<_> = (0..32).map(|_| ("a", 1, stream(REGULAR, true))).collect();
    let mut bench = Bench::busy(traffic(&streams));
    for number in 0..200 {
        bench.tell(change(number % 2, &streams));
        assert_eq!(
            bench.wait(SECOND).len() % 2,
            bench.wait(Duration::ZERO).len()
        );
    }
    let [streams, _] = bench.phone().size_of_traffic();
    assert_eq!(streams, 256);
}
