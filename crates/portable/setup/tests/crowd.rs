//! Steps of many phones, through the whole core, against `scenarios/crowd.yaml` and
//! `scenarios/moving-phones.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, StepEvent, Timer};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use rusty_core_ue as ue;

const CROWD: &str = include_str!("../../../../scenarios/crowd.yaml");
const TWO_GROUPS: &str = include_str!("../../../../scenarios/two-groups.yaml");
const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");

/// Who was told something because of each step.
#[derive(Default)]
struct Log {
    /// The step of each event that begins a part of one.
    parts: BTreeMap<u64, String>,
    told: Vec<(String, NodeId, Time)>,
    answers: BTreeMap<NodeId, Vec<Time>>,
    /// Who sent a message last at which time.
    sent: BTreeMap<NodeId, Time>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if matches!(event.kind, EventKind::Sent { .. }) {
            self.sent.insert(event.node, event.time);
        }
        match event.kind {
            EventKind::Reported(Event::Step(step)) => {
                assert!(event.cause.is_none());
                if !matches!(step, StepEvent::Undone(_)) {
                    let name = step.step().step.clone();
                    self.parts.insert(event.id.as_u64(), name);
                }
            }
            EventKind::Reported(Event::Phone(ue::Event::PingAnswered { .. })) => {
                let own = self.answers.entry(event.node).or_default();
                own.push(event.time);
            }
            EventKind::Sent { to, message, .. }
                if matches!(message.without_keys(), Message::Command(_)) =>
            {
                let cause = event.cause.unwrap().as_u64();
                // What phones do by themselves has other causes.
                if let Some(step) = self.parts.get(&cause) {
                    self.told.push((step.clone(), to, event.time));
                }
            }
            _ => {}
        }
    }
}

impl Log {
    fn who(&self, step: &str) -> BTreeSet<NodeId> {
        let own = self.told.iter().filter(|(name, ..)| name == step);
        own.map(|(_, phone, _)| *phone).collect()
    }
}

/// The phones that use the gNB with this name now.
fn at(simulation: &Simulation, gnb: &str) -> BTreeSet<NodeId> {
    let phones = simulation.sim.nodes().filter_map(|(id, node)| match node {
        AnyNode::Phone(phone) if phone.is_registered() => Some((id, phone.gnb())),
        _ => None,
    });
    let there = phones.filter(|(_, own)| simulation.names[own] == gnb);
    there.map(|(phone, _)| phone).collect()
}

fn ready(yaml: &str) -> Simulation {
    let scenario = Scenario::parse(yaml).unwrap();
    Simulation::new(&scenario).unwrap()
}

#[test]
fn a_crowd_does_what_the_example_says() {
    let mut simulation = ready(CROWD);
    let mut log = Log::default();
    simulation
        .sim
        .run_until(Time::ZERO.after(Duration::from_hours(1)), &mut log);

    // 80% of 200, and each one decides alone.
    let stream = log.who("stream");
    assert!((140..=180).contains(&stream.len()), "{}", stream.len());
    assert_eq!(log.who("stop-streaming"), stream);
    let from = Time::ZERO.after(Duration::from_mins(10));
    let until = Time::ZERO.after(Duration::from_mins(11));
    let times = log.told.iter().filter(|(step, ..)| step == "stream");
    assert!(times.clone().all(|(.., at)| (from..until).contains(at)));

    let [south, others] = ["south-leaves", "others-leave"].map(|step| log.who(step));
    assert!(south.is_disjoint(&others));
    assert_eq!((south.len(), others.len()), (100, 100));

    // Every 15 minutes, from the fifth on.
    assert_eq!(log.answers.len(), 40);
    for times in log.answers.values() {
        let minutes = times.iter().map(|time| time.as_nanos() / 60_000_000_000);
        assert_eq!(minutes.collect::<Vec<_>>(), [5, 20, 35, 50]);
    }
}

/// Those who are there when the step begins, wherever they were before and go afterwards.
#[test]
fn the_phones_at_a_gnb_are_those_that_are_there() {
    let steps = "timeline:
  leave: {at: 11s, who: {of: walkers, share: \"50%\"}, do: deregister}
  early: {at: 12s, who: {at_gnb: middle}, do: ping}
  late: {at: 28s, who: {at_gnb: middle}, do: ping}
  some: {at: 28s, who: {of: [bus, walkers], at_gnb: [middle, east]}, do: ping}";
    let mut simulation = ready(&MOVING.replace("timeline:", steps));
    let mut log = Log::default();
    let mut run = |simulation: &mut Simulation, millis| {
        let end = Time::ZERO.after(Duration::from_millis(millis));
        simulation.sim.run_until(end, &mut log);
    };
    // Nobody moves to another gNB in the last millisecond.
    run(&mut simulation, 11_999);
    let early = at(&simulation, "middle");
    run(&mut simulation, 27_999);
    let late = at(&simulation, "middle");
    let east = at(&simulation, "east");
    run(&mut simulation, 30_000);

    assert!(!early.is_empty() && early != late, "{early:?} {late:?}");
    // Those that left do not count, although they still know the gNB where they were last.
    let left = log.who("leave");
    let phones = simulation.sim.nodes();
    let mut there = phones.filter(|(id, node)| {
        matches!(node, AnyNode::Phone(phone) if simulation.names[&phone.gnb()] == "middle")
            && left.contains(id)
    });
    assert!(there.next().is_some(), "{left:?}");
    assert_eq!(log.who("early"), early);
    assert_eq!(log.who("late"), late);
    let is_sensor = |phone: &NodeId| simulation.names[phone].starts_with("sensors");
    let mut some = &late | &east;
    some.retain(|phone| !is_sensor(phone));
    assert_eq!(log.who("some"), some);
}

/// Only phones that may have to repeat their messages keep them. If the run decides who is there,
/// that can be anybody.
#[test]
fn whoever_is_chosen_at_a_gnb_has_something_to_replay() {
    let begins = Time::ZERO.after(Duration::from_secs(15));
    for seed in 1..6 {
        let step = "timeline:\n  again: {at: 15s, who: {at_gnb: gnb-1, count: 3}, do: replay}\n";
        let yaml = TWO_GROUPS
            .replace("timeline:\n", step)
            .replace("at: 10s\n", "at: 20s\n")
            .replace("seed: 1", &format!("seed: {seed}"));
        let mut simulation = ready(&yaml);
        let mut log = Log::default();
        let end = Time::ZERO.after(Duration::from_secs(20));
        simulation.sim.run_until(end, &mut log);
        let chosen = log.who("again");
        assert_eq!(chosen.len(), 3);
        for phone in chosen {
            assert!(log.sent[&phone] >= begins, "seed {seed}: {phone:?}");
        }
    }
}
