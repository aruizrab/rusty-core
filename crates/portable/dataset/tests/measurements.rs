//! Compares the measurements of whole runs with what happened in them.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_dataset::{CurrentMetrics, Recorder};
use rusty_core_node::{EventId, EventKind, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use serde_json::{Value, json};

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const TRAFFIC: &str = include_str!("../../../../scenarios/traffic.yaml");
const CHAINED: &str = include_str!("../../../../scenarios/chained-upfs.yaml");
const SEVERAL_UPFS: &str = include_str!("../../../../scenarios/several-upfs.yaml");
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
    let (measured, events) = (rows.into_iter()).partition(|row| row["kind"] == "measured");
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
        for (page, second) in run.pages.iter().zip(1..) {
            let time = format!(" {second}.000000000");
            let recorded = run
                .metrics
                .lines()
                .filter_map(|line| line.strip_suffix(&time));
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
    let calm = changed(FAULTS, "every: 5s", "every: 1h\n      timing: steady");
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

/// The SMF gives up the first session when the second copy of the request arrives, and answers
/// both. The first answer is lost here, so the AMF goes on with the session.
#[test]
fn a_request_that_arrives_twice_is_answered_twice() {
    let faults = "timeline:
  double: {at: 0s, do: duplicate, who: {interface: sbi, from: amf, to: smf}, count: 1}
  lost: {at: 2s, do: drop, who: {interface: sbi, from: smf, to: amf}, count: 1}";
    let run = run(&changed(PING, "timeline:", faults));
    let opened = run
        .events
        .iter()
        .filter(|row| row["name"] == "DataSessionOpened");
    assert_eq!(opened.count(), 1);
    let second = |name| run.values(name).into_iter().find(|(end, _)| *end == 2);
    assert_eq!(second("SM.PduSessionCreationReq"), Some((2, 2)));
    assert_eq!(second("SM.PduSessionCreationSucc"), Some((2, 1)));
    assert_eq!(second("SM.PduSessionCreationFail"), Some((2, 1)));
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
    mobility: {model: path, points: [{x: 0, y: 30}, {x: 600, y: 30}], speed: 200km/h}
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
            let counted = ["GTP.", "RM.RegInit", "SM.PduSessionCreation"];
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
