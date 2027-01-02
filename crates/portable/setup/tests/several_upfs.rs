//! Networks with several UPFs and servers, through the whole core, against
//! `scenarios/several-upfs.yaml`.

use std::net::Ipv4Addr;

use rusty_core_codec::{nas::sm::PduAddress, sbi::nsmf};
use rusty_core_data_network as data_network;
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_smf::{self as smf, NoUpf, UpfReason};
use rusty_core_types::{
    Supi,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_ue as ue;

const EXAMPLE: &str = include_str!("../../../../scenarios/several-upfs.yaml");

/// The example without the fault, and with these changes.
fn edited(changes: &[(&str, &str)]) -> String {
    let mut yaml = EXAMPLE.to_owned();
    let fault = yaml.lines().find(|line| line.starts_with("  cut-off:"));
    let fault = fault.expect("a fault").to_owned();
    for (from, to) in [(fault.as_str(), "")].iter().chain(changes) {
        assert!(yaml.contains(from), "the example does not contain {from:?}");
        yaml = yaml.replace(from, to);
    }
    yaml
}

/// What happened, with names instead of nodes.
#[derive(Default)]
struct Run {
    /// Between whom tunnel packets, IP packets and messages of N4 went, from the sender to the
    /// receiver.
    n3: BTreeSet<(String, String)>,
    n6: BTreeSet<(String, String)>,
    n4: BTreeSet<(String, String)>,
    /// The addresses that phones got, in order.
    addresses: BTreeMap<String, Vec<Ipv4Addr>>,
    /// The hosts that answered pings of phones, in order.
    answers: Vec<(String, Ipv4Addr)>,
    /// The phones that have an open session in the end.
    open: BTreeSet<String>,
    /// Whether the AMF told the SMF each time at which gNB a phone is.
    names_gnbs: BTreeSet<bool>,
    /// The hosts that got packets for others.
    dropped: BTreeSet<String>,
    /// The UPFs that the SMF chose and why, or why there was none, in order.
    choices: Vec<Result<(String, UpfReason), NoUpf>>,
    /// For which phone each choice was.
    chosen_for: Vec<Supi>,
}

struct Watch<'a>(&'a BTreeMap<NodeId, String>, Run);

impl Observer<AnyNode> for Watch<'_> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let Self(names, run) = self;
        let node = names[&event.node].clone();
        match event.kind {
            EventKind::Sent { to, message, .. } => {
                let between = (node, names[&to].clone());
                match message.without_keys() {
                    Message::N3(_) => run.n3.insert(between),
                    Message::N4(_) => run.n4.insert(between),
                    Message::N6(_) => run.n6.insert(between),
                    Message::Nsmf(message) => match *message {
                        nsmf::Message::CreateSmContext(request) => {
                            run.names_gnbs.insert(request.operation.gnb.is_some())
                        }
                        _ => false,
                    },
                    _ => false,
                };
            }
            EventKind::Reported(Event::DataNetwork(data_network::Event::Dropped)) => {
                run.dropped.insert(node);
            }
            EventKind::Reported(Event::Smf(smf::Event::UpfChosen {
                supi, upf, reason, ..
            })) => {
                run.chosen_for.push(*supi);
                run.choices.push(Ok((names[upf].clone(), *reason)));
            }
            EventKind::Reported(Event::Smf(smf::Event::NoUpf { supi, reason, .. })) => {
                run.chosen_for.push(*supi);
                run.choices.push(Err(*reason));
            }
            EventKind::Reported(Event::Phone(report)) => match report {
                ue::Event::SessionOpened { address, .. } => {
                    let Some(PduAddress::V4(address)) = address else {
                        panic!("{node}: {address:?}")
                    };
                    run.addresses.entry(node).or_default().push(*address);
                }
                ue::Event::PingAnswered { by, .. } => run.answers.push((node, *by)),
                _ => {}
            },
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
    for (id, node) in sim.nodes() {
        if let AnyNode::Phone(phone) = node
            && phone.data_sessions().next().is_some()
        {
            run.open.insert(simulation.names[&id].clone());
        }
    }
    run
}

fn both_ways(pairs: &[(&str, &str)]) -> BTreeSet<(String, String)> {
    let there = pairs.iter().map(|(a, b)| (a.to_string(), b.to_string()));
    let back = pairs.iter().map(|(a, b)| (b.to_string(), a.to_string()));
    there.chain(back).collect()
}

const INTERNET: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
const CACHE: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 2);

#[test]
fn phones_use_the_upf_of_their_gnb() {
    let run = run(&edited(&[]));
    assert_eq!(run.n3, both_ways(&[("west", "edge"), ("east", "central")]));
    let expected = both_ways(&[
        ("edge", "cache"),
        ("edge", "internet"),
        ("central", "internet"),
    ]);
    assert_eq!(run.n6, expected);
    assert_eq!(run.n4, both_ways(&[("smf", "edge"), ("smf", "central")]));
    assert_eq!(run.open.len(), 15);

    // Each UPF has addresses of its own, so that answers find the way back.
    let mut different = BTreeSet::new();
    for (phone, addresses) in &run.addresses {
        let [address] = addresses[..] else {
            panic!("{phone}: {addresses:?}")
        };
        let number: u32 = phone.rsplit('-').next().unwrap().parse().unwrap();
        let is_west = phone.starts_with("viewers") || number % 2 == 1;
        let second = if is_west { 8 } else { 0 };
        assert_eq!(address.octets()[..2], [10, second], "{phone}: {address}");
        assert!(different.insert(address));
    }

    let answers = |phone: &str| {
        let own = run.answers.iter().filter(|(name, _)| name == phone);
        own.map(|(_, from)| *from).collect::<BTreeSet<_>>()
    };
    assert_eq!(answers("sensors-1"), [INTERNET, CACHE].into());
    assert_eq!(answers("sensors-2"), [INTERNET].into());
}

/// Its packets reach the server, whose answers find no phone. So no other UPF gets them either.
#[test]
fn a_restart_only_affects_the_phones_of_one_upf() {
    let steps = "timeline:
  crash: {at: 8s, who: edge, do: restart}
  after-1: {at: 10s, who: sensors-3, do: ping}
  after-2: {at: 10s, who: sensors-4, do: ping}";
    let run = run(&edited(&[("timeline:", steps)]));
    let answered = |phone: &str| run.answers.iter().any(|(name, _)| name == phone);
    assert!(!answered("sensors-3"));
    assert!(answered("sensors-4"));
}

/// The SMF learns of the restart when the phone comes back for the first time. Until it has
/// associated with the UPF anew, the other one takes the session.
#[test]
fn a_upf_that_restarted_takes_new_sessions() {
    let steps = "timeline:
  crash: {at: 8s, who: edge, do: restart}
  notice: {at: 10s, who: sensors-3, do: register}
  again: {at: 20s, who: sensors-3, do: register}
  after: {at: 23s, who: sensors-3, do: ping, server: cache}";
    let run = run(&edited(&[("timeline:", steps)]));
    let at_edge = |address: &Ipv4Addr| address.octets()[1] == 8;
    let addresses = run.addresses["sensors-3"].iter();
    assert_eq!(
        addresses.map(at_edge).collect::<Vec<_>>(),
        [true, false, true]
    );
    assert!(run.answers.contains(&("sensors-3".to_owned(), CACHE)));
}

/// Its first session shows that the UPF restarted, and does not wait for it.
#[test]
fn a_new_phone_gets_the_other_upf_at_once_after_a_restart() {
    let steps = "timeline:
  crash: {at: 8s, who: edge, do: restart}
  join: {at: 10s, who: newcomer, do: register}
  connect: {at: 11s, who: newcomer, do: open_session}
  after: {at: 12s, who: newcomer, do: ping}";
    let phones = "phones:
  newcomer: {supi: imsi-999700000009999, gnb: west}";
    let run = run(&edited(&[("timeline:", steps), ("phones: {}", phones)]));
    let addresses = &run.addresses["newcomer"];
    assert_eq!(
        addresses
            .iter()
            .map(|it| it.octets()[1])
            .collect::<Vec<_>>(),
        [0]
    );
    assert!(run.answers.contains(&("newcomer".to_owned(), INTERNET)));
}

/// The SMF learns from the session that a UPF restarted, and then that the other one did too or is
/// silent.
#[test]
fn a_new_phone_is_served_if_one_of_several_upfs_comes_back() {
    let both = "  crash: {at: 10s, who: [central, edge], do: restart}";
    let one = "  silent: {at: 5s, who: {interface: n4, to: central}, do: drop}
  crash: {at: 10s, who: edge, do: restart}";
    for faults in [both, one] {
        let steps = format!(
            "timeline:
{faults}
  join: {{at: 11s, who: newcomer, do: register}}
  connect: {{at: 11500ms, who: newcomer, do: open_session}}
  after: {{at: 26s, who: newcomer, do: ping}}"
        );
        let phones = "phones:
  newcomer: {supi: imsi-999700000009999, gnb: west}";
        let run = run(&edited(&[("timeline:", &steps), ("phones: {}", phones)]));
        // At the first attempt, which the phone repeats only 16 seconds later.
        assert!(
            run.answers.contains(&("newcomer".to_owned(), INTERNET)),
            "{faults}"
        );
        // The events say each choice for it, and nothing while it waits.
        let newcomer: Supi = "imsi-999700000009999".parse().expect("a valid identity");
        let choices = run.choices.iter().zip(&run.chosen_for);
        let own = choices.filter(|(_, supi)| **supi == newcomer);
        let own: Vec<_> = own.map(|(choice, _)| choice).collect();
        assert!(
            !own.is_empty() && own.iter().all(|choice| choice.is_ok()),
            "{own:?}"
        );
    }
}

/// The one that reaches fewer gNBs is nearer.
#[test]
fn the_nearest_upf_is_taken() {
    let run = run(&edited(&[(
        "    central:\n",
        "    all: {}\n    central:\n      gnbs: [east]\n",
    )]));
    assert_eq!(run.n3, both_ways(&[("west", "edge"), ("east", "central")]));
}

/// Otherwise the events of every run would change.
#[test]
fn the_smf_only_learns_the_gnb_if_it_needs_it() {
    assert_eq!(run(EXAMPLE).names_gnbs, [true].into());
    let usual = include_str!("../../../../scenarios/one-ping.yaml");
    assert_eq!(run(usual).names_gnbs, [false].into());
}

/// The SMF never gets an answer from the one nearby.
#[test]
fn a_upf_that_does_not_work_is_not_taken() {
    let steps = "timeline:
  broken: {at: 0s, who: {interface: n4, to: edge}, do: drop}";
    let run = run(&edited(&[("timeline:", steps)]));
    assert_eq!(
        run.n3,
        both_ways(&[("west", "central"), ("east", "central")])
    );
    assert_eq!(run.open.len(), 15);
}

/// The core does not know that these phones want the server that only the other UPF reaches.
#[test]
fn a_packet_for_a_server_out_of_reach_goes_nowhere() {
    let run = run(&edited(&[
        ("servers: [cache, internet]", "servers: [internet]"),
        (
            "  servers:\n    cache:",
            "    all: {}\n  servers:\n    cache:",
        ),
    ]));
    assert!(run.n6.contains(&("edge".to_owned(), "internet".to_owned())));
    assert!(!run.n6.iter().any(|(_, to)| to == "cache"));
    assert_eq!(run.dropped, BTreeSet::new());
}

/// It is only connected to the others, for later.
#[test]
fn a_upf_without_servers_gets_no_sessions() {
    let run = run(&edited(&[(
        "    central:\n",
        "    between:\n      gnbs: [east]\n      servers: []\n      upfs: [edge]\n    central:\n",
    )]));
    assert_eq!(run.n3, both_ways(&[("west", "edge"), ("east", "central")]));
    assert!(run.n4.contains(&("between".to_owned(), "smf".to_owned())));
}

/// Phones cannot take a session along to a gNB that its UPF does not reach. Those with a connection
/// stay where they are.
#[test]
fn a_moving_phone_does_not_leave_the_gnbs_of_its_upf() {
    let example = include_str!("../../../../scenarios/moving-phones.yaml");
    let upfs = "slices: [\"1\"]
  upfs:
    central: {gnbs: [middle, east]}
    edge: {gnbs: [west, middle]}";
    let pings = "timeline:
  first: {at: 5s, who: bus, do: ping}
  later: {at: 95s, who: bus, do: ping}";
    let yaml = example
        .replace("slices: [\"1\"]", upfs)
        .replace("timeline:", pings)
        // Or the bus would lose its connection on the way.
        .replace(
            "environment: urban_macro",
            "environment: urban_macro\n  lowest_level: -140",
        )
        .replace("at: 30s", "at: 100s");
    // The bus is in the east then, without a UPF in the middle of its way.
    let without_middle = yaml.replace("edge: {gnbs: [west, middle]}", "edge: {gnbs: [west]}");
    for (yaml, last) in [(&yaml, "middle"), (&without_middle, "west")] {
        let run = run(yaml);
        assert_eq!(run.open.len(), 25);
        let of_bus = run
            .answers
            .iter()
            .filter(|(phone, _)| phone.starts_with("bus"));
        assert_eq!(of_bus.count(), 10);
        assert!(run.n3.contains(&(last.to_owned(), "edge".to_owned())));
        assert!(!run.n3.contains(&("east".to_owned(), "edge".to_owned())));
    }
}

/// How often each choice was made.
fn counted(run: &Run) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for choice in &run.choices {
        *counts.entry(format!("{choice:?}")).or_default() += 1;
    }
    counts
}

fn counts<const N: usize>(counts: [(&str, usize); N]) -> BTreeMap<String, usize> {
    let counts = counts.map(|(choice, count)| (choice.to_owned(), count));
    counts.into()
}

#[test]
fn the_dataset_says_why_a_upf_was_chosen() {
    let expected = counts([
        (r#"Ok(("edge", Nearest))"#, 10),
        (r#"Ok(("central", Nearest))"#, 5),
    ]);
    assert_eq!(counted(&run(&edited(&[]))), expected);
}

/// Nothing was chosen, and older datasets keep their bytes.
#[test]
fn one_upf_is_not_a_choice() {
    let run = run(include_str!("../../../../scenarios/one-ping.yaml"));
    assert_eq!(run.open.len(), 1);
    assert_eq!(run.choices, []);
}

/// Five viewers and five sensors are in the west, and five sensors in the east.
#[test]
fn upfs_share_sessions_by_weight() {
    let run = run(&edited(&[
        ("  upfs:\n", "  upf_choice: weighted\n  upfs:\n"),
        ("      gnbs: [west]\n", "      weight: 4\n"),
    ]));
    let expected = counts([
        (r#"Ok(("edge", FewestSessions))"#, 12),
        (r#"Ok(("central", FewestSessions))"#, 3),
    ]);
    assert_eq!(counted(&run), expected);
}

/// The UPF at the edge is nearer to the phones in the west, but gets only some of them.
#[test]
fn a_scenario_can_turn_off_the_preference_for_the_nearest_upf() {
    let run = run(&edited(&[(
        "  upfs:\n",
        "  upf_choice: weighted\n  upfs:\n",
    )]));
    let expected = counts([
        // Phones in the east also get it, by way of `central`.
        (r#"Ok(("edge", FewestSessions))"#, 7),
        (r#"Ok(("central", FewestSessions))"#, 8),
    ]);
    assert_eq!(counted(&run), expected);
}

/// Only the pairs of a slice and a UPF that serves it count for how many addresses each has. Here
/// they are nine, and with as many addresses as nine can have, the last range begins at 10.64.0.1.
#[test]
fn slices_that_a_upf_does_not_serve_take_no_addresses() {
    let others = (1..8).map(|number| format!("    other-{number}: {{slices: [\"1\"]}}\n"));
    let others: String = others.collect();
    let run = run(&edited(&[
        (r#"slices: ["1"]"#, r#"slices: ["1", "2"]"#),
        (
            "    central:\n",
            &format!("{others}    central:\n      slices: [\"1\"]\n"),
        ),
        (
            "      gnbs: [west]\n",
            "      gnbs: [west]\n      slices: [\"2\"]\n",
        ),
        (
            "    first_supi: imsi-999700000000001\n",
            "    first_supi: imsi-999700000000001\n    slice: \"2\"\n",
        ),
        (", server: cache}", "}"),
    ]));
    assert_eq!(run.addresses["viewers-1"], [Ipv4Addr::new(10, 64, 0, 1)]);
}

#[test]
fn a_session_gets_a_upf_of_its_slice() {
    let run = run(&edited(&[
        (r#"slices: ["1"]"#, r#"slices: ["1", "2"]"#),
        (
            "      gnbs: [west]\n",
            "      gnbs: [west]\n      slices: [\"2\"]\n",
        ),
        (
            "    first_supi: imsi-999700000000001\n",
            "    first_supi: imsi-999700000000001\n    slice: \"2\"\n",
        ),
        (", server: cache}", "}"),
    ]));
    let expected = counts([
        (r#"Ok(("edge", Nearest))"#, 5),
        (r#"Ok(("central", OnlyOneInReach))"#, 10),
    ]);
    assert_eq!(counted(&run), expected);
    let mut addresses = BTreeSet::new();
    assert!(
        run.addresses
            .values()
            .flatten()
            .all(|it| addresses.insert(*it))
    );
}

/// More UPFs than there are ranges of the usual size below the addresses of gNBs.
#[test]
fn many_upfs_share_the_addresses() {
    let names = (0..17).map(|number| format!("    u{number}: {{servers: [internet]}}\n"));
    let upfs = "  upf_choice: weighted\n  upfs:\n    edge: {servers: [cache]}\n".to_owned()
        + &names.collect::<String>();
    let start = EXAMPLE.find("  upfs:\n").expect("UPFs");
    let end = EXAMPLE.find("  servers:\n").expect("servers");
    let yaml = edited(&[
        (&EXAMPLE[start..end], &upfs),
        ("count: 10", "count: 30"),
        (", server: cache}", "}"),
        ("    server: cache\n", ""),
    ]);
    let run = run(&yaml);
    assert_eq!(run.open.len(), 35);
    let mut addresses = BTreeSet::new();
    for address in run.addresses.values().flatten() {
        assert!(addresses.insert(*address));
        assert!(*address < Ipv4Addr::new(10, 128, 0, 0), "{address}");
    }
    let last = addresses.last().expect("a phone has an address");
    assert!(*last > Ipv4Addr::new(10, 64, 0, 0), "{last}");
}

/// The west has a UPF, but not for the slice of the sensors.
#[test]
fn a_session_without_a_upf_for_its_slice_is_refused() {
    let run = run(&edited(&[
        (r#"slices: ["1"]"#, r#"slices: ["1", "2"]"#),
        (
            "      gnbs: [west]\n",
            "      gnbs: [west]\n      slices: [\"2\"]\n",
        ),
        (
            "    central:\n",
            "    central:\n      gnbs: [east]\n      slices: [\"1\"]\n",
        ),
        (
            "    first_supi: imsi-999700000000001\n",
            "    first_supi: imsi-999700000000001\n    slice: \"2\"\n",
        ),
        (
            "  near: {at: 6s, who: sensors-1, do: ping, server: cache}\n",
            "",
        ),
        ("  far: {at: 6s, who: sensors-1, do: ping}\n", ""),
    ]));
    let of = |choice| run.choices.iter().filter(|it| **it == choice).count();
    assert_eq!(of(Ok(("edge".to_owned(), UpfReason::OnlyOneInReach))), 5);
    assert_eq!(of(Ok(("central".to_owned(), UpfReason::OnlyOneInReach))), 5);
    assert!(of(Err(NoUpf::OutOfReach)) >= 5);
    assert_eq!(run.open.len(), 10);
}

/// Phones that go from the west to the east. The UPF of their data sessions, which open in the west, is
/// only there.
const LEAVING: &str = r#"
format: 2
seed: 1
network:
  plmn: 999-70
  slices: ["1"]
  upfs: {central: {}, edge: {gnbs: [west]}}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, inactivity_timer: 5s}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 800, y: 0}, inactivity_timer: 5s}
phones: {}
groups:
  g:
    count: 10
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    points: [{x: 0, y: 0}, {x: 800, y: 0}]
    mobility: {model: path, speed: 50km/h}
    open_session_after: 1s
    traffic: {app: {every: {each_time: {average: 15s}}, downlink: {packets: 1, octets: 300}}}
timeline: {go: {at: 1s, who: g, do: register, over: 5s}}
capture: {interfaces: []}
stop: {at: 2min}
"#;

/// What the last line says, what is wrong, and what is said about phones out of reach.
fn verdict(yaml: &str) -> (String, Vec<String>, Vec<String>) {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut ());
    let (totals, failed) = simulation.outcome();
    (totals.to_string(), failed, simulation.out_of_reach())
}

/// The number before these words.
fn number(line: &str, words: &str) -> u64 {
    let before = line.split(words).next().filter(|before| before != &line);
    let before = before.unwrap_or_else(|| panic!("no {words:?} in {line}"));
    let number = before.trim_end().rsplit(' ').next();
    number.and_then(|it| it.parse().ok()).expect("a number")
}

const AWAY: &str = "phones were at gNBs that their UPF does not reach";

/// It does not matter who sends the packets that cannot get there.
#[test]
fn a_phone_that_leaves_its_upf_does_not_make_a_run_fail() {
    let (down, failed, notes) = verdict(LEAVING);
    assert_eq!(failed, [""; 0]);
    assert_eq!(number(&down, AWAY), 10);
    let missed = number(&down, "packets because of that");
    assert!(missed > 0, "{down}");
    assert_eq!(notes.len(), 10);
    let start = "g-1 was at a gNB that its UPF does not reach, and missed ";
    assert!(notes[0].starts_with(start), "{notes:?}");
    let each = notes.iter().map(|note| number(note, "packets of its"));
    assert_eq!(each.sum::<u64>(), missed);

    let (up, failed, notes) = verdict(&LEAVING.replace("downlink", "uplink"));
    assert_eq!(failed, [""; 0]);
    assert!(number(&up, AWAY) > 0);
    assert!(number(&up, "bursts not sent") > 0);
    assert!(!up.contains("packets because of that"), "{up}");
    assert_eq!(notes[0], "g-1 was at a gNB that its UPF does not reach");
}

/// When a gNB could not set up a data session.
#[derive(Default)]
struct Attempts(Vec<Time>);

impl Observer<AnyNode> for Attempts {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Gnb(gnb::Event::SessionNotSetUp { .. })) = event.kind {
            self.0.push(event.time);
        }
    }
}

/// One phone with a call, and then somebody who calls it. At the gNB that its UPF does not reach, nobody
/// tries again for each packet.
#[test]
fn a_phone_out_of_reach_causes_no_storm() {
    let yaml = LEAVING.replace("count: 10", "count: 1").replace(
        "traffic: {app: {every: {each_time: {average: 15s}}, downlink: {packets: 1, octets: 300}}}",
        "traffic: {voice: {first: 45s, every: 20ms, uplink: {size: 100B}}}",
    );
    for yaml in [yaml.clone(), yaml.replace("uplink", "downlink")] {
        let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
        let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let mut attempts = Attempts::default();
        let end = Time::ZERO.after(scenario.stop.at);
        simulation.sim.run_until(end, &mut attempts);
        let waits = attempts.0.windows(2);
        let waits: Vec<_> = waits.map(|it| it[1].since(it[0]).as_secs()).collect();
        assert_eq!(waits, [10, 20], "{yaml}");
    }
}

/// The phone has a connection all the time, and the core learns with the handover where it is.
#[test]
fn a_phone_that_is_back_gets_its_packets_at_once() {
    let yaml = LEAVING
        .replace("count: 10", "count: 1")
        .replace(
            "    points: [{x: 0, y: 0}, {x: 800, y: 0}]\n    mobility: {model: path, speed: 50km/h}\n",
            "    area: {from: {x: 0, y: 0}, to: {x: 1, y: 1}}\n    mobility: {model: still}\n",
        )
        .replace(
            "app: {every: {each_time: {average: 15s}}, downlink: {packets: 1, octets: 300}}",
            "voice: {first: 20s, every: 1s, downlink: {size: 100B}}",
        )
        .replace(
            "timeline: {go: {at: 1s, who: g, do: register, over: 5s}}",
            "timeline:
  go: {at: 1s, who: g, do: register}
  away: {at: 10s, who: g, do: move, to: {x: 800, y: 0}, speed: 500km/h}
  other: {at: 18s, who: g, do: open_session, session: 2}
  busy: {at: 19s, who: g, do: ping, session: 2, every: 2s, times: 50}
  back: {at: 54s, who: g, do: move, to: {x: 0, y: 0}, speed: 500km/h}",
        );
    let (line, failed, _) = verdict(&yaml);
    assert_eq!(failed, [""; 0]);
    // It is there after 57.6 seconds. The next try after a wait would be at 92 seconds.
    assert_eq!(number(&line, "received"), 61, "{line}");
    assert_eq!(number(&line, "packets because of that"), 36);
}

/// The UPF at the gNB drops them. It does not know the address of the phone, because only the one behind it does.
#[test]
fn a_phone_that_leaves_a_chain_of_upfs_does_not_make_a_run_fail() {
    let chain = LEAVING.replace(
        "upfs: {central: {}, edge: {gnbs: [west]}}",
        "upfs: {central: {gnbs: []}, edge: {gnbs: [west], servers: [], upfs: [central]},
         other: {gnbs: [east], servers: [], upfs: [central]}}",
    );
    let (few, failed, _) = verdict(&chain);
    assert_eq!(failed, [""; 0]);
    assert_eq!(number(&few, AWAY), 10);
    let bursts = number(&few, "received") + number(&few, "packets because of that");
    let (many, failed, _) = verdict(&chain.replace("packets: 1,", "packets: 150,"));
    assert_eq!(failed, [""; 0]);
    let without_room = number(&many, "packets dropped because");
    assert!(without_room > 0);
    let all = number(&many, "received") + without_room + number(&many, "packets because of that");
    assert_eq!(all, bursts * 150, "{many}");
}

/// Packets for which there was no room count once, and all others are there too.
#[test]
fn what_a_phone_misses_out_of_reach_is_counted_once() {
    let (few, ..) = verdict(LEAVING);
    let bursts = number(&few, "received") + number(&few, "packets because of that");
    let (many, failed, _) = verdict(&LEAVING.replace("packets: 1,", "packets: 150,"));
    assert_eq!(failed, [""; 0]);
    let without_room = number(&many, "packets dropped because");
    assert!(without_room > 0);
    let all = number(&many, "received") + without_room + number(&many, "packets because of that");
    assert_eq!(all, bursts * 150, "{many}");
}

#[test]
fn nobody_is_out_of_reach_if_the_upf_reaches_both_gnbs() {
    let (line, failed, notes) = verdict(&LEAVING.replace("gnbs: [west]}", "gnbs: [west, east]}"));
    assert_eq!(failed, [""; 0]);
    assert!(!line.contains(AWAY), "{line}");
    assert_eq!(notes, [""; 0]);
}

/// That a phone was out of reach explains only what waited for it in vain.
#[test]
fn a_loss_with_another_reason_still_makes_a_run_fail() {
    let yaml = LEAVING
        .replace(
            "edge: {gnbs: [west]}",
            "edge: {gnbs: [west], servers: [cache]}",
        )
        .replace("radio:", "  servers: {cache: {}}\nradio:")
        .replace("app: {", "app: {uplink: {packets: 1, octets: 300}, ");

    // The UPF drops all that the phones send, because it has no way to the internet.
    let (line, failed, notes) = verdict(&yaml);

    assert_eq!(number(&line, "received"), 0);
    assert_eq!(number(&line, AWAY), 10);
    assert!(!line.contains("packets because of that"), "{line}");
    assert_eq!(failed.len(), 10, "{failed:?}");
    assert!(failed[0].starts_with("g-1 got 0 of "), "{failed:?}");
    assert_eq!(notes[0], "g-1 was at a gNB that its UPF does not reach");
}
