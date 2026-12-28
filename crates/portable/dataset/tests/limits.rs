//! What the event tables say about cells that get full.

use std::{collections::BTreeMap, num::NonZeroU64, time::Duration};

use rusty_core_dataset::Rows;
use rusty_core_node::{NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, CellLimits, Event, Message, Simulation, Timer};
use serde_json::{Value, json};

/// A row, as far as it matters here.
struct Said {
    id: u64,
    cause: Option<u64>,
    time_ns: u64,
    kind: &'static str,
    node: String,
    peer: Option<String>,
    name: Option<String>,
    data: Value,
    label: Option<u64>,
}

struct Watch {
    rows: Rows,
    names: BTreeMap<NodeId, String>,
    said: Vec<Said>,
}

impl Observer<AnyNode> for Watch {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let row = self.rows.next(event, &self.names).expect("a row");
        self.said.extend(row.map(|row| Said {
            id: row.id,
            cause: row.cause,
            time_ns: row.time_ns,
            kind: row.kind,
            node: row.node.into_owned(),
            peer: row.peer.map(Into::into),
            name: row.content.name.map(Into::into),
            data: row.content.data.map_or(Value::Null, |data| {
                serde_json::from_str(&data).expect("JSON")
            }),
            label: row.label,
        }));
    }
}

#[test]
fn the_tables_say_what_waited_and_what_was_dropped() {
    let yaml = include_str!("../../../../scenarios/traffic.yaml");
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let nodes = simulation.sim.nodes();
    let mut gnbs = nodes.filter(|(_, node)| matches!(node, AnyNode::Gnb(_)));
    let limits = CellLimits {
        downlink: None,
        uplink: NonZeroU64::new(5_000_000),
        delay: Duration::ZERO,
        queue: Some(100_000),
        phones: None,
    };
    let cells = BTreeMap::from([(gnbs.next().unwrap().0, limits)]);
    drop(gnbs);
    simulation.limit(&cells, Duration::from_millis(100));
    let mut watch = Watch {
        rows: Rows::new(Vec::new(), BTreeMap::new()),
        names: simulation.names.clone(),
        said: Vec::new(),
    };
    let end = Time::from_nanos(10_000_000_000);
    simulation.sim.run_until(end, &mut watch);

    let rows: BTreeMap<u64, &Said> = watch.said.iter().map(|row| (row.id, row)).collect();
    let limit = |name| {
        let rows = watch.said.iter().filter(|row| row.kind == "limit");
        rows.filter(move |row| row.name.as_deref() == Some(name))
    };
    assert_eq!(limit("Waited").count(), 0);

    let dropped = limit("Dropped").find(|row| !row.data["rest"].is_null());
    let dropped = dropped.unwrap();
    let sent = rows[&dropped.cause.unwrap()];
    assert_eq!(
        (sent.kind, Some(&sent.node)),
        ("sent", dropped.peer.as_ref())
    );
    assert_eq!(dropped.node, "gnb-1");
    assert_eq!(dropped.data["limit"], "Uplink");
    let packets = |amount: &Value| amount["packets"].as_u64().unwrap();
    assert_eq!(
        packets(&dropped.data["amount"]) + packets(&dropped.data["rest"]),
        packets(&sent.data["stands_for"])
    );
    // What had room arrives, and names this row.
    let arrived = watch.said.iter().find(|row| row.cause == Some(dropped.id));
    let arrived = arrived.unwrap();
    assert_eq!(
        (arrived.kind, arrived.name.as_deref()),
        ("received", Some("Data"))
    );

    // Large bursts arrive in parts, which name the same row and say how many packets came before.
    let mut parts: BTreeMap<u64, Vec<&Value>> = BTreeMap::new();
    for row in watch.said.iter().filter(|row| row.kind == "received") {
        if let Some(cause) = row.cause.filter(|_| !row.data["stands_for"].is_null()) {
            parts
                .entry(cause)
                .or_default()
                .push(&row.data["stands_for"]);
        }
    }
    assert!(parts.values().any(|parts| parts.len() > 1));
    for parts in parts.values() {
        let mut before = 0;
        for part in parts {
            assert_eq!(part["before"].as_u64().unwrap_or(0), before);
            before += packets(part);
        }
    }

    let full = limit("Full").next().unwrap();
    assert_eq!(
        (full.cause, &full.data),
        (None, &json!({"limit": "Uplink"}))
    );
    assert!(limit("Free").next().unwrap().time_ns > full.time_ns);

    let waited = |row: &&Said| row.data["waited"]["Uplink"].as_u64();
    let received = || watch.said.iter().filter(|row| row.kind == "received");
    let longest = received().max_by_key(waited).unwrap();
    let took = longest.time_ns - rows[&longest.cause.unwrap()].time_ns;
    let waited = waited(&longest).unwrap();
    assert!((100_000_000..took).contains(&waited), "{waited} of {took}");
    // Nobody waits in the other direction.
    let peer_is_gnb = |row: &&Said| row.peer.as_deref() == Some("gnb-1");
    assert!(received().filter(peer_is_gnb).all(|row| row.data.is_null()));
}

/// What was on its way when a gNB restarted arrives as without that, and what still waited is lost.
#[test]
fn parts_on_their_way_say_the_same_after_a_restart() {
    let yaml = include_str!("../../../../scenarios/traffic.yaml");
    let crash = "timeline:\n  crash: {at: 15s, do: restart, who: gnb-1}";
    let [without, with] = [yaml.to_owned(), yaml.replace("timeline:", crash)].map(|yaml| {
        let mut simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
        let nodes = simulation.sim.nodes();
        let mut gnbs = nodes.filter(|(_, node)| matches!(node, AnyNode::Gnb(_)));
        let limits = CellLimits {
            downlink: NonZeroU64::new(1_000_000),
            uplink: None,
            delay: Duration::from_millis(100),
            queue: Some(2_000_000),
            phones: None,
        };
        let cells = BTreeMap::from([(gnbs.next().unwrap().0, limits)]);
        drop(gnbs);
        simulation.limit(&cells, Duration::from_millis(100));
        let mut watch = Watch {
            rows: Rows::new(Vec::new(), BTreeMap::new()),
            names: simulation.names.clone(),
            said: Vec::new(),
        };
        let end = Time::from_nanos(15_099_000_000);
        simulation.sim.run_until(end, &mut watch);
        let after = watch.said.into_iter().filter(|row| {
            let is_part = row.kind == "received" && row.name.as_deref() == Some("Data");
            is_part && row.node != "gnb-1" && row.time_ns > 15_000_000_000
        });
        let parts = after.map(|row| (row.time_ns, row.node, row.data.to_string()));
        parts.collect::<Vec<_>>()
    });
    assert!(without.len() > 1);
    assert_eq!(without, with);
}

/// What a fault delays before it comes to a cell can leave it in many parts, and all go back to the fault.
#[test]
fn every_part_has_the_label_of_the_fault_behind_it() {
    let yaml = include_str!("../../../../scenarios/traffic.yaml");
    let slow = "timeline:\n  slow: {at: 5s, for: 5s, do: delay, by: 30ms, who: {interface: n3}}";
    let scenario = Scenario::parse(&yaml.replace("timeline:", slow)).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let nodes = simulation.sim.nodes();
    let gnbs = nodes.filter(|(_, node)| matches!(node, AnyNode::Gnb(_)));
    let limits = CellLimits {
        downlink: NonZeroU64::new(2_000_000),
        uplink: None,
        delay: Duration::from_millis(100),
        queue: None,
        phones: None,
    };
    let cells = gnbs.map(|(id, _)| (id, limits)).collect();
    simulation.limit(&cells, Duration::from_millis(100));
    let mut watch = Watch {
        rows: Rows::new(simulation.steps.clone(), BTreeMap::new()),
        names: simulation.names.clone(),
        said: Vec::new(),
    };
    let end = Time::from_nanos(15_000_000_000);
    simulation.sim.run_until(end, &mut watch);

    let mut parts = BTreeMap::<_, Vec<_>>::new();
    for row in watch.said {
        if row.kind == "received" && !row.data["stands_for"].is_null() {
            parts.entry(row.cause).or_default().push(row.label);
        }
    }
    let of_fault = |labels: &Vec<Option<u64>>| labels[0].is_some() && labels.len() > 1;
    assert!(parts.values().any(of_fault));
    for (cause, labels) in parts {
        assert!(labels.iter().all(|label| *label == labels[0]), "{cause:?}");
    }
}
