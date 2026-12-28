//! Phones that move and use two gNBs, through the whole core.

use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_codec::gtpu::{self, Packet};
use rusty_core_gnb::{self as gnb, Command, Gnb};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer, UPF};
use rusty_core_sim::RandomStream;
use rusty_core_types::PduSessionId;
use rusty_core_ue::{self as ue, Phone};

/// The protocol of a ping in an IPv4 packet (RFC 792). Phones also send other packets.
const ICMP: u8 = 1;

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
                views[1].insert((id, first, second, sessions.collect()));
            }
        }
    }
    for (second, gnb) in gnbs(simulation) {
        for (phone, first) in gnb.guests() {
            views[2].insert((phone, first, second, gnb.guest_sessions(phone).collect()));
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

/// The phones whose pings were answered, and the gNBs from which the UPF got pings and to which it
/// sent the answers.
#[derive(Default)]
struct Pings {
    answered: BTreeSet<NodeId>,
    came_from: BTreeSet<NodeId>,
    went_to: BTreeSet<NodeId>,
}

impl Observer<AnyNode> for Pings {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Reported(Event::Phone(ue::Event::PingAnswered { .. })) => {
                self.answered.insert(event.node);
            }
            EventKind::Sent { to, message } => {
                if let Message::N3(datagram) = message.without_keys()
                    && let Ok(packet) = Packet::decode(&datagram.octets)
                    && let gtpu::Message::Data(packet) = packet.message
                    && packet.get(9) == Some(&ICMP)
                {
                    if to == UPF {
                        self.came_from.insert(event.node);
                    } else {
                        self.went_to.insert(to);
                    }
                }
            }
            _ => {}
        }
    }
}

/// These phones ping a host, and all get an answer. Returns the gNBs that carried the pings and the
/// answers.
fn ping(simulation: &mut Simulation, phones: &BTreeSet<NodeId>, patience: u64) -> BTreeSet<NodeId> {
    let mut pings = Pings::default();
    for phone in phones {
        let ping = ue::Command::Ping {
            session: PduSessionId::new(1).expect("a valid number"),
            to: Ipv4Addr::new(198, 51, 100, 1),
        };
        simulation.sim.send(*phone, *phone, ping.into(), &mut pings);
    }
    let end = simulation.sim.now().after(Duration::from_millis(patience));
    simulation.sim.run_until(end, &mut pings);
    assert_eq!(&pings.answered, phones);
    assert_eq!(pings.came_from, pings.went_to);
    pings.came_from
}

fn wait(simulation: &mut Simulation, millis: u64, found: &mut Seen) {
    let end = simulation.sim.now().after(Duration::from_millis(millis));
    simulation.sim.run_until(end, found);
}

/// What it sends goes through the second gNB, and so does the answer. Once it is quiet at both, it
/// can go.
#[test]
fn a_phone_uses_its_second_gnb() {
    let yaml = EXAMPLE.replace("  middle:\n", "  middle:\n    inactivity_timer: 3s\n");
    let yaml = yaml.replace("  west:\n", "  west:\n    inactivity_timer: 3s\n");
    let mut simulation = simulation(&yaml);
    let node = |name: &str| {
        let mut names = simulation.names.iter();
        *names.find(|(_, it)| *it == name).expect("a node").0
    };
    // This one stays near the gNB in the west.
    let [bus, west, middle] = ["bus-1", "west", "middle"].map(node);
    let phone = BTreeSet::from([bus]);
    wait(&mut simulation, 4000, &mut Seen::default());
    assert_eq!(ping(&mut simulation, &phone, 100), BTreeSet::from([west]));
    let command = Command::AddSecond {
        phone: bus,
        gnb: middle,
        sessions: vec![],
    };
    let message = gnb::Message::Command(command).into();
    simulation.sim.send(west, west, message, &mut ());
    wait(&mut simulation, 100, &mut Seen::default());
    assert_eq!(ping(&mut simulation, &phone, 100), BTreeSet::from([middle]));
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
    let mut simulation = simulation(yaml);
    let mut random = RandomStream::new(seed, NodeId::new(0, 0));
    wait(&mut simulation, 5000, found);
    for _ in 0..600 {
        act(&mut simulation, &mut random, found);
        wait(&mut simulation, random.below(100), found);
    }
    wait(&mut simulation, 60_000, found);
    // Something can be under way at any moment, because the phones go on moving.
    for _ in 0..20 {
        let [phones, firsts, seconds] = views(&simulation);
        let is_settled = gnbs(&simulation).iter().all(|(_, gnb)| gnb.is_settled());
        if is_settled && phones == firsts && firsts == seconds {
            let with_two = phones.iter().map(|(phone, ..)| *phone).collect();
            let seconds: BTreeSet<_> = phones.iter().map(|(_, _, second, _)| *second).collect();
            // The first packet after a lost end marker takes a second.
            assert_eq!(ping(&mut simulation, &with_two, 1100), seconds);
            return phones.len();
        }
        wait(&mut simulation, 70, found);
    }
    panic!("seed {seed}: {:?}", views(&simulation));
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
  loss: {at: 5s, for: 30s, who: {interface: xn}, do: drop, chance: \"4%\"}
  copies: {at: 5s, for: 30s, who: {interface: xn}, do: duplicate, chance: \"4%\", by: 20ms}
  slow: {at: 5s, for: 30s, who: {interface: xn}, do: delay, chance: \"30%\", by: 15ms}
  crash: {at: 20s, who: middle, do: restart}
";
    let yaml = EXAMPLE.replace("timeline:\n", faults);
    assert_ne!(yaml, EXAMPLE);
    let mut found = Seen::default();
    let pairs: usize = (0..6).map(|seed| run(&yaml, seed, &mut found)).sum();
    assert!(pairs > 10, "{pairs}");
}

/// When the pings were sent that were answered, in the order of the answers.
#[derive(Default)]
struct Answers(Vec<Time>);

impl Observer<AnyNode> for Answers {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Phone(ue::Event::PingAnswered { after, .. })) = event.kind
        {
            let sent = event.time.since(Time::ZERO).saturating_sub(*after);
            self.0.push(Time::ZERO.after(sent));
        }
    }
}

/// The phone goes on sending and getting packets while everything takes time and its second gNB comes,
/// changes and goes. It misses none, and the answers come in the right order.
#[test]
fn nothing_gets_lost_while_a_phone_changes_its_second_gnb() {
    let delays = "timeline:
  far: {at: 0s, for: 1min, who: {interface: n3}, do: delay, by: 7ms}
  slow: {at: 0s, for: 1min, who: {interface: n2}, do: delay, by: 3ms}
  between: {at: 0s, for: 1min, who: {interface: xn}, do: delay, by: 12ms}
  behind: {at: 0s, for: 1min, who: {interface: n4}, do: delay, by: 5ms}
";
    // It stays near the gNB in the west.
    let yaml = EXAMPLE.replace("50km/h", "1km/h");
    let yaml = yaml.replace("timeline:\n", delays);
    let yaml = yaml.replace("at: 30s", "at: 2min");
    let mut simulation = simulation(&yaml);
    let node = |name: &str| {
        let mut names = simulation.names.iter();
        *names.find(|(_, it)| *it == name).expect("a node").0
    };
    let [bus, west, middle, east] = ["bus-1", "west", "middle", "east"].map(node);
    let mut found = Seen::default();
    wait(&mut simulation, 5000, &mut found);
    let mut answers = Answers::default();
    let mut random = RandomStream::new(1, bus);
    let (mut count, mut changes) = (0, BTreeSet::new());
    for step in 0..15_000 {
        if step % 50 == 0 {
            let second = [middle, east][usize::from(random.below(2) == 0)];
            let (phone, sessions) = (bus, vec![]);
            let command = match random.below(4) {
                0 => Command::ReleaseSecond { phone },
                _ => Command::AddSecond {
                    phone,
                    gnb: second,
                    sessions,
                },
            };
            let message = gnb::Message::Command(command).into();
            simulation.sim.send(west, west, message, &mut answers);
        }
        let ping = ue::Command::Ping {
            session: PduSessionId::new(1).expect("a valid number"),
            to: Ipv4Addr::new(198, 51, 100, 1),
        };
        simulation.sim.send(bus, bus, ping.into(), &mut answers);
        count += 1;
        let end = simulation.sim.now().after(Duration::from_millis(2));
        simulation.sim.run_until(end, &mut answers);
        let own = phones(&simulation).into_iter().find(|(id, _)| *id == bus);
        let (_, own) = own.expect("the phone");
        assert_eq!(own.gnb(), west);
        changes.insert(own.second_gnb().map(|(gnb, _)| gnb));
    }
    let end = simulation.sim.now().after(Duration::from_secs(2));
    simulation.sim.run_until(end, &mut answers);
    assert_eq!(changes, [None, Some(middle), Some(east)].into());
    assert_eq!(answers.0.len(), count);
    let late = answers.0.windows(2).filter(|pair| pair[0] > pair[1]);
    assert_eq!(late.count(), 0);
}
