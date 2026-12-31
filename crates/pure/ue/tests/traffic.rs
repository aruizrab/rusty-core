//! The traffic of a phone against a scripted network.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod online;

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use common::{Bench, Did, config};
use online::{HOST, PHONE_ADDRESS, accept, id};
use rusty_core_codec::{
    load::{Burst, LoadPacket, PORT, packets_of, port_of},
    nas::sm::{
        Direction, EstablishmentAccept, PacketFilter, PduAddress, QosRule, ReleaseCommand, SmCause,
    },
    session::{BitRate, FiveQi, FlowRates, SessionType},
    stream::{First, Key, ORDER_PORT, Order, Schedule, Size, Stream},
    traffic::{Amount, Example, IpPacket, Ipv4Header},
};
use rusty_core_node::Time;
use rusty_core_sim::Sim;
use rusty_core_types::{Qfi, Random};
use rusty_core_ue::{App, Command, Config, Downlink, Event, Phone, Traffic, TrafficCounts};

const NOTHING: [Did; 0] = [];
const SECOND: Duration = Duration::from_secs(1);
const MOMENT: Duration = Duration::from_nanos(1);
/// A moment less than a second.
const ALMOST: Duration = Duration::from_nanos(999_999_999);

fn burst(packets: u16, octets: u16) -> Burst {
    Burst::new(packets, octets).unwrap()
}

#[expect(clippy::unnecessary_wraps, reason = "a stream has an optional size")]
fn size(packets: u64, octets: u64) -> Option<Size> {
    Some(Size::Packets(Random::Fixed(packets), Random::Fixed(octets)))
}

/// Every second, two packets of 100 octets, for which it gets three of 200.
fn stream() -> Stream {
    Stream {
        every: Random::Fixed(1_000_000_000),
        first: First::Every,
        uplink: size(2, 100),
        downlink: size(3, 200),
    }
}

/// At a random time, half a second to one and a half after the one before.
fn random() -> Stream {
    let (from, to) = (500_000_000, 1_500_000_000);
    Stream {
        every: Random::Uniform { from, to },
        ..stream()
    }
}

/// The apps `one`, `two` and so on, with their data sessions.
fn traffic(streams: &[(u8, Stream)]) -> Traffic {
    let names = ["one", "two", "three"];
    let apps = names.iter().zip(1..).zip(streams);
    let apps = apps.map(|((name, key), &(session, stream))| App {
        name: Arc::from(*name),
        key,
        session: id(session),
        stream,
    });
    Traffic {
        host: HOST,
        apps: apps.collect(),
        key: 7,
        real: true,
        until: Time::MAX,
    }
}

fn amount(packets: u64, octets: u64) -> Amount {
    Amount { packets, octets }
}

/// The first packet that the host sends back, with the number for which the phone asked. `did` has
/// what the phone sent.
fn answer(did: &[Did]) -> LoadPacket {
    let asked = did.iter().find_map(|did| match did {
        Did::Packet(_, _, packet) => {
            LoadPacket::decode(&packet.octets).filter(|load| load.wanted.is_some())
        }
        _ => None,
    });
    let asked = asked.expect("the phone asked for something");
    LoadPacket {
        source: asked.destination,
        destination: asked.source,
        wanted: None,
        number: asked.number,
    }
}

fn dropped(session: u8) -> Did {
    let session = id(session);
    Did::Reported(Event::PacketDropped { session })
}

fn received(stream: &str, amount: Amount) -> Did {
    Did::Reported(Event::TrafficReceived {
        session: id(1),
        stream: stream.into(),
        amount,
    })
}

fn again(amount: Amount) -> Did {
    Did::Reported(Event::TrafficRepeated {
        session: id(1),
        stream: "one".into(),
        amount,
    })
}

/// The packets that the phone sent, all in flow 5 of session 1, and how much it says that
/// it was.
fn sent(did: &[Did]) -> (Vec<&IpPacket>, Amount) {
    let [
        packets @ ..,
        Did::Reported(Event::BurstSent {
            session,
            stream,
            amount,
        }),
    ] = did
    else {
        panic!("no burst: {did:?}");
    };
    assert_eq!((*session, &**stream), (id(1), "one"));
    let packets = packets.iter().map(|did| match did {
        Did::Packet(session, flow, packet) if *session == id(1) && flow.get() == 5 => packet,
        other => panic!("{other:?}"),
    });
    (packets.collect(), *amount)
}

impl Bench {
    /// A phone with session 1 and this traffic.
    fn busy(traffic: Traffic) -> Self {
        let mut bench = Self::registered_with(Config {
            traffic: Some(traffic),
            ..config()
        });
        bench.open(1, 1, accept());
        bench
    }

    /// The host sends a burst, whole or as an example.
    fn load(&mut self, session: u8, burst: Burst, packet: LoadPacket, real: bool) -> Vec<Did> {
        let packets: Vec<_> = burst.send(packet, real).collect();
        let packets = packets.into_iter();
        packets
            .flat_map(|packet| self.arrives(session, packet))
            .collect()
    }

    fn arrives(&mut self, session: u8, packet: IpPacket) -> Vec<Did> {
        self.radio(Downlink::Data {
            session: id(session),
            flow: Qfi::new(1).unwrap(),
            packet,
        })
    }

    fn counts(&self) -> TrafficCounts {
        self.phone().traffic()
    }
}

#[test]
fn a_phone_sends_bursts_and_counts_what_comes_back() {
    let mut bench = Bench::busy(traffic(&[(1, stream())]));
    assert_eq!(bench.wait(ALMOST), NOTHING);
    let did = bench.wait(MOMENT);

    let (packets, all) = sent(&did);
    assert_eq!(all, amount(2, 200));
    let asked: Vec<_> = packets
        .iter()
        .map(|packet| {
            assert_eq!((packet.octets.len(), packet.stands_for), (100, None));
            let packet = LoadPacket::decode(&packet.octets).unwrap();
            assert_eq!(packet.source, SocketAddrV4::new(PHONE_ADDRESS, port_of(0)));
            assert_eq!(packet.destination, SocketAddrV4::new(HOST, PORT));
            packet.wanted
        })
        .collect();
    assert_eq!(asked, [Some(burst(3, 200)), None]);

    let did = bench.load(1, burst(3, 200), answer(&did), true);
    let each = || received("one", amount(1, 200));
    assert_eq!(did, [each(), each(), each()]);
    let expected = TrafficCounts {
        sent: amount(2, 200),
        wanted: amount(3, 600),
        received: amount(3, 600),
        ..TrafficCounts::default()
    };
    assert_eq!(bench.counts(), expected);

    // The next one comes at the same distance.
    assert_eq!(bench.wait(ALMOST), NOTHING);
    assert_eq!(sent(&bench.wait(MOMENT)).1, amount(2, 200));
    assert_eq!(bench.counts().sent, amount(4, 400));
}

#[test]
fn an_example_counts_like_the_whole_burst() {
    let example = Traffic {
        real: false,
        ..traffic(&[(1, stream())])
    };
    let mut bench = Bench::busy(example);
    let did = bench.wait(SECOND);
    let (packets, all) = sent(&did);
    assert_eq!(all, amount(2, 200));
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].stands_for, Some(all.into()));

    let back = bench.load(1, burst(3, 200), answer(&did), false);
    assert_eq!(back, [received("one", amount(3, 600))]);

    let mut whole = Bench::busy(traffic(&[(1, stream())]));
    let did = whole.wait(SECOND);
    whole.load(1, burst(3, 200), answer(&did), true);
    assert_eq!(bench.counts(), whole.counts());
}

/// Something on the way can cut an example into parts.
#[test]
fn parts_of_an_example_count_together() {
    let mut bench = Bench::busy(traffic(&[(1, stream())]));
    let did = bench.wait(SECOND);
    let whole = burst(3, 200).send(answer(&did), false).next().unwrap();
    for (before, packets) in [(1, 2), (0, 1)] {
        let part = Example {
            before,
            ..amount(packets, packets * 200).into()
        };
        let packet = IpPacket {
            stands_for: Some(part),
            ..whole.clone()
        };
        let expected = received("one", amount(packets, packets * 200));
        assert_eq!(bench.arrives(1, packet), [expected]);
    }
    assert_eq!(bench.counts().received, bench.counts().wanted);
}

#[test]
fn a_phone_takes_only_what_it_asked_for() {
    let mut bench = Bench::busy(traffic(&[(1, stream()), (2, stream())]));
    bench.open(2, 2, accept());
    let mut did = bench.wait(SECOND);
    did.retain(|did| matches!(did, Did::Packet(session, ..) if *session == id(1)));
    let answer = answer(&did);
    let from = |source| LoadPacket { source, ..answer };
    let to = |destination| LoadPacket {
        destination,
        ..answer
    };
    let numbered = |number| LoadPacket { number, ..answer };
    let other = Ipv4Addr::new(198, 51, 100, 2);
    // Both streams have asked for three packets of 200 octets.
    for (session, burst, packet) in [
        (2, burst(1, 200), answer),
        (3, burst(1, 200), answer),
        (1, burst(7, 100), answer),
        (1, burst(3, 401), answer),
        (1, burst(1, 200), numbered(answer.number + 3)),
        (1, burst(1, 200), numbered(answer.number - 1)),
        (1, burst(1, 200), numbered(0)),
        (1, burst(1, 200), from(SocketAddrV4::new(other, PORT))),
        (1, burst(1, 200), from(SocketAddrV4::new(HOST, PORT + 1))),
        (1, burst(1, 200), to(SocketAddrV4::new(other, port_of(0)))),
        // The other stream belongs to the other session, and there is no third one.
        (
            1,
            burst(1, 200),
            to(SocketAddrV4::new(PHONE_ADDRESS, port_of(1))),
        ),
        (
            1,
            burst(1, 200),
            to(SocketAddrV4::new(PHONE_ADDRESS, port_of(2))),
        ),
    ] {
        assert_eq!(
            bench.load(session, burst, packet, false),
            [dropped(session)],
            "{burst:?} {packet:?}"
        );
    }
    assert_eq!(bench.counts().received, amount(0, 0));
    bench.load(1, burst(3, 200), answer, true);
    assert_eq!(bench.counts().received, amount(3, 600));

    let mut quiet = Bench::online();
    assert_eq!(quiet.load(1, burst(1, 200), answer, true), [dropped(1)]);
}

#[test]
fn a_packet_that_comes_again_counts_only_as_repeated() {
    let one = || amount(1, 200);
    let mut bench = Bench::busy(traffic(&[(1, stream())]));
    let first = answer(&bench.wait(SECOND));
    // The second one is late, and the third comes twice.
    for (number, expected) in [
        (0, received("one", one())),
        (2, received("one", one())),
        (2, again(one())),
        (1, received("one", one())),
        (1, again(one())),
    ] {
        let number = first.number + number;
        let packet = LoadPacket { number, ..first };
        let did = bench.load(1, burst(1, 200), packet, true);
        assert_eq!(did, [expected], "{number}");
    }
    // The next request says where its answer goes on, so that this is not taken for a copy.
    let second = answer(&bench.wait(SECOND));
    assert_eq!(second.number, first.number + 3);
    let did = bench.load(1, burst(3, 200), second, false);
    assert_eq!(did, [received("one", amount(3, 600))]);
    let did = bench.load(1, burst(3, 200), second, false);
    assert_eq!(did, [again(amount(3, 600))]);

    let counts = bench.counts();
    assert_eq!(counts.received, counts.wanted);
    assert_eq!(counts.repeated, amount(5, 1000));
}

/// The two sides draw the same, so that the stream says all.
#[test]
fn bursts_have_the_random_times_and_sizes_of_the_stream() {
    let random = Stream {
        uplink: Some(Size::Octets(Random::Exponential {
            average: 3000,
            at_most: None,
        })),
        downlink: Some(Size::Rate(Random::Fixed(100_000))),
        ..random()
    };
    let mut bench = Bench::busy(traffic(&[(1, random)]));
    let key = Key::new(7, 1);
    let mut at = Duration::ZERO;
    for number in 0..100 {
        let wait = random.wait(key, number);
        at += wait;
        assert_eq!(bench.wait(wait.saturating_sub(MOMENT)), NOTHING);
        let did = bench.wait(MOMENT);
        let (packets, all) = sent(&did);
        assert_eq!(Some(all), random.uplink(key, number).map(Burst::amount));
        let first = LoadPacket::decode(&packets[0].octets).unwrap();
        assert_eq!(first.wanted, random.downlink(key, number));
    }
    // One standard deviation of the sum is 2.9 seconds.
    assert!(at.abs_diff(100 * SECOND) < 9 * SECOND, "{at:?}");
}

/// Time has to go on even if someone asks for no pause at all.
#[test]
fn bursts_never_come_without_any_pause() {
    let endless = Stream {
        every: Random::Fixed(0),
        uplink: size(1, 100),
        downlink: None,
        ..stream()
    };
    let mut bench = Bench::busy(traffic(&[(1, endless)]));
    bench.wait(10 * MOMENT);
    assert_eq!(bench.counts().sent, amount(10, 1000));
}

#[test]
fn streams_run_side_by_side() {
    let slow = Stream {
        every: Random::Fixed(3_000_000_000),
        first: First::After(500_000_000),
        uplink: size(1, 50),
        downlink: size(1, 60),
    };
    let mut bench = Bench::busy(traffic(&[(1, stream()), (1, slow)]));
    let did = bench.wait(SECOND / 2);
    let ask = answer(&did);
    assert_eq!(ask.destination.port(), port_of(1));
    let did = bench.wait(6 * SECOND);
    let bursts = |did: &[Did], name: &str| {
        let bursts = did.iter();
        let bursts = bursts.filter(
            |did| matches!(did, Did::Reported(Event::BurstSent { stream, .. }) if **stream == *name),
        );
        bursts.count()
    };
    assert_eq!((bursts(&did, "one"), bursts(&did, "two")), (6, 2));
    let did = bench.load(1, burst(1, 60), ask, true);
    assert_eq!(did, [received("two", amount(1, 60))]);
}

/// The SMF ends session 1.
fn end_session(bench: &mut Bench) -> Vec<Did> {
    let release = ReleaseCommand {
        cause: SmCause::RegularDeactivation,
        back_off: None,
    };
    bench.smf(1, 0, release);
    bench.wait(Duration::ZERO)
}

#[test]
fn a_stream_runs_while_its_session_is_open_and_then_starts_over() {
    let first = Stream {
        first: First::After(300_000_000),
        ..random()
    };
    let mut bench = Bench::registered_with(Config {
        traffic: Some(traffic(&[(1, first)])),
        ..config()
    });
    assert_eq!(bench.wait(5 * SECOND), NOTHING);
    let mut turns = Vec::new();
    for transaction in 1..=2 {
        bench.open(1, transaction, accept());
        assert_eq!(bench.wait(299_999_999 * MOMENT), NOTHING);
        let mut waits = vec![];
        for _ in 0..5 {
            let start = bench.sim.now();
            while bench.wait(MOMENT * 1_000_000).is_empty() {}
            waits.push(bench.sim.now().since(start));
        }
        assert!(waits[0] <= MOMENT * 1_000_000, "{waits:?}");
        turns.push(waits.split_off(1));
        end_session(&mut bench);
        let counts = bench.counts();
        assert_eq!(bench.wait(5 * SECOND), NOTHING);
        assert_eq!(bench.counts(), counts);
        assert_eq!(counts.bursts_not_sent, 0);
    }
    // Not the same numbers again.
    assert_ne!(turns[0], turns[1]);
}

#[test]
fn traffic_ends_when_the_phone_leaves() {
    for command in [Command::Deregister, Command::SwitchOff] {
        let mut bench = Bench::busy(traffic(&[(1, stream())]));
        bench.tell(command.clone());
        let counts = bench.counts();
        bench.wait(10 * SECOND);
        assert_eq!(bench.counts(), counts, "{command:?}");
    }
}

#[test]
fn a_phone_stops_sending_in_time_and_still_receives() {
    let start = Bench::online().sim.now();
    let mut bench = Bench::busy(Traffic {
        until: start.after(2 * SECOND),
        ..traffic(&[(1, stream())])
    });
    let did = bench.wait(SECOND);
    sent(&did);
    // The second one would be exactly at the end.
    assert_eq!(bench.wait(10 * SECOND), NOTHING);
    let did = bench.load(1, burst(3, 200), answer(&did), false);
    assert_eq!(did, [received("one", amount(3, 600))]);
}

fn begun_by_host() -> Stream {
    Stream {
        uplink: None,
        ..random()
    }
}

/// The orders that a phone sent.
fn orders(did: &[Did]) -> Vec<Order> {
    let packets = did.iter().filter_map(|did| match did {
        Did::Packet(_, _, packet) => Order::decode(&packet.octets),
        _ => None,
    });
    packets.collect()
}

#[test]
fn a_phone_orders_a_stream_that_the_host_begins() {
    let mut bench = Bench::registered_with(Config {
        traffic: Some(Traffic {
            until: Time::ZERO.after(60 * SECOND),
            ..traffic(&[(1, stream()), (1, begun_by_host())])
        }),
        ..config()
    });
    bench.tell(Command::OpenSession {
        session: id(1),
        session_type: accept().session_type,
        dnn: None,
    });
    let start = bench.sim.now();
    let did = bench.smf_says(1, 1, accept());
    let [order] = orders(&did)[..] else {
        panic!("{did:?}");
    };
    assert_eq!(order.source, SocketAddrV4::new(PHONE_ADDRESS, port_of(1)));
    assert_eq!(order.destination, SocketAddrV4::new(HOST, ORDER_PORT));
    let schedule = order.schedule;
    assert_eq!(schedule.key, Key::new(7, 2));
    assert_eq!(schedule.start, start.since(Time::ZERO));
    assert_eq!(schedule.until, 60 * SECOND);
    assert!(schedule.real);
    let (all, None) = schedule.count(schedule.beginning()) else {
        panic!("{schedule:?}");
    };
    let ordered = Event::TrafficOrdered {
        session: id(1),
        stream: "two".into(),
    };
    assert_eq!(did.last(), Some(&Did::Reported(ordered)));
    assert_eq!(bench.counts().wanted, all);

    // Each stream has its own numbers, so what is still to come leaves no gap for the other.
    let ask = answer(&bench.wait(SECOND));
    assert_eq!(ask.number, schedule.number);
    let pushed = LoadPacket {
        destination: order.source,
        number: schedule.number,
        ..ask
    };
    for (packet, name) in [(ask, "one"), (pushed, "two")] {
        let did = bench.load(1, burst(3, 200), packet, false);
        assert_eq!(did, [received(name, amount(3, 600))]);
    }

    // It orders again with the next session.
    end_session(&mut bench);
    bench.tell(Command::OpenSession {
        session: id(1),
        session_type: accept().session_type,
        dnn: None,
    });
    let again = orders(&bench.smf_says(1, 2, accept()));
    let expected = Key {
        turn: 1,
        ..schedule.key
    };
    assert_eq!(again[0].schedule.key, expected);
    // So that what is still under way of the first one does not count for this one.
    assert_eq!(again[0].schedule.number, schedule.number + all.packets);
}

/// A stream of a run that goes on for years, at random times.
fn endless() -> Traffic {
    traffic(&[(
        1,
        Stream {
            every: Random::Uniform {
                from: 1_000_000,
                to: 2_000_000,
            },
            ..begun_by_host()
        },
    )])
}

/// It would never end if the phone counted all of it at once.
#[test]
fn a_phone_counts_a_long_stream_as_time_goes_on() {
    let mut bench = Bench::busy(endless());
    let part = 3 * Schedule::AT_ONCE as u64;
    let of = |bench: &Bench| bench.counts().wanted.packets;
    assert_eq!(of(&bench), part);
    bench.wait(SECOND);
    assert_eq!(of(&bench), part);
    // About 1.5 s for each part. It is always ahead of what the host sends.
    bench.wait(SECOND);
    assert_eq!(of(&bench), 2 * part);
    bench.wait(28 * SECOND);
    assert!((19 * part..=22 * part).contains(&of(&bench)));
    // Without the session, the host still goes on.
    end_session(&mut bench);
    let before = of(&bench);
    bench.wait(3 * SECOND);
    assert!(of(&bench) >= before + part);
}

#[test]
fn a_new_order_leaves_out_what_may_still_come_of_the_old_one() {
    let mut bench = Bench::registered_with(Config {
        traffic: Some(endless()),
        ..config()
    });
    let mut numbers = Vec::new();
    for transaction in 1..=2 {
        bench.tell(Command::OpenSession {
            session: id(1),
            session_type: accept().session_type,
            dnn: None,
        });
        let did = bench.smf_says(1, transaction, accept());
        numbers.push(orders(&did)[0].schedule.number);
        if transaction == 1 {
            end_session(&mut bench);
        }
    }
    let part = 3 * Schedule::AT_ONCE as u64;
    assert_eq!(numbers[1], numbers[0] + part + (1 << 32));
    // Only one of them is counted from now on.
    let before = bench.counts().wanted.packets;
    assert_eq!(before, 2 * part);
    bench.wait(2 * SECOND);
    assert_eq!(bench.counts().wanted.packets, before + part);
    bench.wait(28 * SECOND);
    let more = bench.counts().wanted.packets - before;
    assert!((19 * part..=22 * part).contains(&more), "{more}");
}

#[test]
fn a_phone_orders_nothing_if_nothing_would_come() {
    let mut bench = Bench::busy(Traffic {
        until: Time::ZERO.after(SECOND / 4),
        ..traffic(&[(1, begun_by_host())])
    });
    assert_eq!(bench.wait(SECOND), NOTHING);
    assert_eq!(bench.counts(), TrafficCounts::default());
}

/// A session without IPv4 cannot carry it.
#[test]
fn a_phone_says_what_it_cannot_send() {
    for stream in [stream(), begun_by_host()] {
        let mut bench = Bench::registered_with(Config {
            traffic: Some(traffic(&[(1, stream)])),
            ..config()
        });
        let accept = EstablishmentAccept {
            session_type: SessionType::Ipv6,
            address: Some(PduAddress::V6([1; 8])),
            ..accept()
        };
        bench.open(1, 1, accept);
        bench.wait(SECOND);
        let expected = TrafficCounts {
            bursts_not_sent: 1,
            ..TrafficCounts::default()
        };
        assert_eq!(bench.counts(), expected, "{stream:?}");
    }
}

#[test]
fn a_saved_phone_goes_on_with_its_traffic() {
    let mut bench = Bench::busy(traffic(&[(1, random()), (1, stream())]));
    bench.wait(5 * SECOND);
    let mut saved = Bench::online();
    let text = serde_json::to_string(&bench.sim).unwrap();
    let restored: Sim<Phone> = serde_json::from_str(&text).unwrap();
    saved.sim = restored;
    let did = bench.wait(20 * SECOND);
    assert!(did.len() > 10);
    assert_eq!(saved.wait(20 * SECOND), did);
    assert_eq!(saved.counts(), bench.counts());
}

/// A phone with session 1 and this traffic, which keeps to the rates of its sessions.
fn keeping_to_rates(stream: Stream, real: bool) -> Bench {
    let mut bench = Bench::registered_with(Config {
        enforces_rates: true,
        traffic: Some(Traffic {
            real,
            ..traffic(&[(1, stream)])
        }),
        ..config()
    });
    bench.open(1, 1, accept());
    bench
}

fn above(packets: u64, octets: u64) -> Did {
    Did::Reported(Event::AboveRate {
        session: id(1),
        slice: None,
        amount: amount(packets, octets),
    })
}

/// The session may send 1 Mbit/s, so 250,000 octets in two seconds (TS 24.501 §6.2.5.1.2).
#[test]
fn sends_no_more_than_the_session_may() {
    let large = Stream {
        uplink: size(300, 1000),
        downlink: None,
        ..stream()
    };

    // One message for all: those that fit go on.
    let mut bench = keeping_to_rates(large, false);
    let mut did = bench.wait(SECOND);
    assert_eq!(did.remove(0), above(50, 50_000));
    let (packets, all) = sent(&did);
    assert_eq!(all, amount(250, 250_000));
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].amount(), all);
    // Half of that is free again a second later.
    let mut did = bench.wait(SECOND);
    assert_eq!(did.remove(0), above(175, 175_000));
    assert_eq!(sent(&did).0[0].amount(), amount(125, 125_000));
    assert_eq!(bench.counts().sent, amount(375, 375_000));

    // Each packet by itself.
    let mut bench = keeping_to_rates(large, true);
    let mut did = bench.wait(SECOND);
    did.retain(|did| *did != above(1, 1000));
    let (packets, all) = sent(&did);
    assert_eq!((packets.len(), all), (250, amount(250, 250_000)));
    // A ping is a packet like any other. It gets no answer.
    let to = HOST;
    let ping = |session| Command::Ping { session, to };
    assert_eq!(bench.tell(ping(id(1))), [above(1, 84)]);

    // Another session has its own limit.
    bench.open(2, 2, accept());
    let did = bench.tell(ping(id(2)));
    assert!(matches!(did[..], [Did::Packet(..)]), "{did:?}");
}

/// The host never hears of a burst that was dropped whole, so nobody waits for its answer.
#[test]
fn what_is_above_the_rate_is_neither_sent_nor_wanted() {
    let soon = Duration::from_millis(1);
    let stream = Stream {
        every: Random::Fixed(1_000_000),
        uplink: size(300, 1000),
        ..stream()
    };
    let is_dropped = |did: &Did| matches!(did, Did::Reported(Event::AboveRate { .. }));
    for real in [true, false] {
        let mut bench = keeping_to_rates(stream, real);
        let mut did = bench.wait(soon);
        let first = answer(&did).number;
        did.retain(|did| !is_dropped(did));
        assert_eq!(sent(&did).1, amount(250, 250_000));
        let expected = TrafficCounts {
            sent: amount(250, 250_000),
            wanted: amount(3, 600),
            ..TrafficCounts::default()
        };
        assert_eq!(bench.counts(), expected);
        let did = bench.wait(soon);
        assert!(!did.is_empty() && did.iter().all(is_dropped), "{did:?}");
        assert_eq!(bench.counts(), expected);
        // Those that it did not ask for leave no gap in the numbers.
        let did = bench.wait(20 * soon);
        assert_eq!(answer(&did).number, first + 3);
    }
}

/// The host does not begin a stream if nobody could tell it to.
#[test]
fn an_order_above_the_rate_asks_for_nothing() {
    let begun_by_host = Stream {
        uplink: None,
        ..stream()
    };
    let mut bench = Bench::registered_with(Config {
        enforces_rates: true,
        traffic: Some(Traffic {
            until: Time::ZERO.after(10 * SECOND),
            ..traffic(&[(1, begun_by_host); 3])
        }),
        ..config()
    });
    // 250 octets in two seconds, which is too little for three orders at once.
    let mut accepted = accept();
    accepted.ambr.uplink = BitRate::new(1000).unwrap();
    bench.open(1, 1, accepted);
    let TrafficCounts { sent, wanted, .. } = bench.counts();
    assert!((1..3).contains(&sent.packets), "{sent:?}");
    assert_eq!(wanted.packets, sent.packets * 27, "{wanted:?}");
}

/// The rate of a session is not about such a flow (TS 23.501 §5.7.2.6).
#[test]
fn a_guaranteed_flow_is_not_held_to_the_rate_of_the_session() {
    let large = Stream {
        uplink: size(1000, 1000),
        ..stream()
    };
    let mut bench = Bench::registered_with(Config {
        enforces_rates: true,
        traffic: Some(traffic(&[(1, large)])),
        ..config()
    });
    let mut accepted = accept();
    let rate = accepted.ambr.uplink;
    accepted.flows[0].rates = Some(FlowRates {
        guaranteed_downlink: rate,
        guaranteed_uplink: rate,
        maximum_downlink: rate,
        maximum_uplink: rate,
    });
    accepted.flows[0].five_qi = FiveQi::new(1).unwrap();
    bench.open(1, 1, accepted);
    let did = bench.wait(SECOND);
    assert_eq!(sent(&did).1, amount(1000, 1_000_000));
}

#[test]
fn sends_everything_if_it_does_not_enforce_rates() {
    let large = Stream {
        uplink: size(1000, 1000),
        downlink: None,
        ..stream()
    };
    let mut bench = Bench::busy(Traffic {
        real: false,
        ..traffic(&[(1, large)])
    });
    let did = bench.wait(SECOND);
    let (packets, all) = sent(&did);
    assert_eq!(packets[0].amount(), all);
}

/// TS 24.501 §6.2.5.1.3. The second stream has a flow of its own, and the ping goes with the rest.
#[test]
fn a_stream_leaves_in_the_flow_of_its_rule() {
    let begun_by_host = Stream {
        uplink: None,
        ..stream()
    };
    let mut bench = Bench::registered_with(Config {
        traffic: Some(Traffic {
            until: Time::ZERO.after(10 * SECOND),
            ..traffic(&[(1, stream()), (1, stream()), (1, begun_by_host)])
        }),
        ..config()
    });
    let mut accepted = accept();
    for (id, stream) in [(2, 1), (3, 2)] {
        let filter = PacketFilter {
            id: 0,
            direction: Direction::Both,
            matches: packets_of(stream).into(),
        };
        accepted.qos_rules.push(QosRule {
            id,
            default: false,
            filters: vec![filter],
            precedence: id,
            flow: Qfi::new(5 + stream).unwrap(),
        });
    }
    bench.tell(Command::OpenSession {
        session: id(1),
        session_type: accepted.session_type,
        dnn: None,
    });
    let mut did = bench.smf_says(1, 1, accepted);
    did.extend(bench.wait(SECOND));
    let to = HOST;
    did.extend(bench.tell(Command::Ping { session: id(1), to }));
    let sent = did.iter().filter_map(|did| match did {
        Did::Packet(_, flow, packet) => {
            let header = Ipv4Header::decode(&packet.octets).unwrap();
            Some((header.ports.map(|(from, _)| from), flow.get()))
        }
        _ => None,
    });
    let port = |stream| Some(port_of(stream));
    let expected = [
        (port(2), 7),
        (port(0), 5),
        (port(0), 5),
        (port(1), 6),
        (port(1), 6),
        (None, 5),
    ];
    assert_eq!(sent.collect::<Vec<_>>(), expected);
}
