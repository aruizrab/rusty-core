//! The traffic of a phone against a scripted network.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod online;

use std::net::Ipv4Addr;
use std::time::Duration;

use common::{Bench, Did, config};
use online::{HOST, PHONE_ADDRESS, accept, id};
use rusty_core_codec::{
    load::{Burst, LoadPacket},
    nas::sm::{ReleaseCommand, SmCause},
    session::{FiveQi, FlowRates},
    traffic::{Amount, IpPacket},
};
use rusty_core_node::Time;
use rusty_core_sim::Sim;
use rusty_core_types::Qfi;
use rusty_core_ue::{
    Command, Config, Downlink, Event, Phone, SendFailure, Timing, Traffic, TrafficCounts,
};

const NOTHING: [Did; 0] = [];
const SECOND: Duration = Duration::from_secs(1);
const MOMENT: Duration = Duration::from_nanos(1);
/// A moment less than a second.
const ALMOST: Duration = Duration::from_nanos(999_999_999);

fn burst(packets: u16, octets: u16) -> Burst {
    Burst::new(packets, octets).unwrap()
}

/// Every second, two packets of 100 octets, for which it gets three of 200.
fn traffic() -> Traffic {
    Traffic {
        every: SECOND,
        timing: Timing::Steady,
        uplink: burst(2, 100),
        downlink: Some(burst(3, 200)),
        real: true,
    }
}

fn amount(packets: u64, octets: u64) -> Amount {
    Amount { packets, octets }
}

/// What the host sends back.
fn answer() -> LoadPacket {
    LoadPacket {
        source: HOST,
        destination: PHONE_ADDRESS,
        wanted: None,
    }
}

fn dropped(session: u8) -> Did {
    let session = id(session);
    Did::Reported(Event::PacketDropped { session })
}

fn received(amount: Amount) -> Did {
    let session = id(1);
    Did::Reported(Event::TrafficReceived { session, amount })
}

/// The packets that the phone sent, all in flow 5 of session 1, and how much it says that
/// it was.
fn sent(did: &[Did]) -> (Vec<&IpPacket>, Amount) {
    let [
        packets @ ..,
        Did::Reported(Event::BurstSent { session, amount }),
    ] = did
    else {
        panic!("no burst: {did:?}");
    };
    assert_eq!(*session, id(1));
    let packets = packets.iter().map(|did| match did {
        Did::Packet(session, flow, packet) if *session == id(1) && flow.get() == 5 => packet,
        other => panic!("{other:?}"),
    });
    (packets.collect(), *amount)
}

impl Bench {
    fn start(&mut self, traffic: Traffic, until: Time) -> Vec<Did> {
        self.tell(Command::StartTraffic {
            session: id(1),
            to: HOST,
            traffic,
            until,
        })
    }

    /// A phone with a session and this traffic.
    fn busy(traffic: Traffic) -> Self {
        let mut bench = Self::online();
        assert_eq!(bench.start(traffic, Time::MAX), NOTHING);
        bench
    }

    /// The host sends a burst, whole or as an example.
    fn load(&mut self, session: u8, burst: Burst, packet: LoadPacket, real: bool) -> Vec<Did> {
        let session = id(session);
        let packets: Vec<_> = burst.send(packet, real).collect();
        let packets = packets.into_iter();
        packets
            .flat_map(|packet| {
                self.radio(Downlink::Data {
                    session,
                    flow: Qfi::new(1).unwrap(),
                    packet,
                })
            })
            .collect()
    }

    fn counts(&self) -> TrafficCounts {
        self.phone().traffic()
    }
}

#[test]
fn a_phone_sends_bursts_and_counts_what_comes_back() {
    let mut bench = Bench::busy(traffic());
    assert_eq!(bench.wait(ALMOST), NOTHING);
    let did = bench.wait(MOMENT);

    let (packets, all) = sent(&did);
    assert_eq!(all, amount(2, 200));
    let asked: Vec<_> = packets
        .iter()
        .map(|packet| {
            assert_eq!((packet.octets.len(), packet.stands_for), (100, None));
            let packet = LoadPacket::decode(&packet.octets).unwrap();
            assert_eq!((packet.source, packet.destination), (PHONE_ADDRESS, HOST));
            packet.wanted
        })
        .collect();
    assert_eq!(asked, [Some(burst(3, 200)), None]);

    let did = bench.load(1, burst(3, 200), answer(), true);
    let each = || received(amount(1, 200));
    assert_eq!(did, [each(), each(), each()]);
    let expected = TrafficCounts {
        sent: amount(2, 200),
        wanted: amount(3, 600),
        received: amount(3, 600),
        bursts_not_sent: 0,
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
        ..traffic()
    };
    let mut bench = Bench::busy(example);
    let did = bench.wait(SECOND);
    let (packets, all) = sent(&did);
    assert_eq!(all, amount(2, 200));
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].stands_for, Some(all.into()));

    let did = bench.load(1, burst(3, 200), answer(), false);
    assert_eq!(did, [received(amount(3, 600))]);

    let mut whole = Bench::busy(traffic());
    whole.wait(SECOND);
    whole.load(1, burst(3, 200), answer(), true);
    assert_eq!(bench.counts(), whole.counts());
}

#[test]
fn a_phone_takes_only_what_it_asked_for() {
    let other = Ipv4Addr::new(198, 51, 100, 2);
    let mut early = Bench::busy(traffic());
    assert_eq!(early.load(1, burst(1, 200), answer(), true), [dropped(1)]);

    let mut bench = Bench::online();
    bench.open(2, 2, accept());
    bench.start(traffic(), Time::MAX);
    bench.wait(SECOND);
    for (session, burst, packet) in [
        (2, burst(1, 200), answer()),
        (3, burst(1, 200), answer()),
        (1, burst(4, 100), answer()),
        (1, burst(3, 201), answer()),
        (
            1,
            burst(1, 200),
            LoadPacket {
                source: other,
                ..answer()
            },
        ),
        (
            1,
            burst(1, 200),
            LoadPacket {
                destination: other,
                ..answer()
            },
        ),
    ] {
        assert_eq!(
            bench.load(session, burst, packet, false),
            [dropped(session)],
            "{burst:?} {packet:?}"
        );
    }
    assert_eq!(bench.counts().received, amount(0, 0));

    // All of it, and no more.
    bench.load(1, burst(3, 200), answer(), true);
    assert_eq!(bench.counts().received, amount(3, 600));
    assert_eq!(bench.load(1, burst(1, 200), answer(), true), [dropped(1)]);
}

/// The average is every second. Of 1,000 waits, the sum differs by 18 seconds (one standard
/// deviation).
#[test]
fn random_bursts_come_at_different_times() {
    let random = Traffic {
        timing: Timing::Random,
        uplink: burst(1, 100),
        downlink: None,
        ..traffic()
    };
    let mut bench = Bench::busy(random);
    let did = bench.wait(1000 * SECOND);
    let bursts = bench.counts().sent.packets;
    assert_eq!(did.len() as u64, 2 * bursts);
    assert!((900..=1100).contains(&bursts), "{bursts}");
    assert_eq!(bench.counts().wanted, amount(0, 0));

    // Never more than twice the average apart, and not all alike.
    let waits: Vec<_> = (0..200)
        .map(|_| {
            let start = bench.sim.now();
            let step = Duration::from_millis(1);
            while bench.wait(step).is_empty() {}
            bench.sim.now().since(start)
        })
        .collect();
    assert!(waits.iter().all(|&wait| wait <= 2 * SECOND + MOMENT));
    assert!(waits.iter().any(|&wait| wait < SECOND / 2));
    assert!(waits.iter().any(|&wait| wait > SECOND * 3 / 2));
}

/// Time has to go on even if someone asks for no pause at all.
#[test]
fn bursts_never_come_without_any_pause() {
    for timing in [Timing::Steady, Timing::Random] {
        let endless = Traffic {
            every: Duration::ZERO,
            timing,
            uplink: burst(1, 100),
            downlink: None,
            real: true,
        };
        let mut bench = Bench::busy(endless);
        bench.wait(10 * MOMENT);
        assert_eq!(bench.counts().sent, amount(10, 1000), "{timing:?}");
    }
}

#[test]
fn a_phone_that_cannot_send_goes_on_trying() {
    let not_sent = |reason| {
        let session = id(1);
        [Did::Reported(Event::BurstNotSent { session, reason })]
    };
    let mut bench = Bench::registered();
    bench.start(traffic(), Time::MAX);
    assert_eq!(bench.wait(SECOND), not_sent(SendFailure::NotOpen));
    bench.open(1, 1, accept());
    assert_eq!(sent(&bench.wait(SECOND)).1, amount(2, 200));

    let release = ReleaseCommand {
        cause: SmCause::RegularDeactivation,
        back_off: None,
    };
    bench.smf(1, 0, release);
    assert_eq!(bench.wait(SECOND), not_sent(SendFailure::NotOpen));
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(SECOND), not_sent(SendFailure::NotOpen));
    // What was not sent does not count as sent or wanted.
    let expected = TrafficCounts {
        sent: amount(2, 200),
        wanted: amount(3, 600),
        received: amount(0, 0),
        bursts_not_sent: 3,
    };
    assert_eq!(bench.counts(), expected);
}

#[test]
fn traffic_ends_when_the_phone_leaves() {
    for command in [Command::Deregister, Command::SwitchOff] {
        let mut bench = Bench::busy(traffic());
        bench.tell(command.clone());
        let counts = bench.counts();
        bench.wait(10 * SECOND);
        assert_eq!(bench.counts(), counts, "{command:?}");
    }
}

#[test]
fn new_traffic_replaces_the_old() {
    let mut bench = Bench::busy(traffic());
    bench.wait(SECOND / 2);
    let other = Traffic {
        uplink: burst(1, 50),
        ..traffic()
    };
    bench.start(other, Time::MAX);
    assert_eq!(bench.wait(ALMOST), NOTHING);
    assert_eq!(sent(&bench.wait(MOMENT)).1, amount(1, 50));
}

#[test]
fn a_phone_stops_sending_in_time_and_still_receives() {
    let mut bench = Bench::online();
    let until = bench.sim.now().after(2 * SECOND);
    bench.start(traffic(), until);
    sent(&bench.wait(SECOND));
    // The second one would be exactly at the end.
    assert_eq!(bench.wait(10 * SECOND), NOTHING);
    let did = bench.load(1, burst(3, 200), answer(), false);
    assert_eq!(did, [received(amount(3, 600))]);
}

#[test]
fn a_saved_phone_goes_on_with_its_traffic() {
    let random = Traffic {
        timing: Timing::Random,
        ..traffic()
    };
    let mut bench = Bench::busy(random);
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

/// The session may send 1 Mbit/s, so 250,000 octets in two seconds (TS 24.501 §6.2.5.1.2).
#[test]
fn sends_no_more_than_the_session_may() {
    let above = |packets, octets| {
        Did::Reported(Event::AboveRate {
            session: id(1),
            slice: None,
            amount: amount(packets, octets),
        })
    };
    let keeping_to_it = || {
        Bench::online_with(Config {
            enforces_rates: true,
            ..config()
        })
    };
    let traffic = |real| Traffic {
        uplink: burst(300, 1000),
        downlink: None,
        real,
        ..traffic()
    };

    // One message for all: those that fit go on.
    let mut bench = keeping_to_it();
    bench.start(traffic(false), Time::MAX);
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
    let mut bench = keeping_to_it();
    bench.start(traffic(true), Time::MAX);
    let mut did = bench.wait(SECOND);
    did.retain(|did| *did != above(1, 1000));
    let (packets, all) = sent(&did);
    assert_eq!((packets.len(), all), (250, amount(250, 250_000)));
    // A ping is a packet like any other. It gets no answer.
    let (session, to) = (id(1), HOST);
    let ping = bench.tell(Command::Ping { session, to });
    assert_eq!(ping, [above(1, 84)]);

    // Another session has its own limit, and what was sent counts also after a change.
    let mut bench = keeping_to_it();
    bench.open(2, 2, accept());
    bench.start(traffic(false), Time::ZERO.after(SECOND * 2));
    bench.wait(SECOND);
    let ping = bench.tell(Command::Ping { session: id(2), to });
    assert!(matches!(ping[..], [Did::Packet(..)]), "{ping:?}");
}

/// The host never hears of a burst that was dropped whole, so nobody waits for its answer.
#[test]
fn what_is_above_the_rate_is_neither_sent_nor_wanted() {
    for real in [true, false] {
        let mut bench = Bench::online_with(Config {
            enforces_rates: true,
            ..config()
        });
        let traffic = Traffic {
            every: MOMENT,
            uplink: burst(300, 1000),
            real,
            ..traffic()
        };
        bench.start(traffic, Time::MAX);
        sent(
            &bench
                .wait(MOMENT)
                .into_iter()
                .filter(|did| !matches!(did, Did::Reported(Event::AboveRate { .. })))
                .collect::<Vec<_>>(),
        );
        let expected = TrafficCounts {
            sent: amount(250, 250_000),
            wanted: amount(3, 600),
            ..TrafficCounts::default()
        };
        assert_eq!(bench.counts(), expected);
        for did in bench.wait(MOMENT) {
            assert!(
                matches!(did, Did::Reported(Event::AboveRate { .. })),
                "{did:?}"
            );
        }
        assert_eq!(bench.counts(), expected);
    }
}

/// The rate of a session is not about such a flow (TS 23.501 §5.7.2.6).
#[test]
fn a_guaranteed_flow_is_not_held_to_the_rate_of_the_session() {
    let mut bench = Bench::registered_with(Config {
        enforces_rates: true,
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
    let traffic = Traffic {
        uplink: burst(1000, 1000),
        real: false,
        ..traffic()
    };
    bench.start(traffic, Time::MAX);
    let did = bench.wait(SECOND);
    assert_eq!(sent(&did).1, amount(1000, 1_000_000));
}

#[test]
fn sends_everything_if_it_does_not_enforce_rates() {
    let mut bench = Bench::online();
    let traffic = Traffic {
        uplink: burst(1000, 1000),
        downlink: None,
        real: false,
        ..traffic()
    };
    bench.start(traffic, Time::MAX);
    let did = bench.wait(SECOND);
    let (packets, all) = sent(&did);
    assert_eq!(packets[0].amount(), all);
}
