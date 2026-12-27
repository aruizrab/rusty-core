//! What the data network does with packets. The test plays the UPF.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{net::Ipv4Addr, time::Duration};

use rusty_core_codec::{
    icmp::{Echo, EchoKind},
    load::{Burst, LoadPacket},
    push::{Push, PushOrder, Schedule},
    traffic::{Amount, IpPacket},
};
use rusty_core_data_network::{Config, DataNetwork, Event, Timer};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;

const NETWORK: NodeId = NodeId::new(1, 0);
const UPF: NodeId = NodeId::new(2, 0);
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
    /// When.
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
    IpPacket { octets, stands_for }
}

/// What the data network does with a packet from this node.
fn after(from: NodeId, packet: IpPacket) -> Log {
    after_all([(Time::ZERO, from, packet)], Time::ZERO)
}

/// What the data network does up to a time with these packets.
fn after_all(packets: impl IntoIterator<Item = (Time, NodeId, IpPacket)>, until: Time) -> Log {
    let network = DataNetwork::new(Config {
        upf: UPF,
        host: HOST,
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
fn a_ping_is_answered_through_the_upf() {
    let many = Some(Amount {
        packets: 1000,
        octets: 32_000,
    });
    for stands_for in [None, many] {
        let log = after(UPF, packet(PING.encode().unwrap(), stands_for));

        let reply = Echo {
            kind: EchoKind::Reply,
            source: HOST,
            destination: PHONE,
            ..PING
        };
        let reply = packet(reply.encode().unwrap(), stands_for);
        assert_eq!(log.sent, [(UPF, reply)]);
        assert_eq!(log.reports, [Event::PingAnswered { from: PHONE }]);
    }
}

const LOAD: LoadPacket = LoadPacket {
    source: PHONE,
    destination: HOST,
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
fn traffic_is_answered_with_what_it_asks_for() {
    let wanted = burst(3, 200);
    let asking = LoadPacket {
        wanted: Some(wanted),
        ..LOAD
    };
    let answer = LoadPacket {
        source: HOST,
        destination: PHONE,
        wanted: None,
        number: 70,
    };
    for (real, received, messages) in [(true, (1, 100), 3), (false, (5, 500), 1)] {
        let log = after(UPF, load(asking, real));
        let answers: Vec<_> = (wanted.send(answer, real).map(|packet| (UPF, packet))).collect();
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
fn order(phone: Ipv4Addr) -> PushOrder {
    PushOrder {
        source: phone,
        destination: HOST,
        schedule: Schedule {
            push: Push::new(burst(2, 100), Duration::from_secs(5)).unwrap(),
            start: Duration::from_secs(1),
            until: Duration::from_secs(21),
            random: None,
            real: true,
            first: 100,
        },
    }
}

/// The packets of a burst to a phone, from this number on.
fn pushed(phone: Ipv4Addr, burst: Burst, number: u64, real: bool) -> Vec<(NodeId, IpPacket)> {
    let packet = LoadPacket {
        source: HOST,
        destination: phone,
        wanted: None,
        number,
    };
    burst
        .send(packet, real)
        .map(|packet| (UPF, packet))
        .collect()
}

#[test]
fn an_order_brings_traffic_until_its_end() {
    let log = after_all([(second(1), UPF, order(PHONE).encode())], second(60));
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
    let mut reports = vec![Event::Ordered { by: PHONE }];
    reports.extend(vec![sent; 3]);
    assert_eq!(log.reports, reports);
}

#[test]
fn an_order_can_ask_for_examples() {
    let mut order = order(PHONE);
    order.schedule.real = false;
    let log = after_all([(second(1), UPF, order.encode())], second(6));
    assert_eq!(log.sent, pushed(PHONE, burst(2, 100), 100, false));
}

/// It is late when the bursts at 6 s and 11 s are due.
#[test]
fn a_late_order_brings_what_is_due_at_once() {
    let log = after_all([(second(12), UPF, order(PHONE).encode())], second(60));
    assert_eq!(log.times, [12, 12, 12, 12, 16, 16].map(second));
}

#[test]
fn a_new_order_of_a_phone_replaces_only_its_own() {
    let other = Ipv4Addr::new(10, 0, 0, 2);
    let mut new = order(PHONE);
    new.schedule.push = Push::new(burst(1, 60), Duration::from_secs(8)).unwrap();
    let orders = [order(PHONE), order(other), new];
    let log = after_all(
        orders.map(|order| (second(1), UPF, order.encode())),
        second(13),
    );
    let mut expected = pushed(other, burst(2, 100), 100, true);
    expected.extend(pushed(PHONE, burst(1, 60), 100, true));
    expected.extend(pushed(other, burst(2, 100), 102, true));
    assert_eq!(log.sent, expected);
    assert_eq!(log.times, [6, 6, 9, 11, 11].map(second));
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
    let destination = Ipv4Addr::new(198, 51, 100, 2);
    let elsewhere = LoadPacket {
        destination,
        wanted: Some(burst(3, 200)),
        ..LOAD
    };
    let elsewhere = load(elsewhere, true);
    let order_elsewhere = PushOrder {
        destination,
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
