//! What the event tables say about cells that get full.

use std::{num::NonZeroU64, time::Duration};

use rusty_core_dataset::{History, Rows};
use rusty_core_node::{NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{
    AnyNode, CellLimits, Event, LinkKind, LinkLimits, Message, NetworkLimits, Places, Simulation,
    Timer, places,
};
use rusty_core_types::{
    Random,
    collections::{BTreeMap, BTreeSet},
};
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
        delay: Random::Fixed(0),
        queue: Some(100_000),
        phones: None,
    };
    let cells = BTreeMap::from([(gnbs.next().unwrap().0, limits)]);
    drop(gnbs);
    let limits = NetworkLimits {
        cells,
        ..NetworkLimits::default()
    };
    simulation.limit(&limits, Duration::from_millis(100));
    let mut watch = Watch {
        rows: Rows::new(Vec::new(), Places::default()),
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

#[test]
fn the_tables_name_both_ends_of_a_link() {
    let yaml = include_str!("../../../../scenarios/traffic.yaml");
    let mut simulation = Simulation::new(&Scenario::parse(yaml).unwrap()).unwrap();
    let link = |rate, queue| LinkLimits {
        rate: NonZeroU64::new(rate),
        delay: Random::Fixed(5_000_000),
        queue: Some(queue),
    };
    let limits = NetworkLimits {
        links: BTreeMap::from([
            (LinkKind::N2, link(24_000, 1000)),
            (LinkKind::N3, link(20_000_000, 1_000_000)),
        ]),
        ..NetworkLimits::default()
    };
    simulation.limit(&limits, Duration::from_millis(100));
    let mut watch = Watch {
        rows: Rows::new(Vec::new(), Places::default()),
        names: simulation.names.clone(),
        said: Vec::new(),
    };
    let end = Time::from_nanos(20_000_000_000);
    simulation.sim.run_until(end, &mut watch);

    let rows: BTreeMap<u64, &Said> = watch.said.iter().map(|row| (row.id, row)).collect();
    let limit = |name| {
        let rows = watch.said.iter().filter(|row| row.kind == "limit");
        rows.filter(move |row| row.name.as_deref() == Some(name))
    };
    let again = limit("SentAgain").next().unwrap();
    let sent = rows[&again.cause.unwrap()];
    assert_eq!((&again.node, &again.peer), (&sent.node, &sent.peer));
    let at = again.time_ns + 1_000_000_000;
    assert_eq!(again.data, json!({"limit": "N2", "at_ns": at}));
    // It arrives after that, and says how long it waited. Its name is still known.
    let received = || watch.said.iter().filter(|row| row.kind == "received");
    let arrived = received().find(|row| row.cause == Some(again.id)).unwrap();
    assert!(arrived.time_ns > at);
    assert!(arrived.data["waited"]["N2"].as_u64().unwrap() >= 1_000_000_000);
    assert_eq!(arrived.name, sent.name);

    for name in ["Full", "Free"] {
        let row = limit(name).find(|row| row.data == json!({"limit": "N2"}));
        let row = row.unwrap();
        assert!(row.peer.is_some() && row.cause.is_none());
    }

    // A part of a burst says over what time its packets came.
    let is_part = |row: &&Said| !row.data["stands_for"]["before"].is_null();
    let part = received().find(is_part).unwrap();
    let over = part.data["stands_for"]["over_ns"].as_u64().unwrap();
    assert!((1..=10_000_000).contains(&over), "{over}");
}

/// What was on its way when a gNB restarted arrives as without that, and what still waited is lost.
#[test]
fn parts_on_their_way_say_the_same_after_a_restart() {
    let yaml = include_str!("../../../../scenarios/traffic.yaml");
    // Five times as much as the cell can carry.
    let yaml = yaml.replace(
        "open_session_after: 500ms}",
        "open_session_after: 500ms, traffic: {app: {every: 4s, uplink: {packets: 1, octets: 100}}}}",
    );
    let crash = "timeline:\n  crash: {at: 15s, do: restart, who: gnb-1}";
    let [without, with] = [yaml.clone(), yaml.replace("timeline:", crash)].map(|yaml| {
        let mut simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
        let nodes = simulation.sim.nodes();
        let mut gnbs = nodes.filter(|(_, node)| matches!(node, AnyNode::Gnb(_)));
        let limits = CellLimits {
            downlink: NonZeroU64::new(1_000_000),
            uplink: None,
            delay: Random::Fixed(100_000_000),
            queue: Some(2_000_000),
            phones: None,
        };
        let cells = BTreeMap::from([(gnbs.next().unwrap().0, limits)]);
        drop(gnbs);
        let limits = NetworkLimits {
            cells,
            ..NetworkLimits::default()
        };
        simulation.limit(&limits, Duration::from_millis(100));
        let mut watch = Watch {
            rows: Rows::new(Vec::new(), Places::default()),
            names: simulation.names.clone(),
            said: Vec::new(),
        };
        let end = Time::from_nanos(15_099_000_000);
        simulation.sim.run_until(end, &mut watch);
        let after = watch.said.into_iter().filter(|row| {
            let is_part = row.kind == "received" && row.name.as_deref() == Some("Data");
            is_part && row.node.starts_with("people") && row.time_ns > 15_000_000_000
        });
        let parts = after.map(|row| (row.time_ns, row.node, row.data.to_string()));
        parts.collect::<Vec<_>>()
    });
    assert!(without.len() > 1);
    assert_eq!(without, with);
}

/// The digger is a fault, and the village is small without any step. The ghost gives up before all that.
#[test]
fn the_tables_name_the_steps_that_change_a_limit() {
    let yaml = include_str!("../../../../scenarios/crowded-cell.yaml");
    let slow = "timeline:\n  busy: {at: 9s, who: {interface: n3}, do: change_limits, delay: 6ms}\n  \
                fewer: {at: 1s, who: village, do: change_limits, phones: 9, fault: true}\n  \
                ghost: {when: {kind: reported, node: townspeople-1, name: Registered, nth: 9}, within: 1s, \
                optional: true, who: {interface: n3}, do: change_limits, delay: 1ms, fault: true}";
    let scenario = Scenario::parse(&yaml.replace("timeline:", slow)).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut watch = Watch {
        rows: Rows::new(scenario.named_steps(), Places::default()),
        names: simulation.names.clone(),
        said: Vec::new(),
    };
    let end = Time::from_nanos(20_000_000_000);
    simulation.sim.run_until(end, &mut watch);

    let step = |name: &str, step: &str| {
        let mut rows = watch.said.iter().filter(|row| row.kind == "step");
        let row = rows.find(|row| row.name.as_deref() == Some(name) && row.data["step"] == step);
        row.unwrap_or_else(|| panic!("no {name} of {step}"))
    };
    let (digger, over) = (step("Began", "digger"), step("Undone", "digger"));
    assert!(step("NeverBegan", "ghost").time_ns < digger.time_ns);
    let limit = |name, limit: &'static str| {
        let rows = watch.said.iter();
        let rows = rows.filter(move |row| row.data["limit"] == limit);
        rows.filter(move |row| row.name.as_deref() == Some(name))
    };
    let mut lost = 0;
    for row in limit("Dropped", "N3") {
        assert_eq!(row.data["steps"], json!(["busy", "digger"]));
        assert_eq!(row.label, Some(digger.id));
        lost += 1;
    }
    assert!(lost > 100);
    let full = limit("Full", "N3").next().unwrap();
    assert_eq!(
        (full.cause, full.label, &full.data["steps"]),
        (None, Some(digger.id), &json!(["busy", "digger"]))
    );
    // It is free again only after the step, which has no part in that any more.
    let free = limit("Free", "N3").next().unwrap();
    assert!(free.time_ns > over.time_ns);
    assert_eq!((free.label, &free.data["steps"]), (None, &json!(["busy"])));

    let turned_away = limit("Full", "Phones").next().unwrap();
    assert_eq!(turned_away.data["steps"], json!(["fewer"]));
    let fewer = step("Began", "fewer").id;
    assert_eq!(turned_away.label, Some(fewer));
    // Each refusal says so too, and what the gNB does then has the label of the step.
    let refused: BTreeSet<_> = limit("Refused", "Phones").map(|row| row.cause).collect();
    let rows = || watch.said.iter();
    let rejected = rows().filter(|row| row.name.as_deref() == Some("PhoneRejected"));
    assert_eq!(
        rejected.map(|row| row.cause).collect::<BTreeSet<_>>(),
        refused
    );
    assert!(refused.len() > 1 && !refused.contains(&None));
    for row in rows().filter(|row| row.node == "village" && refused.contains(&row.cause)) {
        assert_eq!(row.label, Some(fewer), "{}", row.id);
        if row.kind == "limit" {
            assert_eq!(row.data, json!({"limit": "Phones", "steps": ["fewer"]}));
        }
    }

    // The cell of the village gets full by itself.
    let full = limit("Full", "Downlink").next().unwrap();
    assert_eq!(
        (full.label, &full.data),
        (None, &json!({"limit": "Downlink"}))
    );

    // What only waits says where, and gets no label from that.
    let digger = digger.time_ns..over.time_ns;
    let received = watch.said.iter().filter(|row| row.kind == "received");
    let mut waited = received.filter(|row| row.data["waited"]["N3"].is_u64());
    let row =
        waited.find(|row| row.node == "town" && digger.contains(&(row.time_ns - 100_000_000)));
    let row = row.unwrap();
    assert_eq!(row.data["steps"], json!(["busy", "digger"]));
}

/// A function hears that it has too much to do, and does something about it. All that goes back to the step.
#[test]
fn what_a_full_function_does_has_the_label_of_the_step_that_filled_it() {
    let yaml = "format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"]}
gnbs: {g: {id: 000001/24, tracking_area: \"000001\"}}
phones: {}
groups: {crowd: {count: 30, first_supi: imsi-999700000000001, gnbs: [g]}}
timeline:
  join: {at: 1s, who: crowd, do: register}
  slow: {at: 4s, for: 2s, who: smf, do: change_limits, time: 100ms, fault: true}
  open: {at: 5s, who: crowd, do: open_session, over: 1s}
capture: {interfaces: []}
stop: {at: 20s}";
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut watch = Watch {
        rows: Rows::new(scenario.named_steps(), Places::default()),
        names: simulation.names.clone(),
        said: Vec::new(),
    };
    simulation
        .sim
        .run_until(Time::from_nanos(20_000_000_000), &mut watch);

    let named = |name| {
        let rows = watch.said.iter();
        rows.filter(move |row| row.name.as_deref() == Some(name))
    };
    let began = named("Began").find(|row| row.data["step"] == "slow");
    let began = began.unwrap().id;
    let mut heard = named("Overloaded");
    for (name, label) in [("Full", Some(began)), ("Free", None)] {
        let said = named(name).next().unwrap();
        assert_eq!((said.node.as_str(), said.label), ("smf", label), "{name}");
        let row = heard.next().unwrap();
        assert_eq!((row.cause, row.label), (Some(said.id), label), "{name}");
    }
    assert!(heard.next().is_none());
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
        delay: Random::Fixed(100_000_000),
        queue: None,
        phones: None,
    };
    let limits = NetworkLimits {
        cells: gnbs.map(|(id, _)| (id, limits)).collect(),
        ..NetworkLimits::default()
    };
    simulation.limit(&limits, Duration::from_millis(100));
    let mut watch = Watch {
        rows: Rows::new(simulation.steps.clone(), Places::default()),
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

/// Cameras send and get too much for their slice during a step that is a fault, and get too much for a phone during
/// another one. What an upload sends is always too much.
const RATES: &str = include_str!("rates.yaml");

#[test]
fn the_tables_say_what_was_more_than_a_rate() {
    let scenario = Scenario::parse(RATES).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut watch = Watch {
        rows: Rows::new(simulation.steps.clone(), places(&scenario)),
        names: simulation.names.clone(),
        said: Vec::new(),
    };
    simulation
        .sim
        .run_until(Time::from_nanos(40_000_000_000), &mut watch);
    // Nobody can say how much arrives then.
    assert_eq!(simulation.outcome().1, Vec::<String>::new());

    let dropped = || watch.said.iter().filter(|row| row.kind == "limit");
    let step = |name: &str| {
        let mut rows = watch.said.iter().filter(|row| row.kind == "step");
        rows.find(|row| row.data["step"] == name).unwrap()
    };
    let slow = Some(step("slow").id);
    let mut kinds = BTreeMap::<_, (u64, u64, u64)>::new();
    for row in dropped() {
        assert_eq!(row.name.as_deref(), Some("Dropped"));
        let text = |key: &str| row.data[key].to_string();
        let what = [&row.node, &text("limit"), &text("way"), &text("slice")].map(Clone::clone);
        let peer = (row.node == "gnb-1").then_some("camera-1");
        assert_eq!(row.peer.as_deref(), peer);
        let kind = (what, text("steps"), row.label);
        let (first, last, packets) = kinds.entry(kind).or_insert((row.time_ns, 0, 0));
        *first = row.time_ns.min(*first);
        *last = row.time_ns;
        *packets += row.data["amount"]["packets"].as_u64().unwrap();
    }
    let found: Vec<_> = kinds.keys().cloned().collect();
    let kind = |what: [&str; 4], steps: &str, label: Option<u64>| {
        let [node, limit, way, slice] = what;
        let quoted = |text: &str| format!("\"{text}\"");
        let what = [node.to_owned(), quoted(limit), quoted(way), quoted(slice)];
        (what, steps.to_owned(), label)
    };
    let expected = [
        kind(
            ["camera-1", "SessionRate", "Uplink", "1"],
            "[\"slow\"]",
            slow,
        ),
        kind(["gnb-1", "PhoneRate", "Downlink", "1"], "[\"tight\"]", None),
        kind(["upf", "SessionRate", "Downlink", "1"], "[\"slow\"]", slow),
        kind(["upf", "SessionRate", "Downlink", "2"], "[\"low\"]", None),
        // The step is about the other direction.
        kind(["upload-1", "SessionRate", "Uplink", "2"], "null", None),
    ];
    assert_eq!(found, expected);
    for (kind, from, to) in [(0, 10, 20), (1, 25, 35), (2, 10, 20)] {
        let (first, last, packets) = kinds[&expected[kind]];
        let seconds = |time| time / 1_000_000_000;
        assert!(seconds(first) >= from && seconds(last) <= to, "{kind}");
        assert!(packets > 100, "{kind}: {packets}");
    }
    // In two seconds, 50 Mbit/s are 12,500,000 octets, so 9,204 packets.
    let (_, _, packets) = kinds[&expected[4]];
    assert_eq!(packets % (10_000 - 9_204), 0);
}

/// The call of the first phone is more than its flow may carry. The operator gives such a flow to the other
/// one too for a while, and by mistake one that is even smaller.
const FLOWS: &str = "format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"], pcf: {}}
gnbs: {gnb-1: {id: 000001/24, tracking_area: \"000001\"}}
contracts:
  plain: {}
  caller: {flows: {call: {streams: [talk], five_qi: 1, guaranteed: {uplink: 1Mbps, downlink: 1Mbps},
    highest: {uplink: 1Mbps, downlink: 1Mbps}}}}
phones: {}
profiles:
  person:
    open_session_after: 100ms
    traffic:
      mail: {every: 1s, uplink: {packets: 10, octets: 1000}, downlink: {packets: 10, octets: 1000}}
      talk: {every: 1s, uplink: {packets: 200, octets: 1000}, downlink: {packets: 200, octets: 1000}}
groups:
  first: {count: 1, first_supi: imsi-999700000000001, gnbs: [gnb-1], profile: person, contract: caller}
  other: {count: 1, first_supi: imsi-999700000000002, gnbs: [gnb-1], profile: person, contract: plain}
timeline:
  start: {at: 0s, who: [first, other], do: register}
  small: {at: 10s, for: 10s, who: pcf, do: change_policy, fault: true, flows: {tiny: {streams: [talk], five_qi: 1,
    guaranteed: {uplink: 100kbps, downlink: 100kbps}, highest: {uplink: 100kbps, downlink: 100kbps}}}}
capture: {interfaces: []}
stop: {at: 30s}
";

#[test]
fn the_tables_name_the_flow_that_was_full() {
    let scenario = Scenario::parse(FLOWS).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut watch = Watch {
        rows: Rows::new(simulation.steps.clone(), places(&scenario)),
        names: simulation.names.clone(),
        said: Vec::new(),
    };
    simulation
        .sim
        .run_until(Time::from_nanos(30_000_000_000), &mut watch);
    assert_eq!(simulation.outcome().1, Vec::<String>::new());

    let mut steps = watch.said.iter().filter(|row| row.kind == "step");
    let small = steps.find(|row| row.data["step"] == "small").unwrap().id;
    let mut kinds = BTreeMap::<_, (u64, u64)>::new();
    for row in watch.said.iter().filter(|row| row.kind == "limit") {
        assert_eq!(row.data["limit"], "FlowRate", "{}", row.data);
        assert!(row.data["qfi"].as_u64() > Some(1), "{}", row.data);
        let text = |key: &str| row.data[key].to_string();
        let what = [&row.node, &text("way"), &text("flow"), &text("steps")].map(Clone::clone);
        let what = (what, row.peer.clone(), row.label);
        let (first, last) = kinds.entry(what).or_insert((row.time_ns, 0));
        *first = row.time_ns.min(*first);
        *last = row.time_ns;
    }
    let kind = |node: &str, way: &str, flow: &str, peer: Option<&str>| {
        let is_small = flow == "tiny";
        let steps = if is_small { "[\"small\"]" } else { "null" };
        let what = [
            node.to_owned(),
            format!("\"{way}\""),
            format!("\"{flow}\""),
            steps.to_owned(),
        ];
        (what, peer.map(ToOwned::to_owned), is_small.then_some(small))
    };
    let expected = [
        kind("gnb-1", "Uplink", "call", Some("first-1")),
        kind("gnb-1", "Uplink", "tiny", Some("first-1")),
        kind("gnb-1", "Uplink", "tiny", Some("other-1")),
        kind("upf", "Downlink", "call", None),
        kind("upf", "Downlink", "tiny", None),
    ];
    assert_eq!(kinds.keys().cloned().collect::<Vec<_>>(), expected);
    for ((what, ..), (first, last)) in &kinds {
        if what[2].contains("tiny") {
            let seconds = [first, last].map(|time| time / 1_000_000_000);
            assert!(seconds[0] >= 10 && seconds[1] <= 20, "{what:?} {seconds:?}");
        }
    }
}

/// Only the newest step has an effect on a rate, so a row does not have the label of an older fault then.
#[test]
fn a_row_names_the_step_that_sets_the_rate() {
    let steps = "timeline:
  mistake: {at: 10s, for: 20s, who: pcf, do: change_policy, slice: \"1\", session_rate: {downlink: 400kbps}, fault: true}
  repair: {at: 15s, for: 10s, who: pcf, do: change_policy, slice: \"1\", session_rate: {uplink: 9Mbps, downlink: 800kbps}}
  start: {at: 1s, who: [camera, upload], do: register}
  other: {at: 16s, for: 5s, who: pcf, do: change_policy, slice: \"1\", session_rate: {uplink: 8Mbps}}
capture:";
    let (before, rest) = RATES.split_once("timeline:").unwrap();
    let (_, after) = rest.split_once("capture:").unwrap();
    let scenario = Scenario::parse(&format!("{before}{steps}{after}")).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut watch = Watch {
        rows: Rows::new(simulation.steps.clone(), places(&scenario)),
        names: simulation.names.clone(),
        said: Vec::new(),
    };
    simulation
        .sim
        .run_until(Time::from_nanos(40_000_000_000), &mut watch);
    let mut found = BTreeMap::<_, (u64, u64)>::new();
    for row in &watch.said {
        if row.kind == "limit" && row.data["slice"] == "1" {
            let second = row.time_ns / 1_000_000_000;
            let kind = (row.data["steps"].to_string(), row.label.is_some());
            let (_, last) = found.entry(kind).or_insert((second, second));
            *last = second;
        }
    }
    let of = |step: &str, has_label| ((format!("[\"{step}\"]"), has_label), ());
    let expected = [of("mistake", true), of("repair", false)];
    assert!(
        found.keys().eq(expected.iter().map(|(kind, ())| kind)),
        "{found:?}"
    );
    let repaired = found[&expected[1].0];
    assert!(repaired.0 >= 15 && repaired.1 < 25, "{found:?}");
}

/// Reads the rows from an event on, and only follows what comes before it.
struct Late {
    history: History,
    names: BTreeMap<NodeId, String>,
    from: u64,
    rows: Vec<(u64, Option<String>)>,
}

impl Observer<AnyNode> for Late {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let id = event.id.as_u64();
        if id < self.from {
            self.history.follow(event);
            return;
        }
        let row = self.history.next(event, &self.names).expect("a row");
        self.rows.extend(row.map(|row| (id, row.content.data)));
    }
}

/// What waited when somebody begins to read says so when it arrives, and nothing else does.
#[test]
fn rows_say_what_waited_before_somebody_read_them() {
    let yaml = include_str!("../../../../scenarios/traffic.yaml");
    let scenario = Scenario::parse(yaml).unwrap();
    let read = |from| {
        let mut simulation = Simulation::new(&scenario).unwrap();
        let nodes = simulation.sim.nodes();
        let mut gnbs = nodes.filter(|(_, node)| matches!(node, AnyNode::Gnb(_)));
        let limits = CellLimits {
            downlink: None,
            uplink: NonZeroU64::new(5_000_000),
            delay: Random::default(),
            queue: Some(100_000),
            phones: None,
        };
        let cells = BTreeMap::from([(gnbs.next().unwrap().0, limits)]);
        drop(gnbs);
        let limits = NetworkLimits {
            cells,
            ..NetworkLimits::default()
        };
        simulation.limit(&limits, Duration::from_millis(100));
        let mut late = Late {
            history: History::new(&scenario, &simulation),
            names: simulation.names.clone(),
            from,
            rows: Vec::new(),
        };
        let end = Time::from_nanos(10_000_000_000);
        simulation.sim.run_until(end, &mut late);
        late.rows
    };
    let all = read(0);
    let waited = all.iter().filter(|(_, data)| {
        let data = data.as_deref();
        data.is_some_and(|data| data.contains("\"waited\":{"))
    });
    let waited: Vec<u64> = waited.map(|(id, _)| *id).collect();
    assert!(waited.len() > 10, "{waited:?}");
    let first = all[0].0;
    for from in waited.iter().step_by(waited.len() / 8 + 1) {
        assert!(*from > first);
        let rest: Vec<_> = all.iter().filter(|(id, _)| id >= from).cloned().collect();
        assert_eq!(read(*from), rest);
    }
}

const TWO_FLOWS: &str = "format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"], pcf: {}}
gnbs: {gnb-1: {id: 000001/24, tracking_area: \"000001\"}}
limits: {links: {n2: {delay: 500ms}}}
contracts:
  plain: {}
phones: {}
profiles:
  person:
    open_session_after: 100ms
    traffic:
      mail: {every: 1s, uplink: {packets: 200, octets: 1000}, downlink: {packets: 10, octets: 1000}}
      talk: {every: 1s, uplink: {packets: 200, octets: 1000}, downlink: {packets: 200, octets: 1000}}
groups:
  first: {count: 1, first_supi: imsi-999700000000001, gnbs: [gnb-1], profile: person, contract: plain}
timeline:
  start: {at: 0s, who: first, do: register}
  one: {at: 10s, for: 6s, who: pcf, do: change_policy, flows: {early: {streams: [talk], five_qi: 1, guaranteed: &r {uplink: 100kbps, downlink: 100kbps}, highest: *r}}}
  two: {at: 22s, for: 6s, who: pcf, do: change_policy, flows: {late: {streams: [mail], five_qi: 1, guaranteed: *r, highest: *r}}}
capture: {interfaces: []}
stop: {at: 32s}
";

/// The next flow gets the number of the one before. While the gNB knows it already and the SMF does not know that,
/// nobody can say its name, and that of the other one would be wrong.
#[test]
fn a_flow_never_has_the_name_of_an_earlier_one() {
    let scenario = Scenario::parse(TWO_FLOWS).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut watch = Watch {
        rows: Rows::new(simulation.steps.clone(), places(&scenario)),
        names: simulation.names.clone(),
        said: Vec::new(),
    };
    let end = Time::from_nanos(32_000_000_000);
    simulation.sim.run_until(end, &mut watch);
    let rows = watch.said.iter().filter(|row| row.kind == "limit");
    let mut names = BTreeMap::<_, BTreeSet<_>>::new();
    for row in rows {
        let is_second = row.time_ns > 20_000_000_000;
        let name = row.data["flow"].as_str().map(ToOwned::to_owned);
        names.entry(is_second).or_default().insert(name);
    }
    let some = |name: &str| Some(name.to_owned());
    let expected = [
        (false, BTreeSet::from([some("early")])),
        (true, BTreeSet::from([None, some("late")])),
    ];
    assert_eq!(names, BTreeMap::from(expected));
}
