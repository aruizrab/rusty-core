//! Compares the measurements of whole runs with what happened in them.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;

use rusty_core_dataset::Recorder;
use rusty_core_node::Time;
use rusty_core_scenario::Scenario;
use rusty_core_setup::Simulation;
use serde_json::{Value, json};

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const TRAFFIC: &str = include_str!("../../../../scenarios/traffic.yaml");
const FAULTS: &str = include_str!("../../../../scenarios/faults.yaml");
const SECOND: u64 = 1_000_000_000;

struct Run {
    /// What happened, without the measurements.
    events: Vec<Value>,
    measured: Vec<Value>,
    metrics: String,
}

fn run(yaml: &str) -> Run {
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let (names, addresses) = (&simulation.names, &simulation.addresses);
    let create = |_: &str| Ok(Vec::new());
    let mut recorder = Recorder::new(&scenario, yaml, names, addresses, create).unwrap();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut recorder);
    let mut files = recorder.finish().unwrap().files;
    let jsonl = String::from_utf8(files.remove("events.jsonl").unwrap()).unwrap();
    let rows = jsonl
        .lines()
        .map(|line| serde_json::from_str(line).unwrap());
    let rows: Vec<Value> = rows.collect();
    let times: Vec<_> = rows.iter().map(|row| row["time_ns"].as_u64()).collect();
    assert!(times.is_sorted(), "the rows are not in the order of time");
    let (measured, events) = (rows.into_iter()).partition(|row| row["kind"] == "measured");
    Run {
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
        ("RM.RegisteredSubNbrMean", [0, 1, 1, 1, 1]),
        ("RM.RegisteredSubNbrMax", [0, 1, 1, 1, 1]),
        ("RM.RegInitReq", [0, 1, 0, 0, 0]),
        ("RM.RegInitSucc", [0, 1, 0, 0, 0]),
        ("SM.SessionNbrMean", [0, 0, 1, 1, 1]),
        ("SM.SessionNbrMax", [0, 0, 1, 1, 1]),
        ("SM.PduSessionCreationReq", [0, 0, 1, 0, 0]),
        ("SM.PduSessionCreationSucc", [0, 0, 1, 0, 0]),
        ("GTP.InDataPktN3UPF", [0, 0, 0, 1, 1]),
        ("GTP.OutDataPktN3UPF", [0, 0, 0, 1, 1]),
        // 84 octets of IP, and 16 for GTP-U.
        ("GTP.InDataOctN3UPF", [0, 0, 0, 100, 100]),
        ("GTP.OutDataOctN3UPF", [0, 0, 0, 100, 100]),
    ] {
        assert_eq!(run.values(name), each(values), "{name}");
    }
    // Nodes take no time, and there is no value when nothing was timed.
    assert_eq!(run.values("RM.RegTimeMean.InitialReg"), [(2, 0)]);
    assert_eq!(run.values("SM.PduSessionTimeMax"), [(3, 0)]);
    assert_eq!(run.values("SM.PduSessionCreationFail"), []);

    assert_eq!(
        run.cause("RM.RegisteredSubNbrMean", 5)["name"],
        "RegisteredPhones"
    );
    assert_eq!(
        run.cause("RM.RegInitReq", 2)["name"],
        "RegistrationRequested"
    );
    let sessions = run.cause("SM.PduSessionCreationReq", 3);
    assert_eq!(sessions["kind"], "received");
    assert_eq!(sessions["name"], "CreateSmContext");
    let first = run.measured.iter().find(|row| row["node"] == "smf");
    assert_eq!(
        *first.unwrap(),
        json!({ "time_ns": SECOND, "node": "smf", "kind": "measured", "name": "SM.SessionNbrMean",
            "data": { "value": 0, "interval_ns": SECOND, "slice": "1" } })
    );
}

#[test]
fn the_scenario_sets_the_interval() {
    let run = run(&changed(PING, "capture:", "capture:\n  measure_every: 2s"));
    let name = "GTP.InDataPktN3UPF";
    assert_eq!(run.values(name), [(2, 0), (4, 1), (5, 1)]);
    let rows = run.measured.iter().filter(|row| row["name"] == name);
    let lengths: Vec<_> = rows.map(|row| &row["data"]["interval_ns"]).collect();
    // What is left at the end of the run is shorter.
    assert_eq!(lengths, [2 * SECOND, 2 * SECOND, SECOND]);
}

#[test]
fn what_happens_when_the_run_stops_is_still_measured() {
    let faults = "faults:\n  slow: {at: 0s, do: delay, by: 50ms, interface: n3}\n\ncapture:";
    let yaml = changed(PING, "capture:", faults);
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
    let faults = "faults:\n  slow: {at: 0s, do: delay, by: 50ms, interface: n2}\n\ncapture:";
    let run = run(&changed(PING, "capture:", faults));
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
    let step = "at: 2s\n    phone: phone-1\n    do: open_session";
    let twice = format!("{step}\n    dnn: nowhere\n  - {step}");
    let run = run(&changed(PING, step, &twice));
    let failures = run.values("SM.PduSessionCreationFail");
    // There is no value before the first failure.
    assert_eq!(failures, [(3, 1), (4, 0), (5, 0)]);
    let row = (run.measured.iter()).find(|row| row["name"] == "SM.PduSessionCreationFail");
    let row = row.unwrap();
    assert_eq!(row["data"]["cause"], "DnnNotSupported");
    let failure = "fivegs_smffunction_sm_pdusessioncreationfail_total\
        {node=\"smf\",cause=\"DnnNotSupported\"}";
    assert!(run.metrics.contains(&format!("{failure} 0 2.000000000\n")));
    assert!(run.metrics.contains(&format!("{failure} 1 5.000000000\n")));
}

#[test]
fn a_function_that_restarts_has_nothing_left() {
    let run = run(FAULTS);
    let registered = run.values("RM.RegisteredSubNbrMean");
    let before = registered[29].1;
    assert!(before > 10, "{before}");
    assert_eq!(
        registered[30..39],
        [31, 32, 33, 34, 35, 36, 37, 38, 39].map(|end| (end, 0))
    );
    let cause = run.cause("RM.RegisteredSubNbrMean", 31);
    assert_eq!(cause["kind"], "fault");
    assert_eq!(cause["name"], "Restarted");
    // It had them until then.
    assert_eq!(run.values("RM.RegisteredSubNbrMax")[30], (31, before));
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
                let end = row["time_ns"].as_u64().unwrap() / SECOND * SECOND + SECOND;
                let slice = slice.as_str().unwrap_or_default().to_owned();
                *expected
                    .entry((name.into(), end.min(last), slice))
                    .or_default() += number;
            };
            let text = |key: &str| row[key].as_str().unwrap_or_default();
            match (text("node"), text("kind"), text("name")) {
                ("amf", "reported", "RegistrationRequested") => {
                    count("RM.RegInitReq", &Value::Null, 1);
                }
                ("amf", "reported", "RegistrationAccepted") => {
                    count("RM.RegInitSucc", &Value::Null, 1);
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
        let found = run.measured.iter().filter_map(|row| {
            let name = row["name"].as_str().unwrap();
            let counted = ["GTP.", "RM.RegInit", "SM.PduSessionCreationReq"];
            let value = row["data"]["value"].as_u64().unwrap();
            if value == 0 || !counted.iter().any(|start| name.starts_with(start)) {
                return None;
            }
            let slice = row["data"]["slice"].as_str().unwrap_or_default().to_owned();
            Some((
                (name.to_owned(), row["time_ns"].as_u64().unwrap(), slice),
                value,
            ))
        });
        assert_eq!(found.collect::<BTreeMap<_, _>>(), expected);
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
