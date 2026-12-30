//! Phones whose contract leaves out areas, through the whole core.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::{OpenScenario, Scenario};
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_ue as ue;

const EXAMPLE: &str = include_str!("../../../../scenarios/left-out-area.yaml");

/// Phones that stay where they are, in one of two areas. The contracts serve them only in the first.
fn staying(timeline: &str) -> String {
    let group = |name, first, gnb, contract| {
        format!(
            "{name}: {{first_supi: imsi-9997000000000{first}1, count: 1, gnbs: [{gnb}], contract: {contract}}}"
        )
    };
    format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], pcf: {{}}}}
gnbs:
  a: {{id: 000001/24, tracking_area: \"000001\", inactivity_timer: 5s}}
  b: {{id: 000002/24, tracking_area: \"000002\", inactivity_timer: 5s}}
contracts:
  not: {{not_served_in: [\"000002\"]}}
  only: {{served_only_in: [\"000001\"]}}
  all: {{}}
phones: {{}}
groups:
  {}
  {}
  {}
  {}
  {}
capture: {{interfaces: []}}
stop: {{at: 60s}}
timeline:
  start: {{at: 1s, do: register, who: [an, ao, bn, bo, ball]}}
{timeline}
",
        group("an", 0, "a", "not"),
        group("ao", 1, "a", "only"),
        group("bn", 2, "b", "not"),
        group("bo", 3, "b", "only"),
        group("ball", 4, "b", "all"),
    )
}

/// What happened because of contracts, by the names of phones and gNBs.
#[derive(Default)]
struct Log {
    left_out: BTreeSet<NodeId>,
    waited: BTreeMap<NodeId, u32>,
    opened: BTreeMap<NodeId, Time>,
    answers: BTreeMap<NodeId, u32>,
    not_sent: BTreeSet<NodeId>,
    /// Which phone a gNB did not hand over, and to where.
    not_handed_over: BTreeSet<(NodeId, NodeId)>,
    handed_over: BTreeSet<(NodeId, NodeId)>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let node = event.node;
        match event.kind {
            EventKind::Reported(Event::Phone(said)) => match said {
                ue::Event::NotServedHere => {
                    self.left_out.insert(node);
                }
                ue::Event::SessionWaits { .. } => *self.waited.entry(node).or_default() += 1,
                ue::Event::SessionOpened { .. } => {
                    self.opened.insert(node, event.time);
                }
                ue::Event::PingAnswered { .. } => *self.answers.entry(node).or_default() += 1,
                ue::Event::PingNotSent {
                    reason: ue::SendFailure::NotServedHere,
                    ..
                } => {
                    self.not_sent.insert(node);
                }
                _ => {}
            },
            EventKind::Reported(Event::Gnb(said)) => match said {
                gnb::Event::HandoverNotAllowed { phone, to } => {
                    self.not_handed_over.insert((*phone, *to));
                }
                gnb::Event::HandoverRequested { phone, to, .. } => {
                    self.handed_over.insert((*phone, *to));
                }
                _ => {}
            },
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
        let scenario = Scenario::parse(yaml).unwrap_or_else(|error| panic!("{error:?}\n{yaml}"));
        Self {
            simulation: Simulation::new(&scenario).unwrap(),
            log: Log::default(),
        }
    }

    fn until(mut self, second: u64) -> Self {
        let end = Time::ZERO.after(Duration::from_secs(second));
        self.simulation.sim.run_until(end, &mut self.log);
        self
    }

    /// Whether `sim` knows that a phone is left out somewhere, and that its data sessions, pings and traffic depend
    /// on the way.
    fn is_expected(&self, name: &str) -> (bool, bool) {
        let mut names = self.simulation.names.iter();
        let (node, _) = names.find(|(_, other)| *other == name).unwrap();
        let expected = self.simulation.expected();
        let is_unknown = expected.has_unknown_sessions(*node);
        assert_eq!(expected.uncounted_pings.contains(node), is_unknown);
        assert_eq!(expected.uncounted_traffic.contains(node), is_unknown);
        (expected.is_left_out(*node), is_unknown)
    }

    fn succeeds(&self) {
        assert_eq!(self.simulation.outcome().1, [""; 0]);
    }

    fn name(&self, node: NodeId) -> &str {
        &self.simulation.names[&node]
    }

    fn names<'a>(&self, nodes: impl IntoIterator<Item = &'a NodeId>) -> Vec<&str> {
        nodes.into_iter().map(|node| self.name(*node)).collect()
    }

    fn pairs(&self, pairs: &BTreeSet<(NodeId, NodeId)>) -> BTreeSet<(&str, &str)> {
        let pairs = pairs.iter();
        pairs
            .map(|(one, other)| (self.name(*one), self.name(*other)))
            .collect()
    }
}

#[test]
fn a_phone_that_stays_in_a_left_out_area_uses_no_data() {
    let run = Run::new(&staying(
        "  open: {at: 2s, do: open_session, who: [an, ao, bn, bo, ball]}
  ping: {at: 3s, do: ping, who: [an, ao, bn, bo, ball]}
  again: {at: 20s, do: ping, who: [an, ao, bn, bo, ball]}",
    ));
    let run = run.until(60);
    run.succeeds();
    let served = ["an-1", "ao-1", "ball-1"];
    let left_out = ["bn-1", "bo-1"];
    assert_eq!(
        served.map(|name| run.is_expected(name)),
        [(false, false); 3]
    );
    assert_eq!(
        left_out.map(|name| run.is_expected(name)),
        [(true, false); 2]
    );
    assert_eq!(run.names(&run.log.left_out), left_out);
    assert_eq!(run.names(run.log.waited.keys()), left_out);
    assert_eq!(run.names(&run.log.not_sent), left_out);
    assert_eq!(run.names(run.log.opened.keys()), served);
    assert_eq!(
        run.log.answers.values().copied().collect::<Vec<_>>(),
        [2; 3]
    );
}

/// What the network does there does no harm.
#[test]
fn steps_about_left_out_phones_end_as_expected() {
    let run = Run::new(&staying(
        "  open: {at: 2s, do: open_session, who: [an, ao, bn, bo, ball]}
  shut: {at: 4s, do: network_close_session, who: [ao, bo]}
  close: {at: 5s, do: close_session, who: [an, bn]}
  leave: {at: 20s, do: deregister, who: [an, bn]}
  back: {at: 30s, do: register, who: [an, bn]}",
    ));
    let run = run.until(60);
    run.succeeds();
    assert_eq!(run.names(run.log.opened.keys()), ["an-1", "ao-1", "ball-1"]);
}

#[test]
fn the_bus_is_not_served_in_the_harbor() {
    let run = Run::new(EXAMPLE).until(170);
    run.succeeds();
    let local = ["bus-1", "bus-3", "readers-1"];
    let others = ["bus-2", "bus-4", "readers-2"];
    assert_eq!(run.is_expected("bus-1"), (true, true));
    // The reader kept its connection until it was past the harbor.
    assert_eq!(run.names(&run.log.left_out), ["bus-1", "bus-3"]);
    assert_eq!(run.names(&run.log.not_sent), ["bus-1", "bus-3"]);
    let refused: BTreeSet<_> = run.pairs(&run.log.not_handed_over);
    assert_eq!(refused, local.map(|phone| (phone, "harbor")).into());
    let into_harbor = run.pairs(&run.log.handed_over);
    let into_harbor = into_harbor.iter().filter(|(_, to)| *to == "harbor");
    let into_harbor: BTreeSet<_> = into_harbor.map(|(phone, _)| *phone).collect();
    assert_eq!(into_harbor, others.into());
    // All use data again at the end.
    assert_eq!(run.log.opened.len(), 6);
    let answers = |name| {
        let mut answers = run.log.answers.iter();
        answers
            .find(|(node, _)| run.name(**node) == name)
            .map(|(_, count)| *count)
    };
    assert_eq!([answers("bus-1"), answers("bus-2")], [Some(5), Some(8)]);
}

/// Who is served nowhere on the way has no data session at the end, and `sim` knows it.
#[test]
fn a_moving_phone_can_be_left_out_everywhere() {
    let areas = "not_served_in: [\"000001\", \"000002\", \"000003\"]";
    let yaml = EXAMPLE.replace("not_served_in: [\"000002\"]", areas);
    let run = Run::new(&yaml).until(170);
    run.succeeds();
    assert_eq!(
        run.names(run.log.opened.keys()),
        ["bus-2", "bus-4", "readers-2"]
    );
    assert_eq!(run.is_expected("bus-1"), (true, false));

    let areas = "served_only_in: [\"000001\", \"000002\", \"000003\"]";
    let run = Run::new(&EXAMPLE.replace("not_served_in: [\"000002\"]", areas)).until(170);
    run.succeeds();
    assert_eq!(run.log.opened.len(), 6);
    assert_eq!(run.is_expected("bus-1"), (false, false));
}

/// A session that a phone is told to open in the harbor opens at the beach.
#[test]
fn what_waits_happens_in_the_next_area() {
    let yaml = EXAMPLE.replace(
        "timeline:\n",
        "timeline:\n  more: {at: 60s, do: open_session, session: 2, who: bus}\n",
    );
    let run = Run::new(&yaml).until(170);
    run.succeeds();
    let seconds = |name: &str| {
        let mut opened = run.log.opened.iter();
        let (_, time) = opened.find(|(node, _)| run.name(**node) == name).unwrap();
        time.since(Time::ZERO).as_secs()
    };
    assert_eq!(seconds("bus-2"), 60);
    assert!(seconds("bus-1") > 100);
    assert_eq!(run.names(run.log.waited.keys()), ["bus-1", "bus-3"]);
}

/// Phones that come into a live run bring their rule.
#[test]
fn phones_can_be_added() {
    let yaml = staying("");
    let run = Run::new(&yaml);
    let open = OpenScenario::parse(&yaml).unwrap();
    let mut run = run.until(10);
    let piece = "contracts: {late: {not_served_in: [\"000001\"]}}
groups:
  x: {first_supi: imsi-999700000000101, count: 1, gnbs: [a], contract: late, open_session_after: 1s}
  y: {first_supi: imsi-999700000000201, count: 1, gnbs: [b], contract: late, open_session_after: 1s}
timeline: {come: {at: 1s, who: [x, y], do: register}, call: {at: 15s, who: [x, y], do: ping}}";
    let added = open.add(piece, Duration::from_secs(10)).unwrap();
    run.simulation.change(&added, &mut run.log).unwrap();
    let run = run.until(60);
    run.succeeds();
    assert_eq!(run.names(run.log.waited.keys()), ["x-1"]);
    assert_eq!(run.names(run.log.opened.keys()), ["y-1"]);
    assert_eq!(run.names(run.log.answers.keys()), ["y-1"]);
}

/// One bus that goes from the town to the harbor and back, with these steps.
fn one_bus(steps: &str) -> String {
    format!(
        r#"format: 2
seed: 2
network: {{plmn: 999-70, slices: ["1"]}}
radio: {{environment: rural_macro}}
gnbs:
  town: {{id: 000001/24, tracking_area: "000001", position: {{x: 0, y: 0}}, inactivity_timer: 5s}}
  harbor: {{id: 000002/24, tracking_area: "000002", position: {{x: 1000, y: 0}}, inactivity_timer: 5s}}
contracts:
  local: {{not_served_in: ["000002"]}}
phones: {{}}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [town, harbor]
    contract: local
    open_session_after: 1s
    points: [{{x: 0, y: 30}}, {{x: 1000, y: 30}}]
    mobility: {{model: path, speed: 50km/h}}
timeline:
  start: {{at: 1s, do: register, who: bus}}
{steps}
capture: {{interfaces: [n1]}}
stop: {{at: 150s}}
"#
    )
}

/// The town does not know the rule, because it lost the message that says so. The core does.
#[test]
fn no_handover_goes_there_if_a_message_is_lost() {
    let run = Run::new(&one_bus(
        "  ping: {at: 30s, do: ping, who: bus, every: 4s, times: 6}
  late: {at: 58s, do: ping, who: bus}
  lost: {at: 30s, for: 1ms, who: {interface: n2, from: amf, to: town}, do: drop, count: 1}",
    ));
    let run = run.until(60);
    let asked = run.pairs(&run.log.handed_over);
    assert_eq!(asked, [("bus-1", "harbor")].into());
    assert_eq!(run.names(&run.log.left_out), ["bus-1"]);
    assert_eq!(run.names(&run.log.not_sent), ["bus-1"]);
    assert_eq!(run.log.answers.values().sum::<u32>(), 6);
}

#[test]
fn the_last_step_about_a_session_counts() {
    let run = Run::new(&one_bus(
        "  shut: {at: 60s, do: close_session, who: bus}
  open: {at: 65s, do: open_session, who: bus}
  ping: {at: 140s, do: ping, who: bus}",
    ));
    let run = run.until(150);
    run.succeeds();
    assert_eq!(run.log.waited.len(), 1);
    assert_eq!(run.log.answers.values().sum::<u32>(), 1);
}
