//! How much memory a run takes, as far as the estimate knows.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::num::NonZeroU64;
use std::time::Duration;

use rusty_core_codec::sbi::nausf;
use rusty_core_node::{EventId, Input, NodeId, Time};
use rusty_core_scenario::{Growth, Scenario, Size};
use rusty_core_setup::{
    AnyNode, CellLimits, Message, NetworkLimits, Simulation, Timer, describe_size, memory,
    memory_besides, memory_of, named_phones,
};
use rusty_core_types::collections::BTreeMap;

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const TRAFFIC: &str = include_str!("../../../../scenarios/traffic.yaml");
const PHONE: u64 = 11 << 10;
const STREAM: u64 = 1200;
/// Whatever waits has memory of its own, with its receiver, and a place in a queue that is half full.
const ENTRY: u64 = (2 * (size_of::<(Time, EventId)>() + size_of::<u64>())
    + size_of::<NodeId>()
    + size_of::<Input<Message, Timer>>()) as u64;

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
    // It has to start, too, and its traffic is one stream.
    assert_eq!(each, PHONE + STREAM + ENTRY);
}

/// The memory at the end of a run in which a phone gets its packets in this way.
fn with_a_stream(more: &str) -> (u64, u64) {
    let yaml = format!(
        "
format: 2
seed: 1
network: {{plmn: 999-70, slices: ['1']}}
gnbs: {{gnb: {{id: 000001/24, tracking_area: '000001'}}}}
phones: {{}}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb]
    open_session_after: 1s
    traffic: {{a: {{every: 1s, downlink: {{packets: 1, octets: 100}}}}}}
timeline:
  start: {{at: 1s, who: g, do: register}}
{more}
capture: {{interfaces: []}}
stop: {{at: 400s}}"
    );
    let mut run = start(&yaml);
    run.sim
        .run_until(Time::from_nanos(300_500_000_000), &mut ());
    let missing = run.sim.nodes().find_map(|(_, node)| match node {
        AnyNode::Phone(phone) => Some(phone.size_of_traffic()[1]),
        _ => None,
    });
    (memory(&run.sim), missing.unwrap() as u64)
}

#[test]
fn what_a_phone_remembers_of_lost_packets_counts() {
    let (without, none) = with_a_stream("");
    let lossy = "  lossy: {at: 5s, for: 1h, who: {interface: n3}, do: drop, chance: '50%'}";
    let (with, missing) = with_a_stream(lossy);
    assert_eq!(none, 0);
    assert!(missing > 3, "{missing}");
    assert_eq!(with - without, 32 * missing);
}

#[test]
fn what_is_there_from_the_start_counts() {
    const HANDOVER: &str = include_str!("../../../../scenarios/moving-phones.yaml");
    let size = Growth::start(TRAFFIC).unwrap().size();
    let (phones, gnbs) = (size.phones, size.gnbs);
    let listed = |size: &Size| 110 * size.listed_gnbs as u64;
    assert_eq!(memory_besides(&size, 1000), listed(&size) + 185 * 1000);
    // Only those of the groups have traffic.
    assert!(size.streams > 0 && size.streams <= phones);
    let needs = phones * PHONE + size.streams * STREAM + listed(&size) + 185 * 1000;
    assert_eq!(memory_of(&size, 1000), needs);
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
    let needs = moving.neighbors * 80 + listed(&moving);
    assert_eq!(memory_besides(&moving, 0), needs);
    assert!(describe_size(&moving, HANDOVER.len()).contains(" gNBs and"));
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

/// Messages between core functions have memory of their own, which counts too.
#[test]
fn what_core_functions_wait_for_counts() {
    let hold = "timeline:\n  hold: {at: 0s, do: delay, by: 1h, who: {interface: sbi}}";
    let mut run = start(&TRAFFIC.replace("timeline:", hold));
    let before = memory(&run.sim) - run.sim.inputs().count() as u64 * ENTRY;
    run.sim.run_until(Time::from_nanos(5_000_000_000), &mut ());
    let is_call = |input: &&Input<Message, Timer>| matches!(input, Input::Message { message, .. } if matches!(message, Message::Nausf(_)));
    let calls = run.sim.inputs().filter(is_call).count() as u64;
    assert!(calls >= 20, "{calls}");
    let others = run.sim.inputs().count() as u64 - calls;
    let call = ENTRY + 64 + size_of::<nausf::Message>() as u64 + 128;
    let found = memory(&run.sim) - before;
    assert_eq!(found, calls * call + others * ENTRY);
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
    let others = run.sim.inputs().count() as u64;
    let kept = run.sim.waiting() as u64 - others;
    assert!(kept > 20, "{kept}");
    let least = 54 * (PHONE + STREAM) + kept * 2048;
    let found = memory(&run.sim);
    assert!((least..=least + others * 1000).contains(&found), "{found}");
}

/// One name in a list can stand for a thousand gNBs.
#[test]
fn what_the_lists_of_groups_of_gnbs_need_counts() {
    let with = |xn: &str| {
        format!(
            r#"format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1"]}}
radio: {{environment: urban_macro}}
gnbs: {{}}
gnb_groups:
  masts: {{count: 1000, xn: [{xn}], first_id: 000101/24, tracking_area: "000001", grid: {{from: {{x: 0, y: 0}}, spacing: 9, columns: 40}}}}
phones: {{}}
timeline: {{}}
capture: {{interfaces: []}}
stop: {{at: 1s}}
"#
        )
    };
    let needs = |xn: &str| memory_of(&Growth::start(&with(xn)).unwrap().size(), 0);
    assert_eq!(needs("q"), 110 * 1000);
    assert_eq!(needs(&["q"; 500].join(", ")), 110 * 1000 * 500);
    assert_eq!(needs("masts"), 110 * 1000 * 1000);
    let size = Growth::start(&with("masts")).unwrap().size();
    assert_eq!(
        describe_size(&size, 700),
        "0 phones, 1000 gNBs, 1000000 times a gNB in a list and 700 octets of text"
    );
}
