//! A step of a scenario waits for an event in the words of the event tables. So both have to use
//! the same ones, and the scenario has to know all of them.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_dataset::Rows;
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::{EXCHANGES, Kind, REPORTS, Scenario, limit_rows};
use rusty_core_setup::{AnyNode, Event, LimitEvent, Message, Places, Simulation, Timer};
use rusty_core_types::collections::{BTreeMap, BTreeSet};

struct Compare {
    rows: Rows,
    names: BTreeMap<NodeId, String>,
    kinds: BTreeMap<NodeId, Kind>,
    /// What was compared, so that the test does not pass because nothing happened.
    seen: BTreeSet<&'static str>,
}

impl Observer<AnyNode> for Compare {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let Some(row) = self.rows.next(event, &self.names).unwrap() else {
            // The row of the arrival says it.
            assert!(matches!(
                event.kind,
                EventKind::Reported(Event::Limit(LimitEvent::Waited { .. }))
            ));
            return;
        };
        match &event.kind {
            EventKind::Sent { to, message } => {
                let message = message.without_keys();
                let (interface, name) = (message.interface(), message.name());
                assert_eq!(row.content.interface, Some(interface.as_str()));
                assert_eq!(row.content.name.as_deref(), name, "{message:?}");
                let ends = [event.node, *to].map(|node| self.kinds[&node]);
                let mut exchanges = EXCHANGES.iter();
                let is_known = exchanges.any(|exchange| {
                    exchange.interface == interface
                        && [exchange.from, exchange.to] == ends
                        && name.is_none_or(|name| {
                            // Only a phone that misbehaves sends it without encryption.
                            exchange.names.contains(&name) || name == "UlNasTransport"
                        })
                });
                assert!(is_known, "{interface} {name:?} between {ends:?}");
                self.seen.extend(name);
            }
            EventKind::Reported(Event::Step(_) | Event::Measured(_)) => {}
            EventKind::Reported(report) if row.kind == "limit" => {
                let name = report.name().unwrap();
                assert_eq!(row.content.name.as_deref(), Some(name), "{report:?}");
                let content = row.content.data.as_deref().unwrap();
                let content: serde_json::Value = serde_json::from_str(content).unwrap();
                let node = self.kinds[&event.node];
                let peer = match report {
                    Event::Limit(limit) => limit.peer().map(|peer| self.kinds[&peer]),
                    Event::Gnb(gnb::Event::AboveRate { .. }) => Some(Kind::Phone),
                    _ => None,
                };
                let is_known = limit_rows().any(|rows| {
                    // The recording writes `UserPlane`, and a scenario `user_plane`.
                    content["limit"] == format!("{:?}", rows.limit)
                        && (rows.node, rows.peer) == (node, peer)
                        && rows.names.contains(&name)
                });
                assert!(is_known, "{name} {content} of {node:?} and {peer:?}");
                self.seen.insert(name);
            }
            EventKind::Reported(report) => {
                let name = report.name();
                assert_eq!(row.content.name.as_deref(), name, "{report:?}");
                let node = self.kinds[&event.node];
                let reports = REPORTS.iter().find(|reports| reports.node == node);
                assert!(
                    name.is_some_and(|name| reports.unwrap().names.contains(&name)),
                    "{name:?} of {node:?}"
                );
                self.seen.extend(name);
            }
            _ => {}
        }
    }
}

fn compare(yaml: &str) -> BTreeSet<&'static str> {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let names = simulation.names;
    let phones = scenario.every_phone();
    let kind = |name: &str| {
        if phones.keys().any(|phone| phone.as_str() == name) {
            return Kind::Phone;
        }
        if scenario.gnbs.keys().any(|gnb| gnb.as_str() == name) {
            return Kind::Gnb;
        }
        if name == "upf" || scenario.network.upfs.keys().any(|upf| upf.as_str() == name) {
            return Kind::Upf;
        }
        if name == "internet" {
            return Kind::Server;
        }
        let exchanges = EXCHANGES.iter();
        let mut kinds = exchanges.flat_map(|exchange| [exchange.from, exchange.to]);
        let kind = kinds.find(|kind| matches!(kind, Kind::Other(other) if *other == name));
        kind.unwrap_or_else(|| panic!("{name} is in no exchange"))
    };
    let kinds = names.iter().map(|(id, name)| (*id, kind(name))).collect();
    let mut compare = Compare {
        rows: Rows::new(scenario.named_steps(), Places::default()),
        names,
        kinds,
        seen: BTreeSet::new(),
    };
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut compare);
    compare.seen
}

#[test]
fn steps_wait_for_what_the_tables_show() {
    let mut seen = BTreeSet::new();
    for yaml in [
        include_str!("../../../../scenarios/chained-upfs.yaml"),
        // N9 and the packets in a UPF behind another one get full.
        &include_str!("../../../../scenarios/calls.yaml")
            .replace(
                "\ngnbs:",
                "  upfs: {near: {servers: [], upfs: [far]}, far: {gnbs: []}}\n\
             limits: {links: {n9: {rate: 500kbps, queue: 2kB}}, \
             functions: {far: {user_plane: {packets: 20, queue: 2kB}}}}\n\ngnbs:",
            )
            .replace("\nstop:\n  at: 40s", "\nstop:\n  at: 21s"),
        include_str!("../../../../scenarios/faults.yaml"),
        include_str!("../../../../scenarios/misbehaving-phones.yaml"),
        include_str!("../../../../scenarios/moving-phones.yaml"),
        include_str!("../../../../scenarios/on-the-move.yaml"),
        include_str!("../../../../scenarios/one-phone.yaml"),
        include_str!("../../../../scenarios/policy-changes.yaml"),
        include_str!("../../../../scenarios/slice-outages.yaml"),
        include_str!("../../../../scenarios/two-gnbs.yaml"),
        include_str!("../../../../scenarios/two-groups.yaml"),
        include_str!("rates.yaml"),
        // Less than the calls need.
        &include_str!("../../../../scenarios/calls.yaml")
            .replace("Mbps, downlink: 2Mbps", "kbps, downlink: 2kbps")
            .replace("1Mbps, downlink: 1Mbps", "1kbps, downlink: 1kbps"),
        include_str!("../../../../scenarios/included-data.yaml"),
        include_str!("../../../../scenarios/crowded-cell.yaml"),
    ] {
        seen.extend(compare(yaml));
    }
    for name in [
        "HandoverRequest",
        "RegistrationRequest",
        "Register",
        "SessionEstablishmentRequest",
        "UpdateNotify",
        "Withdraw",
        "HandedOver",
        "HandOver",
        "Moves",
        "PathMeasured",
        "SliceWithdrawn",
        "Dropped",
        "Full",
        "Free",
        "Refused",
    ] {
        assert!(seen.contains(name), "{name} is missing in {seen:?}");
    }
}
