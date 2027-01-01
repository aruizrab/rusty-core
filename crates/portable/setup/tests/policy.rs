//! Data sessions that follow the policy of a PCF, through the whole core, against
//! `scenarios/policy-changes.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_codec::nas::sm::FlowDescription;
use rusty_core_codec::session::{Ambr, BitRate};
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer, UPF};
use rusty_core_smf as smf;
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue as ue;
use rusty_core_upf as upf;

const EXAMPLE: &str = include_str!("../../../../scenarios/policy-changes.yaml");

/// Megabits up and down, and the 5QI.
type Terms = (u64, u64, u8);

const BEFORE: Terms = (50, 100, 9);
const DURING: Terms = (1, 5, 8);

/// What the phones and the SMF say about the sessions.
#[derive(Default)]
struct Log {
    /// How the session of each phone became, one after the other.
    phones: BTreeMap<NodeId, Vec<Terms>>,
    /// How often the SMF changed a session, or could not.
    changed: usize,
    not_changed: usize,
    /// The messages from and to the PCF.
    npcf: usize,
    /// What the gNBs learned about each phone, in megabits up and down.
    limits: Vec<(u64, u64)>,
}

fn terms(ambr: Ambr, flows: &[FlowDescription]) -> Terms {
    let [flow] = flows else {
        panic!("unexpected {flows:?}");
    };
    let (uplink, downlink) = megabits(ambr);
    (uplink, downlink, flow.five_qi.get())
}

const fn megabits(ambr: Ambr) -> (u64, u64) {
    const MEGABIT: u64 = 1_000_000;
    (ambr.uplink.get() / MEGABIT, ambr.downlink.get() / MEGABIT)
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Reported(Event::Phone(ue::Event::SessionChanged {
                ambr, flows, ..
            })) => {
                let changes = self.phones.entry(event.node).or_default();
                changes.push(terms(*ambr, flows));
            }
            EventKind::Reported(Event::Smf(smf::Event::DataSessionChanged { .. })) => {
                self.changed += 1;
            }
            EventKind::Reported(Event::Smf(smf::Event::DataSessionNotChanged { .. })) => {
                self.not_changed += 1;
            }
            EventKind::Reported(Event::Gnb(gnb::Event::PhoneLimited { limit, .. })) => {
                self.limits.push(megabits(*limit));
            }
            EventKind::Sent { message, .. } if matches!(message.with_keys(), Message::Npcf(_)) => {
                self.npcf += 1;
            }
            _ => {}
        }
    }
}

struct Run {
    simulation: Simulation,
    log: Log,
}

impl Run {
    fn new(yaml: &str) -> Self {
        let scenario = Scenario::parse(yaml).unwrap();
        Self {
            simulation: Simulation::new(&scenario).unwrap(),
            log: Log::default(),
        }
    }

    fn until(&mut self, second: u64) {
        let end = Time::ZERO.after(Duration::from_secs(second));
        self.simulation.sim.run_until(end, &mut self.log);
    }

    /// The limits of each session in the UPF, in kilobits up and down, in the order of their
    /// opening.
    fn limits(&self) -> Vec<(u64, u64)> {
        let Some(AnyNode::Upf(upf)) = self.simulation.sim.node(UPF) else {
            panic!("no UPF");
        };
        let sessions = upf.sessions().map(|(_, session)| {
            let limits = session.rules().qers.values().next().unwrap();
            let maximum = limits.maximum.unwrap();
            (maximum.uplink, maximum.downlink)
        });
        sessions.collect()
    }

    /// What the gNBs know that each phone may use in all its sessions, in megabits up and down.
    fn limits_of_phones(&self) -> Vec<(u64, u64)> {
        let sim = &self.simulation.sim;
        let nodes = || self.simulation.names.keys().copied();
        let gnbs = nodes().filter_map(|node| match sim.node(node) {
            Some(AnyNode::Gnb(gnb)) => Some(gnb),
            _ => None,
        });
        let limits = gnbs.flat_map(|gnb| nodes().filter_map(|phone| gnb.limit(phone)));
        let mega = |rate: BitRate| rate.get() / 1_000_000;
        limits
            .map(|limit| (mega(limit.uplink), mega(limit.downlink)))
            .collect()
    }

    fn changes_of(&self, name: &str) -> &[Terms] {
        let names = &self.simulation.names;
        let (node, _) = names.iter().find(|(_, other)| *other == name).unwrap();
        self.log.phones.get(node).map_or(&[], Vec::as_slice)
    }
}

/// The example with these steps instead of its own change.
fn with(steps: &str) -> String {
    let (before, rest) = EXAMPLE.split_once("  limit: ").unwrap();
    let (_, after) = rest.split_once('\n').unwrap();
    format!("{before}{steps}\n{after}")
}

/// The example with this step too.
fn and(step: &str) -> String {
    EXAMPLE.replacen("timeline:", &format!("timeline:\n  {step}"), 1)
}

/// TS 23.502 §4.3.3.2. The sessions of slice 2 change from 3.5 to 7.5 seconds.
#[test]
fn open_sessions_follow_the_policy() {
    const NORMAL: (u64, u64) = (50_000, 100_000);
    const LOW: (u64, u64) = (1_000, 5_000);
    let mut run = Run::new(EXAMPLE);
    run.until(3);
    assert_eq!(run.limits(), [NORMAL; 4]);
    run.until(7);
    let mut limits = run.limits();
    limits.sort_unstable();
    assert_eq!(limits, [LOW, LOW, LOW, LOW, LOW, NORMAL, NORMAL]);
    run.until(10);
    assert_eq!(run.limits(), [NORMAL; 7]);

    // The others opened their session during the change, so that only its end is new.
    for name in ["tablets-1", "tablets-2"] {
        assert_eq!(run.changes_of(name), [DURING, BEFORE], "{name}");
    }
    for name in ["tablets-3", "tablets-4", "tablets-5"] {
        assert_eq!(run.changes_of(name), [BEFORE], "{name}");
    }
    for name in ["phones-1", "phones-2"] {
        assert_eq!(run.changes_of(name), [], "{name}");
    }
    assert_eq!((run.log.changed, run.log.not_changed), (7, 0));
}

/// Nobody is told about the end of the first one.
#[test]
fn a_change_can_follow_another_at_once() {
    let mut run = Run::new(&with(
        "  b: {at: 6s, for: 1s, who: pcf, do: change_policy, slice: 2, session_rate: {uplink: 2Mbps}}\n  \
         a: {at: 7s, who: pcf, do: change_policy, slice: 2, session_rate: {uplink: 3Mbps}}",
    ));
    run.until(10);
    assert_eq!(run.changes_of("tablets-1"), [(2, 100, 9), (3, 100, 9)]);
}

/// The phone, the gNB and the UPF can be told any rate that a scenario accepts.
#[test]
fn the_lowest_and_highest_rates_reach_the_phone() {
    for (rate, kilobits) in [
        ("1kbps", 1),
        ("65535kbps", 65_535),
        ("65535Mbps", 65_535_000),
        ("4Tbps", 4_000_000_000),
    ] {
        let change = format!(
            "  a: {{at: 6s, who: pcf, do: change_policy, slice: 2, session_rate: {{uplink: {rate}, downlink: {rate}}}}}"
        );
        let mut run = Run::new(&with(&change));
        run.until(10);
        let limits = run.limits();
        let changed = limits.iter().filter(|it| **it == (kilobits, kilobits));
        assert_eq!((changed.count(), run.log.changed), (5, 5), "{rate}");
    }
}

/// The sessions of slice 2 change at 3.5 and 7.5 seconds. One opens just before that, and the answer
/// of the PCF is on its way for longer than the change.
#[test]
fn a_change_can_overtake_the_answer_to_a_new_session() {
    let late = "late: {at: 0s, for: 3490ms, do: delay, by: 1s, who: {interface: sbi, from: pcf}}";
    let mut run = Run::new(&and(late));
    run.until(7);
    let low = run.limits().into_iter().filter(|it| *it == (1_000, 5_000));
    assert_eq!(low.count(), 5);
    run.until(10);
    assert_eq!(run.limits(), [(50_000, 100_000); 7]);
}

/// TS 29.512 §4.2.7.1. A phone closes its session and opens another one with the same number, before
/// the PCF is asked about the first.
#[test]
fn a_late_request_does_not_replace_a_newer_session() {
    let example = EXAMPLE.replacen(
        "change_policy, slice: \"2\"",
        "change_policy, slice: \"1\"",
        1,
    );
    let (before, after) = example.split_once("phones: {}").unwrap();
    let after = after.replacen(
        "timeline:",
        "timeline:
  p1: {at: 1s, who: p1, do: register}
  p2: {at: 1100ms, who: p1, do: open_session}
  p3: {at: 1300ms, who: p1, do: register}
  p4: {at: 1400ms, who: p1, do: open_session}
  late: {at: 1050ms, do: delay, by: 400ms, who: {interface: sbi, from: smf, to: pcf}, count: 1}",
        1,
    );
    let phone = "phones: {p1: {supi: imsi-999700000000201, gnb: gnb-1}}";
    let mut run = Run::new(&format!("{before}{phone}{after}"));
    run.until(10);
    assert_eq!(run.changes_of("p1"), [DURING, BEFORE]);
}

#[test]
fn a_pcf_that_restarts_forgets_nothing() {
    let restart = "again: {at: 5s, do: restart, who: pcf}";
    let mut run = Run::new(&and(restart));
    run.until(10);
    assert_eq!(run.changes_of("tablets-1"), [DURING, BEFORE]);
    assert_eq!((run.log.changed, run.log.not_changed), (7, 0));
}

#[test]
fn a_pcf_without_changes_decides_like_the_subscription() {
    let without_change = with("");
    let runs = ["  pcf: {}\n", ""].map(|pcf| {
        let mut run = Run::new(&without_change.replace("  pcf: {}\n", pcf));
        run.until(10);
        assert_eq!((run.log.changed, run.log.not_changed), (0, 0));
        run
    });
    // A question and an answer for each phone and each session.
    assert_eq!(runs.each_ref().map(|run| run.log.npcf), [28, 0]);
    assert_eq!(runs[0].limits(), runs[1].limits());
    // The gNBs know what a phone may do in all also without a PCF (TS 38.413 §8.2.1.2).
    for run in &runs {
        let limits = run.limits_of_phones();
        assert_eq!(limits.len(), 7);
        assert!(limits.iter().all(|it| *it == (1000, 1000)), "{limits:?}");
    }
}

/// TS 23.502 §4.16.2.2. The first phone has its session before the limit, and the last registers
/// after it.
#[test]
fn registered_phones_follow_their_limit() {
    let mut run = Run::new(&with(
        "  b: {at: 3500ms, for: 2500ms, who: pcf, do: change_policy, phone_rate: {uplink: 20Mbps}}\n  \
         a: {at: 6s, for: 3s, who: pcf, do: change_policy, phone_rate: {downlink: 30Mbps}}",
    ));
    run.until(5);
    let slow = |run: &Run, limit| run.log.limits.iter().filter(|it| **it == limit).count();
    // Two groups with two phones each that have a session by then.
    assert_eq!(run.log.limits, [(20, 1000); 4]);
    run.until(8);
    assert_eq!(slow(&run, (1000, 30)), 7);
    assert_eq!(run.log.limits.len(), 11);
    run.until(10);
    // One after the other, without anything in between.
    assert_eq!(slow(&run, (1000, 1000)), 7);
    assert_eq!(run.log.limits.len(), 18);
    assert_eq!((run.log.changed, run.log.not_changed), (0, 0));
}

/// Without any step, and for a direction that a contract leaves out, the usual rate counts.
#[test]
fn contracts_say_what_sessions_and_phones_may_use() {
    let contracts = "contracts:
  low: {session_rate: {uplink: 1Mbps, downlink: 5Mbps}, phone_rate: {downlink: 7Mbps}}
  high: {session_rate: {downlink: 200Mbps}}
groups:
";
    let yaml = with("").replace("groups:\n", contracts);
    let yaml = yaml.replacen("    slice: \"2\"\n", "    contract: low\n", 1);
    let yaml = yaml.replacen("    slice: \"1\"\n", "    contract: high\n", 1);
    let mut run = Run::new(&yaml);
    run.until(9);
    let count = |all: Vec<(u64, u64)>, one| all.into_iter().filter(|it| *it == one).count();
    assert_eq!(run.limits().len(), 7);
    assert_eq!(count(run.limits(), (1_000, 5_000)), 5);
    assert_eq!(count(run.limits(), (50_000, 200_000)), 2);
    assert_eq!(count(run.limits_of_phones(), (1000, 7)), 5);
    assert_eq!(count(run.limits_of_phones(), (1000, 1000)), 2);
}

/// A policy says only what it says, and the contract the rest.
#[test]
fn a_policy_wins_over_a_contract() {
    let yaml = with(
        "  a: {at: 3500ms, for: 4s, who: pcf, do: change_policy, slice: \"1\", session_rate: {uplink: 2Mbps}}",
    );
    let contracts = "contracts: {low: {session_rate: {uplink: 1Mbps, downlink: 5Mbps}}}\ngroups:\n";
    let yaml = yaml.replace("groups:\n", contracts);
    let yaml = yaml.replacen("    slice: \"2\"\n", "    contract: low\n", 1);
    let mut run = Run::new(&yaml);
    let count = |run: &Run, one| run.limits().iter().filter(|it| **it == one).count();
    run.until(7);
    assert_eq!(count(&run, (2_000, 5_000)), 5);
    run.until(10);
    assert_eq!(count(&run, (1_000, 5_000)), 5);
}

/// How many packets were in no flow that the UPF or the gNB knew, or did not get from one gNB to the other.
#[derive(Default)]
struct WithoutFlow(u64);

impl Observer<AnyNode> for WithoutFlow {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(
            Event::Upf(upf::Event::Dropped {
                reason: upf::DropReason::NoMatch,
                ..
            })
            | Event::Gnb(gnb::Event::PacketDropped(
                gnb::DropReason::UnknownFlow | gnb::DropReason::BetweenGnbs,
            )),
        ) = &event.kind
        {
            self.0 += 1;
        }
    }
}

/// How many packets such a run loses. Losses of other kinds do not count here.
fn without_flow(yaml: &str) -> u64 {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut lost = WithoutFlow::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut lost);
    lost.0
}

/// The phone knows a change before the UPF hears that, and sends something every 2 ms.
#[test]
fn a_stream_that_changes_its_flow_loses_nothing() {
    for (contract, step) in [
        (
            "m: {streams: [a], five_qi: 80}",
            "m: {streams: [b], five_qi: 80}",
        ),
        (
            "m: {streams: [a], five_qi: 80}",
            "m: {streams: [a, b], five_qi: 80}",
        ),
        (
            "m: {streams: [a, b], five_qi: 80}",
            "n: {streams: [b], five_qi: 80}",
        ),
    ] {
        let yaml = format!(
            "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], pcf: {{}}}}
limits: {{cell: {{delay: 4ms}}, links: {{n2: {{delay: 5ms}}, n4: {{delay: 5ms}}, sbi: {{delay: 1ms}}}}}}
gnbs: {{gnb-1: {{id: 000001/24, tracking_area: \"000001\"}}}}
contracts: {{c: {{flows: {{{contract}}}}}}}
phones: {{}}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb-1]
    contract: c
    open_session_after: 500ms
    traffic: {{a: {{every: 2ms, uplink: {{size: 100B}}}}, b: {{every: 2ms, uplink: {{size: 100B}}}}}}
timeline:
  start: {{at: 1s, who: g, do: register}}
  swap: {{at: 5s, for: 3s, who: pcf, do: change_policy, flows: {{{step}}}}}
capture: {{interfaces: []}}
stop: {{at: 11s}}
"
        );
        let mut simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
        let mut lost = WithoutFlow::default();
        let end = Time::from_nanos(11_000_000_000);
        simulation.sim.run_until(end, &mut lost);
        assert_eq!(lost.0, 0, "{contract} and {step}");
        assert_eq!(simulation.outcome().1, Vec::<String>::new());
    }
}

/// A flow that begins and ends while its packets are on their way, or while the UPF is busy with something else.
#[test]
fn a_flow_that_begins_and_ends_loses_nothing() {
    let slow = |links: &str| format!("limits: {{links: {{{links}}}}}");
    for (data, limits) in [
        (true, String::new()),
        (false, slow("n3: {delay: 10ms}")),
        (false, slow("n4: {delay: 10ms}")),
        (false, slow("n4: {delay: 200ms}")),
        (
            false,
            slow("n2: {delay: 5ms}, n3: {delay: 10ms}, n4: {delay: 5ms}"),
        ),
    ] {
        // Both change what the UPF does at the moment of a packet.
        let (contract, buy) = if data {
            (
                "{data: {included: 5MB, then: stop}, flows: {y: {streams: [game], five_qi: 80}}}",
                "buy: {at: 3s, who: g, do: add_data, amount: 1MB}",
            )
        } else {
            ("{}", "")
        };
        // If only N3 is slow, the UPF gives the flow up before the last packets from the phone arrive.
        let is_only_n3 = limits.contains("n3") && !limits.contains("n4");
        let uplink = if is_only_n3 {
            ""
        } else {
            "uplink: {packets: 1, octets: 200}, "
        };
        let yaml = format!(
            "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], pcf: {{}}}}
{limits}
gnbs: {{gnb-1: {{id: 000001/24, tracking_area: \"000001\"}}}}
contracts: {{c: {contract}}}
phones: {{}}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb-1]
    contract: c
    open_session_after: 500ms
    traffic: {{game: {{every: 5ms, {uplink}downlink: {{packets: 1, octets: 200}}}}}}
timeline:
  start: {{at: 1s, who: g, do: register}}
  {buy}
  play: {{at: 4s, for: 1s, who: pcf, do: change_policy, flows: {{z: {{streams: [game], five_qi: 80}}}}}}
capture: {{interfaces: []}}
stop: {{at: 8s}}
"
        );
        assert_eq!(without_flow(&yaml), 0, "{limits} {data}");
    }
}

/// The first change is still on its way when the PCF wants another one, also if a handover then cuts it short.
#[test]
fn flows_that_change_again_at_once_lose_nothing() {
    let slow_upf = "n4: {delay: 200ms}";
    let slow_core = "n2: {delay: 5ms}, n4: {delay: 5ms}";
    for (links, steps) in [
        (
            slow_upf,
            &[
                "at: 5000ms, for: 50ms, who: pcf, do: change_policy, flows: {x: {streams: [a], five_qi: 80}}",
                "at: 5100ms, for: 2s, who: pcf, do: change_policy, flows: {y: {streams: [b], five_qi: 80}}",
            ][..],
        ),
        (
            slow_core,
            &[
                "at: 5005ms, for: 50ms, who: pcf, do: change_policy, flows: {x: {streams: [a, b], five_qi: 80}}",
                "at: 5002ms, for: 3ms, who: pcf, do: change_policy, flows: {x: {streams: [a], five_qi: 80}}",
                "at: 5024ms, for: 20ms, who: pcf, do: change_policy, flows: {y: {streams: [b], five_qi: 80}}",
                "at: 5037ms, who: g, do: hand_over, to: gnb-2",
            ],
        ),
    ] {
        let steps = steps.iter().zip(1..);
        let steps = steps.map(|(step, number)| format!("  s{number}: {{{step}}}"));
        let steps = steps.collect::<Vec<_>>().join("\n");
        let yaml = format!(
            "format: 2
seed: 11
network: {{plmn: 999-70, slices: [\"1\"], pcf: {{}}}}
limits: {{links: {{{links}}}}}
radio: {{environment: urban_macro}}
gnbs:
  gnb-1: {{id: 000001/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}}}
  gnb-2: {{id: 000002/24, tracking_area: \"000001\", position: {{x: 300, y: 0}}}}
phones: {{}}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb-1, gnb-2]
    open_session_after: 500ms
    area: {{from: {{x: 140, y: 20}}, to: {{x: 160, y: 40}}}}
    mobility: {{model: still}}
    traffic: {{a: {{every: 1ms, uplink: {{size: 200B}}}}, b: {{every: 1ms, uplink: {{size: 200B}}}}}}
timeline:
  start: {{at: 1s, who: g, do: register}}
{steps}
capture: {{interfaces: []}}
stop: {{at: 8s}}
"
        );
        assert_eq!(without_flow(&yaml), 0, "{links}");
    }
}

/// The phone comes to another gNB over N2 or after its connection broke, and knows a flow of which this gNB hears later.
#[test]
fn a_flow_that_the_next_gnb_does_not_know_loses_nothing() {
    for steps in [
        "
  one: {at: 5060ms, who: g, do: hand_over, to: gnb-1}
  two: {at: 5060ms, who: g, do: hand_over, to: gnb-2}",
        "
  off: {at: 5070ms, for: 100ms, who: gnb-2, do: disconnect}",
    ] {
        let yaml = format!(
            "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], pcf: {{}}}}
limits: {{links: {{n2: {{delay: 20ms}}, n4: {{delay: 20ms}}}}}}
radio: {{environment: urban_macro}}
gnbs:
  gnb-1: {{id: 000001/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}, xn: []}}
  gnb-2: {{id: 000002/24, tracking_area: \"000001\", position: {{x: 300, y: 0}}, xn: []}}
phones: {{}}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb-1, gnb-2]
    open_session_after: 500ms
    area: {{from: {{x: 140, y: 20}}, to: {{x: 160, y: 40}}}}
    mobility: {{model: still}}
    traffic: {{a: {{every: 5ms, uplink: {{size: 200B}}}}}}
timeline:
  start: {{at: 1s, who: g, do: register}}
  flow: {{at: 5s, for: 3s, who: pcf, do: change_policy, flows: {{x: {{streams: [a], five_qi: 80}}}}}}{steps}
capture: {{interfaces: []}}
stop: {{at: 8s}}
"
        );
        assert_eq!(without_flow(&yaml), 0, "{steps}");
    }
}

/// The first gNB passes on what the UPF sent in a flow that begins, or just ended.
#[test]
fn a_flow_that_the_other_gnb_did_not_ask_for_loses_nothing() {
    for (links, steps) in [
        (
            "n3: {delay: 20ms}",
            "
  one: {at: 5005ms, who: g, do: hand_over, to: gnb-1}
  two: {at: 5005ms, who: g, do: hand_over, to: gnb-2}",
        ),
        (
            "n2: {delay: 2ms}, n4: {delay: 5ms}, xn: {delay: 10ms}",
            "
  two: {at: 3996ms, who: g, do: add_second_gnb, to: gnb-2}",
        ),
    ] {
        let yaml = format!(
            "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], pcf: {{}}}}
limits: {{links: {{{links}}}}}
radio: {{environment: urban_macro, second_gnb: {{automatic: false}}}}
gnbs:
  gnb-1: {{id: 000001/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}}}
  gnb-2: {{id: 000002/24, tracking_area: \"000001\", position: {{x: 300, y: 0}}}}
phones: {{}}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb-1, gnb-2]
    two_gnbs: 100%
    open_session_after: 500ms
    area: {{from: {{x: 100, y: 20}}, to: {{x: 110, y: 40}}}}
    mobility: {{model: still}}
    traffic: {{a: {{every: 5ms, downlink: {{size: 200B}}}}}}
timeline:
  start: {{at: 1s, who: g, do: register}}
  flow: {{at: 4s, for: 1s, who: pcf, do: change_policy, flows: {{x: {{streams: [a], five_qi: 80}}}}}}{steps}
capture: {{interfaces: []}}
stop: {{at: 6s}}
"
        );
        assert_eq!(without_flow(&yaml), 0, "{links}");
    }
}
