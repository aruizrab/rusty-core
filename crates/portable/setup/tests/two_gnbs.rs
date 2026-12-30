//! Phones that move and use two gNBs, through the whole core.

use std::collections::BTreeSet;
use std::time::Duration;

use rusty_core_gnb::{self as gnb, Command, Gnb};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_sim::RandomStream;
use rusty_core_types::PduSessionId;
use rusty_core_ue::Phone;

const EXAMPLE: &str = include_str!("../../../../scenarios/moving-phones.yaml");

/// Which events of gNBs there were, by their names.
#[derive(Default)]
struct Seen(BTreeSet<String>);

impl Observer<AnyNode> for Seen {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Gnb(event)) = event.kind {
            let text = format!("{event:?}");
            let name = text.split([' ', '(']).next().expect("a name");
            if !self.0.contains(name) {
                self.0.insert(name.to_owned());
            }
        }
    }
}

fn gnbs(simulation: &Simulation) -> Vec<(NodeId, &Gnb)> {
    let nodes = simulation.sim.nodes();
    nodes
        .filter_map(|(id, node)| match node {
            AnyNode::Gnb(gnb) => Some((id, &**gnb)),
            _ => None,
        })
        .collect()
}

fn phones(simulation: &Simulation) -> Vec<(NodeId, &Phone)> {
    let nodes = simulation.sim.nodes();
    nodes
        .filter_map(|(id, node)| match node {
            AnyNode::Phone(phone) => Some((id, &**phone)),
            _ => None,
        })
        .collect()
}

/// A phone, its first and its second gNB, and the sessions that the second one has.
type Pair = (NodeId, NodeId, NodeId, Vec<PduSessionId>);

/// Which phones use two gNBs, as those phones, their first gNBs and their second gNBs say.
fn views(simulation: &Simulation) -> [BTreeSet<Pair>; 3] {
    let mut views = [const { BTreeSet::new() }; 3];
    for (id, phone) in phones(simulation) {
        // A phone does not know yet that its gNB has started anew.
        let mut first = gnbs(simulation).into_iter();
        let first = first.find(|(node, _)| *node == phone.gnb());
        let is_known = first.is_some_and(|(_, gnb)| gnb.data_sessions(id).next().is_some());
        if let Some((second, sessions)) = phone.second_gnb().filter(|_| is_known) {
            views[0].insert((id, phone.gnb(), second, sessions.to_vec()));
        }
        for (first, gnb) in gnbs(simulation) {
            if let Some((second, sessions)) = gnb.second_of(id) {
                // It has to know them too, or nobody ends them at the second one.
                let own: BTreeSet<_> = gnb.data_sessions(id).map(|(session, _)| session).collect();
                let sessions = sessions.filter(|session| own.contains(session));
                views[1].insert((id, first, second, sessions.collect()));
            }
        }
    }
    for (second, gnb) in gnbs(simulation) {
        for (phone, first) in gnb.guests() {
            let sessions = gnb.guest_sessions(phone).map(|(session, _)| session);
            views[2].insert((phone, first, second, sessions.collect()));
        }
    }
    views
}

/// The operators of the gNBs do something with one of the phones.
fn act(simulation: &mut Simulation, random: &mut RandomStream, found: &mut Seen) {
    let mut pick = |count: usize| {
        let number = random.below(count.try_into().expect("a small number"));
        usize::try_from(number).expect("a small number")
    };
    let all = phones(simulation);
    let (phone, own) = all[pick(all.len())];
    let (first, second) = (own.gnb(), own.second_gnb().map(|(gnb, _)| gnb));
    let nodes = gnbs(simulation);
    let gnb = nodes[pick(nodes.len())].0;
    let (at, command) = match pick(8) {
        0..5 => {
            let sessions = vec![];
            (
                first,
                Command::AddSecond {
                    phone,
                    gnb,
                    sessions,
                },
            )
        }
        5 => (first, Command::ReleaseSecond { phone }),
        6 => (second.unwrap_or(first), Command::ReleaseSecond { phone }),
        _ => (
            second.unwrap_or(first),
            Command::ReplaceSecond { phone, gnb },
        ),
    };
    simulation
        .sim
        .send(at, at, gnb::Message::Command(command).into(), found);
}

fn wait(simulation: &mut Simulation, millis: u64, found: &mut Seen) {
    let end = simulation.sim.now().after(Duration::from_millis(millis));
    simulation.sim.run_until(end, found);
}

fn prepare(yaml: &str) -> Simulation {
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    Simulation::new(&scenario).expect("a scenario that can run")
}

/// Runs a scenario while operators do what they want. Returns how many phones use two gNBs at the
/// end, when all agree on it.
fn run(yaml: &str, seed: u64, found: &mut Seen) -> usize {
    meddle(&mut prepare(yaml), seed, found)
}

/// As [`run`], with a simulation that can go on afterwards.
fn meddle(simulation: &mut Simulation, seed: u64, found: &mut Seen) -> usize {
    let mut random = RandomStream::new(seed, NodeId::new(0, 0));
    wait(simulation, 5000, found);
    for _ in 0..600 {
        act(simulation, &mut random, found);
        wait(simulation, random.below(100), found);
    }
    wait(simulation, 60_000, found);
    // Something can be under way at any moment, because the phones go on moving.
    for _ in 0..20 {
        let [phones, firsts, seconds] = views(simulation);
        let is_settled = gnbs(simulation).iter().all(|(_, gnb)| gnb.is_settled());
        if is_settled && phones == firsts && firsts == seconds {
            return phones.len();
        }
        wait(simulation, 70, found);
    }
    panic!("seed {seed}: {:?}", views(simulation));
}

#[test]
fn all_agree_on_who_uses_two_gnbs() {
    let mut found = Seen::default();
    let pairs: usize = (0..6).map(|seed| run(EXAMPLE, seed, &mut found)).sum();
    assert!(pairs > 30, "{pairs}");
    for name in ["GuestArrived", "GuestNotChanged", "PathSwitched"] {
        assert!(found.0.contains(name), "{name}");
    }
}

/// Messages between gNBs get lost, come twice and overtake each other, and a gNB starts anew.
#[test]
fn all_agree_after_faults() {
    let faults = "timeline:
  loss: {at: 5s, who: {interface: xn}, do: drop, for: 30s, chance: \"4%\"}
  copies: {at: 5s, who: {interface: xn}, do: duplicate, for: 30s, chance: \"4%\", by: 20ms}
  slow: {at: 5s, who: {interface: xn}, do: delay, for: 30s, chance: \"30%\", by: 15ms}
  crash: {at: 20s, who: middle, do: restart}
";
    let yaml = EXAMPLE.replace("timeline:\n", faults);
    assert_ne!(yaml, EXAMPLE);
    let mut found = Seen::default();
    let pairs: usize = (0..6).map(|seed| run(&yaml, seed, &mut found)).sum();
    assert!(pairs > 10, "{pairs}");
}

/// A UPF that restarts knows no session any more, so the gNBs let them go.
#[test]
fn all_agree_after_a_restart_of_the_upf() {
    let restart = "timeline:
  pings: {at: 12s, who: walkers, do: ping, every: 1s}
  crash: {at: 20s, who: upf, do: restart}
";
    let yaml = EXAMPLE.replace("timeline:\n", restart);
    assert_ne!(yaml, EXAMPLE);
    let mut found = Seen::default();
    // No phone keeps a second gNB, because no session is left that could use it.
    for seed in 0..6 {
        assert_eq!(run(&yaml, seed, &mut found), 0, "seed {seed}");
    }
    for name in ["SecondGnbAdded", "TunnelLost"] {
        assert!(found.0.contains(name), "{name}");
    }
}

/// Neither gNB keeps anything of a phone that is gone, whether it is back or not. In the end nobody
/// comes back.
#[test]
fn all_agree_after_phones_vanished() {
    let (start, end) = EXAMPLE.split_once("timeline:\n").expect("steps");
    let gone = "timeline:
  gone: {at: 6s, for: 3s, who: walkers, do: vanish, over: 4s, every: 8s, times: 2}
  gone-for-good: {at: 20s, who: bus, do: vanish, gap: 1s}
  all-gone: {at: 2min, who: [walkers, sensors], do: vanish}
";
    let yaml = format!("{start}{gone}{end}").replace("at: 30s", "at: 10min");
    let yaml = yaml.replace("  slices:", "  periodic_update: 1min\n  slices:");
    let mut found = Seen::default();
    for seed in 1..=3 {
        let mut simulation = prepare(&yaml);
        assert_ne!(meddle(&mut simulation, seed, &mut found), 0);
        // By then the AMF has given everybody up.
        wait(&mut simulation, 480_000, &mut found);
        for (id, gnb) in gnbs(&simulation) {
            assert_eq!((gnb.known_phones(), gnb.known_guests()), (0, 0), "{id}");
        }
    }
    assert!(found.0.contains("PhoneReleased"));
}
