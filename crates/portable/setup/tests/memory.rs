//! How much memory a run takes, as far as the estimate knows.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::time::Duration;

use rusty_core_node::{EventId, Input, Time};
use rusty_core_scenario::{Growth, Scenario, Size};
use rusty_core_setup::{
    AnyNode, CellLimits, Message, NetworkLimits, Simulation, Timer, describe_size, memory,
    memory_besides, memory_of, named_phones,
};

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const TRAFFIC: &str = include_str!("../../../../scenarios/traffic.yaml");
const PHONE: u64 = 11 << 10;
/// Whatever waits does so with its time and two numbers, in a queue that is half full.
const ENTRY: u64 = 2
    * (size_of::<(Time, EventId)>() + size_of::<u64>() + size_of::<Input<Message, Timer>>()) as u64;

fn start(yaml: &str) -> Simulation {
    Simulation::new(&Scenario::parse(yaml).unwrap()).unwrap()
}

#[test]
fn each_phone_counts() {
    let of = |count: u64| {
        let count = format!("count: {count}");
        memory(&start(&TRAFFIC.replace("count: 20", &count)).sim)
    };
    let each = (of(120) - of(20)) / 100;
    // It has to start, too, which waits with its time and two numbers. The queue is half full.
    let waits =
        size_of::<(Time, EventId)>() + size_of::<u64>() + size_of::<Input<Message, Timer>>();
    assert_eq!(each, PHONE + 2 * waits as u64);
}

#[test]
fn what_is_there_from_the_start_counts() {
    const HANDOVER: &str = include_str!("../../../../scenarios/moving-phones.yaml");
    let size = Growth::start(TRAFFIC).unwrap().size();
    let (phones, gnbs) = (size.phones, size.gnbs);
    assert_eq!(memory_besides(&size, 1000), 160 * 1000);
    assert_eq!(memory_of(&size, 1000), phones * PHONE + 160 * 1000);
    let words = format!("{phones} phones, {gnbs} gNB and 1000 octets of text");
    assert_eq!(describe_size(&size, 1000), words);
    let ping = Growth::start(PING).unwrap().size();
    assert_eq!(
        describe_size(&ping, 7),
        "1 phone, 1 gNB and 7 octets of text"
    );
    assert_eq!(
        [0, 1, 2].map(named_phones),
        ["0 phones", "1 phone", "2 phones"]
    );
    // Nobody has read this one yet.
    assert_eq!(describe_size(&Size::default(), 7), "7 octets of text");
    let moving = Growth::start(HANDOVER).unwrap().size();
    assert!(moving.neighbors > 0);
    assert_eq!(memory_besides(&moving, 0), moving.neighbors * 80);
    assert!(describe_size(&moving, 0).contains(" gNBs and"));
}

/// The memory while a thousand pings wait on one interface.
fn with_pings_on(interface: &str) -> u64 {
    let more = format!(
        "timeline:
  hold: {{at: 0s, do: delay, by: 1h, who: {{interface: {interface}}}}}
  many: {{at: 4500ms, who: phone-1, do: ping, every: 100us, times: 1000}}"
    );
    // The phone gets its data session before, so signaling must not wait.
    let yaml = PING.replace("timeline:", &more.replace("at: 0s", "at: 4400ms"));
    let mut run = start(&yaml);
    run.sim.run_until(Time::from_nanos(4_900_000_000), &mut ());
    assert!(run.sim.waiting() > 1000);
    memory(&run.sim)
}

#[test]
fn what_is_on_its_way_counts_with_its_octets() {
    let [n6, n3, radio] = ["n6", "n3", "radio"].map(with_pings_on);
    // With each packet waits a timer of the phone, and hardly anything else is there.
    let pings = 1000 * (84 + 64 + 2 * ENTRY);
    let rest = n6 - PHONE - pings;
    assert!(rest < 20 * ENTRY, "{rest}");
    assert_eq!(radio, n6);
    // In a tunnel, it has a header of 16 octets more.
    assert_eq!(n3 - n6, 16 * 1000);
}

#[test]
fn what_waits_at_a_limit_counts() {
    let mut run = start(TRAFFIC);
    let gnbs = run.sim.nodes();
    let gnbs = gnbs.filter(|(_, node)| matches!(node, AnyNode::Gnb(_)));
    let slow = CellLimits {
        uplink: NonZeroU64::new(1000),
        downlink: NonZeroU64::new(1000),
        ..CellLimits::default()
    };
    let limits = NetworkLimits {
        cells: gnbs.map(|(id, _)| (id, slow)).collect::<BTreeMap<_, _>>(),
        ..NetworkLimits::default()
    };
    run.limit(&limits, Duration::from_secs(1));
    run.sim.run_until(Time::from_nanos(5_000_000_000), &mut ());
    let others = run.sim.inputs().len() as u64;
    let kept = run.sim.waiting() as u64 - others;
    assert!(kept > 20, "{kept}");
    let least = 54 * PHONE + kept * 2048;
    let found = memory(&run.sim);
    assert!((least..=least + others * 1000).contains(&found), "{found}");
}
