//! Packets that leave the network early, through the whole core, against `scenarios/split-traffic.yaml`.

use std::collections::{BTreeMap, BTreeSet};

use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_pcf as pcf;
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer, UPF};
use rusty_core_smf::{self as smf, NotSplit};
use rusty_core_ue as ue;

const EXAMPLE: &str = include_str!("../../../../scenarios/split-traffic.yaml");

/// What a split step of the example does.
const SPLIT: &str = "who: pcf, do: split_traffic, slice: \"1\", through: edge, server: cache";

fn edited(changes: &[(&str, &str)]) -> String {
    let mut yaml = EXAMPLE.to_owned();
    for (from, to) in changes {
        assert!(yaml.contains(from), "the example does not contain {from:?}");
        yaml = yaml.replace(from, to);
    }
    yaml
}

/// What happened, with names instead of nodes, and times in milliseconds.
#[derive(Default)]
struct Run {
    /// When packets for servers left the network, at which UPF, and to where.
    left: BTreeSet<(u64, String, String)>,
    /// The pings that phones got an answer to, with the time that it took.
    answers: BTreeSet<(u64, String, u64)>,
    /// What the SMF said about splits.
    splits: Vec<smf::Event>,
    /// Which packets the PCF split off, in its words.
    flows: Vec<String>,
    /// When phones had used up their data.
    used_up: Vec<u64>,
    /// The packets of traffic that phones sent and got.
    sent: u64,
    received: u64,
}

struct Watch<'a>(&'a BTreeMap<NodeId, String>, Run);

impl Observer<AnyNode> for Watch<'_> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let Self(names, run) = self;
        let node = names[&event.node].clone();
        let millis = event.time.as_nanos() / 1_000_000;
        match event.kind {
            EventKind::Sent { to, message, .. } => {
                if let Message::N6(_) = message.without_keys()
                    && event.node.group() == UPF.group()
                {
                    run.left.insert((millis, node, names[&to].clone()));
                }
            }
            EventKind::Reported(Event::Smf(
                event @ (smf::Event::TrafficSplit { .. }
                | smf::Event::TrafficJoined { .. }
                | smf::Event::TrafficNotSplit { .. }),
            )) => run.splits.push(event.clone()),
            EventKind::Reported(Event::Pcf(pcf::Event::TrafficSplit { rule, .. })) => {
                run.flows.extend(rule.flows.iter().cloned());
            }
            EventKind::Reported(Event::Pcf(pcf::Event::DataUsedUp { .. })) => {
                run.used_up.push(millis);
            }
            EventKind::Reported(Event::Phone(ue::Event::PingAnswered { after, .. })) => {
                let after = u64::try_from(after.as_millis()).expect("a short time");
                run.answers.insert((millis - after, node, after));
            }
            _ => {}
        }
    }
}

fn run(yaml: &str) -> Run {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let mut sim = simulation.sim.clone();
    let mut watch = Watch(&simulation.names, Run::default());
    sim.run_until(Time::ZERO.after(scenario.stop.at), &mut watch);
    let mut run = watch.1;
    for (_, node) in sim.nodes() {
        if let AnyNode::Phone(phone) = node {
            run.sent += phone.traffic().sent.packets;
            run.received += phone.traffic().received.packets;
        }
    }
    run
}

/// At which UPF packets left between these times, for which server.
fn left(run: &Run, from: u64, to: u64) -> BTreeSet<(&str, &str)> {
    let left = run.left.iter().filter(|(at, ..)| (from..to).contains(at));
    left.map(|(_, upf, server)| (upf.as_str(), server.as_str()))
        .collect()
}

/// The times that the pings of this second took, by phone.
fn took(run: &Run, second: u64) -> Vec<(&str, u64)> {
    let answers = run.answers.iter();
    let answers = answers.filter(|(at, ..)| *at == second * 1000);
    answers
        .map(|(_, phone, after)| (phone.as_str(), *after))
        .collect()
}

const WEST: &str = "people-1";
const EAST: &str = "people-2";

#[test]
fn packets_take_the_short_way_only_during_the_step() {
    let run = run(EXAMPLE);
    let slow = [(WEST, 20), (EAST, 20)];
    for (second, expected) in [
        (4, slow),
        (7, [(WEST, 20), (EAST, 0)]),
        // To another server.
        (8, slow),
        (12, slow),
    ] {
        assert_eq!(took(&run, second), expected, "{second} s");
    }
    let central = ("central", "cache");
    assert_eq!(left(&run, 4000, 5000), [central].into());
    // The packets of the phone in the west do not pass that UPF.
    assert_eq!(left(&run, 7000, 8000), [central, ("edge", "cache")].into());
    assert_eq!(left(&run, 8000, 9000), [("central", "internet")].into());
    assert_eq!(left(&run, 12_000, 13_000), [central].into());
    let [
        smf::Event::TrafficNotSplit { reason, .. },
        smf::Event::TrafficSplit { .. },
        smf::Event::TrafficJoined { .. },
    ] = &run.splits[..]
    else {
        panic!("{:?}", run.splits);
    };
    assert_eq!(*reason, NotSplit::NotOnTheWay);
}

/// Of two at the same time, the one that began last counts, and then the other one again.
#[test]
fn the_newest_split_counts_until_it_ends() {
    let newer = format!("  newer: {{at: 6500ms, for: 1s, {SPLIT}, protocol: udp}}\n");
    let pings = "  sooner: {at: 6s, who: people, do: ping, server: cache}\n  \
                 later: {at: 9s, who: people, do: ping, server: cache}\n";
    let run = run(&edited(&[(
        "  short-way:",
        &format!("{newer}{pings}  short-way:"),
    )]));
    let (fast, slow) = ((EAST, 0), (EAST, 20));
    // A ping is no packet of UDP, so at 7 s it goes the whole way.
    for (second, expected) in [(6, fast), (7, slow), (9, fast), (12, slow)] {
        assert_eq!(took(&run, second), [(WEST, 20), expected], "{second} s");
    }
}

/// Sessions that open during the step, or while the notice of the PCF is on its way.
#[test]
fn new_sessions_follow_the_split() {
    let slow = "  slow: {at: 0s, for: 3s, who: {interface: sbi, from: pcf}, do: delay, by: 20ms, \
                fault: false}\n  arrive:";
    for (at, slow) in [("500ms", "  arrive:"), ("1505ms", slow)] {
        let step = format!("at: {at}, for: 4s");
        let yaml = edited(&[("at: 5s, for: 5s", &step), ("  arrive:", slow)]);
        let run = run(&yaml);
        assert_eq!(took(&run, 4), [(WEST, 20), (EAST, 0)], "{at}");
        assert_eq!(took(&run, 7), [(WEST, 20), (EAST, 20)], "{at}");
    }
}

/// The UPF hears of the tunnel to the gNB before it hears of the split, so the phone does not have to
/// wait longer until something reaches it.
#[test]
fn a_split_does_not_delay_a_new_session() {
    let pings: Vec<String> = (0..40)
        .map(|number| {
            let at = 1500 + 10 * number;
            format!("  p{number}: {{at: {at}ms, who: people, do: ping, server: internet}}\n")
        })
        .collect();
    let pings = pings.concat();
    let steps = format!(
        "{pings}  slow: {{at: 0s, who: {{interface: n4}}, do: delay, by: 40ms, fault: false}}\n  arrive:"
    );
    let first_answer = |start: &str| {
        let step = format!("at: {start}, for: 1s");
        let run = run(&edited(&[
            ("at: 5s, for: 5s", &step),
            ("  arrive:", &steps),
        ]));
        let of_east = run
            .answers
            .into_iter()
            .filter(|(_, phone, _)| phone == EAST);
        of_east.map(|(at, ..)| at).min()
    };
    let without = first_answer("10s");
    assert!(without.is_some());
    assert_eq!(first_answer("1200ms"), without);
}

/// The UPF of the split is neither at a gNB nor at the end.
#[test]
fn packets_can_leave_in_the_middle() {
    let middle = "    edge: {gnbs: [], servers: [cache], weight: 0, upfs: [near-west, near-east]}\n    \
                  near-east: {gnbs: [east], servers: []}";
    let yaml = edited(&[
        ("upfs: [edge, near-west]", "upfs: [edge]"),
        (
            "    edge: {gnbs: [east], servers: [cache], weight: 0}",
            middle,
        ),
    ]);
    let run = run(&yaml);
    assert_eq!(took(&run, 7), [(WEST, 0), (EAST, 0)]);
    assert_eq!(left(&run, 7000, 8000), [("edge", "cache")].into());
    assert_eq!(took(&run, 12), [(WEST, 20), (EAST, 20)]);
}

/// Only some packets to the server: those of this protocol.
#[test]
fn a_split_can_be_about_a_protocol() {
    for (keys, after, flow) in [
        (
            "protocol: icmp",
            0,
            "permit out 1 from 198.51.100.2 to assigned",
        ),
        (
            "protocol: udp",
            20,
            "permit out 17 from 198.51.100.2 to assigned",
        ),
        (
            "protocol: udp, ports: 50000",
            20,
            "permit out 17 from 198.51.100.2 50000 to assigned",
        ),
        (
            "protocol: tcp, ports: 1-65535",
            20,
            "permit out 6 from 198.51.100.2 1-65535 to assigned",
        ),
    ] {
        let split = format!("{SPLIT}, {keys}}}");
        let run = run(&edited(&[(&format!("{SPLIT}}}"), &split)]));
        assert_eq!(took(&run, 7), [(WEST, 20), (EAST, after)], "{keys}");
        assert_eq!(run.flows, [flow]);
    }
}

/// While packets and the answers to them are on their way, a split begins and ends.
#[test]
fn no_packet_is_lost_when_the_way_changes() {
    let group = "    open_session_after: 500ms\n    server: cache\n    traffic: {data: {every: 1ms, \
                 uplink: {packets: 1, octets: 200}, downlink: {packets: 2, octets: 600}}}\n";
    let far = "  far: {at: 0s, who: {interface: n6}, do: delay, by: 3ms, fault: false}\n  arrive:";
    // The test traffic of the program uses this port.
    let split = format!("{SPLIT}, protocol: udp, ports: 49999-50000}}");
    let again = format!("{split}\n  again: {{at: 11s, for: 2ms, {split}");
    let yaml = edited(&[
        ("    open_session_after: 500ms\n", group),
        ("  arrive:", far),
        (&format!("{SPLIT}}}"), &again),
    ]);
    let run = run(&yaml);
    assert!(run.sent > 1000);
    assert_eq!(run.received, run.sent * 2);
    assert!(left(&run, 5000, 10_000).contains(&("edge", "cache")));
    assert!(!left(&run, 10_010, 11_000).contains(&("edge", "cache")));
    assert!(left(&run, 11_000, 11_010).contains(&("edge", "cache")));
}

/// Included data runs out at about the same moment, whichever way the packets take, and then nothing leaves the
/// network on the short way either.
#[test]
fn what_leaves_early_counts_for_included_data() {
    let count = "    count: 2 #";
    let contract = "contracts:\n  small: {data: {included: 500kB, then: stop}}\n\ngroups:\n  people:\n    \
                    contract: small\n    server: cache\n    traffic: {data: {every: 100ms, uplink: {packets: \
                    2, octets: 500}, downlink: {packets: 8, octets: 1000}}}\n";
    let group = format!("groups:\n  people:\n{count}");
    let counted = format!("{contract}{count}");
    let split = |step| run(&edited(&[(&group, &counted), ("at: 5s, for: 5s", step)]));
    // It is over before the step begins.
    let never = split("at: 14s, for: 100ms");
    let [first, second] = never.used_up[..] else {
        panic!("{:?}", never.used_up);
    };
    let stop = first.max(second);
    assert!((6000..9000).contains(&stop), "{stop}");
    assert!(left(&never, 4000, 5000).contains(&("central", "cache")));

    for step in ["at: 5s, for: 1s", "at: 3s, for: 10s"] {
        let run = split(step);
        // Packets on the short way count before they would reach the center.
        assert_eq!(run.used_up.len(), 2, "{step}");
        assert!(
            run.used_up.iter().all(|at| (stop - 10..=stop).contains(at)),
            "{step}"
        );
        assert!(left(&run, 5000, 6000).contains(&("edge", "cache")));
        // What the last report said takes no time to arrive, but packets on N9 do.
        assert_eq!(left(&run, stop + 50, 15_000), BTreeSet::new(), "{step}");
    }
}

/// The end of the first step must not undo the second one, which starts then.
#[test]
fn a_split_can_follow_another() {
    let both =
        format!("{SPLIT}, protocol: udp}}\n  then: {{at: 10s, for: 3s, {SPLIT}, protocol: icmp}}");
    let run = run(&edited(&[(&format!("{SPLIT}}}"), &both)]));
    assert_eq!(took(&run, 7), [(WEST, 20), (EAST, 20)]);
    assert_eq!(took(&run, 12), [(WEST, 20), (EAST, 0)]);
    // The SMF never says that all packets go the long way. They do so for a moment, until the UPF has
    // answered.
    let mut splits = run.splits.iter();
    let joined = splits.position(|event| matches!(event, smf::Event::TrafficJoined { .. }));
    assert_eq!(joined, Some(run.splits.len() - 1));
}

/// The phone sleeps between its pings, and each one wakes it.
#[test]
fn a_phone_that_slept_still_takes_the_short_way() {
    let timer = "    id: 000002/24\n    inactivity_timer: 1s\n";
    let run = run(&edited(&[("    id: 000002/24\n", timer)]));
    assert_eq!(took(&run, 7), [(WEST, 20), (EAST, 0)]);
    assert_eq!(took(&run, 12), [(WEST, 20), (EAST, 20)]);
}
