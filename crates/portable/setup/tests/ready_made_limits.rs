//! The presets for `limits` against what others measured in real places. `docs/presets.md` has the sources.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_node::{EventKind, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue as ue;

/// What came over the radio.
#[derive(Default)]
struct Seen {
    /// When a phone sent the first of its packets.
    began: BTreeMap<NodeId, Time>,
    /// When the last of them was at the gNB.
    ended: BTreeMap<NodeId, Time>,
    /// How many octets came to phones in each second.
    received: BTreeMap<u64, u64>,
    asked: BTreeMap<NodeId, Time>,
    registered: BTreeMap<NodeId, Time>,
}

impl Observer<AnyNode> for Seen {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let (node, time) = (event.node, event.time);
        match &event.kind {
            EventKind::Sent { message, .. } => {
                if let Message::Uplink(Uplink::Data { .. }) = message.with_keys() {
                    self.began.entry(node).or_insert(time);
                }
            }
            EventKind::Input(Input::Message { from, message }) => match message.with_keys() {
                Message::Uplink(Uplink::Data { .. }) => {
                    self.ended.insert(*from, time);
                }
                Message::Downlink(Downlink::Data { packet, .. }) => {
                    let second = time.as_nanos() / 1_000_000_000;
                    *self.received.entry(second).or_default() += packet.amount().octets;
                }
                Message::Command(_) => {
                    self.asked.entry(node).or_insert(time);
                }
                _ => {}
            },
            EventKind::Reported(Event::Phone(ue::Event::Registered { .. })) => {
                self.registered.entry(node).or_insert(time);
            }
            _ => {}
        }
    }
}

/// So many phones that come within this time and send and get this, until so many seconds are over.
fn run(preset: &str, count: u32, over: &str, stream: &str, end: u64) -> Seen {
    let yaml = format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"]}}
limits: {{preset: {preset}}}
gnbs: {{town: {{id: 000001/24, tracking_area: \"000001\"}}}}
phones: {{}}
groups:
  people:
    count: {count}
    first_supi: imsi-999700000000001
    gnbs: [town]
    open_session_after: 1s
    traffic: {{app: {{{stream}}}}}
timeline: {{come: {{at: 1s, who: people, do: register, over: {over}}}}}
capture: {{interfaces: []}}
stop: {{at: {end}s}}
"
    );
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}\n{yaml}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut seen = Seen::default();
    simulation
        .sim
        .run_until(Time::from_nanos(end * 1_000_000_000), &mut seen);
    seen
}

/// The one in the middle.
fn median(from: &BTreeMap<NodeId, Time>, to: &BTreeMap<NodeId, Time>) -> Duration {
    let mut took: Vec<_> = (from.iter())
        .map(|(phone, from)| to[phone].since(*from))
        .collect();
    took.sort();
    took[took.len() / 2]
}

/// One phone with the best signal got 819 Mbit/s on average with one operator, and 880 with another.
#[test]
fn one_phone_on_a_normal_day_is_as_fast_as_in_speed_tests() {
    let seen = run(
        "normal_day/1",
        1,
        "1ms",
        "every: 10ms, uplink: {packets: 1, octets: 60}, downlink: {rate: 1Gbps}",
        4,
    );
    let best = *seen.received.values().max().unwrap() * 8;
    assert!((750_000_000..=880_000_000).contains(&best), "{best} bit/s");
}

/// At a football game in the US, sending a picture of 1 MB took 14.9 s in the median with one operator and 16.9 s with
/// another. How many phones sent at once is not known there. Here it is 36, as many as sent at once in the median of the
/// Slovak cells with 200 phones and more.
#[test]
fn a_picture_from_a_crowded_place_takes_as_long_as_in_a_stadium() {
    let picture =
        "every: 1min, first: every, uplink: {size: 1MB}, downlink: {packets: 1, octets: 60}";
    let took = |preset| {
        let seen = run(preset, 36, "1ms", picture, 100);
        assert_eq!(seen.began.len(), 36);
        median(&seen.began, &seen.ended)
    };
    let crowded = took("crowded_place/1");
    assert!(
        (Duration::from_secs(13)..Duration::from_secs(18)).contains(&crowded),
        "{crowded:?}"
    );
    // As fast as the cell can on a normal day.
    let normal = took("normal_day/1");
    assert!(normal * 4 < crowded, "{normal:?}");
}

/// A core for research on a computer with four processors registered 50 phones per second without a loss. How long each
/// took cannot be compared, because most of that time was that of the simulated phones there.
#[test]
fn a_small_core_registers_as_many_phones_as_a_real_one() {
    let quiet = "every: 30s, first: random, uplink: {packets: 1, octets: 60}, downlink: {packets: 1, octets: 60}";
    let small = run("small_core/1", 500, "10s", quiet, 25);
    assert_eq!(small.registered.len(), 500);
    // Six times as many are more than it can do.
    let overrun = run("small_core/1", 3000, "10s", quiet, 25);
    let [small, overrun] = [small, overrun].map(|seen| {
        let asked = seen.asked.into_iter();
        let asked = asked.filter(|(phone, _)| seen.registered.contains_key(phone));
        median(&asked.collect(), &seen.registered)
    });
    assert!(small < Duration::from_millis(100), "{small:?}");
    assert!(overrun > small * 10, "{overrun:?} and {small:?}");
}
