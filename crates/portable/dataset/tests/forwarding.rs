//! What a dataset holds of packets that go from one gNB to another.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_dataset::{Dataset, Recorder};
use rusty_core_node::Time;
use rusty_core_scenario::Scenario;
use rusty_core_setup::Simulation;
use serde_json::Value;

/// A car leaves a gNB while packets for it are on their way.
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
    traffic:
      every: 10ms
      timing: steady
      uplink: {packets: 1, octets: 60}
      downlink: {packets: 1, octets: 60}
timeline:
  start: {at: 1s, who: car, do: register}
  far: {at: 0s, do: delay, by: 5ms, who: {interface: n6}}
  slow: {at: 0s, do: delay, by: 20ms, who: {interface: radio}}
capture: {interfaces: [xn], tables: [parquet, jsonl]}
stop: {at: 30s}
";
/// The host that the car talks to.
const HOST: [u8; 4] = [198, 51, 100, 1];

fn record(yaml: &str) -> Dataset<Vec<u8>> {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let (names, addresses) = (&simulation.names, &simulation.addresses);
    let create = |_: &str| Ok(Vec::new());
    let mut recorder =
        Recorder::new(&scenario, yaml, names.clone(), addresses.clone(), create).unwrap();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut recorder);
    recorder.finish(Some(&simulation)).unwrap()
}

/// How often the host is in a file.
fn count(file: &[u8]) -> usize {
    let places = file.windows(HOST.len());
    places.filter(|found| *found == HOST).count()
}

#[test]
fn forwarded_packets_are_in_the_table_and_in_a_capture() {
    let dataset = record(CAR);
    let table = std::str::from_utf8(&dataset.files["events.jsonl"]).unwrap();
    let rows = table
        .lines()
        .map(|line| serde_json::from_str(line).unwrap());
    let sent = rows.filter(|row: &Value| row["interface"] == "xn" && row["kind"] == "sent");
    let names = sent.map(|row| row["name"].as_str().unwrap().to_owned());
    let names: Vec<_> = names.collect();
    let count_of = |wanted: &str| names.iter().filter(|name| *name == wanted).count();
    let packets = count_of("Data");
    assert!(packets > 0, "{names:?}");
    assert!(count_of("EndMarker") > 0, "{names:?}");
    assert!(count_of("HandoverRequest") > 0, "{names:?}");

    assert_eq!(count(&dataset.files["xn-u.pcapng"]), packets);
}
