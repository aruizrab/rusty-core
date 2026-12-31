//! Cells that carry only so much, in the network of `scenarios/traffic.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU64,
    time::Duration,
};

use rusty_core_codec::traffic::Amount;
use rusty_core_gnb::{self as gnb, Downlink, Uplink};
use rusty_core_node::{EventId, EventKind, FaultEffect, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{
    AnyNode, Between, CellLimits, Event, Limit, LimitEvent, Message, NetworkLimits, Simulation,
    Timer,
};
use rusty_core_sim::Sim;
use rusty_core_types::Random;

const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
const EXAMPLE: &str = include_str!("../../../../scenarios/traffic.yaml");
const FULL_AFTER: Duration = Duration::from_millis(100);

/// What happened to messages on the radio.
#[derive(Default)]
struct Radio {
    /// Every event in words, to compare runs.
    events: Vec<String>,
    /// When something was sent, and the packets in it, by the event that causes its arrival.
    under_way: BTreeMap<EventId, (Time, Amount)>,
    sent: Amount,
    received: Amount,
    dropped: Amount,
    /// What came back because a phone had left, and how many packets a gNB sent after it.
    returned: Amount,
    forwarded: u64,
    /// What waited in a gNB that restarted.
    gone: Amount,
    /// Packets that a gNB could give to nobody.
    lost: u64,
    /// How often a gNB told a phone that it has no connection.
    no_connection: u32,
    /// The time from sending to arrival, the longest for signaling and for packets.
    longest: [Duration; 2],
    waited: Duration,
    /// When a limit became full, and when it was free again.
    full: Vec<((NodeId, Limit), Time, Option<Time>)>,
}

fn packets(message: &Message) -> Option<Amount> {
    match message {
        Message::Uplink(Uplink::Data { packet, .. })
        | Message::Downlink(Downlink::Data { packet, .. })
        | Message::UplinkNotSent(Uplink::Data { packet, .. })
        | Message::DownlinkNotSent(Downlink::Data { packet, .. }) => Some(packet.amount()),
        Message::Uplink(_)
        | Message::Downlink(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_) => Some(Amount::default()),
        _ => None,
    }
}

impl Radio {
    /// A message is at its end, or a part of it. The answer is when it was sent.
    fn take(&mut self, cause: EventId, amount: Amount) -> Time {
        let (since, left) = self.under_way.get_mut(&cause).unwrap();
        left.packets = left.packets.checked_sub(amount.packets).unwrap();
        left.octets = left.octets.checked_sub(amount.octets).unwrap();
        let since = *since;
        if *left == Amount::default() {
            self.under_way.remove(&cause);
        }
        since
    }
}

impl Observer<AnyNode> for Radio {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.events.push(format!("{event:?}"));
        match &event.kind {
            EventKind::Sent { message, .. } => {
                match message.with_keys() {
                    Message::XnU(_) => self.forwarded += 1,
                    Message::Downlink(Downlink::NoConnection) => self.no_connection += 1,
                    _ => {}
                }
                if let Some(amount) = packets(message.with_keys()) {
                    self.sent = self.sent.plus(amount);
                    self.under_way.insert(event.id, (event.time, amount));
                }
            }
            EventKind::Input(Input::Message { message, .. }) => {
                let Some(amount) = packets(message.with_keys()) else {
                    return;
                };
                let since = self.take(event.cause.unwrap(), amount);
                self.received = self.received.plus(amount);
                let longest = &mut self.longest[usize::from(amount.packets > 0)];
                *longest = event.time.since(since).max(*longest);
            }
            EventKind::Reported(Event::Limit(event_of_limit)) => match event_of_limit {
                LimitEvent::Dropped { amount, rest, .. } => {
                    let (since, _) = self.under_way.remove(&event.cause.unwrap()).unwrap();
                    self.dropped = self.dropped.plus(*amount);
                    if let Some(rest) = rest {
                        self.under_way.insert(event.id, (since, *rest));
                    }
                }
                LimitEvent::Returned { amount, .. } => {
                    let amount = amount.unwrap_or_default();
                    let since = self.take(event.cause.unwrap(), amount);
                    self.returned = self.returned.plus(amount);
                    self.under_way.insert(event.id, (since, amount));
                }
                // Only links do this.
                LimitEvent::SentAgain { .. } => {}
                LimitEvent::Full { limit, .. } => {
                    self.full.push(((event.node, *limit), event.time, None));
                }
                LimitEvent::Free { limit, .. } => {
                    let mut last = self.full.iter_mut().rev();
                    let last = last
                        .find(|(other, ..)| *other == (event.node, *limit))
                        .unwrap();
                    assert_eq!(last.2.replace(event.time), None);
                }
                LimitEvent::Waited { nanos, .. } => {
                    assert!(self.under_way.contains_key(&event.cause.unwrap()));
                    self.waited = self.waited.max(Duration::from_nanos(*nanos));
                }
            },
            EventKind::Reported(Event::Gnb(gnb::Event::PacketDropped(_))) => self.lost += 1,
            EventKind::Fault {
                effect:
                    FaultEffect::LostUnderWay {
                        message, request, ..
                    },
                ..
            } => {
                if let Some(amount) = packets(message.with_keys()) {
                    self.take(*request, amount);
                    self.gone = self.gone.plus(amount);
                }
            }
            _ => {}
        }
    }
}

fn simulation(limits: Option<CellLimits>) -> Simulation {
    of_scenario(EXAMPLE, limits)
}

fn of_scenario(yaml: &str, limits: Option<CellLimits>) -> Simulation {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    if let Some(limits) = limits {
        let gnbs = simulation.sim.nodes();
        let gnbs = gnbs.filter(|(_, node)| matches!(node, AnyNode::Gnb(_)));
        let cells: BTreeMap<NodeId, _> = gnbs.map(|(id, _)| (id, limits)).collect();
        let limits = NetworkLimits {
            cells,
            ..NetworkLimits::default()
        };
        simulation.limit(&limits, FULL_AFTER);
    }
    simulation
}

const END: Time = Time::from_nanos(30_000_000_000);

fn run(limits: Option<CellLimits>) -> (Radio, Simulation) {
    let mut simulation = simulation(limits);
    let mut radio = Radio::default();
    simulation.sim.run_until(END, &mut radio);
    let under_way = radio.under_way.values().map(|(_, amount)| *amount);
    let rest = under_way.fold(Amount::default(), Amount::plus);
    let all = radio.received.plus(radio.dropped).plus(rest);
    assert_eq!(radio.sent, all, "nothing gets lost without a word");
    (radio, simulation)
}

const fn megabits(number: u64) -> Option<NonZeroU64> {
    NonZeroU64::new(number * 1_000_000)
}

#[test]
fn without_a_number_nothing_changes() {
    let (without, _) = run(None);
    let (with, _) = run(Some(CellLimits::default()));
    assert!(without.events.iter().eq(&with.events), "too many to show");
    assert_eq!(without.longest, [Duration::ZERO; 2]);
}

#[test]
fn a_delay_alone_moves_every_message() {
    let (radio, simulation) = run(Some(CellLimits {
        delay: Random::Fixed(4_000_000),
        ..CellLimits::default()
    }));
    assert_eq!(radio.longest, [Duration::from_millis(4); 2]);
    assert_eq!(radio.dropped, Amount::default());
    assert_registered(&simulation);
}

/// Sees when the messages of a gNB and its phones are sent and arrive.
#[derive(Default)]
struct Times(BTreeMap<EventId, Time>, BTreeSet<Duration>);

impl Observer<AnyNode> for Times {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let message = match &event.kind {
            EventKind::Fault {
                effect: FaultEffect::Delayed { .. },
                ..
            } => {
                let since = self.0.remove(&event.cause.unwrap()).unwrap();
                self.0.insert(event.id, since);
                return;
            }
            EventKind::Sent { message, .. } | EventKind::Input(Input::Message { message, .. }) => {
                message
            }
            _ => return,
        };
        if packets(message.with_keys()).is_none() {
            return;
        }
        if matches!(event.kind, EventKind::Sent { .. }) {
            self.0.insert(event.id, event.time);
        } else {
            let since = self.0.remove(&event.cause.unwrap()).unwrap();
            self.1.insert(event.time.since(since));
        }
    }
}

#[test]
fn what_a_fault_delays_takes_no_room_before_that() {
    let faults = "timeline:
  late: {at: 0s, do: delay, by: 2s, who: {interface: radio}}";
    let yaml = EXAMPLE.replace("timeline:", faults);
    let mut simulation = of_scenario(
        &yaml,
        Some(CellLimits {
            downlink: megabits(100_000),
            uplink: megabits(100_000),
            ..CellLimits::default()
        }),
    );
    // What is late counts as under way, as without limits.
    let mut waiting = [simulation.sim.clone(), of_scenario(&yaml, None).sim];
    for sim in &mut waiting {
        sim.run_until(Time::from_nanos(2_000_000_000), &mut ());
    }
    let [with, without] = waiting.map(|sim| sim.waiting());
    assert_eq!(with, without);

    let mut times = Times::default();
    simulation.sim.run_until(END, &mut times);
    let [first, last] = [times.1.first(), times.1.last()].map(Option::unwrap);
    let range = Duration::from_secs(2)..Duration::from_millis(2005);
    assert!(
        range.contains(first) && range.contains(last),
        "{first:?} {last:?}"
    );
}

#[test]
fn in_a_cell_with_much_room_nobody_waits_for_long() {
    let (radio, simulation) = run(Some(CellLimits {
        downlink: megabits(100_000),
        uplink: megabits(100_000),
        delay: Random::Fixed(0),
        queue: Some(100_000_000),
        phones: None,
    }));
    assert_eq!(radio.dropped, Amount::default());
    assert_eq!(radio.full, []);
    assert!(radio.longest[1] < Duration::from_millis(5));
    assert_registered(&simulation);
}

#[test]
fn a_cell_that_is_too_small_gets_full() {
    let limits = CellLimits {
        downlink: megabits(3),
        uplink: megabits(5),
        delay: Random::Fixed(4_000_000),
        queue: Some(100_000),
        phones: None,
    };
    let (radio, simulation) = run(Some(limits));
    assert!(radio.dropped.packets > 0);
    let limits_that_were_full: BTreeSet<_> =
        radio.full.iter().map(|((_, limit), ..)| *limit).collect();
    assert_eq!(
        limits_that_were_full,
        [Limit::Downlink, Limit::Uplink].into()
    );
    assert!(radio.waited > FULL_AFTER);
    // Signaling goes first, so nobody loses the network.
    assert!(radio.longest[0] < Duration::from_millis(6));
    assert_registered(&simulation);

    // The same again, also from the middle.
    let (mut again, mut first) = (self::simulation(Some(limits)), Radio::default());
    let half = Time::from_nanos(14_000_000_000);
    again.sim.run_until(half, &mut first);
    let mut copy = again.sim.clone();
    for sim in [&mut again.sim, &mut copy] {
        let mut second = Radio {
            under_way: first.under_way.clone(),
            full: first.full.clone(),
            ..Radio::default()
        };
        sim.run_until(END, &mut second);
        assert!(first.events.iter().chain(&second.events).eq(&radio.events));
    }
}

#[test]
fn phones_that_move_take_along_what_waits() {
    // More than a cell can carry when the bus is far away from it.
    let traffic = "speed: 120km/h
    traffic:
      app:
        every: 500ms
        uplink: {packets: 50, octets: 1000}
        downlink: {packets: 100, octets: 1300}
    real_packets: \"40%\"";
    let yaml = MOVING.replace("speed: 50km/h", traffic);
    let mut simulation = of_scenario(
        &yaml,
        Some(CellLimits {
            downlink: megabits(20),
            uplink: megabits(8),
            delay: Random::Fixed(4_000_000),
            queue: Some(1_000_000),
            phones: None,
        }),
    );
    let mut radio = Radio::default();
    simulation.sim.run_until(END, &mut radio);
    let under_way = radio.under_way.values().map(|(_, amount)| *amount);
    let rest = under_way.fold(Amount::default(), Amount::plus);
    let all = radio.received.plus(radio.dropped).plus(rest);
    assert_eq!(radio.sent, all, "nothing gets lost without a word");
    assert!(radio.returned.packets > 0 && radio.forwarded > 0);
    assert_eq!(radio.lost, 0);
    // What waits, or comes again through the new gNB, does not change the keys.
    let count = |name| {
        radio
            .events
            .iter()
            .filter(|event| event.contains(name))
            .count()
    };
    assert!(count("PhoneArrived") > 0);
    assert_eq!(count("ArrivalRefused"), 0);
    let mut phones = simulation.sim.nodes().filter_map(|(_, node)| match node {
        AnyNode::Phone(phone) => Some(phone.is_registered()),
        _ => None,
    });
    assert!(phones.all(|is_registered| is_registered));
}

/// Two moves later, a copy of the first message says nothing about where the phone is.
#[test]
fn an_old_copy_takes_nothing_back() {
    let traffic = "speed: 120km/h
    traffic:
      app:
        every: 500ms
        uplink: {packets: 50, octets: 1000}
        downlink: {packets: 100, octets: 1300}
    real_packets: \"40%\"";
    let copies = "timeline:\n  twice: {at: 0s, do: duplicate, by: 20s, \
                  who: {interface: radio, to: middle}}";
    let yaml = MOVING.replace("speed: 50km/h", traffic);
    let yaml = yaml
        .replace("timeline:", copies)
        .replace("at: 30s", "at: 60s");
    let limits = CellLimits {
        downlink: megabits(20),
        uplink: megabits(8),
        delay: Random::Fixed(4_000_000),
        queue: Some(1_000_000),
        phones: None,
    };
    let mut simulation = of_scenario(&yaml, Some(limits));
    let mut whereabouts = Whereabouts::default();
    simulation
        .sim
        .run_until(Time::from_nanos(60_000_000_000), &mut whereabouts);
    assert!(whereabouts.returned > 0);
    assert_eq!(whereabouts.too_early, 0);
}

/// Looks for messages that come back from the cell where the phone still is.
#[derive(Default)]
struct Whereabouts {
    /// The gNB to which each phone went last, until that one tells it to leave.
    at: BTreeMap<NodeId, NodeId>,
    returned: u32,
    too_early: u32,
}

impl Observer<AnyNode> for Whereabouts {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match &event.kind {
            EventKind::Sent { to, message } => match message.with_keys() {
                Message::Uplink(Uplink::Arrive { .. }) => {
                    self.at.insert(event.node, *to);
                }
                // It has to leave.
                Message::Downlink(Downlink::HandOver { .. } | Downlink::Release) => {
                    self.at.remove(to);
                }
                _ => {}
            },
            EventKind::Reported(Event::Limit(LimitEvent::Returned { peer, .. })) => {
                self.returned += 1;
                self.too_early += u32::from(self.at.get(peer) == Some(&event.node));
            }
            _ => {}
        }
    }
}

/// A gNB that starts again knows nothing of what it had not sent yet.
#[test]
fn a_gnb_that_restarts_loses_what_waits_in_its_cell() {
    const CRASH: Time = Time::from_nanos(15_000_000_000);
    let yaml = EXAMPLE.replace(
        "timeline:",
        "timeline:\n  crash: {at: 15s, do: restart, who: gnb-1}",
    );
    // Five times as much as the cell can carry.
    let yaml = yaml.replace(
        "open_session_after: 500ms}",
        "open_session_after: 500ms, traffic: {app: {every: 4s, uplink: {packets: 1, octets: 100}}}}",
    );
    let limits = CellLimits {
        downlink: megabits(1),
        delay: Random::Fixed(4_000_000),
        queue: Some(2_000_000),
        ..CellLimits::default()
    };
    let mut simulation = of_scenario(&yaml, Some(limits));
    let mut radio = Radio::default();
    simulation.sim.run_until(CRASH, &mut radio);
    assert!(radio.gone.packets > 100, "{:?}", radio.gone);
    assert!(radio.full.iter().all(|(.., end)| end.is_some()));
    // Only what was sent already arrives.
    let before: Vec<_> = radio.under_way.keys().copied().collect();
    simulation
        .sim
        .run_until(CRASH.after(Duration::from_millis(4)), &mut radio);
    assert!(!before.iter().any(|id| radio.under_way.contains_key(id)));
    simulation.sim.run_until(END, &mut radio);
    let under_way = radio.under_way.values().map(|(_, amount)| *amount);
    let rest = under_way.fold(Amount::default(), Amount::plus);
    let all = (radio.received.plus(radio.dropped)).plus(radio.gone.plus(rest));
    assert_eq!(radio.sent, all, "nothing gets lost without a word");
}

/// The meters say something every five seconds, so the gNB lets them go in between.
#[test]
fn phones_wait_until_a_full_cell_has_room() {
    const MOST: u32 = 26;
    let yaml = EXAMPLE.replace(
        "    tracking_area: \"000001\"\n",
        "    tracking_area: \"000001\"\n    inactivity_timer: 1s\n",
    );
    let limits = CellLimits {
        phones: Some(MOST),
        ..CellLimits::default()
    };
    let mut simulation = of_scenario(&yaml, Some(limits));
    let mut crowd = Crowd::default();
    simulation.sim.run_until(END, &mut crowd);
    assert_eq!(crowd.most, usize::try_from(MOST).unwrap());
    assert!(crowd.refused > 5, "{}", crowd.refused);
    assert!(crowd.free > 0 && crowd.free.abs_diff(crowd.full) <= 1);
    assert_registered(&simulation);
}

#[test]
fn a_gnb_that_restarts_takes_no_more_phones_than_before() {
    const MOST: u32 = 10;
    let yaml = EXAMPLE
        .replace(
            "    tracking_area: \"000001\"\n",
            "    tracking_area: \"000001\"\n    inactivity_timer: 1s\n",
        )
        .replace(
            "timeline:",
            "timeline:\n  crash: {at: 15s, do: restart, who: gnb-1}",
        );
    let limits = CellLimits {
        phones: Some(MOST),
        ..CellLimits::default()
    };
    let mut simulation = of_scenario(&yaml, Some(limits));
    simulation
        .sim
        .run_until(Time::from_nanos(15_000_000_000), &mut Crowd::default());
    let mut crowd = Crowd::default();
    simulation.sim.run_until(END, &mut crowd);
    assert_eq!(crowd.most, usize::try_from(MOST).unwrap());
    assert!(crowd.refused > 5 && crowd.full > 0, "{}", crowd.refused);
}

/// The network lets the cameras go while their pictures wait.
#[test]
fn what_waits_from_a_phone_that_is_let_go_is_not_sent() {
    let yaml = EXAMPLE.replace(
        "timeline:",
        "timeline:\n  go: {at: 15s, who: cameras, do: deregister}",
    );
    for downlink in [None, megabits(20)] {
        let limits = CellLimits {
            downlink,
            uplink: megabits(1),
            delay: Random::Fixed(4_000_000),
            queue: Some(2_000_000),
            phones: None,
        };
        let mut simulation = of_scenario(&yaml, Some(limits));
        let mut radio = Radio::default();
        simulation.sim.run_until(END, &mut radio);
        assert!(radio.returned.packets > 1000, "{:?}", radio.returned);
        // Only what the cell sent before the phones knew it finds no connection.
        assert!(radio.no_connection < 10, "{}", radio.no_connection);
        let under_way = radio.under_way.values().map(|(_, amount)| *amount);
        let rest = under_way.fold(Amount::default(), Amount::plus);
        let all = radio.received.plus(radio.dropped).plus(rest);
        assert_eq!(radio.sent, all, "nothing gets lost without a word");
    }
}

/// Also while messages wait, and while a fault holds some of them back.
#[test]
fn a_saved_run_goes_on_as_the_original() {
    let slow = "timeline:\n  slow: {at: 5s, who: {interface: radio}, do: delay, by: 300ms}";
    let yaml = EXAMPLE.replace("timeline:", slow);
    let limits = CellLimits {
        downlink: megabits(5),
        uplink: megabits(5),
        delay: Random::Fixed(4_000_000),
        queue: Some(1_000_000),
        phones: Some(40),
    };
    let mut original = of_scenario(&yaml, Some(limits)).sim;
    original.run_until(Time::from_nanos(10_100_000_000), &mut Words::default());
    let saved = serde_json::to_string(&original).unwrap();
    let mut restored: Sim<AnyNode, Between> = serde_json::from_str(&saved).unwrap();
    let mut logs = [Words::default(), Words::default()];
    for (sim, log) in [&mut original, &mut restored].into_iter().zip(&mut logs) {
        sim.run_until(Time::from_nanos(15_000_000_000), log);
    }
    assert!(logs[0].0.len() > 1000);
    assert!(logs[0].0.iter().eq(&logs[1].0), "the same events");
}

/// Every event in words.
#[derive(Default)]
struct Words(Vec<String>);

impl Observer<AnyNode> for Words {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.0.push(format!("{event:?}"));
    }
}

/// What the gNB sent is not at the phone yet, so the phone is not quiet.
#[test]
fn nobody_is_let_go_before_everything_is_sent() {
    let yaml = EXAMPLE
        .replace(
            "    tracking_area: \"000001\"\n",
            "    tracking_area: \"000001\"\n    inactivity_timer: 1s\n",
        )
        .replace(
            "{packets: 2, octets: 200}",
            "{packets: 2, octets: 200}\n        downlink: {packets: 100, octets: 1300}",
        )
        .replace("every: 5s", "every: 20s");
    // Each answer to a meter takes 3.5 seconds, if nobody else wants anything.
    let limits = CellLimits {
        downlink: NonZeroU64::new(300_000),
        ..CellLimits::default()
    };
    let mut simulation = of_scenario(&yaml, Some(limits));
    let (mut radio, mut crowd) = (Radio::default(), Crowd::default());
    simulation.sim.run_until(END, &mut (&mut radio, &mut crowd));
    assert!(crowd.released > 0);
    assert_eq!(radio.returned, Amount::default());
}

/// Counts the phones of the only gNB.
#[derive(Default)]
struct Crowd {
    here: BTreeSet<NodeId>,
    most: usize,
    refused: u32,
    released: u32,
    full: u32,
    free: u32,
}

impl Observer<AnyNode> for Crowd {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let EventKind::Reported(Event::Gnb(event)) = &event.kind else {
            return;
        };
        match event {
            gnb::Event::PhoneConnected { phone, .. } => {
                self.here.insert(*phone);
                self.most = self.most.max(self.here.len());
            }
            gnb::Event::PhoneReleased { phone, .. } => {
                self.here.remove(phone);
                self.released += 1;
            }
            gnb::Event::PhoneRejected { .. } => self.refused += 1,
            gnb::Event::Full => self.full += 1,
            gnb::Event::Free => self.free += 1,
            _ => {}
        }
    }
}

fn assert_registered(simulation: &Simulation) {
    let phones = simulation.sim.nodes().filter_map(|(_, node)| match node {
        AnyNode::Phone(phone) => Some(phone.is_registered()),
        _ => None,
    });
    let phones: Vec<_> = phones.collect();
    assert_eq!(phones, [true; 54]);
}
