//! What the data network does with packets. The test plays the UPF.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use rusty_core_codec::{
    icmp::{Echo, EchoKind},
    load::{Burst, LoadPacket},
    traffic::{Amount, Example, IpPacket},
};
use rusty_core_data_network::{Config, DataNetwork, Event, Timer};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;

const NETWORK: NodeId = NodeId::new(1, 0);
const UPF: NodeId = NodeId::new(2, 0);
const OTHER_UPF: NodeId = NodeId::new(2, 1);
const OTHER: NodeId = NodeId::new(3, 0);
const HOST: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1));
const PHONE: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
const HOST_V6: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xDB8, 1, 0, 0, 0, 0, 1));
const PHONE_V6: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xDB8, 2, 0, 0, 0, 0, 2));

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
    reports: Vec<Event>,
}

impl Observer<DataNetwork> for Log {
    fn event(&mut self, event: &RunEvent<'_, IpPacket, Timer, Event>) {
        match event.kind {
            EventKind::Sent { to, message } => self.sent.push((to, message.with_keys().clone())),
            EventKind::Reported(report) => self.reports.push(report.clone()),
            _ => {}
        }
    }
}

fn packet(octets: Vec<u8>, stands_for: Option<Amount>) -> IpPacket {
    let stands_for = stands_for.map(Into::into);
    IpPacket { octets, stands_for }
}

/// What the data network does with a packet from this node.
fn after(from: NodeId, packet: IpPacket) -> Log {
    let network = DataNetwork::new(Config {
        upfs: [UPF, OTHER_UPF].into(),
        hosts: [HOST, HOST_V6].into(),
    });
    let mut sim = Sim::new(1);
    sim.insert(NETWORK, network, Time::ZERO).unwrap();
    sim.send(from, NETWORK, packet, &mut ());
    let mut log = Log::default();
    sim.run_until(Time::ZERO, &mut log);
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

const LOAD: LoadPacket = LoadPacket {
    source: PHONE,
    destination: HOST,
    wanted: None,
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
        source: HOST,
        destination: PHONE,
        wanted: None,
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

#[test]
fn a_host_answers_ipv6_from_its_ipv6_address() {
    let ping = Echo {
        source: PHONE_V6,
        destination: HOST_V6,
        ..PING
    };
    let log = after(UPF, packet(ping.encode().unwrap(), None));
    let reply = packet(ping.reply().encode().unwrap(), None);
    assert_eq!(log.sent, [(UPF, reply)]);
    assert_eq!(log.reports, [Event::PingAnswered { from: PHONE_V6 }]);

    let asking = LoadPacket {
        source: PHONE_V6,
        destination: HOST_V6,
        wanted: Some(burst(1, 32)),
    };
    let log = after(UPF, load(asking, true));
    let answer = LoadPacket {
        source: HOST_V6,
        destination: PHONE_V6,
        wanted: None,
    };
    // Test packets of IPv6 are larger than the smallest ones of IPv4.
    let wanted = burst(1, 32).fitting(PHONE_V6);
    let answers: Vec<_> = wanted.send(answer, true).collect();
    assert_eq!(log.sent, [(UPF, answers[0].clone())]);
    let to = PHONE_V6;
    let amount = wanted.amount();
    assert_eq!(log.reports[1], Event::TrafficSent { to, amount });
}

#[test]
fn everything_else_is_dropped() {
    let to_nobody = Echo {
        destination: IpAddr::V4(Ipv4Addr::new(198, 51, 100, 2)),
        ..PING
    };
    let to_itself = Echo {
        source: HOST,
        destination: HOST,
        ..PING.reply()
    };
    let destination = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 2));
    let elsewhere = LoadPacket {
        destination,
        wanted: Some(burst(3, 200)),
        ..LOAD
    };
    let elsewhere = load(elsewhere, true);
    for (from, octets, report) in [
        (UPF, to_nobody.encode().unwrap(), Event::Dropped),
        // An answer to an answer would never end.
        (UPF, to_itself.encode().unwrap(), Event::Dropped),
        (UPF, elsewhere.octets, Event::Dropped),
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
