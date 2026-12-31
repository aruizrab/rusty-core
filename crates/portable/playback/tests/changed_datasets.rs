//! A run to which somebody added something gives a dataset that has all of it, and enough to make
//! the same dataset again.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::io;
use std::time::Duration;

use rusty_core_dataset::{Dataset, Known, Recorder};
use rusty_core_node::Time;
use rusty_core_playback::{Playback, Rest, Restoring, Snapshot, Until};
use serde_json::{Value, json};

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");

const PHONES: &str = "
phones:
  late: {supi: imsi-999700000000901, gnb: gnb-1}
groups:
  crowd: {count: 3, first_supi: imsi-999700000000910, gnbs: [gnb-1]}
timeline:
  late-registers: {at: 0s, who: late, do: register}
  late-connects: {at: 200ms, who: late, do: open_session}
  late-pings: {at: 400ms, who: late, do: ping}
  crowd-registers: {at: 100ms, who: crowd, do: register}
";

const FAULT: &str = "
timeline:
  late-leaves: {at: 300ms, who: late, do: deregister}
  slow: {at: 0s, do: delay, who: {interface: n2}, by: 1ms, for: 1s}
";

type Create = fn(&str) -> io::Result<Vec<u8>>;

struct Recorded {
    playback: Playback,
    recorder: Recorder<Vec<u8>, Create>,
    known: Known,
}

impl Recorded {
    fn new(playback: Playback) -> Self {
        let simulation = playback.simulation();
        let (names, addresses) = (simulation.names.clone(), simulation.addresses.clone());
        let create: Create = |_| Ok(Vec::new());
        let (scenario, yaml) = (playback.scenario(), playback.yaml());
        let recorder = Recorder::new(scenario, yaml, names, addresses, create).unwrap();
        Self {
            known: Known::new(simulation),
            recorder,
            playback,
        }
    }

    fn learn(&mut self) {
        if let Some(news) = self.known.learn(self.playback.simulation()) {
            self.recorder.learn(news);
        }
    }

    fn play_to(&mut self, millis: u64) {
        let until = Until::Time(Time::ZERO.after(Duration::from_millis(millis)));
        self.playback.advance(until, u64::MAX, &mut self.recorder);
    }

    fn change(&mut self, yaml: &str) {
        self.playback.change(yaml, &mut self.recorder).unwrap();
        self.learn();
    }

    fn finish(mut self) -> Dataset<Vec<u8>> {
        self.playback
            .describe(&mut self.recorder, Rest::Never)
            .unwrap();
        self.recorder
            .finish(Some(self.playback.simulation()))
            .unwrap()
    }

    /// Goes to where a snapshot was made.
    fn restored(snapshot: &[u8]) -> Self {
        let (playback, restoring) =
            Restoring::start(Snapshot::from_json(snapshot).unwrap()).unwrap();
        let mut run = Self::new(playback);
        while !restoring
            .advance(&mut run.playback, 100, &mut run.recorder)
            .unwrap()
        {
            run.learn();
        }
        run
    }
}

/// With all files, and tables that can be read here.
fn scenario() -> String {
    let yaml = PING.replace("\ncapture:", "\ncapture:\n  tables: [jsonl, parquet]");
    assert_ne!(yaml, PING);
    yaml
}

/// Changed twice, and stopped or played to its end.
fn changed(until: u64) -> Dataset<Vec<u8>> {
    let mut run = Recorded::new(Playback::new(&scenario()).unwrap());
    run.play_to(1500);
    run.change(PHONES);
    run.play_to(2500);
    run.change(FAULT);
    run.play_to(until);
    run.finish()
}

fn file(dataset: &Dataset<Vec<u8>>, name: &str) -> Value {
    serde_json::from_slice(&dataset.files[name]).unwrap()
}

fn rows(dataset: &Dataset<Vec<u8>>) -> Vec<Value> {
    let table = std::str::from_utf8(&dataset.files["events.jsonl"]).unwrap();
    let rows = table
        .lines()
        .map(|line| serde_json::from_str(line).unwrap());
    rows.collect()
}

#[test]
fn its_snapshot_makes_the_same_dataset_again() {
    for until in [2500, 2600, 5000] {
        let dataset = changed(until);
        let again = Recorded::restored(&dataset.files["snapshot.json"]).finish();
        assert_eq!(again.files, dataset.files, "until {until}");
        assert_eq!(again.checksum, dataset.checksum);
    }
}

#[test]
fn it_can_go_on_from_a_snapshot_of_before() {
    let dataset = changed(5000);
    let mut run = Recorded::new(Playback::new(&scenario()).unwrap());
    run.play_to(1500);
    run.change(PHONES);
    run.play_to(2000);
    let saved = run.playback.snapshot().unwrap().to_json();

    let mut run = Recorded::restored(saved.as_bytes());
    run.play_to(2500);
    run.change(FAULT);
    run.play_to(5000);
    assert_eq!(run.finish().files, dataset.files);
}

#[test]
fn its_manifest_says_how_often_it_was_changed() {
    let dataset = changed(5000);
    let manifest = file(&dataset, "manifest.json");
    assert_eq!(manifest["changes"], 2);
    assert!(manifest["files"]["snapshot.json"].is_object());
    assert!(manifest.get("stopped").is_none(), "{manifest}");
    let scenario = Playback::new(&scenario()).unwrap().scenario().hash();
    assert_eq!(manifest["scenario"], scenario);

    let mut run = Recorded::new(Playback::new(PING).unwrap());
    run.play_to(5000);
    let unchanged = run.finish();
    assert!(!unchanged.files.contains_key("snapshot.json"));
    assert!(file(&unchanged, "manifest.json").get("changes").is_none());
}

#[test]
fn it_names_everything_that_was_added() {
    let dataset = changed(5000);
    let rows = rows(&dataset);
    let has = |key: &str, name: &str| rows.iter().any(|row| row[key] == name);
    assert!(rows.iter().any(|row| row["node"] == "timeline"));
    for name in ["late", "crowd-1", "crowd-3"] {
        assert!(has("node", name) && has("peer", name), "{name}");
    }
    // Whatever has no name would be shown as two numbers.
    let is_named = |value: &Value| {
        let name = value.as_str();
        name.is_none_or(|name| !name.contains([':', '/']))
    };
    for row in &rows {
        assert!(is_named(&row["node"]) && is_named(&row["peer"]), "{row}");
    }
    let delays = rows.iter().filter(|row| row["kind"] == "fault");
    let mut delays = delays.peekable();
    assert!(delays.peek().is_some());
    assert!(delays.all(|row| row["data"]["fault"] == "slow"));
    let report = file(&dataset, "validation.json");
    assert_eq!(report["valid"], true, "{report}");
}

#[test]
fn a_fault_that_was_added_and_struck_nothing_makes_it_invalid() {
    let mut run = Recorded::new(Playback::new(&scenario()).unwrap());
    run.play_to(4900);
    run.change("timeline: {idle: {at: 50ms, do: drop, who: {interface: n2}, for: 1ms}}");
    run.play_to(5000);
    let dataset = run.finish();
    let report = file(&dataset, "validation.json");
    assert_eq!(report["valid"], false);
    assert!(report.to_string().contains("fault `idle` struck nothing"));
    assert_eq!(dataset.problems, ["faults: fault `idle` struck nothing"]);
    let hint = "scenario: validation.json says what did not go as it should";
    assert_eq!(dataset.apparent_problems, [hint]);
}

/// Nobody can say what comes out of a run once its network has limits, whoever set them. The phone cannot leave twice.
#[test]
fn a_limit_that_was_added_counts_as_one_from_the_start() {
    let leave = "one: {at: 100ms, who: phone-1, do: deregister}, two: {at: 900ms, who: phone-1, do: deregister}";
    let slow = "slow: {at: 0s, who: gnb-1, do: change_limits, delay: 1ms}";
    let finish = |steps: &str| {
        let mut run = Recorded::new(Playback::new(&scenario()).unwrap());
        run.play_to(3000);
        run.change(&format!("timeline: {{{steps}}}"));
        run.play_to(5000);
        run.finish()
    };
    let is_valid = |dataset| file(&dataset, "validation.json")["valid"].clone();
    assert_eq!(is_valid(finish(leave)), false);
    assert_eq!(is_valid(finish(&format!("{leave}, {slow}"))), true);
}

#[test]
fn it_has_the_keys_of_phones_that_were_added() {
    let dataset = changed(5000);
    let keys = file(&dataset, "keys.json");
    assert_eq!(keys["phones"].as_object().unwrap().len(), 1);
    let added = keys["added_phones"].as_object().unwrap();
    let names: Vec<_> = added.keys().collect();
    assert_eq!(names, ["crowd-1", "crowd-2", "crowd-3", "late"]);
    let supi = "imsi-999700000000901";
    assert_eq!(added["late"]["supi"], supi);
    let authentications = keys["authentications"].as_array().unwrap();
    assert!(authentications.iter().any(|it| it["supi"] == supi));

    // The same phone has the same keys if it is there from the start.
    let whole = scenario().replace(
        "\nphones:",
        "\nphones:\n  late: {supi: imsi-999700000000901, gnb: gnb-1}",
    );
    let whole = Recorded::new(Playback::new(&whole).unwrap()).finish();
    assert_eq!(file(&whole, "keys.json")["phones"]["late"], added["late"]);
}

/// The rows of the table of phones.
fn phones(dataset: &Dataset<Vec<u8>>) -> Vec<Value> {
    let table = std::str::from_utf8(&dataset.files["phones.jsonl"]).unwrap();
    let rows = table.lines();
    rows.map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Phones that draw what they are, and how often they send.
const DRAWN: &str = "
profiles:
  watcher:
    traffic:
      video: {every: {from: 1s, to: 5s}, uplink: {size: 1kB}}
  quiet: {}
groups:
  mixed: {count: 6, first_supi: imsi-999700000000910, gnbs: [gnb-1], profile: {watcher: '50%', quiet: '50%'}}
";

#[test]
fn the_table_of_phones_has_those_that_were_added() {
    let mut run = Recorded::new(Playback::new(&scenario()).unwrap());
    run.play_to(1000);
    run.change("phones: {late: {supi: imsi-999700000000901, gnb: gnb-1}}");
    run.play_to(1500);
    run.change(DRAWN);
    run.play_to(2000);
    // Its name comes before the others, but its phones are not those from the start.
    run.change("copies: {also: {of: mixed, count: 2}}");
    run.play_to(5000);
    let dataset = run.finish();

    let table = phones(&dataset);
    let names: Vec<_> = table.iter().map(|phone| phone["phone"].clone()).collect();
    let mixed = (1..=6).map(|number| format!("mixed-{number}"));
    let mut expected = ["phone-1", "late", "also-1", "also-2"]
        .map(String::from)
        .to_vec();
    expected.extend(mixed);
    assert_eq!(names, expected);
    let report = file(&dataset, "validation.json");
    assert_eq!(
        report["checks"]["recording"]["result"], "passed",
        "{report}"
    );

    // The same phones have the same rows if they are there from the start.
    let whole = format!("{}{DRAWN}", scenario());
    let mut run = Recorded::new(Playback::new(&whole).unwrap());
    run.change("copies: {also: {of: mixed, count: 2}}");
    let whole = phones(&run.finish());
    // Nor are those of a group from the start there twice.
    let (start, added) = whole.split_at(7);
    assert_eq!(start[0], table[0]);
    assert_eq!(start[1..], table[4..]);
    assert_eq!(added, &table[2..4]);
    let watchers = table.iter().filter(|phone| phone["profile"] == "watcher");
    assert!(watchers.clone().count() >= 3);
    for watcher in watchers {
        assert!(watcher["values"].is_object(), "{watcher}");
    }
}

#[test]
fn a_table_without_the_phones_that_were_added_makes_it_invalid() {
    let mut run = Recorded::new(Playback::new(&scenario()).unwrap());
    run.play_to(1500);
    run.change(PHONES);
    run.play_to(5000);
    // Nobody tells the recorder what the run is.
    let end = Some(run.playback.simulation());
    let dataset = run.recorder.finish(end).unwrap();

    let report = file(&dataset, "validation.json");
    assert_eq!(report["valid"], false);
    let problems = &report["checks"]["recording"]["problems"];
    let missing = |file| format!("{file} has 1 phones, and the run has 5");
    assert_eq!(
        *problems,
        json!([missing("phones.jsonl"), missing("phones.parquet")])
    );
}

#[test]
fn only_what_is_new_is_told() {
    let mut run = Recorded::new(Playback::new(PING).unwrap());
    assert!(run.known.learn(run.playback.simulation()).is_none());
    let names_in = |change: &str, run: &mut Recorded| {
        run.playback.change(change, &mut run.recorder).unwrap();
        let news = run.known.learn(run.playback.simulation()).unwrap();
        let steps: Vec<_> = news.steps.into_iter().map(|step| step.name).collect();
        (steps, news.names.into_values().collect::<Vec<_>>())
    };
    let step = "timeline: {more: {at: 1s, who: phone-1, do: ping}}";
    assert_eq!(names_in(step, &mut run), (vec!["more".to_owned()], vec![]));
    let phone = "phones: {late: {supi: imsi-999700000000901, gnb: gnb-1}}";
    assert_eq!(names_in(phone, &mut run), (vec![], vec!["late".to_owned()]));
    let next = "phones: {later: {supi: imsi-999700000000902, gnb: gnb-1}}";
    assert_eq!(names_in(next, &mut run), (vec![], vec!["later".to_owned()]));
    assert!(run.known.learn(run.playback.simulation()).is_none());
}
