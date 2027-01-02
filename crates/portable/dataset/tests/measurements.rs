//! Compares the measurements of whole runs with what happened in them.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_dataset::{CurrentMetrics, Recorder};
use rusty_core_node::{EventId, EventKind, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde_json::{Value, json};

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const TRAFFIC: &str = include_str!("../../../../scenarios/traffic.yaml");
const CHAINED: &str = include_str!("../../../../scenarios/chained-upfs.yaml");
const SEVERAL_UPFS: &str = include_str!("../../../../scenarios/several-upfs.yaml");
const CROWDED: &str = include_str!("../../../../scenarios/crowded-cell.yaml");
const FAULTS: &str = include_str!("../../../../scenarios/faults.yaml");
const SECOND: u64 = 1_000_000_000;

/// What Prometheus gets that asks after each second.
struct Asking<R> {
    recorder: R,
    current: CurrentMetrics,
}

impl<R: Observer<AnyNode>> Observer<AnyNode> for Asking<R> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.recorder.event(event);
        self.current.event(event);
    }
}

struct Run {
    /// By the second.
    pages: Vec<String>,
    /// What happened, without the measurements.
    events: Vec<Value>,
    measured: Vec<Value>,
    metrics: String,
}

fn run(yaml: &str) -> Run {
    // Lines of JSON are easier to read here.
    let yaml = &changed(yaml, "\ncapture:", "\ncapture:\n  tables: [jsonl]");
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let (names, addresses) = (&simulation.names, &simulation.addresses);
    let create = |_: &str| Ok(Vec::new());
    let mut asking = Asking {
        recorder: Recorder::new(&scenario, yaml, names.clone(), addresses.clone(), create).unwrap(),
        current: CurrentMetrics::default(),
    };
    let end = Time::ZERO.after(scenario.stop.at);
    let mut pages = Vec::new();
    while simulation.sim.now() < end {
        let next = simulation.sim.now().after(Duration::from_secs(1)).min(end);
        simulation.sim.run_until(next, &mut asking);
        pages.extend(asking.current.take_changed(names));
        assert_eq!(asking.current.take_changed(names), None);
    }
    let waiting = asking.recorder.waiting();
    let mut files = asking.recorder.finish(Some(&simulation)).unwrap().files;
    assert_eq!(files["metrics.txt"].len() as u64, waiting);
    let jsonl = String::from_utf8(files.remove("events.jsonl").unwrap()).unwrap();
    let rows = jsonl
        .lines()
        .map(|line| serde_json::from_str(line).unwrap());
    let rows: Vec<Value> = rows.collect();
    let times: Vec<_> = rows.iter().map(|row| row["time_ns"].as_u64()).collect();
    assert!(times.is_sorted(), "the rows are not in the order of time");
    let (measured, events): (Vec<_>, _) =
        (rows.into_iter()).partition(|row| row["kind"] == "measured");
    for row in &measured {
        if row["data"]["limit"].is_string() {
            // What is 0 has no cause, and everything else has one.
            assert_eq!(row["cause"].is_null(), row["data"]["value"] == 0, "{row}");
        }
    }
    Run {
        pages,
        events,
        measured,
        metrics: String::from_utf8(files.remove("metrics.txt").unwrap()).unwrap(),
    }
}

fn changed(yaml: &str, from: &str, to: &str) -> String {
    assert_eq!(yaml.matches(from).count(), 1, "{from}");
    yaml.replace(from, to)
}

impl Run {
    /// The values of a measurement, each with the end of its interval in seconds.
    fn values(&self, name: &str) -> Vec<(u64, u64)> {
        let rows = self.measured.iter().filter(|row| row["name"] == name);
        rows.map(|row| {
            let end = row["time_ns"].as_u64().unwrap();
            assert_eq!(end % SECOND, 0);
            (end / SECOND, row["data"]["value"].as_u64().unwrap())
        })
        .collect()
    }

    /// The event that a measurement names for the interval that ends at `end`, in seconds.
    fn cause(&self, name: &str, end: u64) -> &Value {
        let mut rows = self.measured.iter();
        let row = rows.find(|row| row["name"] == name && row["time_ns"] == end * SECOND);
        let cause = &row.unwrap()["cause"];
        self.events.iter().find(|row| row["id"] == *cause).unwrap()
    }
}

#[test]
fn a_ping_is_measured() {
    let run = run(PING);
    let each = |values: [u64; 5]| -> Vec<_> { (1..).zip(values).collect() };
    for (name, values) in [
        // What happens at the end of an interval belongs to it, but was there for no time.
        ("RM.RegisteredSubNbrMean", [0, 1, 1, 1, 1]),
        ("RM.RegisteredSubNbrMax", [1, 1, 1, 1, 1]),
        ("RM.RegInitReq", [1, 0, 0, 0, 0]),
        ("RM.RegInitSucc", [1, 0, 0, 0, 0]),
        ("SM.SessionNbrMean", [0, 0, 1, 1, 1]),
        ("SM.SessionNbrMax", [0, 1, 1, 1, 1]),
        ("SM.PduSessionCreationReq", [0, 1, 0, 0, 0]),
        ("SM.PduSessionCreationSucc", [0, 1, 0, 0, 0]),
        ("GTP.InDataPktN3UPF", [0, 0, 1, 1, 0]),
        ("GTP.OutDataPktN3UPF", [0, 0, 1, 1, 0]),
        // 84 octets of IP, and 16 for GTP-U.
        ("GTP.InDataOctN3UPF", [0, 0, 100, 100, 0]),
        ("GTP.OutDataOctN3UPF", [0, 0, 100, 100, 0]),
    ] {
        assert_eq!(run.values(name), each(values), "{name}");
    }
    // Nodes take no time, and there is no value when nothing was timed.
    assert_eq!(run.values("RM.RegTimeMean.InitialReg"), [(1, 0)]);
    assert_eq!(run.values("SM.PduSessionTimeMax"), [(2, 0)]);
    assert_eq!(run.values("SM.PduSessionCreationFail"), []);

    assert_eq!(
        run.cause("RM.RegisteredSubNbrMean", 5)["name"],
        "RegisteredPhones"
    );
    assert_eq!(
        run.cause("RM.RegInitReq", 1)["name"],
        "RegistrationRequested"
    );
    let sessions = run.cause("SM.PduSessionCreationReq", 2);
    assert_eq!(sessions["kind"], "received");
    assert_eq!(sessions["name"], "CreateSmContext");
    let first = run.measured.iter().find(|row| row["node"] == "smf");
    let first = first.unwrap();
    assert_eq!(
        *first,
        json!({ "id": first["id"], "time_ns": SECOND, "node": "smf", "kind": "measured", "name": "SM.SessionNbrMean",
            "data": { "value": 0, "interval_ns": SECOND, "slice": "1" } })
    );
}

/// What the UPFs measure adds up to what the gNBs sent, and each says how much of it was its own.
#[test]
fn each_upf_is_measured() {
    let run = run(SEVERAL_UPFS);
    for (upf, gnb) in [("edge", "west"), ("central", "east")] {
        let of_upf = |name: &str| {
            let rows =
                (run.measured.iter()).filter(|row| row["node"] == upf && row["name"] == name);
            let values = rows.map(|row| row["data"]["value"].as_u64().unwrap());
            (values.clone().count(), values.sum::<u64>())
        };
        let packets = run.events.iter().filter(|row| {
            row["kind"] == "received" && row["node"] == upf && row["interface"] == "n3"
        });
        let from_gnb = packets.clone().filter(|row| row["peer"] == gnb).count() as u64;
        assert_eq!(packets.count() as u64, from_gnb);
        assert!(from_gnb > 0);
        assert_eq!(of_upf("GTP.InDataPktN3UPF"), (30, from_gnb), "{upf}");
        assert!(run.metrics.contains(&format!("{{node=\"{upf}\"}}")));
    }
}

impl Run {
    /// Everything that this node measured under this name, added up.
    fn sum(&self, node: &str, name: &str) -> u64 {
        let rows = self.measured.iter();
        let rows = rows.filter(|row| row["node"] == node && row["name"] == name);
        rows.map(|row| row["data"]["value"].as_u64().unwrap()).sum()
    }

    /// How many user packets these events are about. What arrives as it was sent does not say it again.
    fn packets(&self, is_one: impl Fn(&Value) -> bool) -> u64 {
        let by_id: BTreeMap<_, _> = self
            .events
            .iter()
            .map(|row| (row["id"].as_u64(), row))
            .collect();
        let rows = self.events.iter().filter(|row| is_one(row));
        rows.map(|mut row| {
            loop {
                let data = &row["data"];
                // Of a burst that did not fit completely, the rest goes on.
                let packets = [&data["stands_for"], &data["rest"]].map(|it| it["packets"].as_u64());
                if let Some(packets) = packets.into_iter().flatten().next() {
                    return packets;
                }
                if row["kind"] == "sent" {
                    return 1;
                }
                row = by_id[&row["cause"].as_u64()];
            }
        })
        .sum()
    }
}

/// What gNBs and UPFs send on N3 arrives or is lost, because the link is full or because of a fault.
#[test]
fn what_is_lost_between_gnbs_and_upfs_is_measured() {
    let faults = "timeline:
  wire: {at: 6s, for: 1s, who: {interface: n3}, do: drop, chance: \"30%\"}
";
    let yaml = changed(CROWDED, "timeline:\n", faults);
    let run = run(&yaml);
    let on_n3 = |row: &Value, kind: &str, node: &str, peer: &str| {
        row["interface"] == "n3"
            && row["kind"] == kind
            && row["node"] == node
            && row["peer"] == peer
    };
    let gnbs = ["town", "village"];
    let count = |kind: &str, ends: &dyn Fn(&str) -> [String; 2]| -> Vec<u64> {
        let gnbs = gnbs.iter().map(|gnb| ends(gnb));
        gnbs.map(|[node, peer]| run.packets(|row| on_n3(row, kind, &node, &peer)))
            .collect()
    };
    let to_gnb = |gnb: &str| ["upf".to_owned(), gnb.to_owned()];
    let from_gnb = |gnb: &str| [gnb.to_owned(), "upf".to_owned()];
    let sent_down = count("sent", &to_gnb);
    let came_down = count("received", &from_gnb);
    let sent_up: u64 = count("sent", &from_gnb).iter().sum();
    let came_up: u64 = count("received", &to_gnb).iter().sum();
    assert_eq!(run.sum("upf", "GTP.InDataPktN3UPF"), came_up);
    assert_eq!(
        run.sum("upf", "GTP.OutDataPktN3UPF"),
        sent_down.iter().sum::<u64>()
    );

    let mut lost_down = 0;
    for ((gnb, sent), came) in gnbs.iter().zip(sent_down).zip(came_down) {
        let lost = run.sum(gnb, "GTP.InDataPktPacketLossN3gNB");
        assert!(lost > 1000, "{gnb}: {lost}");
        assert_eq!(sent, came + lost, "{gnb}");
        lost_down += lost;
    }
    assert_eq!(run.sum("upf", "GTP.OutDataPktPacketLossN3UPF"), lost_down);
    let lost_up = run.sum("upf", "GTP.InDataPktPacketLossN3UPF");
    assert!(lost_up > 100, "{lost_up}");
    assert_eq!(sent_up, came_up + lost_up);
}

/// Two pings at once, over a cell that needs 6.72 ms for each of their packets, and a UPF that needs 10 ms.
#[test]
fn waiting_is_measured() {
    let limits = "gnbs:\n  gnb-1:\n    limits: {cell: {downlink: 100kbps}}";
    let yaml = changed(PING, "gnbs:\n  gnb-1:", limits);
    let yaml = changed(&yaml, "at: 4s", "at: 3s");
    let of_cell = run(&yaml);
    let functions = "limits: {functions: {upf: {user_plane: {packets: 100}}}}\n\ngnbs:\n";
    let of_upf = run(&changed(
        &changed(PING, "gnbs:\n", functions),
        "at: 4s",
        "at: 3s",
    ));
    for (run, name, limit, value) in [
        // The first packet is there for 6.72 ms, and the second one for twice as long.
        (&of_cell, "DRB.AirIfDelayDl", None, 101),
        (&of_cell, "RRU.PrbTotDl", None, 1),
        (&of_cell, "Limit.QueueMax", Some("Downlink"), 2 * 84),
        // 84 octets for 13.44 ms and 84 for 6.72 ms, of one second.
        (&of_cell, "Limit.QueueMean", Some("Downlink"), 2),
        (&of_cell, "Limit.WaitMean", Some("Downlink"), 3360),
        (&of_cell, "Limit.WaitMax", Some("Downlink"), 6720),
        (&of_cell, "Limit.Dropped", Some("Downlink"), 0),
        // Two packets in each direction.
        (&of_upf, "Limit.Use", Some("UserPlane"), 4),
        (&of_upf, "Limit.WaitMax", Some("UserPlane"), 10_000),
    ] {
        let mut rows = run.measured.iter();
        let row = rows.find(|row| row["name"] == name && row["time_ns"] == 4 * SECOND);
        let row = row.unwrap_or_else(|| panic!("{name}"));
        assert_eq!(row["data"]["value"], value, "{name}");
        assert_eq!(row["data"]["limit"], json!(limit), "{name}");
        // What is 0 has no cause.
        assert_eq!(row["cause"].is_null(), value == 0, "{name}");
    }
    // What has no limit is not measured.
    let mut names = of_upf.measured.iter().map(|row| &row["name"]);
    assert!(names.all(|name| name != "RRU.PrbTotDl"));
    let line = "\nrusty_core_limit_waitmax{node=\"gnb-1\",limit=\"Downlink\"} 6720 4.000000000\n";
    assert!(of_cell.metrics.contains(line), "{}", of_cell.metrics);
}

/// The packets that each limit dropped, by its node, its name and the other end. The measurements and the events have to
/// agree, also about which was the last one of an interval.
fn same_drops(run: &Run) -> BTreeMap<[String; 3], u64> {
    let of = |row: &Value| {
        let of = [&row["node"], &row["data"]["limit"], &row["peer"]];
        of.map(|name| name.as_str().unwrap_or_default().to_owned())
    };
    let dropped = |rows: &[Value], name: &str, count: &dyn Fn(&Value) -> u64| {
        let mut dropped = BTreeMap::<_, u64>::new();
        for row in rows.iter().filter(|row| row["name"] == name) {
            let mut of = of(row);
            if row["data"]["limit"] != "N3" {
                // There, the other end is a phone.
                of[2].clear();
            }
            *dropped.entry(of).or_default() += count(row);
        }
        dropped.retain(|_, packets| *packets > 0);
        dropped
    };
    let of_events = dropped(&run.events, "Dropped", &|row| {
        row["data"]["amount"]["packets"].as_u64().unwrap()
    });
    let measured = dropped(&run.measured, "Limit.Dropped", &|row| {
        row["data"]["value"].as_u64().unwrap()
    });
    assert_eq!(measured, of_events);
    let key = |row: &Value| {
        let mut key = of(row);
        if row["data"]["limit"] != "N3" {
            key[2].clear();
        }
        key
    };
    let rows = run.measured.iter();
    for row in rows.filter(|row| row["name"] == "Limit.Dropped" && row["data"]["value"] != 0) {
        let mut before = run.events.iter().rev().filter(|event| {
            event["name"] == "Dropped"
                && event["time_ns"].as_u64() <= row["time_ns"].as_u64()
                && key(event) == key(row)
        });
        assert_eq!(row["cause"], before.next().unwrap()["cause"], "{row}");
    }
    measured
}

/// A limit that ends with its step, in the middle of an interval, still says what it did in it.
#[test]
fn a_limit_that_ends_is_measured() {
    let limits = "timeline:
  narrow: {at: 6500ms, for: 1200ms, who: {interface: n3, from: upf}, do: change_limits, rate: 1Mbps, queue: 20kB}
  again: {at: 7900ms, for: 1s, who: {interface: n3, from: upf}, do: change_limits, rate: 1Mbps, queue: 20kB}
";
    let run = run(&changed(TRAFFIC, "timeline:\n", limits));
    let dropped = same_drops(&run);
    assert!(dropped.values().sum::<u64>() > 0, "{dropped:?}");
    let used = run.measured.iter().filter(|row| row["name"] == "Limit.Use");
    let ends = used.map(|row| row["time_ns"].as_u64().unwrap() / SECOND);
    assert_eq!(ends.collect::<Vec<_>>(), [7, 8, 9]);
}

const BURST: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
limits: LIMITS
gnbs: {gnb-1: {id: 000001/24, tracking_area: "000001"}}
phones: {}
groups:
  one:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb-1]
    real_packets: "REAL"
    traffic: {app: {every: 10s, uplink: {packets: UP, octets: 1000}, downlink: {packets: 10, octets: 1000}}}
timeline:
  start: {at: 1s, who: one, do: register}
  open: {at: 2s, who: one, do: open_session}
  END
capture:
  interfaces: []
stop: {at: 16s}
"#;

/// The rows of a run with the traffic of `BURST`: node, name, second and value.
fn rows_about_limits(limits: &str, real: &str, end: &str) -> Vec<(String, String, u64, u64)> {
    rows_about(BURST, limits, real, end)
}

fn rows_about(yaml: &str, limits: &str, real: &str, end: &str) -> Vec<(String, String, u64, u64)> {
    let yaml = changed(&changed(yaml, "LIMITS", limits), "REAL", real);
    let yaml = changed(
        &yaml,
        "UP",
        if limits.contains("uplink") { "10" } else { "1" },
    );
    let run = run(&changed(&yaml, "END", end));
    let rows = run.measured.iter();
    let rows = rows.filter(|row| row["data"]["limit"].is_string());
    rows.map(|row| {
        let text = |key: &str| row[key].as_str().unwrap().to_owned();
        let second = row["time_ns"].as_u64().unwrap() / SECOND;
        let value = row["data"]["value"].as_u64().unwrap();
        (text("node"), text("name"), second, value)
    })
    .collect()
}

/// It makes no difference for the times whether something stands for ten packets, or each of them is there.
#[test]
fn the_packets_of_a_burst_wait_as_long_as_real_ones() {
    for limits in [
        "{cell: {downlink: 8Mbps}}",
        "{cell: {uplink: 8Mbps}}",
        "{functions: {upf: {user_plane: {packets: 1000}}}}",
    ] {
        let [real, burst] = ["100%", "0%"].map(|real| {
            let rows = rows_about_limits(limits, real, "");
            ["Limit.WaitMean", "Limit.WaitMax"].map(|wanted| {
                let rows = rows.iter().filter(|(_, name, ..)| name == wanted);
                let values = rows.map(|(.., value)| *value).filter(|value| *value > 1000);
                values.collect::<Vec<_>>()
            })
        });
        assert_eq!(real, burst, "{limits}");
        // The last one waits for nine others, for a millisecond each.
        assert_eq!(burst[1], [9000], "{limits}");
    }
}

/// The delays between the UPF and phones, in tenths of a millisecond, down and up, and with real packets those that
/// the events say.
fn delays(limits: &str, real: &str) -> [Vec<(u64, u64)>; 2] {
    let yaml = changed(&changed(BURST, "LIMITS", limits), "REAL", real);
    let run = run(&changed(&changed(&yaml, "UP", "10"), "END", ""));
    let time = |row: &Value| row["time_ns"].as_u64().unwrap();
    [
        ("GTP.DelayDlPsaUpfUeMean", "upf", "one-1"),
        ("GTP.DelayUlPsaUpfUeMean", "one-1", "upf"),
    ]
    .map(|(name, first, last)| {
        let values = run.values(name);
        if real == "100%" {
            let data = |node: &str, kind: &str| {
                let rows = run.events.iter();
                let rows = rows.filter(|row| row["kind"] == kind && row["name"] == "Data");
                let rows = rows.filter(|row| row["node"] == node && row["interface"] != "n6");
                rows.map(time).collect::<Vec<_>>()
            };
            // One phone sends everything in one flow, so nothing overtakes anything.
            let (sent, received) = (data(first, "sent"), data(last, "received"));
            assert_eq!(sent.len(), received.len());
            let mut sums = BTreeMap::<u64, (u64, u64)>::new();
            for (sent, received) in sent.iter().zip(&received) {
                let (sum, count) = sums.entry(received.div_ceil(SECOND)).or_default();
                *sum += received - sent;
                *count += 1;
            }
            let means = sums.into_iter();
            let means =
                means.map(|(end, (sum, count))| (end, (sum + count * 50_000) / (count * 100_000)));
            assert_eq!(values, means.collect::<Vec<_>>(), "{name}: {limits}");
        }
        values
    })
}

#[test]
fn delays_between_upf_and_phone_are_those_of_the_packets() {
    for limits in [
        "{links: {n3: {delay: 5ms}}}",
        "{cell: {downlink: 8Mbps, uplink: 4Mbps}}",
        "{functions: {upf: {user_plane: {packets: 1000}}}}",
    ] {
        let real = delays(limits, "100%");
        let burst = delays(limits, "0%");
        assert_eq!(real, burst, "{limits}");
        assert!(real.iter().all(|values| !values.is_empty()));
    }
    // A part goes on to the next limit with its last packet, so it can be 10 ms late there.
    let limits = "{cell: {downlink: 8Mbps}, links: {n3: {rate: 16Mbps}}}";
    let [real, burst] = ["100%", "0%"].map(|real| delays(limits, real)[0][0].1);
    assert!((real..=real + 100).contains(&burst), "{real} {burst}");
}

/// Something small that comes later has waited for nothing, and nothing waits for it.
#[test]
fn a_maximum_names_what_reached_it() {
    let second = "  other:
    count: 1
    first_supi: imsi-999700000000002
    gnbs: [gnb-1]
    traffic: {app: {every: 10s, uplink: {packets: 1, octets: 1000}, downlink: {packets: 1, octets: 1000}}}
timeline:
  other: {at: 1s, who: other, do: register}
  open-other: {at: 2500ms, who: other, do: open_session}
";
    let yaml = changed(BURST, "timeline:\n", second);
    let yaml = changed(
        &changed(&yaml, "LIMITS", "{cell: {downlink: 8Mbps}}"),
        "REAL",
        "100%",
    );
    let run = run(&changed(&changed(&yaml, "UP", "1"), "END", ""));
    let time = |name| run.cause(name, 13)["time_ns"].as_u64().unwrap();
    // The burst comes at 12 s, and the small one half a second later.
    for name in ["Limit.QueueMax", "Limit.WaitMax"] {
        assert_eq!(time(name) / (SECOND / 10), 120, "{name}");
        let id = &run.cause(name, 13)["id"];
        let sent = run.events.iter().filter(|row| row["node"] == "gnb-1");
        let sent = sent.filter(|row| row["interface"] == "radio" && row["kind"] == "sent");
        let mut of_burst = sent.filter(|row| row["time_ns"] == time(name));
        assert_eq!(*id, of_burst.next_back().unwrap()["id"], "{name}");
    }
    for name in ["Limit.QueueMean", "Limit.WaitMean", "DRB.AirIfDelayDl"] {
        assert_eq!(time(name) / (SECOND / 10), 125, "{name}");
    }
}

/// A limit that is taken away for a part of an interval still names what came last, and not what came before that.
#[test]
fn a_limit_that_comes_back_names_what_came_last() {
    let often = changed(BURST, "every: 10s", "every: 100ms");
    for (limits, off) in [
        (
            "{cell: {downlink: 1Mbps, queue: 3kB}}",
            "who: gnb-1, do: change_limits, downlink: none",
        ),
        (
            "{links: {n3: {rate: 1Mbps, queue: 3kB}}}",
            "who: {interface: n3}, do: change_limits, rate: none",
        ),
        (
            "{functions: {upf: {user_plane: {packets: 100, queue: 3kB}}}}",
            "who: upf, do: change_limits, user_plane: {packets: none}",
        ),
    ] {
        let yaml = changed(&changed(&often, "LIMITS", limits), "REAL", "100%");
        let end = format!("off: {{at: 5200ms, for: 400ms, {off}}}");
        let run = run(&changed(&changed(&yaml, "UP", "1"), "END", &end));
        // This also compares the causes of what was lost.
        assert!(same_drops(&run).values().sum::<u64>() > 0, "{limits}");
        for name in ["Limit.Dropped", "Limit.QueueMean", "Limit.WaitMean"] {
            let time = run.cause(name, 6)["time_ns"].as_u64().unwrap();
            assert!(time > 5_600_000_000, "{limits} {name}: {time}");
        }
    }
}

/// Nothing new comes while a function works, and it is still busy because of what came before.
#[test]
fn what_goes_on_keeps_its_cause() {
    let limits = "limits: {functions: {amf: {at_once: 1, time: 3s}}}\n\ngnbs:\n";
    let run = run(&changed(PING, "gnbs:\n", limits));
    let busy = run.values("Limit.Use");
    let alone = busy.iter().filter(|(_, percent)| *percent == 100);
    assert!(alone.count() > 1, "{busy:?}");
}

/// With a hundredth of the phones, a function is busy for the others too.
#[test]
fn a_scaled_function_is_busy_for_phones_that_are_not_there() {
    let limits = "limits: {scale: 1%, functions: {amf: {at_once: 2, time: 30ms}}}\n\ngnbs:\n";
    let run = run(&changed(PING, "gnbs:\n", limits));
    let busy: Vec<_> = run.values("Limit.Use").into_iter().skip(1).collect();
    // Each message takes one of the two places for 3 s, and more come before that is over.
    assert!(busy.iter().any(|(_, percent)| *percent == 100), "{busy:?}");
    assert!(busy.iter().all(|(_, percent)| *percent >= 50), "{busy:?}");
}

/// Once it is done for the last one of them, it is free.
#[test]
fn a_scaled_function_is_free_after_its_work() {
    let limits = "limits: {scale: 10%, functions: {amf: {time: 10ms}}}\n\ngnbs:\n";
    let run = run(&changed(PING, "gnbs:\n", limits));
    let busy = run.values("Limit.Use");
    // After 2 s, the phone opens a data session. Its pings are nothing for the AMF.
    assert!(
        busy.iter().any(|&(end, percent)| end == 3 && percent > 0),
        "{busy:?}"
    );
    assert!(busy.ends_with(&[(4, 0), (5, 0)]), "{busy:?}");
}

/// It has nothing to do any more after a restart.
#[test]
fn a_scaled_function_that_restarts_is_not_busy() {
    let limits = "limits: {scale: 1%, functions: {amf: {time: 30ms}}}\n\ngnbs:\n";
    let yaml = changed(PING, "gnbs:\n", limits);
    let crash = "timeline:\n  crash: {at: 2s, who: amf, do: restart}\n";
    let run = run(&changed(&yaml, "timeline:\n", crash));
    let busy = run.values("Limit.Use");
    // The first message of the phone takes its place for 3 s, from 1 s on. Then only a gNB comes back.
    let after = busy.iter().find(|(end, _)| *end == 3);
    assert!(busy.contains(&(2, 100)), "{busy:?}");
    assert!(after.is_some_and(|(_, percent)| *percent < 10), "{busy:?}");
}

/// Also if nothing is sent any more that could notice it, or only much later.
#[test]
fn a_limit_has_no_rows_after_its_end() {
    let change = |who, limits| format!("off: {{at: 14500ms, {who}, do: change_limits, {limits}}}");
    let to_gnb = "who: {interface: n3, from: upf}";
    for (limits, end) in [
        (
            "{cell: {downlink: 8Mbps}}",
            change("who: gnb-1", "downlink: none"),
        ),
        ("{links: {n3: {rate: 8Mbps}}}", change(to_gnb, "rate: none")),
        (
            "{functions: {amf: {at_once: 1, time: 1ms}}}",
            change("who: amf", "time: 0ms"),
        ),
        (
            "{functions: {upf: {user_plane: {packets: 1000}}}}",
            change("who: upf", "user_plane: {packets: none}"),
        ),
    ] {
        let last = |end: &str| {
            let rows = rows_about_limits(limits, "0%", end);
            // On N3, the other direction goes on.
            let rows = rows
                .iter()
                .filter(|(node, ..)| !limits.contains("n3") || node == "upf");
            rows.map(|(_, _, second, _)| *second).max()
        };
        assert_eq!(last(""), Some(16), "{limits}");
        let ended = last(&end).unwrap();
        assert!(ended <= 15, "{limits}: {ended}");
    }
    // The bursts come at 7 s and 12 s.
    let more = changed(BURST, "every: 10s", "every: 5s");
    for (limits, end) in [
        (
            "{cell: {downlink: 8Mbps}}",
            "who: gnb-1, do: change_limits, downlink: none",
        ),
        (
            "{links: {n3: {rate: 8Mbps}}}",
            "who: {interface: n3}, do: change_limits, rate: none",
        ),
        (
            "{functions: {upf: {user_plane: {packets: 1000}}}}",
            "who: upf, do: change_limits, user_plane: {packets: none}",
        ),
    ] {
        for real in ["0%", "100%"] {
            let end = format!("off: {{at: 7500ms, {end}}}");
            let rows = rows_about(&more, limits, real, &end);
            let last = rows.iter().map(|(_, _, second, _)| *second).max();
            assert_eq!(last, Some(8), "{limits}");
        }
    }
    // Nothing ever waits there.
    let rows = rows_about_limits("{functions: {amf: {at_once: none, time: 1ms}}}", "0%", "");
    assert_eq!(rows, []);
}

/// Each limit counts what the events say.
#[test]
fn what_each_limit_did_is_measured() {
    let run = run(CROWDED);
    let dropped = same_drops(&run);
    assert!(dropped.contains_key(&["upf", "N3", "town"].map(str::to_owned)));

    let most = |node: &str, limit: Option<&str>, name: &str| {
        let rows = run.measured.iter();
        let rows = rows.filter(|row| row["node"] == node && row["name"] == name);
        let rows = rows.filter(|row| limit.is_none_or(|limit| row["data"]["limit"] == limit));
        rows.map(|row| row["data"]["value"].as_u64().unwrap()).max()
    };
    assert_eq!(most("upf", Some("N3"), "Limit.Use"), Some(100));
    assert_eq!(most("village", None, "RRU.PrbTotDl"), Some(100));
    assert!(most("town", None, "RRU.PrbTotDl") < Some(50));
    // A queue is never longer than it may be, apart from what goes through at the moment.
    let longest = most("upf", Some("N3"), "Limit.QueueMax").unwrap();
    assert!((1_900_000..2_100_000).contains(&longest), "{longest}");
}

/// Nobody can use a packet that a fault made unreadable. If another fault drops it then, it is still one packet.
#[test]
fn unreadable_packets_are_lost_too() {
    for (from, name) in [
        ("gnb-1", "GTP.InDataPktPacketLossN3UPF"),
        ("upf", "GTP.OutDataPktPacketLossN3UPF"),
    ] {
        for is_dropped in [false, true] {
            let who = format!("{{interface: n3, from: {from}}}");
            let fault = |what| format!("  {what}: {{at: 6s, for: 2s, who: {who}, do: {what}}}\n");
            let drop = if is_dropped {
                fault("drop")
            } else {
                String::new()
            };
            let timeline = format!("timeline:\n{}{drop}", fault("change"));
            let run = run(&changed(TRAFFIC, "timeline:\n", &timeline));
            let struck = run.packets(|row| {
                let time = row["time_ns"].as_u64().unwrap();
                let is_sent = row["kind"] == "sent" && row["interface"] == "n3";
                is_sent && row["node"] == from && (6 * SECOND..8 * SECOND).contains(&time)
            });
            assert!(struck > 0);
            let lost = run.sum("upf", name);
            if is_dropped {
                assert_eq!(lost, struck, "{name}");
            } else {
                // Some changes leave a packet that can be read.
                assert!((1..=struck).contains(&lost), "{name}: {lost} of {struck}");
            }
        }
    }
}

const NARROW: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
limits:
  links:
    n3: {rate: 1Mbps, queue: 20kB}
gnbs: {gnb-1: {id: 000001/24, tracking_area: "000001"}}
phones: {}
groups:
  walkers:
    count: 5
    first_supi: imsi-999700000000001
    gnbs: [gnb-1]
    open_session_after: 1s
    traffic: {app: {every: 500ms, uplink: {packets: 10, octets: 200}, downlink: {packets: 100, octets: 1000}}}
    real_packets: "20%"
timeline:
  start: {at: 1s, who: walkers, do: register}
  FAULT
capture:
  interfaces: []
stop: {at: 10s}
"#;

/// A packet that somebody sent is lost once at most, also if a fault and a full link both strike it. The copies that a
/// fault makes are not packets that somebody sent.
#[test]
fn a_full_link_and_a_fault_count_a_packet_once() {
    let n3 = "at: 4s, for: 3s, who: {interface: n3, from: upf}";
    for fault in [
        "do: delay, by: 30ms",
        "do: duplicate",
        "do: duplicate, by: 40ms",
        "do: change",
    ] {
        let run = run(&changed(
            NARROW,
            "FAULT",
            &format!("wire: {{{n3}, {fault}}}"),
        ));
        let rows = run.events.iter().map(|row| (row["id"].as_u64(), row));
        let by_id: BTreeMap<_, _> = rows.collect();
        // If only a part of it fitted, the copy is behind the row about that.
        let is_copy = |row: &Value| {
            let mut row = row;
            while row["kind"] != "sent" {
                row = by_id[&row["cause"].as_u64()];
                if row["name"] == "Duplicated" {
                    return true;
                }
            }
            false
        };
        let on_n3 = |row: &Value, kind: &str| row["interface"] == "n3" && row["kind"] == kind;
        let sent = run.packets(|row| on_n3(row, "sent") && row["node"] == "upf");
        let came =
            run.packets(|row| on_n3(row, "received") && row["node"] == "gnb-1" && !is_copy(row));
        let lost = run.sum("upf", "GTP.OutDataPktPacketLossN3UPF");
        assert_eq!(sent, run.sum("upf", "GTP.OutDataPktN3UPF"), "{fault}");
        assert_eq!(
            lost,
            run.sum("gnb-1", "GTP.InDataPktPacketLossN3gNB"),
            "{fault}"
        );
        assert!(lost > 1000, "{fault}: {lost}");
        if fault == "do: change" {
            // Some of those that came cannot be read, and are lost.
            assert!(
                (sent - came..=sent).contains(&lost),
                "{lost} of {sent}, {came} came"
            );
        } else {
            assert_eq!(sent, came + lost, "{fault}");
        }
    }
}

/// What waits in a UPF has crossed the link already.
#[test]
fn a_restart_loses_nothing_between_gnbs_and_upfs() {
    let slow = "limits:\n  functions: {upf: {user_plane: {packets: 20, queue: 5MB}}}\n";
    let link = "limits:\n  links:\n    n3: {rate: 1Mbps, queue: 20kB}\n";
    let yaml = changed(NARROW, "FAULT", "crash: {at: 5s, who: upf, do: restart}");
    let run = run(&changed(&yaml, link, slow));
    let mut events = run.events.iter();
    assert!(events.any(|row| row["name"] == "LostUnderWay" && row["peer"] == "upf"));
    assert_eq!(run.sum("upf", "GTP.InDataPktPacketLossN3UPF"), 0);
}

/// What was under way to it, and waited at the link or not.
#[test]
fn packets_to_a_gnb_that_is_off_are_lost() {
    let off = "off: {at: 4550ms, for: 2s, who: gnb-1, do: fail}";
    for link in ["rate: 1Mbps, queue: 20kB", "delay: 60ms"] {
        let yaml = changed(NARROW, "FAULT", off);
        let run = run(&changed(&yaml, "rate: 1Mbps, queue: 20kB", link));
        let on_n3 = |row: &Value, kind: &str| row["interface"] == "n3" && row["kind"] == kind;
        let sent = run.packets(|row| on_n3(row, "sent") && row["node"] == "upf");
        let came = run.packets(|row| on_n3(row, "received") && row["node"] == "gnb-1");
        let lost = run.sum("gnb-1", "GTP.InDataPktPacketLossN3gNB");
        assert_eq!(sent, came + lost, "{link}");
        assert_eq!(lost, run.sum("upf", "GTP.OutDataPktPacketLossN3UPF"));
        let is_lost = |row: &Value| row["name"] == "LostUnderWay" && row["node"] == "upf";
        assert!(run.events.iter().any(is_lost), "{link}");
    }
}

/// The copies that a fault makes are no packets that somebody sent, and nobody is connected to a gNB that is off.
#[test]
fn a_gnb_that_is_off_has_no_connections_and_loses_no_copies() {
    let run_with = |more: &str| {
        let off = format!("off: {{at: 4550ms, for: 3s, who: gnb-1, do: fail}}\n  {more}");
        let yaml = changed(NARROW, "FAULT", &off);
        run(&changed(&yaml, "rate: 1Mbps, queue: 20kB", "delay: 60ms"))
    };
    let copies = "twice: {at: 4s, for: 1s, who: {interface: n3, from: upf}, do: duplicate}";
    let (plain, doubled) = (run_with(""), run_with(copies));
    let name = "GTP.InDataPktPacketLossN3gNB";
    assert!(plain.sum("gnb-1", name) > 0);
    assert_eq!(doubled.sum("gnb-1", name), plain.sum("gnb-1", name));

    for name in ["RRC.ConnMean", "RRC.ConnMax"] {
        let rows = plain.measured.iter().filter(|row| row["name"] == name);
        let values: Vec<_> = rows.map(|row| row["data"]["value"].as_u64()).collect();
        // One for each second.
        assert_eq!(values[3], Some(5), "{name}");
        assert_eq!(values[5..=6], [Some(0), Some(0)], "{name}");
    }
}

/// Each phone counts where it uses the radio, and whoever is turned away counts there too.
#[test]
fn the_connections_of_each_gnb_are_measured() {
    let run = run(CROWDED);
    let rows = run.measured.iter();
    let mut rejecting = rows.filter(|row| row["name"] == "RRC.ConnEstabFailCause.NetworkReject");
    // Where that never happens, no row says so.
    assert!(rejecting.all(|row| row["node"] == "village"));
    let rejected = run.events.iter();
    let rejected = rejected.filter(|row| row["name"] == "PhoneRejected");
    let rejected = rejected.inspect(|row| assert_eq!(row["node"], "village"));
    assert_eq!(
        run.sum("village", "RRC.ConnEstabFailCause.NetworkReject"),
        rejected.count() as u64
    );
    let most = |name: &str, node: &str| {
        let rows = run.measured.iter();
        let rows = rows.filter(|row| row["node"] == node && row["name"] == name);
        let values = rows.map(|row| row["data"]["value"].as_u64().unwrap());
        assert_eq!(values.clone().count(), 20);
        values.max().unwrap()
    };
    for (gnb, phones) in [("town", 20), ("village", 18)] {
        assert_eq!(most("RRC.ConnMax", gnb), phones);
        assert_eq!(most("RRC.ConnMean", gnb), phones);
    }

    // A phone that drives is at one of both.
    let run = self::run(CAR);
    let mean = |gnb: &str| run.sum(gnb, "RRC.ConnMean");
    assert!(mean("west") > 0 && mean("east") > 0);
    assert!((28..=29).contains(&(mean("west") + mean("east"))));
}

/// Only the anchor of a session counts its packets. Each UPF measures the paths that it uses.
#[test]
fn packets_between_upfs_are_measured() {
    let run = run(CHAINED);
    let of_upf = |upf: &str, name: &str| -> Vec<_> {
        let rows = run.measured.iter();
        rows.filter(|row| row["node"] == upf && row["name"] == name)
            .map(|row| row["data"]["value"].as_u64().unwrap())
            .collect()
    };
    let total = |upf: &str, name: &str| of_upf(upf, name).iter().sum::<u64>();
    let events = |interface: &str, end: &str| {
        let rows = run.events.iter().filter(|row| {
            row["kind"] == "received" && row["interface"] == interface && row[end] == "central"
        });
        rows.count() as u64
    };
    let packets = events("n6", "peer");
    assert!(packets > 0);
    assert_eq!(total("central", "GTP.InDataPktN9PsaUpf"), packets);
    assert_eq!(
        total("central", "GTP.OutDataPktN9PsaUpf"),
        events("n6", "node")
    );
    let nothing: [u64; 0] = [];
    for upf in ["near-east", "near-west", "regional"] {
        for name in ["InDataPkt", "OutDataPkt", "InDataOct", "OutDataOct"] {
            assert_eq!(total(upf, &format!("GTP.{name}N9PsaUpf")), 0, "{upf}");
        }
        assert_eq!(of_upf(upf, "GTP.RttDelayN9PsaUpfMean"), nothing);
    }
    // 10 ms there and 10 ms back.
    let far = [20_000];
    assert_eq!(of_upf("central", "GTP.RttDelayN9PsaUpfMean"), far);
    assert_eq!(of_upf("central", "GTP.RttDelayN9IUpfMean"), nothing);
    assert_eq!(of_upf("near-east", "GTP.RttDelayN9IUpfMean"), far);
    assert_eq!(of_upf("regional", "GTP.RttDelayN9IUpfMean"), far);
    assert_eq!(of_upf("near-west", "GTP.RttDelayN9IUpfMean"), [0]);
    let line = "\nfivegs_ep_n9_gtp_indatapktn9psaupf_total{node=\"central\"} ";
    assert!(run.metrics.contains(line));

    // A UPF without a connection to another one has no such rows.
    let alone = self::run(PING);
    let of_n9 = |row: &&Value| row["name"].as_str().unwrap().contains("N9");
    assert_eq!(alone.measured.iter().filter(of_n9).count(), 0);
}

/// As on N3, a packet of a phone counts even if the UPF drops it. One for a phone does not.
#[test]
fn packets_that_a_upf_drops_count_for_the_anchor_only() {
    // How many packets of a phone each UPF dropped, and how many it counted from other UPFs.
    let run = |steps: &str| {
        let run = run(&changed(
            CHAINED,
            "  sensors-start:",
            &format!("{steps}\n  # "),
        ));
        move |upf: &str| {
            let of_upf = |row: &&Value| row["node"] == upf;
            let dropped = run.events.iter().filter(of_upf);
            let dropped = dropped.filter(|row| row["name"] == "Dropped").count();
            let counted = run.measured.iter().filter(of_upf);
            let counted = counted.filter(|row| row["name"] == "GTP.InDataPktN9PsaUpf");
            let counted = counted.map(|row| row["data"]["value"].as_u64().unwrap());
            (dropped, counted.sum::<u64>())
        }
    };
    let first = run(
        "  slow: {at: 5s, for: 2s, who: {interface: n6, to: central}, do: delay, by: 2s}
  forgets: {at: 7s, who: near-east, do: restart}",
    );
    // The last answer, and the next ping. After that, the gNB releases the session.
    assert_eq!(first("near-east"), (2, 0));
    let last = run("  forgets: {at: 11s, who: central, do: restart}");
    // Two before it restarted, one at 12 s, because the west has no way to it then, and two after that.
    assert_eq!(last("central"), (3, 5));
    // This one gets packets of phones from another UPF too, but reaches no server.
    let middle = run("  forgets: {at: 5500ms, who: regional, do: restart}");
    assert_eq!(middle("regional"), (2, 0));
}

/// The same for packets that are above the rate of the session, or that come when its data is used up.
#[test]
fn packets_that_an_anchor_does_not_let_pass_count() {
    for (contract, packets, limit) in [
        ("data: {included: 5kB, then: stop}", 1, "IncludedData"),
        (
            "session_rate: {uplink: 100kbps, downlink: 1Mbps}",
            50,
            "SessionRate",
        ),
    ] {
        let run = run(&format!(
            r#"
format: 2
seed: 1
network:
  plmn: 999-70
  slices: ["1"]
  pcf: {{}}
  upfs:
    center: {{gnbs: [], servers: [internet]}}
    near: {{servers: [], upfs: [center]}}
gnbs: {{west: {{id: 000001/24, tracking_area: "000001"}}}}
phones: {{}}
contracts: {{small: {{{contract}}}}}
groups:
  p:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west]
    contract: small
    open_session_after: 500ms
    traffic: {{data: {{every: 1s, uplink: {{packets: {packets}, octets: 1000}}}}}}
timeline:
  start: {{at: 1s, who: p, do: register}}
  twice: {{at: 1s, for: 15s, who: {{interface: n3, from: west}}, do: duplicate}}
capture:
  interfaces: []
stop: {{at: 20s}}
"#
        ));
        let mut events = run.events.iter();
        assert!(events.any(|row| row["node"] == "center" && row["data"]["limit"] == limit));
        let came = run.packets(|row| {
            let is_here = row["node"] == "center" && row["interface"] == "n9";
            is_here && row["kind"] == "received" && row["name"] == "Data"
        });
        assert!(came > 0);
        assert_eq!(run.sum("center", "GTP.InDataPktN9PsaUpf"), came, "{limit}");
        assert_eq!(run.sum("near", "GTP.InDataPktN3UPF"), came, "{limit}");
    }
}

/// The table in Parquet has a part at its end that grows with the run.
#[test]
fn the_end_of_the_event_table_counts_too() {
    let yaml = &changed(PING, "\ncapture:", "\ncapture:\n  tables: [parquet]");
    let scenario = Scenario::parse(yaml).unwrap();
    let simulation = Simulation::new(&scenario).unwrap();
    let (names, addresses) = (&simulation.names, &simulation.addresses);
    let create = |_: &str| Ok(Vec::new());
    let mut recorder =
        Recorder::new(&scenario, yaml, names.clone(), addresses.clone(), create).unwrap();
    let mut next = EventId::default();
    for _ in 0..200_000 {
        let id = next.take_next();
        recorder.event(&RunEvent {
            id,
            cause: None,
            time: Time::ZERO,
            node: rusty_core_setup::AMF,
            kind: EventKind::TimerCancelled { set: id },
            is_excused: false,
        });
    }
    let waiting = recorder.waiting();
    let files = recorder.finish(Some(&simulation)).unwrap().files;
    let counted = waiting - files["metrics.txt"].len() as u64;
    // Parquet ends with the length of this part and four letters.
    let table = &files["events.parquet"];
    let length = table[table.len() - 8..][..4].try_into().unwrap();
    let length = u64::from(u32::from_le_bytes(length));
    // The columns and the last group are not counted.
    assert!(counted > 3000, "{counted}");
    assert!(
        (counted..counted + 3000).contains(&length),
        "{counted} {length}"
    );
}

/// A core in real time shows what the file of its recording will have.
#[test]
fn prometheus_gets_the_values_of_the_last_interval() {
    for yaml in [PING, TRAFFIC, FAULTS] {
        let run = run(yaml);
        assert!(run.pages.len() > 3);
        // A counter that begins later has a 0 in the file for the time before, which nobody knew then.
        let mut names = BTreeSet::new();
        let samples = run.metrics.lines().filter(|line| !line.starts_with('#'));
        let first = samples.filter(|line| names.insert(line.split(' ').next()));
        let begins: BTreeSet<_> = first.filter(|line| line.contains("_total{")).collect();
        for (page, second) in run.pages.iter().zip(1..) {
            let time = format!(" {second}.000000000");
            let recorded = run.metrics.lines().filter(|line| !begins.contains(line));
            let recorded = recorded.filter_map(|line| line.strip_suffix(&time));
            let recorded: Vec<_> = recorded.collect();
            assert!(recorded.len() > 10);
            let shown = page.lines().filter(|line| !line.starts_with('#'));
            assert_eq!(shown.collect::<Vec<_>>(), recorded);
            assert!(page.ends_with("\n# EOF\n"));
        }
    }
    // Nothing was timed any more, and what was counted stays.
    let last = run(PING).pages.pop().unwrap();
    assert!(!last.contains("rm_regtimemean"));
    let line = "\nfivegs_amffunction_rm_reginitreq_total{node=\"amf\"} 1\n";
    assert!(last.contains(line), "{last}");
}

#[test]
fn the_scenario_sets_the_interval() {
    let run = run(&changed(PING, "capture:", "capture:\n  measure_every: 2s"));
    let name = "GTP.InDataPktN3UPF";
    assert_eq!(run.values(name), [(2, 0), (4, 2), (5, 0)]);
    let rows = run.measured.iter().filter(|row| row["name"] == name);
    let lengths: Vec<_> = rows.map(|row| &row["data"]["interval_ns"]).collect();
    // What is left at the end of the run is shorter.
    assert_eq!(lengths, [2 * SECOND, 2 * SECOND, SECOND]);
}

#[test]
fn what_happens_when_the_run_stops_is_still_measured() {
    let faults = "timeline:\n  slow: {at: 0s, do: delay, by: 50ms, who: {interface: n3}}";
    let yaml = changed(PING, "timeline:", faults);
    let run = run(&changed(
        &changed(&yaml, "at: 4s", "at: 3950ms"),
        "at: 5s",
        "at: 4s",
    ));
    // The second ping reaches the UPF at 4 s.
    let pings = run.values("GTP.InDataPktN3UPF");
    assert_eq!(pings, [(1, 0), (2, 0), (3, 0), (4, 2)]);
}

#[test]
fn slow_messages_take_time() {
    let faults = "timeline:\n  slow: {at: 0s, do: delay, by: 50ms, who: {interface: n2}}";
    let run = run(&changed(PING, "timeline:", faults));
    // The AMF sends a challenge and the start of encryption, and gets an answer to both.
    for name in ["RM.RegTimeMean.InitialReg", "RM.RegTimeMax.InitialReg"] {
        assert_eq!(run.values(name), [(2, 200)]);
    }
    // The gNB gets a request, and answers it.
    for name in ["SM.PduSessionTimeMean", "SM.PduSessionTimeMax"] {
        assert_eq!(run.values(name), [(3, 100)]);
    }
}

#[test]
fn a_refused_session_says_why() {
    let step = "at: 2s\n    who: phone-1\n    do: open_session";
    let twice = format!("{step}\n    dnn: nowhere\n  connect-again:\n    {step}");
    let run = run(&changed(PING, step, &twice));
    let failures = run.values("SM.PduSessionCreationFail");
    // There is no value before the first failure.
    assert_eq!(failures, [(2, 1), (3, 0), (4, 0), (5, 0)]);
    let row = (run.measured.iter()).find(|row| row["name"] == "SM.PduSessionCreationFail");
    let row = row.unwrap();
    assert_eq!(row["data"]["cause"], "DnnNotSupported");
    let failure = "fivegs_smffunction_sm_pdusessioncreationfail_total\
        {node=\"smf\",cause=\"DnnNotSupported\"}";
    assert!(run.metrics.contains(&format!("{failure} 0 1.000000000\n")));
    assert!(run.metrics.contains(&format!("{failure} 1 5.000000000\n")));
}

#[test]
fn a_function_that_restarts_has_nothing_left() {
    // No phone has anything to send or to ask again, so none notices.
    let calm = changed(FAULTS, "every: {each_time: {average: 5s}}", "every: 1h");
    let (before, others) = calm.split_once("  lost-setup:").unwrap();
    let (others, after) = others.split_once("\ncapture:").unwrap();
    let crash = others.lines().find(|line| line.starts_with("  crash:"));
    let crash = crash.unwrap();
    let run = run(&format!("{before}{crash}\n\ncapture:{after}"));
    let registered = run.values("RM.RegisteredSubNbrMax");
    // It restarts at 30 s, and had them until then.
    let before = registered[29].1;
    assert!(before > 10, "{before}");
    let after = |values: Vec<(u64, u64)>| values[30..39].iter().all(|(_, value)| *value == 0);
    assert!(after(registered));
    assert!(after(run.values("RM.RegisteredSubNbrMean")));
    let cause = run.cause("RM.RegisteredSubNbrMean", 31);
    assert_eq!(cause["kind"], "fault");
    assert_eq!(cause["name"], "Restarted");
}

/// A phone asks for a service, hears that nobody knows it, and registers again.
#[test]
fn phones_with_traffic_come_back_after_a_restart() {
    let registered = run(FAULTS).values("RM.RegisteredSubNbrMax");
    let (before, after) = (registered[29].1, registered[39].1);
    assert!(
        before > 10 && registered[30].1 < before && after > 10,
        "{registered:?}"
    );
}

/// The copy is a request that the SMF received, but there is one session.
#[test]
fn a_request_that_arrives_twice_opens_one_session() {
    let faults = "timeline:
  double: {at: 0s, do: duplicate, who: {interface: sbi, from: amf, to: smf}, count: 1}";
    let run = run(&changed(PING, "timeline:", faults));
    let opened = run
        .events
        .iter()
        .filter(|row| row["name"] == "DataSessionOpened");
    assert_eq!(opened.count(), 1);
    let second = |name| run.values(name).into_iter().find(|(end, _)| *end == 2);
    assert_eq!(second("SM.PduSessionCreationReq"), Some((2, 2)));
    assert_eq!(second("SM.PduSessionCreationSucc"), Some((2, 1)));
    assert_eq!(second("SM.PduSessionCreationFail"), None);
    assert_eq!(second("SM.SessionNbrMax"), Some((2, 1)));
    assert_eq!(
        run.values("SM.SessionNbrMean")[2..],
        [(3, 1), (4, 1), (5, 1)]
    );
}

/// A car drives from one gNB to the other and back.
const CAR: &str = "
format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"]}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: \"000001\", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: \"000001\", position: {x: 600, y: 0}}
phones: {}
groups:
  car:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    open_session_after: 1s
    points: [{x: 0, y: 30}, {x: 600, y: 30}]
    mobility: {model: path, speed: 200km/h}
timeline:
  start: {at: 1s, who: car, do: register}
  slow: {at: 0s, do: delay, by: 50ms, who: {interface: xn}}
capture:
  interfaces: [xn]
stop: {at: 30s}
";

impl Run {
    /// Everything that was measured about handovers of one gNB: the name with the cause, and the sum.
    fn handovers(&self, gnb: &str) -> BTreeMap<String, u64> {
        let mut sums = BTreeMap::new();
        for row in self.measured.iter().filter(|row| row["node"] == gnb) {
            let name = row["name"].as_str().unwrap();
            if !name.starts_with("MM.") {
                continue;
            }
            let cause = row["data"].get("cause").map(Value::to_string);
            let key = format!("{name} {}", cause.unwrap_or_default());
            *sums.entry(key.trim().to_owned()).or_default() +=
                row["data"]["value"].as_u64().unwrap();
        }
        sums
    }

    /// How often this gNB sent (`sent`) or got (`received`) a message over Xn or N2.
    fn messages(&self, gnb: &str, kind: &str, name: &str) -> u64 {
        let rows = self.events.iter();
        let rows = rows.filter(|row| row["node"] == gnb && row["kind"] == kind);
        rows.filter(|row| row["name"] == name).count() as u64
    }
}

/// The counts are those of the messages that TS 28.552 names.
#[test]
fn handovers_are_measured_at_each_gnb() {
    let through_the_core = changed(CAR, "{id: 000001/24,", "{id: 000001/24, xn: [],");
    let through_the_core = changed(
        &through_the_core,
        "50ms, who: {interface: xn}",
        "50ms, who: {interface: n2}",
    );
    // On N2, the new gNB tells the AMF, which tells the old one a second later.
    for (yaml, asks, agrees, arrived, time) in [
        (
            CAR,
            "HandoverRequest",
            "HandoverRequestAcknowledge",
            "UeContextRelease",
            50,
        ),
        (
            &through_the_core,
            "HandoverRequired",
            "HandoverCommand",
            "UeContextReleaseCommand",
            1100,
        ),
    ] {
        let run = run(yaml);
        for (gnb, other) in [("west", "east"), ("east", "west")] {
            let requests = run.messages(gnb, "sent", asks);
            assert!(requests > 0, "{gnb} sends nobody away");
            let expected = [
                ("MM.HoPrepInterReq", requests),
                ("MM.HoPrepInterSucc", run.messages(gnb, "received", agrees)),
                (
                    "MM.HoResAlloInterReq",
                    run.messages(gnb, "received", "HandoverRequest"),
                ),
                (
                    "MM.HoResAlloInterSucc",
                    run.messages(gnb, "sent", "HandoverRequestAcknowledge"),
                ),
                ("MM.HoExeInterReq", run.messages(gnb, "received", agrees)),
                ("MM.HoExeInterSucc", run.messages(gnb, "received", arrived)),
            ];
            let mut found = run.handovers(gnb);
            for name in ["MM.HoExeInterReq.TimeMean", "MM.HoExeInterReq.TimeMax"] {
                assert_eq!(found.remove(name), Some(time * requests), "{name}");
            }
            let expected = expected.map(|(name, count)| (name.to_owned(), count));
            assert_eq!(found, BTreeMap::from(expected), "{gnb} to {other}");
        }
    }
}

#[test]
fn a_failed_handover_says_why() {
    // The other gNB never answers.
    let unanswered = run(&changed(
        CAR,
        "at: 0s, do: delay, by: 50ms, who: {interface: xn}",
        "at: 5s, do: drop, who: {interface: xn, from: east}",
    ));
    let west = unanswered.handovers("west");
    let cause = r#"MM.HoPrepInterFail {"Xn":{"RadioNetwork":"TxnRelocPrepExpiry"}}"#;
    assert!(west[cause] > 0);
    // The last one still waits when the run ends.
    assert_eq!(west[cause] + 1, west["MM.HoPrepInterReq"]);
    assert_eq!(west["MM.HoPrepInterSucc"], 0);
    let line = "fivegs_nrcellcu_mm_hoprepinterfail_total\
        {node=\"west\",cause=\"Xn(RadioNetwork(TxnRelocPrepExpiry))\"} ";
    assert!(unanswered.metrics.contains(line), "{}", unanswered.metrics);
}

/// Also over faults and several nodes on the way: each packet that arrives is followed back to where it left.
#[test]
fn delays_agree_with_the_events() {
    let slow = "limits: {links: {n3: {delay: 3ms}}}\ntimeline:\n";
    // Packets arrive before the SMF hears that the session is open, and after it restarted.
    let slow_signaling = "limits: {links: {n2: {delay: 300ms}, n3: {delay: 90ms}, n4: {delay: 300ms}}}\n\
                          timeline:\n  again: {at: 8s, who: smf, do: restart}\n  \
                          quick: {at: 5850ms, who: {interface: n3}, do: change_limits, delay: 1ms}\n";
    for yaml in [
        &changed(TRAFFIC, "timeline:\n", slow),
        &changed(TRAFFIC, "timeline:\n", slow_signaling),
        FAULTS,
    ] {
        let run = run(yaml);
        let by_id: BTreeMap<_, _> = (run.events.iter())
            .map(|row| (row["id"].as_u64(), row))
            .collect();
        let time = |row: &Value| row["time_ns"].as_u64().unwrap();
        let is_upf = |row: &Value| row["node"] == "upf" && row["interface"] == "n3";
        let is_phone = |row: &Value| {
            row["interface"] == "radio" && !row["node"].as_str().unwrap().starts_with("gnb")
        };
        let mut sums = [(); 2].map(|()| BTreeMap::<(u64, &str), (u64, u64)>::new());
        for row in &run.events {
            if row["kind"] != "received" || row["name"] != "Data" || !(is_upf(row) || is_phone(row))
            {
                continue;
            }
            let (mut left, mut packets) = (row, None);
            while left["kind"] != "sent" || !(is_upf(left) || is_phone(left)) {
                left = by_id[&left["cause"].as_u64()];
                packets = packets.or(left["data"]["stands_for"]["packets"].as_u64());
            }
            let packets = packets.unwrap_or(1);
            let phone = if is_upf(row) { left } else { row }["node"]
                .as_str()
                .unwrap();
            // Only these are in another slice than the rest, and only in the first file.
            let slice = if yaml != FAULTS && phone.starts_with("meters") {
                "3"
            } else {
                "1"
            };
            let sums = &mut sums[usize::from(is_upf(row))];
            let key = (time(row).div_ceil(SECOND), slice);
            let (sum, count) = sums.entry(key).or_default();
            *sum += (time(row) - time(left)) * packets;
            *count += packets;
        }
        for (name, sums) in ["GTP.DelayDlPsaUpfUeMean", "GTP.DelayUlPsaUpfUeMean"]
            .iter()
            .zip(sums)
        {
            let means = sums.into_iter();
            let means =
                means.map(|(end, (sum, count))| (end, (sum + count * 50_000) / (count * 100_000)));
            let means: Vec<_> = means.collect();
            assert!(means.iter().any(|(_, mean)| *mean > 0));
            let rows = run.measured.iter().filter(|row| row["name"] == *name);
            let values = rows.map(|row| {
                let slice = row["data"]["slice"].as_str().unwrap();
                (
                    (time(row) / SECOND, slice),
                    row["data"]["value"].as_u64().unwrap(),
                )
            });
            assert_eq!(values.collect::<Vec<_>>(), means, "{name}");
        }
    }
}

/// Counts everything again, from the rows of the events.
#[test]
fn measurements_agree_with_the_events() {
    for yaml in [TRAFFIC, FAULTS] {
        let run = run(yaml);
        let mut expected: BTreeMap<(String, u64, String), u64> = BTreeMap::new();
        let by_id: BTreeMap<_, _> = run
            .events
            .iter()
            .map(|row| (row["id"].as_u64(), row))
            .collect();
        let last = run.measured.last().unwrap()["time_ns"].as_u64().unwrap();
        for row in &run.events {
            // The row that has the content of the message, if this one arrives.
            let origin = || {
                let mut origin = row;
                while origin.get("octets").or(origin.get("data")).is_none()
                    || origin["kind"] == "fault" && origin["name"] != "Changed"
                {
                    origin = by_id[&origin["cause"].as_u64()];
                }
                origin
            };
            let mut count = |name: &str, slice: &Value, number: u64| {
                let end = row["time_ns"].as_u64().unwrap().div_ceil(SECOND).max(1) * SECOND;
                let slice = slice.as_str().unwrap_or_default().to_owned();
                *expected.entry((name.into(), end, slice)).or_default() += number;
            };
            let text = |key: &str| row[key].as_str().unwrap_or_default();
            match (text("node"), text("kind"), text("name")) {
                ("amf", "reported", "RegistrationRequested") => {
                    count("RM.RegInitReq", &Value::Null, 1);
                }
                ("amf", "reported", "RegistrationAccepted") => {
                    count("RM.RegInitSucc", &Value::Null, 1);
                }
                ("smf", "sent", "CreateSmContextResponse") => {
                    let result = &row["data"]["result"];
                    if result.get("Ok").is_some() {
                        count("successes", &Value::Null, 1);
                    } else {
                        let cause = &result["Err"]["error"];
                        assert!(cause.is_string(), "{row}");
                        count("SM.PduSessionCreationFail", cause, 1);
                    }
                }
                ("smf", "received", "CreateSmContext") => {
                    let slice = &origin()["data"]["operation"]["slice"];
                    count("SM.PduSessionCreationReq", slice, 1);
                }
                ("upf", kind @ ("received" | "sent"), "Data") if row["interface"] == "n3" => {
                    let way = if kind == "sent" { "Out" } else { "In" };
                    let origin = origin();
                    let stands_for = &origin["data"]["stands_for"];
                    let length = origin["octets"].as_str().unwrap().len() as u64 / 2;
                    // A header with a container for the flow has 16 octets.
                    let (packets, octets) = match stands_for["packets"].as_u64() {
                        Some(packets) => {
                            let octets = stands_for["octets"].as_u64().unwrap();
                            (packets, octets + 16 * packets)
                        }
                        None => (1, length),
                    };
                    count(&format!("GTP.{way}DataPktN3UPF"), &Value::Null, packets);
                    count(&format!("GTP.{way}DataOctN3UPF"), &Value::Null, octets);
                }
                _ => {}
            }
        }
        let mut found: BTreeMap<(String, u64, String), u64> = BTreeMap::new();
        for row in &run.measured {
            let name = row["name"].as_str().unwrap();
            let counted = ["GTP.In", "GTP.Out", "RM.RegInit", "SM.PduSessionCreation"];
            let value = row["data"]["value"].as_u64().unwrap();
            if value == 0 || !counted.iter().any(|start| name.starts_with(start)) {
                continue;
            }
            let part = row["data"].get("slice").or(row["data"].get("cause"));
            let part = part.and_then(Value::as_str).unwrap_or_default();
            // The answer to a request does not say which slice it is about.
            let (name, part) = match name {
                "SM.PduSessionCreationSucc" => ("successes", ""),
                name => (name, part),
            };
            let key = (
                name.to_owned(),
                row["time_ns"].as_u64().unwrap(),
                part.to_owned(),
            );
            *found.entry(key).or_default() += value;
        }
        assert_eq!(found, expected);
        assert!(expected.len() > 50, "{}", expected.len());

        // In the file for Prometheus, counters end with the sum of all intervals.
        let sum = run
            .values("GTP.InDataOctN3UPF")
            .iter()
            .map(|(_, value)| value)
            .sum::<u64>();
        let total = format!(
            "fivegs_ep_n3_gtp_indataoctn3upf_total{{node=\"upf\"}} {sum} {}.000000000\n",
            last / SECOND
        );
        assert!(run.metrics.contains(&total), "{total}");
        assert!(run.metrics.ends_with("\n# EOF\n"));
    }
}
