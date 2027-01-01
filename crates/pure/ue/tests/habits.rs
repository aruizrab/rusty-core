//! A phone that does one thing after the other by itself, against a scripted network.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod online;

use std::sync::Arc;
use std::time::Duration;

use common::{Bench, Did, config};
use online::{HOST, accept, id};
use rusty_core_codec::{
    nas::sm::{ReleaseCommand, SmCause},
    stream::{First, Order, Schedule, Size, Stream},
    traffic::Amount,
};
use rusty_core_node::Time;
use rusty_core_types::Random;
use rusty_core_ue::{
    App, Behavior, Command, Config, Event, Habits, NewTraffic, Part, Plan, Traffic,
};

const SECOND: Duration = Duration::from_secs(1);
const STEP: Duration = Duration::from_millis(1);
const HOUR: Duration = Duration::from_secs(3600);

/// A burst every 50 ms to 1.5 s.
fn app(name: &str, session: u8, is_begun_by_phone: bool) -> App {
    let size = Size::Packets(Random::Uniform { from: 1, to: 9 }, Random::Fixed(100));
    App {
        name: Arc::from(name),
        key: name.bytes().map(u64::from).sum(),
        session: id(session),
        stream: Stream {
            every: Random::Uniform {
                from: 50_000_000,
                to: 1_500_000_000,
            },
            first: First::Every,
            uplink: is_begun_by_phone.then_some(size),
            downlink: Some(size),
        },
        on_failure: None,
    }
}

fn traffic(apps: &[App]) -> Traffic {
    Traffic {
        host: HOST,
        apps: apps.into(),
        key: 7,
        real: true,
        until: Time::ZERO.after(9 * HOUR),
    }
}

/// Rests, talks or listens for 10, 5 and 5 seconds on average, whoever begins.
fn habits(parts: Vec<Part>, starts_at: Duration) -> Habits {
    let behaviors = [
        ("rest", 10, vec![]),
        ("talk", 5, vec![app("voice", 1, true)]),
        ("listen", 5, vec![app("radio", 1, false)]),
    ];
    let behaviors = behaviors.map(|(name, lasts, apps)| Behavior {
        name: name.into(),
        lasts: lasts * 1_000_000_000,
        apps: apps.into(),
        misbehaves: None,
    });
    Habits {
        plan: Arc::new(Plan {
            behaviors: behaviors.into(),
            parts,
        }),
        key: 5,
        starts_at,
    }
}

fn part(name: Option<&str>, from: Duration, spend: &[(u8, u8)]) -> Part {
    Part {
        name: name.map(Arc::from),
        from,
        spend: spend.into(),
    }
}

/// Some of everything, all the time.
fn mixed() -> Habits {
    let spend = [(0, 30), (1, 40), (2, 30)];
    habits(vec![part(None, Duration::ZERO, &spend)], Duration::ZERO)
}

fn with(habits: Habits) -> Bench {
    Bench::registered_with(Config {
        traffic: Some(traffic(&[])),
        habits: Some(habits),
        ..config()
    })
}

/// What a phone did, and when.
#[derive(Clone, Debug, PartialEq)]
#[expect(clippy::large_enum_variant, reason = "a test has few of them")]
enum Seen {
    Behaves(String, Option<String>),
    Sent(String, Amount),
    /// The key, the first burst that counts and the time of the one before.
    Ordered(Schedule),
}

fn look(bench: &mut Bench, until: Duration) -> Vec<(Duration, Seen)> {
    let mut found = Vec::new();
    while bench.sim.now().since(Time::ZERO) < until {
        let did = bench.wait(STEP);
        let now = bench.sim.now().since(Time::ZERO);
        found.extend(seen(did).into_iter().map(|seen| (now, seen)));
    }
    found
}

fn seen(did: Vec<Did>) -> Vec<Seen> {
    let seen = did.into_iter().filter_map(|did| match did {
        Did::Reported(Event::BurstSent { stream, amount, .. }) => {
            Some(Seen::Sent(stream.to_string(), amount))
        }
        Did::Reported(Event::Behaves { behavior, part }) => Some(Seen::Behaves(
            behavior.to_string(),
            part.map(|part| part.to_string()),
        )),
        Did::Packet(_, _, packet) => {
            Order::decode(&packet.octets).map(|order| Seen::Ordered(order.schedule))
        }
        _ => None,
    });
    seen.collect()
}

fn behaves(name: &str, part: Option<&str>) -> Seen {
    Seen::Behaves(name.to_owned(), part.map(str::to_owned))
}

fn end_session(bench: &mut Bench) {
    let release = ReleaseCommand {
        cause: SmCause::RegularDeactivation,
        back_off: None,
    };
    bench.smf(1, 0, release);
    bench.wait(Duration::ZERO);
}

#[test]
fn a_fixed_schedule_begins_on_time() {
    let parts = vec![
        part(Some("shift"), 6 * HOUR, &[(1, 100)]),
        part(Some("night"), 22 * HOUR, &[(0, 100)]),
    ];
    let mut bench = with(habits(parts, (22 * HOUR).checked_sub(20 * SECOND).unwrap()));
    // Without a data session, there is nothing to see.
    assert_eq!(look(&mut bench, 5 * SECOND), []);
    bench.tell(Command::OpenSession {
        session: id(1),
        session_type: accept().session_type,
        dnn: None,
    });
    let did = bench.smf_says(1, 1, accept());
    assert_eq!(seen(did), [behaves("talk", Some("shift"))]);
    let found = look(&mut bench, 40 * SECOND);
    let (at, last) = found.last().unwrap();
    assert_eq!(*last, behaves("rest", Some("night")));
    assert_eq!(*at, 20 * SECOND);
    let sent = found.split_last().unwrap().1;
    assert!(sent.len() > 10);
    assert!(
        sent.iter()
            .all(|(_, seen)| matches!(seen, Seen::Sent(name, _) if name == "voice"))
    );
}

/// Every turn is a report, and only its streams run.
#[test]
fn a_phone_does_one_thing_after_the_other() {
    let mut bench = with(mixed());
    bench.open(1, 1, accept());
    let found = look(&mut bench, 600 * SECOND);
    let mut now = None;
    let mut turns = Vec::new();
    for (at, seen) in found {
        match seen {
            Seen::Behaves(name, part) => {
                assert_eq!(part, None);
                turns.push(at);
                now = Some(name);
            }
            Seen::Sent(..) => assert_eq!(now.as_deref().unwrap_or("talk"), "talk"),
            // The first says that it begins, or another one that it has ended.
            Seen::Ordered(schedule) if schedule.start < schedule.until => {
                assert_eq!(now.as_deref().unwrap_or("listen"), "listen");
            }
            Seen::Ordered(_) => {}
        }
    }
    // One takes 7 seconds on average.
    assert!((60..120).contains(&turns.len()), "{}", turns.len());
    // It asked for nothing that was still to come when a turn ended.
    let counts = bench.counts();
    assert!(counts.wanted.packets > 1000);
}

/// What a step hides goes on, also over many turns, for both kinds of streams.
#[test]
fn after_a_step_a_phone_is_where_it_would_be_without_it() {
    let run = |hidden: &[(u32, u32)]| {
        let mut bench = with(mixed());
        bench.open(1, 1, accept());
        let mut found = Vec::new();
        for &(from, to) in hidden {
            found.extend(look(&mut bench, SECOND * from));
            bench.tell(Command::ChangeTraffic {
                change: 1,
                to: NewTraffic::Streams(Box::new(traffic(&[]))),
            });
            let meanwhile = look(&mut bench, SECOND * to);
            assert!(
                !meanwhile
                    .iter()
                    .any(|(_, seen)| matches!(seen, Seen::Behaves(..) | Seen::Sent(..))),
                "{meanwhile:?}"
            );
            let back = seen(bench.tell(Command::EndTraffic { change: Some(1) }));
            assert!(matches!(back[0], Seen::Behaves(..)), "{back:?}");
        }
        found.extend(look(&mut bench, 300 * SECOND));
        (found, bench.counts().wanted)
    };
    // Orders differ, because a host has to begin in the middle after a step.
    let of_phone = |(found, _): &(Vec<(Duration, Seen)>, Amount)| {
        let found = found
            .iter()
            .filter(|(_, seen)| !matches!(seen, Seen::Ordered(_)));
        found.cloned().collect::<Vec<_>>()
    };
    let all = of_phone(&run(&[]));
    for hidden in [vec![(20, 21), (22, 60)], vec![(1, 200)], vec![(100, 115)]] {
        let found = of_phone(&run(&hidden));
        let is_hidden = |at: Duration| {
            let mut hidden = hidden.iter();
            hidden.any(|(from, to)| at > SECOND * *from && at <= SECOND * *to)
        };
        let expected: Vec<_> = (all.iter())
            .filter(|(at, _)| !is_hidden(*at))
            .cloned()
            .collect();
        assert!(expected.len() < all.len(), "{hidden:?}");
        assert_eq!(found, expected, "{hidden:?}");
    }
}

/// All bursts that a host sends for these orders until then, each at its time.
fn sent_by_host(orders: &[(Duration, Schedule)], end: Duration) -> Vec<(Duration, Amount)> {
    let mut found = Vec::new();
    for (place, (_, schedule)) in orders.iter().enumerate() {
        let next = orders.get(place + 1).map_or(end, |(at, _)| *at);
        let mut at = schedule.beginning();
        loop {
            at.at += schedule.stream.wait(schedule.key, at.burst);
            if at.at >= schedule.until.min(next) {
                break;
            }
            let burst = schedule.stream.downlink(schedule.key, at.burst).unwrap();
            found.push((at.at, burst.amount()));
            at.burst += 1;
        }
    }
    found
}

#[test]
fn a_host_goes_on_in_the_middle_of_a_turn() {
    let run = |hidden: Option<(u64, u64)>| {
        let spend = [(0, 50), (2, 50)];
        let parts = vec![part(None, Duration::ZERO, &spend)];
        let mut bench = with(habits(parts, Duration::ZERO));
        bench.open(1, 1, accept());
        let mut orders = Vec::new();
        let mut keep = |found: Vec<(Duration, Seen)>| {
            orders.extend(found.into_iter().filter_map(|(at, seen)| match seen {
                Seen::Ordered(schedule) => Some((at, schedule)),
                _ => None,
            }));
        };
        if let Some((from, to)) = hidden {
            keep(look(&mut bench, Duration::from_millis(from)));
            for (command, until) in [
                (
                    Command::ChangeTraffic {
                        change: 1,
                        to: NewTraffic::Streams(Box::new(traffic(&[]))),
                    },
                    to,
                ),
                (Command::EndTraffic { change: None }, to),
            ] {
                let now = bench.sim.now().since(Time::ZERO);
                let did = seen(bench.tell(command));
                keep(did.into_iter().map(|seen| (now, seen)).collect());
                keep(look(&mut bench, Duration::from_millis(until)));
            }
        }
        keep(look(&mut bench, 200 * SECOND));
        let sent = sent_by_host(&orders, 200 * SECOND);
        let total = sent
            .iter()
            .fold(Amount::default(), |all, (_, amount)| all.plus(*amount));
        assert_eq!(bench.counts().wanted.octets / 1000, total.octets / 1000);
        sent
    };
    let all = run(None);
    assert!(all.len() > 50, "{}", all.len());
    for (from, to) in [(20_000, 90_000), (33_000, 34_000), (150_000, 151_500)] {
        let hidden = Duration::from_millis(from)..Duration::from_millis(to);
        let expected: Vec<_> = (all.iter())
            .filter(|(at, _)| !hidden.contains(at))
            .copied()
            .collect();
        assert_eq!(run(Some((from, to))), expected);
    }
}

/// The turns go on without a data session, and streams start over with the next one.
#[test]
fn a_phone_without_a_session_says_nothing() {
    let mut bench = with(mixed());
    bench.open(1, 1, accept());
    look(&mut bench, 50 * SECOND);
    end_session(&mut bench);
    assert_eq!(look(&mut bench, 100 * SECOND), []);
    bench.tell(Command::OpenSession {
        session: id(1),
        session_type: accept().session_type,
        dnn: None,
    });
    let back = seen(bench.smf_says(1, 2, accept()));

    let mut other = with(mixed());
    other.open(1, 1, accept());
    let before = look(&mut other, 100 * SECOND);
    let last = before
        .into_iter()
        .rev()
        .find(|(_, seen)| matches!(seen, Seen::Behaves(..)));
    assert_eq!(back.first(), last.map(|(_, seen)| seen).as_ref());
}

/// A step can have a phone do one of the things that it also does by itself.
#[test]
fn a_step_can_choose_a_behavior() {
    let mut bench = with(mixed());
    let command = Command::ChangeTraffic {
        change: 1,
        to: NewTraffic::Behavior {
            name: "talk".into(),
            key: 9,
        },
    };
    // It cannot do that yet.
    assert_eq!(seen(bench.tell(command)), []);
    bench.tell(Command::OpenSession {
        session: id(1),
        session_type: accept().session_type,
        dnn: None,
    });
    let did = seen(bench.smf_says(1, 1, accept()));
    assert_eq!(did, [behaves("talk", None)]);
    let found = look(&mut bench, 60 * SECOND);
    assert!(found.len() > 40);
    assert!(found.iter().all(|(_, seen)| matches!(seen, Seen::Sent(..))));
}
