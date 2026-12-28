//! Data sessions that follow the policy of a PCF, through the whole core, against
//! `scenarios/policy-changes.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_codec::nas::sm::FlowDescription;
use rusty_core_codec::session::Ambr;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer, UPF};
use rusty_core_smf as smf;
use rusty_core_ue as ue;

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
    /// The messages between the SMF and the PCF.
    npcf: usize,
}

fn terms(ambr: Ambr, flows: &[FlowDescription]) -> Terms {
    const MEGABIT: u64 = 1_000_000;
    let [flow] = flows else {
        panic!("unexpected {flows:?}");
    };
    let (uplink, downlink) = (ambr.uplink.get(), ambr.downlink.get());
    (uplink / MEGABIT, downlink / MEGABIT, flow.five_qi.get())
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
        "  b: {at: 6s, for: 1s, who: pcf, do: change_policy, slice: 2, uplink: 2Mbps}\n  \
         a: {at: 7s, who: pcf, do: change_policy, slice: 2, uplink: 3Mbps}",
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
            "  a: {{at: 6s, who: pcf, do: change_policy, slice: 2, uplink: {rate}, downlink: {rate}}}"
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
    // A question and an answer for each session.
    assert_eq!(runs.each_ref().map(|run| run.log.npcf), [14, 0]);
    assert_eq!(runs[0].limits(), runs[1].limits());
}
