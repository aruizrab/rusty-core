//! UPFs with limits of their own, in the network of `scenarios/several-upfs.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{collections::BTreeMap, time::Duration};

use rusty_core_node::{EventId, EventKind, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_ue as ue;

const EXAMPLE: &str = include_str!("../../../../scenarios/several-upfs.yaml");

/// How long messages took on each link, and pings.
#[derive(Default)]
struct Log {
    names: BTreeMap<NodeId, String>,
    sent: BTreeMap<EventId, Time>,
    links: BTreeMap<(&'static str, String, String), Vec<Duration>>,
    pings: BTreeMap<String, Duration>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let name = |id: &NodeId| self.names[id].clone();
        match &event.kind {
            EventKind::Sent { .. } => {
                self.sent.insert(event.id, event.time);
            }
            EventKind::Input(Input::Message { from, message }) => {
                let on = match message.with_keys() {
                    Message::N3(_) => "n3",
                    Message::N4(_) => "n4",
                    Message::N6(_) => "n6",
                    _ => return,
                };
                let sent = event.cause.and_then(|cause| self.sent.get(&cause)).unwrap();
                let link = (on, name(from), name(&event.node));
                let took = event.time.since(*sent);
                self.links.entry(link).or_default().push(took);
            }
            EventKind::Reported(Event::Phone(ue::Event::PingAnswered { after, .. })) => {
                let phone = name(&event.node);
                self.pings.insert(phone, *after);
            }
            _ => {}
        }
    }
}

impl Log {
    /// How long every message on a link took, in milliseconds.
    fn on(&self, on: &'static str, from: &str, to: &str) -> u128 {
        let took = &self.links[&(on, from.to_owned(), to.to_owned())];
        assert!(
            took.windows(2).all(|two| two[0] == two[1]),
            "{from} {to} {took:?}"
        );
        took[0].as_millis()
    }
}

/// The example, with these keys for its UPFs and the section `limits`.
fn run(central: &str, edge: &str, west: &str, rest: &str) -> Log {
    let yaml = EXAMPLE
        .replacen(
            "    central:\n",
            &format!("    central:\n      {central}\n"),
            1,
        )
        .replacen("    edge:\n", &format!("    edge:\n      {edge}\n"), 1)
        .replacen("  west:\n", &format!("  west:\n    {west}\n"), 1)
        .replacen("\ngnbs:\n", &format!("\n{rest}\ngnbs:\n"), 1);
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    assert!(!simulation.has_interference() || scenario.timeline.contains_key("cut-off"));
    log
}

const CENTRAL: &str = "limits: {links: {n3: {delay: 20ms}, n4: {delay: 10ms}, n6: {delay: 3ms}}}";
const EDGE: &str = "limits: {links: {n3: {delay: 1ms}}}";
const SECTION: &str = "limits: {links: {n3: {delay: 5ms}, n4: {delay: 6ms}, n6: {delay: 7ms}}}";

#[test]
fn a_upf_can_have_delays_of_its_own() {
    let log = run(CENTRAL, EDGE, "", SECTION);

    for (on, from, to, millis) in [
        ("n3", "east", "central", 20),
        ("n3", "central", "east", 20),
        ("n3", "west", "edge", 1),
        ("n3", "edge", "west", 1),
        ("n4", "smf", "central", 10),
        ("n4", "central", "smf", 10),
        // What it does not say itself is as for the others.
        ("n4", "smf", "edge", 6),
        ("n6", "central", "internet", 3),
        ("n6", "internet", "central", 3),
        ("n6", "edge", "cache", 7),
    ] {
        assert_eq!(log.on(on, from, to), millis, "{on} {from} {to}");
    }
    // There and back, over N3 and N6.
    assert_eq!(log.pings["sensors-1"].as_millis(), 16);
    assert_eq!(log.pings["sensors-2"].as_millis(), 46);
}

/// Each number for itself.
#[test]
fn what_a_gnb_says_about_n3_counts_first() {
    let own = "limits: {links: {n3: {delay: 2ms}}}";
    let log = run(CENTRAL, EDGE, own, SECTION);

    assert_eq!(log.on("n3", "west", "edge"), 2);
    assert_eq!(log.on("n3", "edge", "west"), 2);
    assert_eq!(log.on("n3", "east", "central"), 20);

    let own = "limits: {links: {n3: {rate: 1Gbps}}}";
    let log = run(CENTRAL, EDGE, own, SECTION);
    let took = &log.links[&("n3", "west".to_owned(), "edge".to_owned())];
    // The rate adds a little to the delay of the UPF.
    let expected = Duration::from_millis(1)..Duration::from_micros(1200);
    assert!(took.iter().all(|took| expected.contains(took)), "{took:?}");
}

#[test]
fn a_step_changes_a_share_of_what_a_upf_has() {
    let step = "\ntimeline:\n  slower: {at: 20s, who: {interface: n4, from: smf, to: central}, \
                do: change_limits, delay: \"300%\"}\n";
    let yaml = EXAMPLE.replacen("\ntimeline:\n", step, 1).replacen(
        "    central:\n",
        &format!("    central:\n      {CENTRAL}\n"),
        1,
    );
    let scenario = Scenario::parse(&yaml);
    assert!(scenario.is_ok(), "{:?}", scenario.err());
    // The other one has no delay of which there could be a share.
    let other = yaml.replacen("to: central}, do", "to: edge}, do", 1);
    Scenario::parse(&other).unwrap_err();
    Scenario::parse(&yaml.replacen("n4, from: smf, to: central", "n4", 1)).unwrap_err();
}

/// Nothing is different if a file spells out what holds anyway.
#[test]
fn the_usual_limits_are_no_limits_of_their_own() {
    let parse = |yaml: &str| Scenario::parse(yaml).unwrap();
    let with = |own: &str| {
        let yaml = EXAMPLE.replacen("    central:\n", &format!("    central:\n{own}"), 1);
        parse(&yaml.replacen("\ngnbs:\n", &format!("\n{SECTION}\ngnbs:\n"), 1)).hash()
    };
    let same = "      limits: {links: {n4: {delay: 6ms}}}\n";
    assert_eq!(with(same), with(""));
    assert_ne!(with(&same.replace("6ms", "5ms")), with(""));
}
