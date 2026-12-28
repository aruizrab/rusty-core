//! Data sessions with IPv6 through the whole core, against `scenarios/ipv6.yaml`.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use rusty_core_codec::nas::sm::SmCause;
use rusty_core_codec::router::Solicitation;
use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_smf as smf;
use rusty_core_ue as ue;

const EXAMPLE: &str = include_str!("../../../../scenarios/ipv6.yaml");
const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
const CHAINED: &str = include_str!("../../../../scenarios/chained-upfs.yaml");
const HOST: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1));
const HOST_V6: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xDB8, 0xC633, 0x6401, 0, 0, 0, 1));

fn changed(yaml: &str, changes: &[(&str, &str)]) -> String {
    changes.iter().fold(yaml.to_owned(), |yaml, (from, to)| {
        assert!(yaml.contains(from), "the example does not contain {from:?}");
        yaml.replace(from, to)
    })
}

/// What happened, with the names of phones.
#[derive(Default)]
struct Run {
    /// The IPv6 addresses that phones got.
    addresses: BTreeMap<String, BTreeSet<Ipv6Addr>>,
    /// Who answered a ping of which phone, with the second.
    answers: Vec<(String, IpAddr, u64)>,
    refused: Vec<SmCause>,
    /// Questions of phones for their prefix.
    questions: usize,
    /// Messages between the SMF and UPFs about prefixes.
    n4u: usize,
    /// Phones that a gNB took over from another one.
    handed_over: BTreeSet<NodeId>,
    /// How many packets of traffic arrived at phones, and the pings that nobody answered.
    received: BTreeMap<String, u64>,
    lost: usize,
}

struct Watch<'a>(&'a BTreeMap<NodeId, String>, Run);

impl Observer<AnyNode> for Watch<'_> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let Self(names, run) = self;
        let name = || names[&event.node].clone();
        match event.kind {
            EventKind::Sent { to, message } => match message.without_keys() {
                Message::N4u(_) => run.n4u += 1,
                Message::Uplink(Uplink::Data { packet, .. }) => {
                    let is_question = Solicitation::decode(&packet.octets).is_some();
                    run.questions += usize::from(is_question);
                }
                Message::Downlink(Downlink::HandOver { .. }) => {
                    run.handed_over.insert(to);
                }
                _ => {}
            },
            EventKind::Reported(Event::Smf(smf::Event::DataSessionRefused { cause, .. })) => {
                run.refused.push(*cause);
            }
            EventKind::Reported(Event::Phone(event_of_phone)) => match event_of_phone {
                ue::Event::AddressConfigured { address, .. } => {
                    run.addresses.entry(name()).or_default().insert(*address);
                }
                ue::Event::PingAnswered { by, .. } => {
                    let second = event.time.as_nanos() / 1_000_000_000;
                    run.answers.push((name(), *by, second));
                }
                ue::Event::PingNotAnswered { .. } | ue::Event::PingNotSent { .. } => run.lost += 1,
                ue::Event::TrafficReceived { amount, .. } => {
                    *run.received.entry(name()).or_default() += amount.packets;
                }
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
    watch.1
}

fn answers(run: &Run, phone: &str) -> Vec<(IpAddr, u64)> {
    let own = run.answers.iter().filter(|(name, ..)| name == phone);
    own.map(|(_, by, second)| (*by, *second)).collect()
}

/// Whether each has one address that nobody else has, in `2001:db8::/32` and with `::2` at the end.
fn have_one_each(run: &Run) -> bool {
    let mut seen = BTreeSet::new();
    run.addresses.values().all(|own| {
        own.len() == 1
            && own.iter().all(|address| {
                let is_formed = matches!(
                    address.segments(),
                    [0x2001, 0xDB8, 0x0A00..=0x0A7F, _, 0, 0, 0, 2]
                );
                is_formed && seen.insert(*address)
            })
    })
}

#[test]
fn each_phone_gets_what_it_asks_for() {
    let run = run(EXAMPLE);
    let with_ipv6: Vec<_> = run.addresses.keys().map(String::as_str).collect();
    assert_eq!(with_ipv6, ["new", "sensors-1", "sensors-2", "sensors-3"]);
    assert!(have_one_each(&run), "{:?}", run.addresses);
    assert_eq!(answers(&run, "old"), [(HOST, 3)]);
    // The one after a rest uses the same address, or the answer would not find it.
    let of_new = [(HOST_V6, 3), (HOST, 4), (HOST_V6, 30)];
    assert_eq!(answers(&run, "new"), of_new);
    assert!(run.received.keys().any(|name| name.starts_with("sensors")));
    // One question and one answer for each, which pass the UPF.
    assert_eq!((run.questions, run.n4u), (4, 8));
    assert_eq!((run.lost, run.refused), (0, vec![]));
}

/// TS 23.501 §5.8.2.2.1.
#[test]
fn a_phone_gets_what_the_network_has() {
    let offers = |types| changed(EXAMPLE, &[("[ipv4v6]", types), (", ip: ipv4", "")]);
    let only_ipv4 = run(&offers("[ipv4]"));
    assert_eq!(only_ipv4.addresses.len(), 0);
    let all = [(HOST, 3), (HOST, 4), (HOST, 30)];
    assert_eq!(answers(&only_ipv4, "new"), all);
    assert_eq!(only_ipv4.refused, [SmCause::OnlyIpv4Allowed; 3]);
    assert_eq!((only_ipv4.questions, only_ipv4.n4u), (0, 0));

    for types in ["[ipv6]", "[ipv4, ipv6]"] {
        let run = run(&offers(types));
        let all = [(HOST_V6, 3), (HOST_V6, 4), (HOST_V6, 30)];
        assert_eq!(answers(&run, "new"), all, "{types}");
        let refused = usize::from(types == "[ipv6]");
        assert_eq!(run.refused, vec![SmCause::OnlyIpv6Allowed; refused]);
        assert_eq!(answers(&run, "old").len(), 1 - refused);
    }
}

#[test]
fn a_phone_keeps_its_address_in_a_handover() {
    let pings = "  pings: {at: 24s, who: walkers, do: ping}
  bus-pings: {at: 29s, who: bus, do: ping}

capture:";
    let yaml = changed(
        MOVING,
        &[
            (
                "slices: [\"1\"]",
                "slices: [\"1\"]\n  session_types: [ipv6]",
            ),
            (
                "open_session_after: 1s",
                "open_session_after: 1s\n    session_type: ipv6",
            ),
            ("\ncapture:", pings),
        ],
    );
    let run = run(&yaml);
    assert!(!run.handed_over.is_empty());
    assert_eq!(run.addresses.len(), 25);
    assert!(have_one_each(&run), "{:?}", run.addresses);
    // Nobody asked again.
    assert_eq!(run.questions, 25);
    let all = run.answers.iter().filter(|(_, by, _)| *by == HOST_V6);
    assert_eq!((all.count(), run.lost), (25, 0));
}

/// The UPF at the server passes the questions on, and the others do not look into them. The way is
/// long, so that the first pings have to wait.
#[test]
fn questions_pass_a_chain_of_upfs() {
    let yaml = changed(
        CHAINED,
        &[
            (
                "slices: [\"1\"]",
                "slices: [\"1\"]\n  session_types: [ipv4v6]",
            ),
            (
                "open_session_after: 500ms",
                "open_session_after: 500ms\n    session_type: ipv4v6",
            ),
            ("ping: {at: 6s", "ping: {at: 1510ms"),
        ],
    );
    let run = run(&yaml);
    assert_eq!(run.addresses.len(), 12);
    assert!(have_one_each(&run), "{:?}", run.addresses);
    assert_eq!(run.questions, 12);
    assert_eq!(answers(&run, "people-1"), [(HOST_V6, 1), (HOST_V6, 16)]);
    let near = [(HOST_V6, 1), (HOST_V6, 12), (HOST_V6, 16)];
    assert_eq!(answers(&run, "people-2"), near);
}

/// A lost message is not the end: the phone asks again after 4 seconds.
#[test]
fn a_phone_asks_again_if_nobody_answers() {
    let lost = "timeline:
  lost: {at: 1900ms, for: 200ms, who: {interface: n4, from: smf, to: upf}, do: drop, skip: 4}";
    let radio = "timeline:
  lost: {at: 2s, for: 1s, who: {interface: radio, from: gnb-1, to: new}, do: drop, skip: 1}";
    for lost in [lost, radio] {
        let yaml = changed(EXAMPLE, &[("timeline:", lost)]);
        let run = run(&yaml);
        let is_there = run.addresses.contains_key("new");
        assert!(is_there, "{lost}: {:?}", run.addresses);
        assert!(run.questions > 4, "{lost}: {}", run.questions);
        assert_eq!(answers(&run, "new").last(), Some(&(HOST_V6, 30)), "{lost}");
    }
}
