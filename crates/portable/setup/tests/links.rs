//! Links that carry only so much, in whole networks.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU64,
    time::Duration,
};

use rusty_core_codec::{
    gtpu,
    traffic::{Amount, amount_of},
};
use rusty_core_node::{EventId, EventKind, FaultEffect, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{
    AnyNode, Event, Limit, LimitEvent, LinkKind, LinkLimits, Message, NetworkLimits, Simulation,
    Timer,
};
use rusty_core_types::Random;

const EXAMPLE: &str = include_str!("../../../../scenarios/traffic.yaml");
const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
const KINDS: [LinkKind; 5] = [
    LinkKind::N2,
    LinkKind::N3,
    LinkKind::N4,
    LinkKind::N6,
    LinkKind::Xn,
];
const END: Time = Time::from_nanos(30_000_000_000);

/// A message on a link, or what is left of it.
struct UnderWay {
    kind: LinkKind,
    ends: [NodeId; 2],
    sent: (Time, EventId),
    amount: Amount,
}

/// What happens to messages on links. It fails if one is lost without a word, or signaling overtakes.
#[derive(Default)]
struct Wires {
    events: Vec<String>,
    under_way: BTreeMap<EventId, UnderWay>,
    /// The last signaling that arrived on each direction of N2 and Xn, by the event in which it was sent.
    last: BTreeMap<(LinkKind, [NodeId; 2]), EventId>,
    dropped: BTreeMap<LinkKind, Amount>,
    received: BTreeMap<LinkKind, Amount>,
    /// The longest time from sending to arrival.
    longest: BTreeMap<LinkKind, Duration>,
    again: u64,
    gone: BTreeMap<LinkKind, u64>,
    full: BTreeSet<Limit>,
    /// What a fault delays, and how much of it was lost before it left.
    delayed: BTreeSet<EventId>,
    held_back: usize,
}

/// Every event in words.
struct Words(Vec<String>);

impl Observer<AnyNode> for Words {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.0.push(format!("{event:?}"));
    }
}

fn on_link(message: &Message) -> Option<(LinkKind, Amount)> {
    let one = |octets: &[u8]| amount_of(None, octets.len());
    Some(match message {
        Message::N2(octets) => (LinkKind::N2, one(octets)),
        Message::Xn(octets) => (LinkKind::Xn, one(octets)),
        Message::N4(datagram) => (LinkKind::N4, one(&datagram.0)),
        Message::N6(packet) => (LinkKind::N6, packet.amount()),
        Message::N3(datagram) | Message::N9(datagram) | Message::XnU(datagram) => {
            let kind = match message {
                Message::N3(_) => LinkKind::N3,
                Message::N9(_) => LinkKind::N9,
                _ => LinkKind::Xn,
            };
            let packet = gtpu::Packet::decode(&datagram.octets).map(|packet| packet.message);
            let octets = match packet {
                Ok(gtpu::Message::Data(inside)) => inside.len(),
                _ => datagram.octets.len(),
            };
            (kind, amount_of(datagram.stands_for, octets))
        }
        _ => return None,
    })
}

fn add(to: &mut Amount, amount: Amount) {
    to.packets += amount.packets;
    to.octets += amount.octets;
}

impl Wires {
    /// So much of a message is at its end. The answer is what it was before.
    fn take(&mut self, cause: EventId, amount: Amount) -> UnderWay {
        let mut there = self.under_way.remove(&cause).unwrap();
        let before = there.amount;
        there.amount.packets = before.packets.checked_sub(amount.packets).unwrap();
        there.amount.octets = before.octets.checked_sub(amount.octets).unwrap();
        let rest = UnderWay { ..there };
        if there.amount != Amount::default() {
            self.under_way.insert(cause, rest);
        }
        there
    }
}

impl Observer<AnyNode> for Wires {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.events.push(format!("{event:?}"));
        match &event.kind {
            EventKind::Sent { to, message } => {
                if let Some((kind, amount)) = on_link(message.with_keys()) {
                    let there = UnderWay {
                        kind,
                        ends: [event.node, *to],
                        sent: (event.time, event.id),
                        amount,
                    };
                    self.under_way.insert(event.id, there);
                }
            }
            EventKind::Input(Input::Message { message, .. }) => {
                let Some((_, amount)) = on_link(message.with_keys()) else {
                    return;
                };
                let there = self.take(event.cause.unwrap(), amount);
                add(self.received.entry(there.kind).or_default(), amount);
                let (sent, id) = there.sent;
                let longest = self.longest.entry(there.kind).or_default();
                *longest = event.time.since(sent).max(*longest);
                if matches!(message.with_keys(), Message::N2(_) | Message::Xn(_)) {
                    let last = self.last.insert((there.kind, there.ends), id);
                    assert!(last < Some(id), "signaling overtakes");
                }
            }
            EventKind::Reported(Event::Limit(limited)) => match limited {
                LimitEvent::Dropped { amount, rest, .. } => {
                    let mut there = self.under_way.remove(&event.cause.unwrap()).unwrap();
                    add(self.dropped.entry(there.kind).or_default(), *amount);
                    if let Some(rest) = rest {
                        there.amount = *rest;
                        self.under_way.insert(event.id, there);
                    }
                }
                LimitEvent::SentAgain { .. } => {
                    let there = self.under_way.remove(&event.cause.unwrap()).unwrap();
                    self.under_way.insert(event.id, there);
                    self.again += 1;
                }
                LimitEvent::Full { limit, peer } => {
                    assert!(peer.is_some());
                    self.full.insert(*limit);
                }
                _ => {}
            },
            EventKind::Fault {
                effect:
                    FaultEffect::LostUnderWay {
                        message, request, ..
                    },
                ..
            } => {
                if let Some((_, amount)) = on_link(message.with_keys()) {
                    let there = self.take(*request, amount);
                    *self.gone.entry(there.kind).or_default() += 1;
                    self.held_back += usize::from(self.delayed.contains(request));
                }
            }
            EventKind::Fault {
                effect: FaultEffect::Delayed { .. },
                ..
            } => {
                let there = self.under_way.remove(&event.cause.unwrap()).unwrap();
                self.under_way.insert(event.id, there);
                self.delayed.insert(event.id);
            }
            _ => {}
        }
    }
}

fn simulation(yaml: &str, links: impl IntoIterator<Item = (LinkKind, LinkLimits)>) -> Simulation {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let limits = NetworkLimits {
        links: links.into_iter().collect(),
        ..NetworkLimits::default()
    };
    simulation.limit(&limits, Duration::from_millis(100));
    simulation
}

fn run(yaml: &str, links: impl IntoIterator<Item = (LinkKind, LinkLimits)>) -> Wires {
    let mut simulation = simulation(yaml, links);
    let mut wires = Wires::default();
    simulation.sim.run_until(END, &mut wires);
    // Nothing is lost without a word: only what waits now is not at its end yet.
    let waiting = simulation.sim.waiting();
    assert!(wires.under_way.len() <= waiting);
    wires
}

const fn link(kilobits: u64, millis: u64, queue: u64) -> LinkLimits {
    LinkLimits {
        rate: NonZeroU64::new(kilobits * 1000),
        delay: Random::Fixed(millis * 1_000_000),
        queue: Some(queue),
    }
}

#[test]
fn without_a_number_nothing_changes() {
    let without = run(EXAMPLE, []);
    let with = run(EXAMPLE, KINDS.map(|kind| (kind, LinkLimits::default())));
    assert!(without.events == with.events, "too many to show");
    assert_eq!(without.longest.values().max(), Some(&Duration::ZERO));
}

#[test]
fn a_delay_alone_moves_every_message() {
    let delay = |kind| LinkLimits {
        delay: Random::Fixed((1 + kind as u64) * 1_000_000),
        ..LinkLimits::default()
    };
    let wires = run(MOVING, KINDS.map(|kind| (kind, delay(kind))));
    let expected = KINDS.map(|kind| (kind, Duration::from_millis(1 + kind as u64)));
    assert_eq!(wires.longest, expected.into());
    assert!(wires.dropped.is_empty());
}

#[test]
fn a_link_with_much_room_loses_nothing() {
    let wires = run(
        EXAMPLE,
        KINDS.map(|kind| (kind, link(10_000_000, 0, 100_000_000))),
    );
    assert_eq!((wires.dropped.len(), wires.full.len()), (0, 0));
    assert!(wires.longest.values().max() < Some(&Duration::from_millis(5)));
}

#[test]
fn links_that_are_too_small_drop_packets_and_the_same_again() {
    let small = [
        (LinkKind::N3, link(3000, 5, 100_000)),
        (LinkKind::N6, link(2000, 5, 50_000)),
    ];
    let wires = run(EXAMPLE, small);
    let dropped: Vec<_> = wires.dropped.keys().copied().collect();
    assert_eq!(dropped, [LinkKind::N3, LinkKind::N6]);
    assert_eq!(wires.full, [Limit::N3, Limit::N6].into());
    // It takes 267 ms to send so much of N3, 200 ms for N6.
    let longest = [LinkKind::N3, LinkKind::N6].map(|kind| wires.longest[&kind]);
    assert!(longest < [Duration::from_millis(273), Duration::from_millis(206)]);
    assert!(longest > [Duration::from_millis(200); 2]);

    let mut again = simulation(EXAMPLE, small);
    let mut first = Wires::default();
    again
        .sim
        .run_until(Time::from_nanos(14_000_000_000), &mut first);
    let mut copy = again.sim.clone();
    assert!(copy.waiting() > 0);
    for sim in [&mut again.sim, &mut copy] {
        let mut second = Words(Vec::new());
        sim.run_until(END, &mut second);
        assert!(first.events.iter().chain(&second.0).eq(&wires.events));
    }
}

/// Most packets are bursts here, which a link sends and drops in parts.
#[test]
fn packets_between_upfs_have_a_link_of_their_own() {
    let upfs = "network:
  upfs:
    near: {servers: [], upfs: [far]}
    far: {gnbs: [], servers: [internet]}";
    let yaml = EXAMPLE.replace("network:", upfs);
    let wires = run(&yaml, [(LinkKind::N9, link(2000, 5, 50_000))]);
    assert!(wires.dropped.keys().eq([&LinkKind::N9]));
    assert_eq!(wires.full, [Limit::N9].into());
    // It takes 200 ms to send so much.
    let longest = wires.longest[&LinkKind::N9];
    assert!(longest > Duration::from_millis(200) && longest < Duration::from_millis(206));
    // A table says of a part what it is.
    let is_part = |event: &String| {
        event.contains("Waited { limit: N9") && event.contains("part: Some(Example")
    };
    assert!(wires.events.iter().any(is_part));
    // Not more than the rate.
    let received = wires.received[&LinkKind::N9];
    assert!(received.octets < 2 * 30 * 2_000_000 / 8, "{received:?}");
}

/// Bursts lose about as much as the packets that they stand for.
#[test]
fn a_burst_loses_about_as_much_as_its_packets() {
    for (kilobits, queue) in [(2000, 200_000), (12_000, 100_000)] {
        let small = [
            (LinkKind::N3, link(kilobits, 2, queue)),
            (LinkKind::N6, link(kilobits, 2, queue)),
        ];
        let [(real, of_real), (bursts, of_bursts)] = ["100%", "0%"].map(|share| {
            let share = format!("real_packets: \"{share}\"");
            let yaml = (EXAMPLE.replace("real_packets: \"10%\"", &share))
                .replace("real_packets: \"0%\"", &share);
            let wires = run(&yaml, small);
            let lost = [LinkKind::N3, LinkKind::N6].map(|kind| {
                let dropped = wires.dropped.get(&kind).map_or(0, |amount| amount.octets);
                dropped * 1000 / (dropped + wires.received[&kind].octets)
            });
            (lost, wires.events.len())
        });
        assert!(2 * of_real > 3 * of_bursts, "{of_real} and {of_bursts}");
        for (real, burst) in real.into_iter().zip(bursts) {
            assert!(real > 0);
            assert!(real.abs_diff(burst) < 40, "{real} and {burst} of 1000");
        }
    }
}

#[test]
fn slow_n2_makes_signaling_late_but_loses_nothing() {
    let wires = run(EXAMPLE, [(LinkKind::N2, link(24, 5, 1000))]);
    assert!(wires.again > 0);
    assert_eq!(wires.dropped.len(), 0);
    assert_eq!(wires.gone.len(), 0);
    assert_eq!(wires.full, [Limit::N2].into());
    assert!(wires.longest[&LinkKind::N2] > Duration::from_secs(1));
}

#[test]
fn what_waits_on_n2_is_lost_with_the_connection() {
    let timeline =
        |step: &str| EXAMPLE.replace("timeline:", &format!("timeline:\n  fault: {step}"));
    let slow = [(LinkKind::N2, link(24, 5, 1000))];
    let cut = run(&timeline("{at: 6s, do: disconnect, who: gnb-1}"), slow);
    assert!(cut.gone[&LinkKind::N2] > 1);
    // What SCTP of the AMF still wanted to send again is gone, and what is on the way arrives.
    let restarted = run(&timeline("{at: 6s, do: restart, who: amf}"), slow);
    assert!(restarted.gone.contains_key(&LinkKind::N2));
}

/// Also what a fault still holds back. [`run`] checks that nothing is missing.
#[test]
fn what_a_fault_delays_is_lost_with_the_connection() {
    let steps = "timeline:
  slow: {at: 3s, for: 1s, who: {interface: n2}, do: delay, by: 5s}
  cut: {at: 6s, do: disconnect, who: gnb-1}";
    let yaml = EXAMPLE.replace("timeline:", steps);
    let wires = run(&yaml, [(LinkKind::N2, link(24, 5, 1000))]);
    assert!(wires.held_back > 20, "{}", wires.held_back);
}

#[test]
fn small_links_everywhere_come_with_handovers() {
    let small = [
        (LinkKind::N2, link(100, 3, 2000)),
        (LinkKind::N3, link(1000, 3, 20_000)),
        (LinkKind::N4, link(100, 3, 1000)),
        (LinkKind::N6, link(1000, 3, 20_000)),
        (LinkKind::Xn, link(50, 3, 2000)),
    ];
    let wires = run(MOVING, small);
    assert!(wires.received[&LinkKind::Xn].packets > 0);
}
