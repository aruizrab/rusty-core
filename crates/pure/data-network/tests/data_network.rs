//! What the data network does with packets. The test plays the UPF.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{
    net::{Ipv4Addr, SocketAddrV4},
    time::Duration,
};

use rusty_core_codec::{
    icmp::{Echo, EchoKind},
    load::{Burst, LoadPacket, PORT, port_of},
    stream::{First, Key, ORDER_PORT, Order, Schedule, Size, Stream},
    traffic::{Amount, Example, IpPacket},
};
use rusty_core_data_network::{Config, DataNetwork, Event, Timer};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_types::Random;

const NETWORK: NodeId = NodeId::new(1, 0);
const UPF: NodeId = NodeId::new(2, 0);
const OTHER_UPF: NodeId = NodeId::new(2, 1);
const OTHER: NodeId = NodeId::new(3, 0);
const HOST: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
const PHONE: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);

const PING: Echo<'_> = Echo {
    kind: EchoKind::Request,
    source: PHONE,
    destination: HOST,
    identifier: 5,
    sequence: 6,
    data: b"data",
};

#[derive(Default)]
struct Log {
    sent: Vec<(NodeId, IpPacket)>,
    /// When each of them was sent.
    times: Vec<Time>,
    reports: Vec<Event>,
}

impl Observer<DataNetwork> for Log {
    fn event(&mut self, event: &RunEvent<'_, IpPacket, Timer, Event>) {
        match event.kind {
            EventKind::Sent { to, message } => {
                self.sent.push((to, message.with_keys().clone()));
                self.times.push(event.time);
            }
            EventKind::Reported(report) => self.reports.push(report.clone()),
            _ => {}
        }
    }
}

fn packet(octets: Vec<u8>, stands_for: Option<Amount>) -> IpPacket {
    let stands_for = stands_for.map(Into::into);
    IpPacket {
        octets,
        stands_for,
        departure: None,
    }
}

/// What the data network does with a packet from this node.
fn after(from: NodeId, packet: IpPacket) -> Log {
    after_all([(Time::ZERO, from, packet)], Time::ZERO)
}

/// What the data network does up to a time with these packets.
fn after_all(packets: impl IntoIterator<Item = (Time, NodeId, IpPacket)>, until: Time) -> Log {
    let network = DataNetwork::new(Config {
        upfs: [UPF, OTHER_UPF].into(),
        host: HOST,
        takes_orders: true,
    });
    let mut sim = Sim::new(1);
    sim.insert(NETWORK, network, Time::ZERO).unwrap();
    let mut log = Log::default();
    for (at, from, packet) in packets {
        sim.run_until(at, &mut log);
        sim.send(from, NETWORK, packet, &mut ());
    }
    sim.run_until(until, &mut log);
    log
}

#[test]
fn a_ping_is_answered_through_the_upf_that_it_came_from() {
    let many = Some(Amount {
        packets: 1000,
        octets: 32_000,
    });
    for (upf, stands_for) in [(UPF, None), (UPF, many), (OTHER_UPF, None)] {
        let log = after(upf, packet(PING.encode().unwrap(), stands_for));

        let reply = Echo {
            kind: EchoKind::Reply,
            source: HOST,
            destination: PHONE,
            ..PING
        };
        let reply = packet(reply.encode().unwrap(), stands_for);
        assert_eq!(log.sent, [(upf, reply)]);
        assert_eq!(log.reports, [Event::PingAnswered { from: PHONE }]);
    }
}

const FROM: SocketAddrV4 = SocketAddrV4::new(PHONE, PORT + 3);
const TO: SocketAddrV4 = SocketAddrV4::new(HOST, PORT);

const LOAD: LoadPacket = LoadPacket {
    source: FROM,
    destination: TO,
    wanted: None,
    number: 70,
};

fn burst(packets: u16, octets: u16) -> Burst {
    Burst::new(packets, octets).unwrap()
}

fn load(packet: LoadPacket, real: bool) -> IpPacket {
    burst(5, 100).send(packet, real).next().unwrap()
}

#[test]
fn only_the_first_part_of_a_burst_is_answered() {
    let asking = LoadPacket {
        wanted: Some(burst(3, 200)),
        ..LOAD
    };
    for (before, answers) in [(0, 1), (2, 0)] {
        let mut part = load(asking, false);
        let amount = Amount {
            packets: 2,
            octets: 200,
        };
        part.stands_for = Some(Example {
            amount,
            before,
            over_ns: 0,
        });
        let log = after(UPF, part);
        assert_eq!(log.sent.len(), answers);
        let received = Event::TrafficReceived {
            from: PHONE,
            amount,
        };
        assert_eq!(log.reports[0], received);
        assert_eq!(log.reports.len(), 1 + answers);
    }
}

#[test]
fn traffic_is_answered_with_what_it_asks_for() {
    let wanted = burst(3, 200);
    let asking = LoadPacket {
        wanted: Some(wanted),
        ..LOAD
    };
    let answer = LoadPacket {
        source: TO,
        destination: FROM,
        ..LOAD
    };
    for (upf, real, received, messages) in
        [(UPF, true, (1, 100), 3), (OTHER_UPF, false, (5, 500), 1)]
    {
        let log = after(upf, load(asking, real));
        let answers: Vec<_> = (wanted.send(answer, real).map(|packet| (upf, packet))).collect();
        assert_eq!(answers.len(), messages);
        assert_eq!(log.sent, answers);
        let (packets, octets) = received;
        let reports = [
            Event::TrafficReceived {
                from: PHONE,
                amount: Amount { packets, octets },
            },
            Event::TrafficSent {
                to: PHONE,
                amount: wanted.amount(),
            },
        ];
        assert_eq!(log.reports, reports);
    }
}

#[test]
fn traffic_that_asks_for_nothing_gets_nothing() {
    let log = after(UPF, load(LOAD, true));
    assert_eq!(log.sent, []);
    let amount = Amount {
        packets: 1,
        octets: 100,
    };
    let from = PHONE;
    assert_eq!(log.reports, [Event::TrafficReceived { from, amount }]);
}

fn second(number: u64) -> Time {
    Time::ZERO.after(Duration::from_secs(number))
}

/// Two packets of 100 octets every five seconds until 21 s.
fn order(phone: Ipv4Addr) -> Order {
    Order {
        source: SocketAddrV4::new(phone, port_of(3)),
        destination: SocketAddrV4::new(HOST, ORDER_PORT),
        schedule: Schedule {
            stream: Stream {
                every: Random::Fixed(5_000_000_000),
                first: First::Every,
                uplink: None,
                downlink: Some(Size::Packets(Random::Fixed(2), Random::Fixed(100))),
            },
            key: Key::new(u32::from(phone).into(), 1),
            start: Duration::from_secs(1),
            until: Duration::from_secs(21),
            real: true,
            number: 100,
            burst: 0,
            revision: 0,
            is_habit: false,
        },
    }
}

/// The packets of a burst to a phone, from this number on.
fn pushed(phone: Ipv4Addr, burst: Burst, number: u64, real: bool) -> Vec<(NodeId, IpPacket)> {
    let packet = LoadPacket {
        source: TO,
        destination: SocketAddrV4::new(phone, port_of(3)),
        wanted: None,
        number,
    };
    let packets = burst.send(packet, real);
    packets.map(|packet| (OTHER_UPF, packet)).collect()
}

/// What happens until this time with these orders, which arrive at these seconds.
fn after_orders<const N: usize>(orders: [(u64, Order); N], until: Time) -> Log {
    let orders = orders.map(|(at, order)| (second(at), OTHER_UPF, order.encode()));
    after_all(orders, until)
}

#[test]
fn an_order_brings_traffic_until_its_end() {
    let log = after_orders([(1, order(PHONE))], second(60));
    // The end itself does not count.
    let expected = [6, 6, 11, 11, 16, 16].map(second);
    assert_eq!(log.times, expected);
    assert_eq!(
        log.sent,
        [100, 102, 104]
            .map(|number| pushed(PHONE, burst(2, 100), number, true))
            .concat()
    );
    let sent = Event::TrafficSent {
        to: PHONE,
        amount: burst(2, 100).amount(),
    };
    let mut reports = vec![Event::TrafficOrdered { by: PHONE }];
    reports.extend(vec![sent; 3]);
    assert_eq!(log.reports, reports);
}

/// The phone knows from its order what will come.
#[test]
fn random_streams_bring_what_the_order_says() {
    for size in [
        Size::Octets(Random::Exponential {
            average: 3000,
            at_most: None,
        }),
        Size::Rate(Random::Uniform {
            from: 10_000,
            to: 90_000,
        }),
    ] {
        for is_real in [false, true] {
            let mut order = order(PHONE);
            order.schedule.stream = Stream {
                every: Random::Exponential {
                    average: 1_000_000_000,
                    at_most: None,
                },
                first: First::Within,
                uplink: None,
                downlink: Some(size),
            };
            order.schedule.until = Duration::from_secs(1001);
            order.schedule.real = is_real;
            let log = after_orders([(1, order)], second(1100));
            let sum = |all: Amount, (_, packet): &(_, IpPacket)| all.plus(packet.amount());
            let sent = log.sent.iter().fold(Amount::default(), sum);
            let expected = order.schedule.count(order.schedule.beginning());
            // All of it at once, because it is less than the most.
            assert_eq!((sent, None), expected);
            let bursts = log.reports.len() - 1;
            assert!((900..1100).contains(&bursts), "{bursts}");
            assert_eq!(log.sent.len() == bursts, !is_real);
        }
    }
}

/// It is late when the bursts at 6 s and 11 s are due.
#[test]
fn a_late_order_brings_what_is_due_at_once() {
    let log = after_orders([(12, order(PHONE))], second(60));
    assert_eq!(log.times, [12, 12, 12, 12, 16, 16].map(second));
}

#[test]
fn a_copy_of_an_order_changes_nothing() {
    let once = after_orders([(1, order(PHONE))], second(60));
    // The last burst is sent at 16 s, and the stream ends at 21 s.
    for again in [7, 17, 30] {
        let twice = after_orders([(1, order(PHONE)), (again, order(PHONE))], second(60));
        assert_eq!(twice.sent, once.sent);
        assert_eq!(twice.times, once.times);
    }
}

#[test]
fn a_new_order_of_a_phone_replaces_only_its_own() {
    let other = Ipv4Addr::new(10, 0, 0, 2);
    let mut new = order(PHONE);
    new.schedule.key.turn = 1;
    new.schedule.stream.every = Random::Fixed(8_000_000_000);
    // It has another address now.
    let moved = Ipv4Addr::new(10, 0, 0, 3);
    new.source.set_ip(moved);
    // The first order comes again in the end, and again.
    let orders = [order(PHONE), order(other), order(other), new, order(PHONE)];
    let log = after_orders(orders.map(|order| (1, order)), second(13));
    let expected = [
        pushed(other, burst(2, 100), 100, true),
        pushed(moved, burst(2, 100), 100, true),
        pushed(other, burst(2, 100), 102, true),
    ];
    assert_eq!(log.sent, expected.concat());
    assert_eq!(log.times, [6, 6, 9, 9, 11, 11].map(second));
}

/// With strangers, because every order takes memory and time for as long as it says.
#[test]
fn a_host_can_refuse_all_orders() {
    let mut sim = Sim::new(1);
    let network = DataNetwork::new(Config {
        upfs: [UPF].into(),
        host: HOST,
        takes_orders: false,
    });
    sim.insert(NETWORK, network, Time::ZERO).unwrap();
    let mut log = Log::default();
    sim.run_until(second(1), &mut log);
    sim.send(UPF, NETWORK, order(PHONE).encode(), &mut ());
    sim.send(UPF, NETWORK, packet(PING.encode().unwrap(), None), &mut ());
    sim.run_until(second(60), &mut log);
    let answered = Event::PingAnswered { from: PHONE };
    assert_eq!(log.reports, [Event::Dropped, answered]);
}

#[test]
fn everything_else_is_dropped() {
    let to_nobody = Echo {
        destination: Ipv4Addr::new(198, 51, 100, 2),
        ..PING
    };
    let to_itself = Echo {
        source: HOST,
        destination: HOST,
        ..PING.reply()
    };
    let nobody = Ipv4Addr::new(198, 51, 100, 2);
    let elsewhere = LoadPacket {
        destination: SocketAddrV4::new(nobody, PORT),
        wanted: Some(burst(3, 200)),
        ..LOAD
    };
    let elsewhere = load(elsewhere, true);
    let order_elsewhere = Order {
        destination: SocketAddrV4::new(nobody, ORDER_PORT),
        ..order(PHONE)
    };
    for (from, octets, report) in [
        (UPF, to_nobody.encode().unwrap(), Event::Dropped),
        // An answer to an answer would never end.
        (UPF, to_itself.encode().unwrap(), Event::Dropped),
        (UPF, elsewhere.octets, Event::Dropped),
        (UPF, order_elsewhere.encode().octets, Event::Dropped),
        (UPF, vec![0x45; 28], Event::Dropped),
        (UPF, vec![], Event::Dropped),
        (
            OTHER,
            PING.encode().unwrap(),
            Event::Unexpected { from: OTHER },
        ),
    ] {
        let log = after(from, packet(octets, None));
        assert_eq!(log.sent, []);
        assert_eq!(log.reports, [report]);
    }
}
