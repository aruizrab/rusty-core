//! Phones that move and use two gNBs, through the whole core.

use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_gnb::{self as gnb, Command, Gnb, Uplink};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer, UPF};
use rusty_core_sim::RandomStream;
use rusty_core_types::PduSessionId;
use rusty_core_ue::{self as ue, Phone};

const EXAMPLE: &str = include_str!("../../../../scenarios/moving-phones.yaml");

/// Which events of gNBs there were, by their names, and which phones lost their connection.
#[derive(Default)]
struct Seen(BTreeSet<String>, BTreeSet<NodeId>);

impl Observer<AnyNode> for Seen {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Sent { message, .. } = &event.kind
            && format!("{message:?}").starts_with("Listen(")
        {
            self.1.insert(event.node);
        }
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

/// The phones whose pings were answered, and the gNBs from which the UPF got packets.
#[derive(Default)]
struct Pings {
    answered: BTreeSet<NodeId>,
    came_from: BTreeSet<NodeId>,
}

impl Observer<AnyNode> for Pings {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Reported(Event::Phone(ue::Event::PingAnswered { .. })) => {
                self.answered.insert(event.node);
            }
            EventKind::Sent { to: UPF, message } => {
                if let Message::N3(_) = message.without_keys() {
                    self.came_from.insert(event.node);
                }
            }
            _ => {}
        }
    }
}

/// These phones ping a host, and all get an answer. Returns the gNBs that carried the pings.
fn ping(simulation: &mut Simulation, phones: &BTreeSet<NodeId>) -> BTreeSet<NodeId> {
    let mut pings = Pings::default();
    for phone in phones {
        let ping = ue::Command::Ping {
            session: PduSessionId::new(1).expect("a valid number"),
            to: Ipv4Addr::new(198, 51, 100, 1),
        };
        simulation.sim.send(*phone, *phone, ping.into(), &mut pings);
    }
    let end = simulation.sim.now().after(Duration::from_millis(100));
    simulation.sim.run_until(end, &mut pings);
    assert_eq!(&pings.answered, phones);
    pings.came_from
}

fn wait(simulation: &mut Simulation, millis: u64, found: &mut Seen) {
    let end = simulation.sim.now().after(Duration::from_millis(millis));
    simulation.sim.run_until(end, found);
}

/// What it sends goes through the second gNB, and the answer comes over the first. Once
/// it is quiet at both, it can go.
#[test]
fn a_phone_sends_packets_over_its_second_gnb() {
    let yaml = EXAMPLE.replace("  middle:\n", "  middle:\n    inactivity_timer: 3s\n");
    let yaml = yaml.replace("  west:\n", "  west:\n    inactivity_timer: 3s\n");
    // Nobody else sends anything.
    let yaml = yaml.replace("preset: simple_phone/1", "open_session_after: 1s");
    let mut simulation = simulation(&yaml);
    let node = |name: &str| {
        let mut names = simulation.names.iter();
        *names.find(|(_, it)| *it == name).expect("a node").0
    };
    // This one stays near the gNB in the west.
    let [bus, west, middle] = ["bus-1", "west", "middle"].map(node);
    let phone = BTreeSet::from([bus]);
    wait(&mut simulation, 4000, &mut Seen::default());
    assert_eq!(ping(&mut simulation, &phone), BTreeSet::from([west]));
    let command = Command::AddSecond {
        phone: bus,
        gnb: middle,
        sessions: vec![],
    };
    let message = gnb::Message::Command(command).into();
    simulation.sim.send(west, west, message, &mut ());
    wait(&mut simulation, 100, &mut Seen::default());
    assert_eq!(ping(&mut simulation, &phone), BTreeSet::from([middle]));
    let guests = |simulation: &Simulation| {
        let mut gnbs = gnbs(simulation).into_iter();
        let (_, gnb) = gnbs.find(|(id, _)| *id == middle).expect("a gNB");
        gnb.known_guests()
    };
    wait(&mut simulation, 2500, &mut Seen::default());
    assert_eq!(guests(&simulation), 1);
    wait(&mut simulation, 1500, &mut Seen::default());
    assert_eq!(guests(&simulation), 0);
}

/// Only the second gNB notices it, because the packets go there. It gives the session back, and the
/// first one lets it go after the next packet.
#[test]
fn a_session_that_the_upf_lost_ends_at_both_gnbs() {
    let restart = "timeline:\n  crash: {at: 5s, who: upf, do: restart}\n";
    let yaml = EXAMPLE.replace("timeline:\n", restart);
    let mut simulation =
        simulation(&yaml.replace("preset: simple_phone/1", "open_session_after: 1s"));
    let node = |name: &str| {
        let mut names = simulation.names.iter();
        *names.find(|(_, it)| *it == name).expect("a node").0
    };
    let [bus, west, middle] = ["bus-1", "west", "middle"].map(node);
    let mut found = Seen::default();
    wait(&mut simulation, 4000, &mut found);
    let command = Command::AddSecond {
        phone: bus,
        gnb: middle,
        sessions: vec![],
    };
    let message = gnb::Message::Command(command).into();
    simulation.sim.send(west, west, message, &mut found);
    wait(&mut simulation, 1100, &mut found);
    let sessions = |simulation: &Simulation| {
        let mut gnbs = gnbs(simulation).into_iter();
        let (_, gnb) = gnbs.find(|(id, _)| *id == west).expect("a gNB");
        let second = gnb.second_of(bus).map(|(second, _)| second);
        (gnb.data_sessions(bus).count(), second)
    };
    // One ping for each gNB. Neither gets an answer.
    for expected in [(1, Some(middle)), (1, None), (0, None)] {
        assert_eq!(sessions(&simulation), expected);
        let ping = ue::Command::Ping {
            session: PduSessionId::new(1).expect("a valid number"),
            to: Ipv4Addr::new(198, 51, 100, 1),
        };
        simulation.sim.send(bus, bus, ping.into(), &mut found);
        wait(&mut simulation, 200, &mut found);
    }
}

fn simulation(yaml: &str) -> Simulation {
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    // No scenario can say yet that its phones can use two gNBs.
    let state = serde_json::to_string(&simulation.sim).expect("can be saved");
    let state = state.replace(r#""can_use_two":false"#, r#""can_use_two":true"#);
    simulation.sim = serde_json::from_str(&state).expect("can be read");
    simulation
}

/// Runs a scenario while operators do what they want. Returns how many phones use two gNBs at the
/// end, when all agree on it.
fn run(yaml: &str, seed: u64, found: &mut Seen) -> usize {
    meddle(&mut simulation(yaml), seed, found)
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
            let with_two = phones.iter().map(|(phone, ..)| *phone).collect();
            let seconds: BTreeSet<_> = phones.iter().map(|(_, _, second, _)| *second).collect();
            assert_eq!(ping(simulation, &with_two), seconds);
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

/// Messages between gNBs get lost, come twice and overtake each other, and a gNB starts anew. That has
/// to be over before the end of the scenario at 30 s, or it never ends: a gNB asks a second one to
/// stop three times only.
#[test]
fn all_agree_after_faults() {
    let faults = "timeline:
  loss: {at: 5s, who: {interface: xn}, do: drop, for: 24s, chance: \"4%\"}
  copies: {at: 5s, who: {interface: xn}, do: duplicate, for: 24s, chance: \"4%\", by: 20ms}
  slow: {at: 5s, who: {interface: xn}, do: delay, for: 24s, chance: \"30%\", by: 15ms}
  crash: {at: 20s, who: middle, do: restart}
";
    let yaml = EXAMPLE.replace("timeline:\n", faults);
    assert_ne!(yaml, EXAMPLE);
    let mut found = Seen::default();
    let pairs: usize = (0..6).map(|seed| run(&yaml, seed, &mut found)).sum();
    assert!(pairs > 10, "{pairs}");
}

/// A UPF that restarts knows no session any more, so the gNBs let them go, and the phones open new
/// ones.
#[test]
fn all_agree_after_a_restart_of_the_upf() {
    let restart = "timeline:
  pings: {at: 12s, who: walkers, do: ping, every: 1s}
  crash: {at: 20s, who: upf, do: restart}
";
    let yaml = EXAMPLE.replace("timeline:\n", restart);
    assert_ne!(yaml, EXAMPLE);
    let mut found = Seen::default();
    let pairs: usize = (0..6).map(|seed| run(&yaml, seed, &mut found)).sum();
    assert!(pairs > 10, "{pairs}");
    for name in ["SecondGnbAdded", "TunnelLost"] {
        assert!(found.0.contains(name), "{name}");
    }
}

/// Phones lose their first gNB, their second one, or both.
#[test]
fn all_agree_after_gnbs_failed() {
    let failures = "timeline:
  gone: {at: 8s, for: 4s, who: [west, middle, east], do: fail, gap: 2s, every: 12s, times: 2}
  short: {at: 17s, for: 300ms, who: [east, west], do: fail, gap: 1s}
  cut: {at: 14s, for: 6s, who: middle, do: disconnect}
";
    let yaml = EXAMPLE.replace("timeline:\n", failures);
    assert_ne!(yaml, EXAMPLE);
    let mut found = Seen::default();
    let pairs: usize = (0..6).map(|seed| run(&yaml, seed, &mut found)).sum();
    // Fewer than without, because phones that do not send anything connect to no gNB again.
    assert!(pairs > 5, "{pairs}");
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
        let mut simulation = simulation(&yaml);
        assert_ne!(meddle(&mut simulation, seed, &mut found), 0);
        // By then the AMF has given everybody up.
        wait(&mut simulation, 480_000, &mut found);
        for (id, gnb) in gnbs(&simulation) {
            assert_eq!((gnb.known_phones(), gnb.known_guests()), (0, 0), "{id}");
        }
    }
    assert!(found.0.contains("PhoneReleased"));
}

/// A phone goes to a gNB that has just become its second one. What it said there first is still on its way
/// then, and must not end anything (#1000).
#[test]
fn a_phone_can_be_handed_over_to_a_slow_second_gnb() {
    let slow = "    limits: {cell: {delay: 200ms}}\n    position: {x: 500, y: 0}\n";
    let yaml = EXAMPLE.replace("    position: {x: 500, y: 0}\n", slow);
    assert_ne!(yaml, EXAMPLE);
    let mut simulation = simulation(&yaml);
    let mut found = Seen::default();
    wait(&mut simulation, 8000, &mut found);
    let node = |name: &str| {
        let mut names = simulation.names.iter();
        *names.find(|(_, other)| **other == *name).expect("a gNB").0
    };
    let (west, middle) = (node("west"), node("middle"));
    let all = phones(&simulation);
    let at_west = all.iter().filter(|(_, phone)| phone.gnb() == west);
    let at_west: Vec<_> = at_west.map(|(id, _)| *id).collect();
    assert!(at_west.len() > 3);
    for &phone in &at_west {
        let command = Command::AddSecond {
            phone,
            gnb: middle,
            sessions: vec![],
        };
        let sim = &mut simulation.sim;
        sim.send(
            west,
            west,
            gnb::Message::Command(command).into(),
            &mut found,
        );
    }
    wait(&mut simulation, 50, &mut found);
    // The first gNB knows that they use it, but what they said there has not arrived.
    let nodes = gnbs(&simulation);
    let (_, first) = nodes.iter().find(|(id, _)| *id == west).expect("a gNB");
    let all = phones(&simulation);
    let mut both = at_west;
    both.retain(|&id| {
        let (_, phone) = all.iter().find(|(node, _)| *node == id).expect("a phone");
        first.second_of(id).is_some() && phone.second_gnb().is_none()
    });
    assert!(both.len() > 3);
    for &phone in &both {
        let better = Message::Uplink(Uplink::HearsBetter(middle));
        simulation.sim.send(phone, west, better, &mut found);
    }
    wait(&mut simulation, 100, &mut found);
    for (id, phone) in phones(&simulation) {
        assert!(phone.gnb() == middle || !both.contains(&id));
    }
    // Both messages have arrived then, one after the other.
    let mut found = Seen::default();
    wait(&mut simulation, 600, &mut found);
    let nodes = gnbs(&simulation);
    let (_, middle) = nodes.iter().find(|(id, _)| *id == middle).expect("a gNB");
    for phone in both {
        assert!(middle.data_sessions(phone).next().is_some(), "{phone:?}");
        assert!(!found.1.contains(&phone), "{phone:?} is not connected");
    }
}

/// Messages of a phone to its two gNBs overtake each other.
#[test]
fn all_agree_with_a_slow_cell() {
    let slow = "    limits: {cell: {delay: 80ms}}\n    position: {x: 500, y: 0}\n";
    let yaml = EXAMPLE.replace("    position: {x: 500, y: 0}\n", slow);
    assert_ne!(yaml, EXAMPLE);
    let mut found = Seen::default();
    let pairs: usize = (0..6).map(|seed| run(&yaml, seed, &mut found)).sum();
    assert!(pairs > 10, "{pairs}");
}
