//! Phones that move and use two gNBs, through the whole core.

use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_codec::{
    gtpu::{self, Packet},
    nas::sm::PduAddress,
    session::SessionType,
};
use rusty_core_gnb::{self as gnb, Command, Gnb, Uplink};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer, UPF};
use rusty_core_sim::RandomStream;
use rusty_core_types::PduSessionId;
use rusty_core_ue::{self as ue, Phone};

/// The protocol of a ping in an IPv4 packet (RFC 792). Phones also send other packets.
const ICMP: u8 = 1;

const EXAMPLE: &str = include_str!("../../../../scenarios/moving-phones.yaml");

/// For everything between the nodes.
const DELAYS: &str = "timeline:
  far: {at: 0s, for: 10h, who: {interface: n3}, do: delay, by: 7ms}
  slow: {at: 0s, for: 10h, who: {interface: n2}, do: delay, by: 3ms}
  between: {at: 0s, for: 10h, who: {interface: xn}, do: delay, by: 5ms}
  behind: {at: 0s, for: 10h, who: {interface: n4}, do: delay, by: 5ms}
";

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
    let (at, command) = match pick(9) {
        0..5 => {
            let sessions = vec![];
            (
                first,
                Command::AddSecond {
                    phone,
                    gnb,
                    sessions,
                    hears: true,
                },
            )
        }
        5 => (first, Command::ReleaseSecond { phone }),
        6 => (second.unwrap_or(first), Command::ReleaseSecond { phone }),
        7 => {
            let hears = true;
            (
                first,
                Command::HandOver {
                    phone,
                    to: gnb,
                    hears,
                },
            )
        }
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
    /// Those of the phones. The scenario can have others ping too.
    addresses: BTreeSet<Vec<u8>>,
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
                    && let Some(address) = packet.get(if to == UPF { 12..16 } else { 16..20 })
                    && self.addresses.contains(address)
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
    let pings = answered(simulation, phones, patience);
    assert_eq!(pings.came_from, pings.went_to);
    pings.came_from
}

/// The same for phones that can move to another gNB meanwhile.
fn answered(simulation: &mut Simulation, phones: &BTreeSet<NodeId>, patience: u64) -> Pings {
    let mut pings = Pings::default();
    for (id, phone) in self::phones(simulation) {
        let address = phone.data_sessions().find_map(|(_, data)| data.address);
        if let Some(PduAddress::V4(address)) = address.filter(|_| phones.contains(&id)) {
            pings.addresses.insert(address.octets().to_vec());
        }
    }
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
    pings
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
    assert_eq!(ping(&mut simulation, &phone, 100), BTreeSet::from([west]));
    let command = Command::AddSecond {
        phone: bus,
        gnb: middle,
        sessions: vec![],
        hears: true,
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

/// Only the second gNB notices it, because the packets go there. It gives the session back, and the
/// core ends it when the first one wants the packets for the phone again.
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
        hears: true,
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
    for expected in [(1, Some(middle)), (0, None)] {
        assert_eq!(sessions(&simulation), expected);
        let ping = ue::Command::Ping {
            session: PduSessionId::new(1).expect("a valid number"),
            to: Ipv4Addr::new(198, 51, 100, 1),
        };
        simulation.sim.send(bus, bus, ping.into(), &mut found);
        wait(&mut simulation, 200, &mut found);
    }
}

/// All phones of the example can use two gNBs, and only operators have them do it.
fn simulation(yaml: &str) -> Simulation {
    simulation_of(&with_two(yaml, "automatic: false"))
}

fn with_two(yaml: &str, keys: &str) -> String {
    let radio = "environment: urban_macro\n";
    let gnbs = "gnbs: [west, middle, east]\n";
    assert!(yaml.contains(radio) && yaml.contains(gnbs));
    let yaml = yaml.replace(radio, &format!("{radio}  second_gnb: {{{keys}}}\n"));
    yaml.replace(gnbs, &format!("{gnbs}    two_gnbs: 100%\n"))
}

fn simulation_of(yaml: &str) -> Simulation {
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    Simulation::new(&scenario).expect("a scenario that can run")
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
            // The first packet after a lost end marker takes a second.
            assert_eq!(ping(simulation, &with_two, 1100), seconds);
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

/// The bus stands between two gNBs, and that in the west reaches the one in the middle only through the core.
/// Nobody else sends anything, and everything between the nodes takes a moment.
fn slow_network() -> String {
    let points = "    points: [{x: 0, y: 30}, {x: 700, y: 30}, {x: 1000, y: -30}]\n";
    let there = "    area: {from: {x: 240, y: 30}, to: {x: 240, y: 30}}\n";
    let yaml = EXAMPLE.replace(points, there);
    let yaml = yaml.replace("model: path\n      speed: 50km/h", "model: still");
    let yaml = yaml.replace("  west:\n", "  west:\n    xn: [east]\n");
    let yaml = yaml.replace("    device: smartphone\n", "");
    let yaml = yaml.replace("count: 20", "count: 1");
    let yaml = yaml.replace("count: 5", "count: 1");
    yaml.replace("timeline:\n", DELAYS)
}

/// Phones are often handed over while something else goes on, and none may lose its packets for good.
#[test]
fn all_phones_get_packets_in_a_slow_network() {
    let yaml = slow_network();
    let mut simulation = simulation(&yaml);
    let mut random = RandomStream::new(1, NodeId::new(0, 0));
    let mut found = Seen::default();
    wait(&mut simulation, 15_000, &mut found);
    // The sensor has no data session.
    let all = phones(&simulation).into_iter();
    let all = all.filter(|(_, phone)| phone.data_sessions().next().is_some());
    let all: BTreeSet<_> = all.map(|(id, _)| id).collect();
    assert_eq!(all.len(), 2);
    for _ in 0..1000 {
        for _ in 0..3 {
            act(&mut simulation, &mut random, &mut found);
            wait(&mut simulation, random.below(20), &mut found);
        }
        // An old gNB passes packets on for a while, so an error shows only later.
        wait(&mut simulation, 8000, &mut found);
        answered(&mut simulation, &all, 1100);
    }
}

/// The radio adds, changes and releases second gNBs as well, while the phones go from one first gNB to
/// the next.
#[test]
fn all_agree_while_the_radio_decides() {
    let faults = "timeline:
  loss: {at: 5s, who: {interface: xn}, do: drop, for: 24s, chance: \"2%\"}
  slow: {at: 5s, who: {interface: xn}, do: delay, for: 24s, chance: \"30%\", by: 15ms}
";
    let mut found = Seen::default();
    let mut pairs = 0;
    for yaml in [EXAMPLE, &EXAMPLE.replace("timeline:\n", faults)] {
        let yaml = with_two(yaml, "add_above: -105, drop_below: -106");
        for seed in 0..3 {
            let mut simulation = simulation_of(&yaml);
            pairs += meddle(&mut simulation, seed, &mut found);
        }
    }
    assert!(pairs > 10, "{pairs}");
    for name in ["SecondGnbAdded", "SecondGnbReleased", "PathSwitched"] {
        assert!(found.0.contains(name), "{name}");
    }
}

const TWO_GNBS: &str = include_str!("../../../../scenarios/two-gnbs.yaml");

/// What the gNBs and the phones say about second gNBs, and which packets get lost.
#[derive(Default)]
struct Log {
    added: Vec<(NodeId, NodeId)>,
    released: Vec<(NodeId, NodeId)>,
    switched: usize,
    dropped: Vec<String>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let EventKind::Reported(reported) = event.kind else {
            return;
        };
        match reported {
            Event::Gnb(gnb::Event::SecondGnbAdded { phone, gnb }) => {
                self.added.push((*phone, *gnb));
            }
            Event::Gnb(gnb::Event::SecondGnbReleased { phone, gnb }) => {
                self.released.push((*phone, *gnb));
            }
            Event::Gnb(gnb::Event::PathSwitched { .. }) => self.switched += 1,
            Event::Gnb(gnb::Event::PacketDropped(_) | gnb::Event::SecondGnbNotAdded { .. }) => {
                self.dropped.push(format!("{} {reported:?}", event.time));
            }
            _ => {}
        }
    }
}

/// The phones of the example that can use two gNBs do it, and lose nothing.
#[test]
fn the_example_uses_two_gnbs() {
    let scenario = Scenario::parse(TWO_GNBS).expect("a valid scenario");
    let mut simulation = simulation_of(TWO_GNBS);
    let names = simulation.names.clone();
    let node = |name: &str| *names.iter().find(|(_, it)| *it == name).expect("a node").0;
    let [camera, west, east] = ["camera-1", "west", "east"].map(node);
    let second = |simulation: &Simulation, phone: NodeId| {
        let all = phones(simulation);
        let (_, phone) = all
            .into_iter()
            .find(|(id, _)| *id == phone)
            .expect("a phone");
        phone.second_gnb().map(|(gnb, _)| gnb)
    };
    let mut log = Log::default();
    for (seconds, expected) in [(9, None), (15, Some(east)), (25, None)] {
        let end = Time::ZERO.after(Duration::from_secs(seconds));
        simulation.sim.run_until(end, &mut log);
        assert_eq!(second(&simulation, camera), expected, "{seconds} s");
    }
    simulation
        .sim
        .run_until(Time::ZERO.after(Duration::from_secs(59)), &mut log);
    assert_eq!(second(&simulation, camera), None);
    assert_eq!(log.dropped, Vec::<String>::new());

    let every = scenario.every_phone();
    let can = every.iter().filter(|(_, phone)| {
        let movement = phone.movement.as_ref();
        movement.expect("it moves").can_use_two
    });
    let can: BTreeSet<_> = can.map(|(name, _)| node(name.as_str())).collect();
    let did: BTreeSet<_> = log.added.iter().map(|(phone, _)| *phone).collect();
    assert_eq!(did, can);
    // Some phones of the tram can and some cannot.
    assert!((2..10).contains(&can.len()), "{}", can.len());
    // On the way, the first gNB changes, and then the one before is the second one.
    assert!(log.switched >= 10, "{}", log.switched);
    assert!(log.added.iter().any(|(_, gnb)| *gnb == west));
    assert_ne!(log.released, []);
}

/// The phone hears `east` better all the time, but that one is full. `north` is too far away for a
/// second gNB, so the phone has to lose it soon after an operator added it.
#[test]
fn a_full_better_gnb_does_not_keep_a_weak_second_one() {
    let mut simulation = simulation_of(
        "format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"]}
radio: {environment: urban_macro, lowest_level: -140}
gnbs:
  west: {id: 000001/24, tracking_area: \"000001\", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: \"000001\", position: {x: 600, y: 0}, limits: {cell: {phones: 1}}}
  north: {id: 000003/24, tracking_area: \"000001\", position: {x: -300, y: 1500}, channel: 640000}
phones:
  blocker: {supi: imsi-999700000002001, gnb: east, open_session_after: 1s}
  cam: {supi: imsi-999700000001001, gnbs: [west, east, north], two_gnbs: true, position: {x: 50, y: 20}, open_session_after: 1s}
timeline:
  first: {at: 500ms, who: blocker, do: register}
  start: {at: 1s, who: cam, do: register}
  go: {at: 5s, who: cam, do: move, to: {x: 400, y: 20}, speed: 30m/s}
  add: {at: 30s, who: cam, do: add_second_gnb, to: north}
capture: {interfaces: []}
stop: {at: 40s}
",
    );
    let [west, north, cam] = ["west", "north", "cam"].map(|name| node(&simulation, name));
    let mut log = Log::default();
    let end = Time::ZERO.after(Duration::from_secs(39));
    simulation.sim.run_until(end, &mut log);
    assert!(log.added.contains(&(cam, north)), "{:?}", log.added);
    assert!(log.released.contains(&(cam, north)), "{:?}", log.released);
    let all = phones(&simulation);
    let (_, phone) = all.iter().find(|(id, _)| *id == cam).expect("a phone");
    assert_eq!((phone.gnb(), phone.second_gnb()), (west, None));
}

/// The phone may not register where `east` is, but a step has it use that gNB. Then it goes away.
#[test]
fn a_weak_second_gnb_goes_also_where_the_phone_was_refused() {
    let mut simulation = simulation_of(
        "format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"], nssf: {}}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: \"000001\", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: \"000002\", position: {x: 600, y: 0}, channel: 650000}
phones:
  cam: {supi: imsi-999700000001001, gnbs: [west, east], two_gnbs: true, position: {x: 590, y: 20}, open_session_after: 1s}
timeline:
  gone: {at: 0s, who: nssf, do: withdraw_slice, slice: \"1\", tracking_areas: [\"000002\"]}
  start: {at: 1s, who: cam, do: register}
  go: {at: 5s, who: cam, do: move, to: {x: 100, y: 20}, speed: 100m/s}
  add: {at: 25s, who: cam, do: add_second_gnb, to: east}
  far: {at: 30s, who: cam, do: move, to: {x: -3000, y: 20}, speed: 100m/s}
capture: {interfaces: []}
stop: {at: 50s}
",
    );
    let pair = ["cam", "east"].map(|name| node(&simulation, name));
    let mut log = Log::default();
    let end = Time::ZERO.after(Duration::from_secs(29));
    simulation.sim.run_until(end, &mut log);
    assert_eq!((log.added, log.released), (vec![pair.into()], vec![]));
    let mut log = Log::default();
    let end = Time::ZERO.after(Duration::from_secs(49));
    simulation.sim.run_until(end, &mut log);
    assert_eq!((log.added, log.released), (vec![], vec![pair.into()]));
}

/// How many bursts of its host a phone got.
#[derive(Default)]
struct Arrived(u64);

impl Observer<AnyNode> for Arrived {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Phone(ue::Event::TrafficReceived { amount, .. })) =
            event.kind
        {
            self.0 += amount.packets;
        }
    }
}

/// A cell serves a phone by how well the phone hears that cell, whether it is that of its first or its
/// second gNB (ADR 22).
#[test]
fn the_signal_of_each_gnb_counts_in_its_own_cell() {
    let arrived = |gnbs: &str, steps: &str| {
        let yaml = format!(
            "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"]}}
radio: {{environment: urban_macro, lowest_level: -140, second_gnb: {{automatic: false}}, handover: {{offset: 15, hysteresis: 15}}}}
gnbs:
  west: {{id: 000001/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}}}
  east: {{id: 000002/24, tracking_area: \"000001\", position: {{x: 3000, y: 0}}, channel: 650000, limits: {{cell: {{downlink: 20Mbps}}}}}}
phones:
  cam:
    supi: imsi-999700000001001
    {gnbs}
    position: {{x: 100, y: 20}}
    open_session_after: 1s
    traffic: {{video: {{every: 10ms, downlink: {{packets: 10, octets: 1000}}}}}}
timeline:
  start: {{at: 1s, who: cam, do: register}}
{steps}
capture: {{interfaces: []}}
stop: {{at: 20s}}
"
        );
        let mut simulation = simulation_of(&yaml);
        let run = |simulation: &mut Simulation, seconds| {
            let mut arrived = Arrived::default();
            let end = Time::ZERO.after(Duration::from_secs(seconds));
            simulation.sim.run_until(end, &mut arrived);
            arrived.0
        };
        run(&mut simulation, 8);
        run(&mut simulation, 18)
    };
    let add = "  add: {at: 4s, who: cam, do: add_second_gnb, to: east}";
    let both = "gnbs: [west, east]\n    two_gnbs: true";
    let [first, second] = [("gnbs: [east]", ""), (both, add)].map(|(gnbs, add)| arrived(gnbs, add));
    assert!((100..1000).contains(&first), "{first}");
    assert!(first.abs_diff(second) < 20, "{first} and {second}");
    // Only the cell in the east has a limit.
    assert_eq!(arrived(both, ""), 10_000);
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
    let pairs: usize = (0..12).map(|seed| run(&yaml, seed, &mut found)).sum();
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
                    hears: true,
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

/// A phone is handed over through the core while the core has its packets sent to its other gNB, or the other
/// way around. It gets there, and its packets follow it for good.
#[test]
fn packets_follow_a_phone_that_goes_while_they_change_sides() {
    let yaml = slow_network();
    let names = simulation(&yaml).names;
    let node = |name: &str| {
        let mut names = names.iter();
        *names.find(|(_, it)| *it == name).expect("a node").0
    };
    let [phone, west, middle, east] = ["bus-1", "west", "middle", "east"].map(node);
    let mut found = Seen::default();
    let add = Command::AddSecond {
        phone,
        gnb: east,
        sessions: vec![],
        hears: true,
    };
    let release = Command::ReleaseSecond { phone };
    let go = Command::HandOver {
        phone,
        to: middle,
        hears: true,
    };
    let mut run = |commands: [(u64, &Command); 3]| {
        let mut simulation = simulation(&yaml);
        wait(&mut simulation, 5000, &mut found);
        assert_eq!(
            ping(&mut simulation, &BTreeSet::from([phone]), 100),
            BTreeSet::from([west])
        );
        for (millis, command) in commands {
            let message = gnb::Message::Command(command.clone()).into();
            simulation.sim.send(west, west, message, &mut found);
            wait(&mut simulation, millis, &mut found);
        }
        wait(&mut simulation, 100, &mut found);
        let phone = BTreeSet::from([phone]);
        for pause in [0, 7000, 13_000] {
            wait(&mut simulation, pause, &mut found);
            let gnbs = ping(&mut simulation, &phone, 100);
            assert_eq!(gnbs, BTreeSet::from([middle]), "{commands:?}");
        }
    };
    for millis in 0..30 {
        run([(100, &add), (millis, &go), (0, &release)]);
        run([(100, &add), (millis, &release), (0, &go)]);
        run([(100, &release), (millis, &add), (0, &go)]);
    }
}

/// The core has sent the packets elsewhere, or has never heard that it should, and the gNB cannot know which. The
/// phone uses the second gNB until the end, or only for a short time.
#[test]
fn packets_follow_after_lost_answers() {
    // After the fourth one, the AMF ends the session, because its SMF is silent.
    let ways = [
        ("{interface: sbi, from: smf, to: amf}", 3),
        ("{interface: n2, from: amf, to: west}", 4),
        ("{interface: n2, from: west, to: amf}", 4),
    ];
    for (way, most) in ways {
        for count in 1..=most {
            let loss = format!("  loss: {{at: 6s, who: {way}, do: drop, count: {count}}}\n");
            for release_after in [None, Some(100), Some(5000), Some(29_000), Some(45_000)] {
                packets_follow_after(&loss, 6500, release_after);
            }
        }
    }
}

/// The core answers about the second gNB when the phone has left it already, and does not hear of that.
#[test]
fn packets_follow_if_only_the_way_back_is_lost() {
    let loss =
        "  loss: {at: 6610ms, who: {interface: n2, from: west, to: amf}, do: drop, count: 1}\n";
    let yaml = with_delays([7, 60, 5, 5]);
    for second in [None, Some("middle")] {
        packets_follow(&yaml, loss, [(6500, Some("east")), (6600, second)], 10);
    }
}

/// Also if messages come twice.
#[test]
fn packets_follow_after_late_copies() {
    let who = "{interface: n2}";
    let copies = format!("  copies: {{at: 6s, who: {who}, do: duplicate, for: 5s, by: 50ms}}\n");
    for release_after in (0..200).step_by(10) {
        packets_follow_after(&copies, 6500, Some(release_after));
    }
}

/// The phone gets several tunnels while the gNB waits for the core, and the packets come in the first one or
/// through the first of the second gNBs.
#[test]
fn packets_follow_through_several_gnbs() {
    let ways = ["from: amf, to: west", "from: west, to: amf"];
    let yaml = connected();
    let [east, middle] = [Some("east"), Some("middle")];
    for way in ways {
        for start in [6000, 8400] {
            let loss = format!(
                "  loss: {{at: {start}ms, who: {{interface: n2, {way}}}, do: drop, count: 1}}\n"
            );
            for seconds in [
                [east, middle, None, None],
                [east, middle, east, None],
                [east, middle, east, middle],
                [east, None, east, None],
                [east, None, middle, east],
            ] {
                let steps = [6500, 8500, 10_500, 24_500].into_iter().zip(seconds);
                packets_follow(&yaml, &loss, steps, 250);
            }
        }
    }
}

/// They can still be on the way in the old tunnel when the core answers.
#[test]
fn packets_follow_on_a_long_way() {
    let loss = "  loss: {at: 6s, who: {interface: n2, from: west, to: amf}, do: drop, count: 1}\n";
    let yaml = slow_network().replace(
        "{interface: n3}, do: delay, by: 7ms",
        "{interface: n3}, do: delay, by: 50ms",
    );
    assert_ne!(yaml, slow_network());
    packets_follow(&yaml, loss, [(6500, Some("east")), (6600, None)], 10);
}

fn packets_follow_after(fault: &str, start: u64, release_after: Option<u64>) {
    let release = release_after.map(|millis| (start + millis, None));
    let steps = [(start, Some("east"))].into_iter().chain(release);
    packets_follow(&slow_network(), fault, steps, 250);
}

/// The phone gets these second gNBs or none at these times, and pings all the time.
fn packets_follow(
    yaml: &str,
    fault: &str,
    steps: impl IntoIterator<Item = (u64, Option<&'static str>)>,
    gap: u64,
) {
    let end = if gap < 100 { 45_000 } else { 160_000 };
    packets_follow_until(end, yaml, fault, steps, gap);
}

fn packets_follow_until(
    end: u64,
    yaml: &str,
    fault: &str,
    steps: impl IntoIterator<Item = (u64, Option<&'static str>)>,
    gap: u64,
) {
    let yaml = yaml.replace("timeline:\n", &format!("timeline:\n{fault}"));
    let mut simulation = simulation(&yaml);
    let [phone, west] = ["bus-1", "west"].map(|name| node(&simulation, name));
    let mut all = PingCount::default();
    let mut case = fault.to_owned();
    for (time, second) in steps {
        case = format!("{case} {time} {second:?}");
        ping_until(&mut simulation, phone, time, gap, &mut all);
        let command = match second {
            Some(second) => Command::AddSecond {
                phone,
                gnb: node(&simulation, second),
                sessions: vec![],
                hears: true,
            },
            None => Command::ReleaseSecond { phone },
        };
        let message = gnb::Message::Command(command).into();
        simulation.sim.send(west, west, message, &mut all);
    }
    ping_until(&mut simulation, phone, end, gap, &mut all);
    all.are_complete(&mut simulation, &case);
}

/// No packet is lost when a phone goes to a gNB that it uses already, or to another one.
#[test]
fn a_phone_goes_to_its_second_gnb() {
    for to in ["east", "middle"] {
        for pause in (0..40).chain([100, 1000]) {
            let mut simulation = simulation(&slow_network());
            let [phone, west, east, to] =
                ["bus-1", "west", "east", to].map(|name| node(&simulation, name));
            let add = Command::AddSecond {
                phone,
                gnb: east,
                sessions: vec![],
                hears: true,
            };
            let go = Command::HandOver {
                phone,
                to,
                hears: true,
            };
            let mut all = PingCount::default();
            wait(&mut simulation, 5000, &mut Seen::default());
            for (command, until) in [(add, 5000 + pause), (go, 8000)] {
                let message = gnb::Message::Command(command).into();
                simulation.sim.send(west, west, message, &mut all);
                ping_until(&mut simulation, phone, until, 1, &mut all);
            }
            all.are_complete(&mut simulation, &format!("{pause}"));
        }
    }
}

/// Nor when it changes its second gNB and leaves the new one at any moment of that, or goes back to the one before.
#[test]
fn a_phone_leaves_its_second_gnbs_quickly() {
    let yaml = connected();
    for last in [None, Some("east")] {
        for pause in 0..40 {
            let steps = [
                (5000, Some("east")),
                (6000, Some("middle")),
                (6000 + pause, last),
            ];
            packets_follow_until(8000, &yaml, "", steps, 1);
        }
    }
}

/// Nor does a phone have to wait. The core is slower than the gNBs, so a session has left a second gNB before the core
/// could send its packets there, and no end marker of the UPF comes there.
#[test]
fn a_phone_does_not_wait_for_a_gnb_that_the_upf_never_used() {
    for (delays, gaps) in [([1, 1, 1, 30], [1, 15, 40]), ([7, 3, 5, 5], [8, 10, 12])] {
        let yaml = with_delays(delays);
        for (pause, second) in gaps
            .into_iter()
            .flat_map(|gap| [Some("middle"), None].map(|second| (gap, second)))
        {
            for last in (1..58).step_by(3) {
                let mut simulation = simulation(&yaml);
                let [phone, east, middle] =
                    ["bus-1", "east", "middle"].map(|name| node(&simulation, name));
                let add = |gnb| Command::AddSecond {
                    phone,
                    gnb,
                    sessions: vec![],
                    hears: true,
                };
                let release = Command::ReleaseSecond { phone };
                let mut steps = vec![(5000, add(east))];
                if second.is_some() {
                    steps.push((5000 + pause, add(middle)));
                    steps.push((5000 + pause + last, release));
                } else {
                    steps.push((5000 + pause, release.clone()));
                    steps.push((5000 + 2 * pause, add(east)));
                    steps.push((5000 + 2 * pause + last, release));
                }
                let case = format!("{delays:?} {pause} {second:?} {last}");
                nobody_waits(&mut simulation, steps, &case);
            }
        }
    }
}

/// A session comes back and goes on to the next gNB while the core is still busy with another one.
#[test]
fn a_session_changes_its_gnb_while_the_core_is_busy_with_another() {
    for (delays, times) in [
        ([7, 3, 5, 20], [20, 42, 57, 74]),
        ([1, 1, 1, 30], [5, 25, 35, 60]),
        ([1, 15, 1, 1], [20, 42, 57, 74]),
    ] {
        let yaml = with_delays(delays);
        for shift in 0..20 {
            let mut simulation = simulation(&yaml);
            let [phone, east, middle] =
                ["bus-1", "east", "middle"].map(|name| node(&simulation, name));
            let [first, second] = [1, 2].map(|it| PduSessionId::new(it).expect("a valid number"));
            let add = |gnb, session| Command::AddSecond {
                phone,
                gnb,
                sessions: vec![session],
                hears: true,
            };
            let give = Command::MoveSessions {
                phone,
                to_second: vec![first],
                to_first: vec![],
            };
            let release = Command::ReleaseSecond { phone };
            let [give_at, back_at, next_at, end_at] = times.map(|it| 5500 + it);
            let steps = vec![
                (5500, add(middle, second)),
                (give_at, give),
                (back_at + shift, release.clone()),
                (next_at + shift, add(east, first)),
                (end_at + shift, release),
            ];
            open_second_session(&mut simulation, phone);
            nobody_waits(&mut simulation, steps, &format!("{delays:?} {shift}"));
        }
    }
}

/// The west gets these commands at these times, and every ping is answered soon.
fn nobody_waits(simulation: &mut Simulation, steps: Vec<(u64, Command)>, case: &str) {
    let steps = steps
        .into_iter()
        .map(|(time, command)| (time, "west", command));
    nobody_waits_after(simulation, steps.collect(), case);
}

/// The same with the gNB that gets each command.
fn nobody_waits_after(simulation: &mut Simulation, steps: Vec<(u64, &str, Command)>, case: &str) {
    let phone = node(simulation, "bus-1");
    let mut all = PingCount::default();
    for (time, gnb, command) in steps {
        ping_until(simulation, phone, time, 1, &mut all);
        let gnb = node(simulation, gnb);
        let message = gnb::Message::Command(command).into();
        simulation.sim.send(gnb, gnb, message, &mut all);
    }
    ping_until(simulation, phone, 6200, 1, &mut all);
    let slowest = all.are_complete(simulation, case);
    assert!(slowest < Duration::from_millis(300), "{case} {slowest:?}");
}

/// The second gNB gives a session back, and stops before the first one has answered.
#[test]
fn a_phone_does_not_wait_if_its_second_gnb_stops_while_it_gives_a_session_back() {
    let delays = [
        [7, 3, 5, 5],
        [7, 3, 12, 5],
        [20, 3, 5, 5],
        [1, 15, 1, 1],
        [1, 1, 1, 30],
    ];
    for (delays, has_two) in delays.into_iter().flat_map(|it| [(it, false), (it, true)]) {
        let yaml = with_delays(delays);
        for pause in (0..=44).step_by(4) {
            let mut simulation = simulation(&yaml);
            let phone = node(&simulation, "bus-1");
            let gnb = node(&simulation, "east");
            if has_two {
                open_second_session(&mut simulation, phone);
            }
            let sessions = vec![];
            let add = Command::AddSecond {
                phone,
                gnb,
                sessions,
                hears: true,
            };
            let back = Command::MoveSessions {
                phone,
                to_second: vec![],
                to_first: vec![PduSessionId::new(1).unwrap()],
            };
            let steps = vec![
                (5100, "west", add),
                (5600, "east", back),
                (5600 + pause, "east", Command::ReleaseSecond { phone }),
            ];
            let case = format!("{delays:?} {has_two} {pause}");
            nobody_waits_after(&mut simulation, steps, &case);
        }
    }
}

fn open_second_session(simulation: &mut Simulation, phone: NodeId) {
    let mut all = PingCount::default();
    simulation
        .sim
        .run_until(Time::from_nanos(4_900_000_000), &mut all);
    let open = ue::Command::OpenSession {
        session: PduSessionId::new(2).expect("a valid number"),
        session_type: SessionType::Ipv4,
        dnn: None,
    };
    simulation.sim.send(phone, phone, open.into(), &mut all);
}

/// All gNBs are connected, and everything on N3, N2, Xn and N4 takes this many milliseconds.
fn with_delays(delays: [u64; 4]) -> String {
    let mut yaml = connected();
    for (name, by) in ["n3", "n2", "xn", "n4"].into_iter().zip(delays) {
        let delay = format!("{{interface: {name}}}, do: delay, by: ");
        let (before, after) = yaml.split_once(&delay).expect("a delay");
        let (_, after) = after.split_once("ms").expect("a time");
        yaml = format!("{before}{delay}{by}ms{after}");
    }
    yaml
}

/// The slow network, but all gNBs are connected to each other.
fn connected() -> String {
    let yaml = slow_network().replace("    xn: [east]\n", "");
    assert_ne!(yaml, slow_network());
    yaml
}

fn node(simulation: &Simulation, name: &str) -> NodeId {
    let mut names = simulation.names.iter();
    *names.find(|(_, it)| *it == name).expect("a node").0
}

/// How many pings a phone sent, how many answers it got, and how long the slowest took.
#[derive(Default)]
struct PingCount {
    phone: Option<NodeId>,
    sent: u32,
    answered: u32,
    slowest: Duration,
}

impl Observer<AnyNode> for PingCount {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Phone(ue::Event::PingAnswered { after, .. })) = event.kind
            && self.phone == Some(event.node)
        {
            self.answered += 1;
            self.slowest = self.slowest.max(*after);
        }
    }
}

impl PingCount {
    /// Returns how long the slowest answer took.
    fn are_complete(mut self, simulation: &mut Simulation, case: &str) -> Duration {
        let end = simulation.sim.now().after(Duration::from_secs(5));
        simulation.sim.run_until(end, &mut self);
        assert!(self.sent > 500, "{case}");
        assert_eq!(self.answered, self.sent, "{case}");
        self.slowest
    }
}

/// The phone pings a host all the time until then. It has a session after five seconds.
fn ping_until(simulation: &mut Simulation, phone: NodeId, end: u64, gap: u64, all: &mut PingCount) {
    all.phone = Some(phone);
    while simulation.sim.now() < Time::from_nanos(end * 1_000_000) {
        if simulation.sim.now() >= Time::from_nanos(5_000_000_000) {
            let ping = ue::Command::Ping {
                session: PduSessionId::new(1).expect("a valid number"),
                to: Ipv4Addr::new(198, 51, 100, 1),
            };
            simulation.sim.send(phone, phone, ping.into(), all);
            all.sent += 1;
        }
        let next = simulation.sim.now().after(Duration::from_millis(gap));
        simulation.sim.run_until(next, all);
    }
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
            hears: true,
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
