//! A recording that starts in the middle of a run has the same from there on as one from the start,
//! and says what there was.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::io;
use std::time::Duration;

use rusty_core_dataset::{Dataset, History, Known, Recorder};
use rusty_core_node::{Observer, RunEvent, Time};
use rusty_core_playback::{Playback, Rest, Restoring, Snapshot, Until};
use rusty_core_setup::{AnyNode, Event, Message, Timer};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde_json::{Value, json};

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const WEAK: &str = include_str!("../../../../scenarios/weak-antenna.yaml");
const POWER_CUT: &str = include_str!("../../../../scenarios/power-cut.yaml");
const FAULTS: &str = include_str!("../../../../scenarios/faults.yaml");
const MISBEHAVING: &str = include_str!("../../../../scenarios/misbehaving-phones.yaml");
const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
const ON_THE_MOVE: &str = include_str!("../../../../scenarios/on-the-move.yaml");
const STOLEN: &str = include_str!("../../../../scenarios/stolen-handover.yaml");
const MIXED: &str = include_str!("../../../../scenarios/mixed-group.yaml");
const CROWDED: &str = include_str!("../../../../scenarios/crowded-cell.yaml");
const SLICES: &str = include_str!("../../../../scenarios/slices.yaml");
const OUTAGES: &str = include_str!("../../../../scenarios/slice-outages.yaml");
const TWO_GNBS: &str = include_str!("../../../../scenarios/two-gnbs.yaml");
const UPFS: &str = include_str!("../../../../scenarios/several-upfs.yaml");
const CHAINED: &str = include_str!("../../../../scenarios/chained-upfs.yaml");

type Create = fn(&str) -> io::Result<Vec<u8>>;
type Files = Recorder<Vec<u8>, Create>;

const CREATE: Create = |_| Ok(Vec::new());

/// Follows a run as whoever plays it does, with any number of recordings.
struct Run {
    playback: Playback,
    known: Known,
    watching: Watching,
}

struct Watching {
    history: History,
    recorders: Vec<Files>,
}

impl Observer<AnyNode> for Watching {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.history.follow(event);
        for recorder in &mut self.recorders {
            recorder.event(event);
        }
    }
}

impl Run {
    fn new(yaml: &str) -> Self {
        let playback = Playback::new(yaml).unwrap();
        Self::of(playback)
    }

    fn of(playback: Playback) -> Self {
        Self {
            known: Known::new(playback.simulation()),
            watching: Watching {
                history: History::new(playback.scenario(), playback.simulation()),
                recorders: Vec::new(),
            },
            playback,
        }
    }

    fn record(&mut self) {
        let (scenario, yaml) = (self.playback.scenario(), self.playback.yaml());
        let recorder = Recorder::join(
            &self.watching.history,
            self.playback.simulation(),
            scenario,
            yaml,
            CREATE,
        );
        self.watching.recorders.push(recorder.unwrap());
    }

    fn go(&mut self, until: Until) {
        self.playback.advance(until, u64::MAX, &mut self.watching);
    }

    fn play_to(&mut self, millis: u64) {
        self.go(Until::Time(Time::ZERO.after(Duration::from_millis(millis))));
    }

    fn change(&mut self, yaml: &str) {
        self.playback.change(yaml, &mut self.watching).unwrap();
        self.learn();
    }

    fn learn(&mut self) {
        if let Some(news) = self.known.learn(self.playback.simulation()) {
            self.watching.history.learn(news.clone());
            for recorder in &mut self.watching.recorders {
                recorder.learn(news.clone());
            }
        }
    }

    /// Ends the oldest recording.
    fn finish(&mut self, rest: Rest) -> Dataset<Vec<u8>> {
        let mut recorder = self.watching.recorders.remove(0);
        self.playback.describe(&mut recorder, rest).unwrap();
        recorder.finish(Some(self.playback.simulation())).unwrap()
    }
}

/// With every file that a dataset can have.
fn everything(yaml: &str) -> String {
    let (before, _) = yaml.split_once("\ncapture:").unwrap();
    let stop = yaml.split_once("\nstop:").unwrap().1;
    let capture = "{interfaces: [n1, n2, n3, n4, xn], export_keys: true, decrypted_n1: true, \
                   tables: [jsonl, parquet], measure_every: 1s}";
    format!("{before}\ncapture: {capture}\nstop:{stop}")
}

fn json(dataset: &Dataset<Vec<u8>>, name: &str) -> Value {
    serde_json::from_slice(&dataset.files[name]).unwrap()
}

/// The packets of a capture, with their times and comments.
fn packets(dataset: &Dataset<Vec<u8>>, name: &str) -> Vec<Vec<u8>> {
    const ENHANCED_PACKET: u32 = 6;
    let mut rest = &dataset.files[name][..];
    let number = |octets: &[u8]| u32::from_le_bytes(octets.try_into().unwrap());
    let mut found = Vec::new();
    while !rest.is_empty() {
        let (block, others) = rest.split_at(number(&rest[4..8]) as usize);
        if number(&block[..4]) == ENHANCED_PACKET {
            found.push(block.to_vec());
        }
        rest = others;
    }
    found
}

const LATE: &str = "
phones: {late: {supi: imsi-999700000900001, gnb: gnb-1}}
timeline:
  late-registers: {at: 0s, who: late, do: register}
  late-connects: {at: 200ms, who: late, do: open_session}
  late-lossy: {at: 300ms, do: drop, who: {interface: n2}, chance: 50%, for: 1s}
";

/// Records a run from its start and from several places, which has to give the same from there on.
fn check(yaml: &str, places: &[u64], changes: &[(u64, &str)]) {
    let yaml = everything(yaml);
    let mut run = Run::new(&yaml);
    run.record();
    let mut moments = Vec::new();
    let mut changes = changes.iter().peekable();
    for &place in places {
        while let Some((_, change)) = changes.next_if(|(at, _)| *at <= place) {
            run.change(change);
        }
        run.go(Until::Steps(place - run.playback.place().steps));
        moments.push(run.playback.moment());
        run.record();
    }
    run.go(Until::Time(Time::MAX));
    let whole = run.finish(Rest::Never);
    assert!(json(&whole, "manifest.json").get("started").is_none());

    for moment in moments {
        let part = run.finish(Rest::Never);
        let started = &json(&part, "manifest.json")["started"];
        let expected = json!({
            "time_ns": moment.time.as_nanos(),
            "next_event": moment.next_event.as_u64(),
        });
        assert_eq!(*started, expected);
        let table = |dataset: &Dataset<Vec<u8>>| {
            String::from_utf8(dataset.files["events.jsonl"].clone()).unwrap()
        };
        let (rows, all) = (table(&part), table(&whole));
        assert!(all.ends_with(&rows), "from {moment:?}");
        let last_missing = all[..all.len() - rows.len()].lines().next_back().unwrap();
        let last_missing: Value = serde_json::from_str(last_missing).unwrap();
        assert!(last_missing["id"].as_u64().unwrap() < moment.next_event.as_u64());
        for name in ["n1.pcapng", "n1-decrypted.pcapng"] {
            let [part, whole] = [&part, &whole].map(|dataset| packets(dataset, name));
            assert!(whole.ends_with(&part), "{name} from {moment:?}");
        }
        // What it cannot have does not make it invalid, but the rest is judged as always.
        let report = json(&part, "validation.json");
        assert_eq!(
            report["checks"]["recording"]["result"], "passed",
            "{report}"
        );
        let judged = json(&whole, "validation.json");
        let [outcome, faults] = ["outcome", "faults"].map(|check| &judged["checks"][check]);
        assert_eq!(report["checks"]["outcome"], *outcome);
        // A fault that was over before is not held against it.
        let problems = report["checks"]["faults"]["problems"].as_array().unwrap();
        let all = faults["problems"].as_array().unwrap();
        assert!(problems.iter().all(|it| all.contains(it)), "{report}");
        assert!(part.files.contains_key("snapshot.json"));
    }
}

#[test]
fn it_is_the_end_of_a_whole_one() {
    check(PING, &[1, 5, 10, 20, 30, 40, 60, 80], &[]);
    check(FAULTS, &[3, 50, 111, 200, 300, 400], &[]);
}

#[test]
fn it_is_so_with_misbehaving_phones() {
    check(MISBEHAVING, &[50, 100, 150, 200, 300, 500, 700], &[]);
}

#[test]
fn it_is_so_with_a_mixed_group() {
    check(MIXED, &[100, 1000], &[]);
}

/// Data sessions give their radio back after a second without a packet.
fn with_quiet_sessions(yaml: &str) -> String {
    let quiet = "network:\n  session_inactivity_timer: 1s\n";
    let yaml = yaml.replacen("network:\n", quiet, 1);
    assert!(yaml.contains(quiet));
    yaml
}

#[test]
fn it_is_so_with_quiet_sessions() {
    check(&with_quiet_sessions(FAULTS), &[2_000, 5_000], &[]);
}

/// The limits that a step has set hold for what follows, and so do its labels.
#[test]
fn it_is_so_with_limits_of_the_network() {
    let mut run = Run::new(&everything(CROWDED));
    let places = [9900, 11_000, 14_000, 15_500].map(|millis| {
        run.play_to(millis);
        run.playback.place().steps
    });
    check(CROWDED, &places, &[]);
    let no_fault = CROWDED.replace("fault: true", "fault: false");
    assert_ne!(no_fault, CROWDED);
    check(&no_fault, &places[1..3], &[]);
}

#[test]
fn it_is_so_with_moving_phones() {
    check(MOVING, &[100, 500, 1000, 2000], &[]);
    let less_traffic = ON_THE_MOVE.replace("{each_time: {from: 0s, to: 20ms}}", "1s");
    assert_ne!(less_traffic, ON_THE_MOVE);
    check(&less_traffic, &[100, 500, 1500], &[]);
}

/// While a gNB is off, before the AMF notices, and while others have no link to the core.
#[test]
fn it_is_so_with_gnbs_that_fail() {
    let mut run = Run::new(&everything(POWER_CUT));
    let places = [25_500, 40_000, 50_000, 85_000].map(|millis| {
        run.play_to(millis);
        run.playback.place().steps
    });
    check(POWER_CUT, &places, &[]);

    let mut run = Run::new(&everything(WEAK));
    let places = [35_000, 60_000, 90_000].map(|millis| {
        run.play_to(millis);
        run.playback.place().steps
    });
    check(WEAK, &places, &[]);
}

#[test]
fn so_it_is_after_changes() {
    let again = LATE.replace("late", "later").replace("900001", "900002");
    let again: &str = &again;
    let changes = [(20, LATE), (60, again)];
    check(PING, &[20, 40, 60, 61, 70, 90, 100], &changes);
    check(FAULTS, &[20, 60, 100, 300], &changes);
}

#[test]
fn from_the_start_it_is_a_whole_one() {
    let yaml = everything(PING);
    let playback = Playback::new(&yaml).unwrap();
    let simulation = playback.simulation();
    let (names, addresses) = (simulation.names.clone(), simulation.addresses.clone());
    let new = Recorder::new(playback.scenario(), &yaml, names, addresses, CREATE);
    let mut run = Run::new(&yaml);
    run.record();
    run.watching.recorders.push(new.unwrap());
    run.go(Until::Time(Time::MAX));
    let joined = run.finish(Rest::Never);
    assert_eq!(joined.files, run.finish(Rest::Never).files);
    assert!(!joined.files.contains_key("start.json"));
    assert!(!joined.files.contains_key("snapshot.json"));
}

#[test]
fn it_lists_what_there_was() {
    let mut run = Run::new(&everything(PING));
    run.play_to(2500);
    run.change(LATE);
    run.play_to(2600);
    run.record();
    run.play_to(5000);
    let dataset = run.finish(Rest::Never);
    let start = json(&dataset, "start.json");
    assert_eq!(start["time_ns"], 2_600_000_000_u64);
    let nodes = start["nodes"].as_array().unwrap();
    let node = |name: &str| nodes.iter().find(|node| node["node"] == name).unwrap();
    assert_eq!(node("gnb-1")["ready"], true);
    assert!(node("upf")["address"].is_string());
    assert!(node("amf").get("ready").is_none());
    let [late, phone] = &start["phones"].as_array().unwrap()[..] else {
        panic!("{start}");
    };
    // The order is that of the identities.
    let (phone, late) = if phone["node"] == "late" {
        (late, phone)
    } else {
        (phone, late)
    };
    assert_eq!(late["node"], "late");
    assert_eq!(late["registered"], true);
    assert_eq!(late["data_sessions"], json!([]));
    assert_eq!(phone["gnb"], "gnb-1");
    let connections = start["connections"].as_array().unwrap();
    let of_phone = connections.iter().find(|it| it["phone"] == "phone-1");
    let connection = of_phone.unwrap();
    assert_eq!(connections.len(), 2);
    assert_eq!(connection["gnb"], "gnb-1");
    assert_eq!(connection["ran_ue_ngap_id"], 0);
    assert_eq!(connection["amf_ue_ngap_id"], 1);
    let tunnel = &connection["data_sessions"][0];
    assert_eq!(tunnel["number"], 1);
    assert!(tunnel.get("from_gnb_teid").is_none());
    assert_eq!(start["passed_on"], json!([]));
    let session = &phone["data_sessions"][0];
    assert_eq!(session["number"], 1);
    assert_eq!(session["address"], "10.0.0.1");
    assert!(phone["gutis"][0].as_str().unwrap().starts_with("5g-guti-"));
    let [in_network] = &start["network_sessions"].as_array().unwrap()[..] else {
        panic!("{start}");
    };
    for key in ["number", "address", "data_network", "slice"] {
        assert_eq!(in_network[key], session[key], "{key}: {in_network}");
    }
    assert_eq!(in_network["phone"], "phone-1");
    assert_eq!(in_network["smf"], "smf");
    let n4 = &in_network["n4"];
    assert_eq!(n4["upf"], "upf");
    assert_eq!(n4["upf_teids"], json!([tunnel["upf_teid"]]));
    // As the event table writes them.
    let teid = tunnel["gnb_teid"].as_str().unwrap();
    assert_eq!(teid.len(), 8);
    assert_eq!(n4["to_gnbs"], json!([{"gnb": "gnb-1", "gnb_teid": teid}]));
    for (at, key) in [(in_network, "context"), (n4, "smf_seid"), (n4, "upf_seid")] {
        assert!(at[key].is_u64(), "{key}: {at}");
    }

    // The keys are those of a phone that was there before, too.
    let keys = json(&dataset, "keys.json");
    assert!(keys["added_phones"]["late"].is_object());
    assert_eq!(keys["added_phones"].as_object().unwrap().len(), 1);
    assert!(keys["phones"]["phone-1"].is_object());
    assert_eq!(keys["authentications"].as_array().unwrap().len(), 2);
}

/// Until the phone arrives, both gNBs have something for it, and what follows uses that.
#[test]
fn it_lists_both_connections_of_a_phone_on_its_way() {
    let area = "tracking_area: \"000001\"";
    let over_n2 = STOLEN.replace(area, &format!("{area}\n    xn: []"));
    assert_ne!(over_n2, STOLEN);
    for (yaml, next) in [(STOLEN, "east"), (&over_n2, "upf")] {
        let mut run = Run::new(&everything(yaml));
        run.play_to(12_000);
        run.record();
        run.play_to(15_000);
        run.record();
        let start = json(&run.finish(Rest::Unrecorded), "start.json");
        let connections = start["connections"].as_array().unwrap();
        let of_bus = connections.iter().filter(|it| it["phone"] == "bus-1");
        let of_bus: Vec<_> = of_bus.collect();
        let [old, new] = of_bus[..] else {
            panic!("{start}");
        };
        assert_eq!((&old["gnb"], &new["gnb"]), (&json!("west"), &json!("east")));
        assert!(new["amf_ue_ngap_id"].is_u64());
        // Without Xn, they have no numbers on it.
        assert_eq!(old["target_ue_xnap_id"].is_u64(), next == "east");
        for key in ["source_ue_xnap_id", "target_ue_xnap_id"] {
            assert_eq!(old.get(key), new.get(key), "{key}");
        }
        let [old, new] = [old, new].map(|it| &it["data_sessions"][0]);
        assert_eq!(old["number"], new["number"]);
        assert!(old.get("from_gnb_teid").is_none());
        let from_gnb = &new["from_gnb_teid"];
        assert!(from_gnb.is_string());
        let [passed_on] = &start["passed_on"].as_array().unwrap()[..] else {
            panic!("{start}");
        };
        assert_eq!(passed_on["gnb"], "west");
        assert_eq!(passed_on["phone"], "bus-1");
        assert_eq!(passed_on["gnb_teid"], old["gnb_teid"]);
        assert_eq!(passed_on["to"], next);
        // The UPF has a tunnel of its own on the way.
        assert_eq!(passed_on["to_teid"] == *from_gnb, next == "east");

        // Afterwards, only the new one is left.
        let start = json(&run.finish(Rest::Unrecorded), "start.json");
        let connections = start["connections"].as_array().unwrap();
        let of_bus = connections.iter().filter(|it| it["phone"] == "bus-1");
        let gnbs: Vec<_> = of_bus.map(|it| &it["gnb"]).collect();
        assert_eq!(gnbs, ["east"]);
        assert_eq!(start["passed_on"], json!([]));
    }
}

/// The same for phones with two gNBs. Fewer of them, and without traffic, or this would take minutes.
#[test]
fn it_explains_the_numbers_of_two_gnbs() {
    let (before, rest) = TWO_GNBS.split_once("    traffic:\n").unwrap();
    let (_, camera) = rest.split_once("  camera:\n").unwrap();
    let (camera, rest) = camera.split_once("    traffic:\n").unwrap();
    let (_, timeline) = rest.split_once("timeline:\n").unwrap();
    let yaml = format!("{before}  camera:\n{camera}timeline:\n{timeline}");
    let yaml = yaml.replace("count: 10", "count: 3");
    check_numbers(&yaml);
    let slow = "  slow-n2: {at: 0s, who: {interface: n2}, do: delay, by: 30ms, fault: false}
  slow-xn: {at: 0s, who: {interface: xn}, do: delay, by: 100ms, fault: false}
  slow-n4: {at: 0s, who: {interface: n4}, do: delay, by: 300ms, fault: false}";
    check_numbers(&with(&yaml, slow));
}

/// The two can know different things: while the first one asks, when the phone uses both, and when only the second
/// one still has something for it.
#[test]
fn it_lists_the_second_gnb_of_a_phone() {
    let slow = "  slow: {at: 0s, who: {interface: xn}, do: delay, by: 100ms, fault: false}";
    let mut run = Run::new(&everything(&with(TWO_GNBS, slow)));
    let starts = [10_050, 10_150, 10_250, 15_000, 20_050, 20_150, 50_000].map(|millis| {
        run.play_to(millis);
        run.record();
        let start = json(&run.finish(Rest::Unrecorded), "start.json");
        let all = start["second_gnbs"].as_array().unwrap().iter();
        let of_camera: Vec<_> = all
            .filter(|it| it["phone"] == "camera-1")
            .cloned()
            .collect();
        (start, of_camera)
    });
    let [asked, expected, begun, used, stopping, stopped, over] = &starts;
    for (start, of_camera) in &starts[..6] {
        let [it] = &of_camera[..] else {
            panic!("{start}");
        };
        assert_eq!(
            (&it["gnb"], &it["first_gnb"]),
            (&json!("east"), &json!("west"))
        );
        assert_eq!(it["first_ue_xnap_id"], used.1[0]["first_ue_xnap_id"]);
    }
    assert_eq!(asked.1[0].get("second_ue_xnap_id"), None);
    assert_eq!(asked.1[0]["data_sessions"], json!([]));

    // The UPF sends to the second gNB, which has the session. The first one has only a connection.
    let (start, second) = (&used.0, &used.1[0]);
    let tunnel = &second["data_sessions"][0];
    // The first one passes on what it still gets, until the UPF has said that this was all.
    let before = &begun.1[0]["data_sessions"][0]["from_gnb_teid"];
    assert!(before.is_string(), "{}", begun.0);
    assert_eq!(tunnel.get("from_gnb_teid"), None);
    let connections = start["connections"].as_array().unwrap();
    let of_camera = connections.iter().find(|it| it["phone"] == "camera-1");
    assert_eq!(of_camera.unwrap()["gnb"], "west");
    let sessions = start["network_sessions"].as_array().unwrap();
    let of_camera = sessions.iter().find(|it| it["phone"] == "camera-1");
    let ways = &of_camera.unwrap()["n4"]["to_gnbs"];
    let there = json!({"gnb": "east", "gnb_teid": tunnel["gnb_teid"]});
    assert_eq!(ways, &json!([there]));
    for (_, second) in [expected, begun, stopping, stopped] {
        assert_eq!(
            second[0]["second_ue_xnap_id"],
            used.1[0]["second_ue_xnap_id"]
        );
    }
    assert!(over.1.is_empty(), "{}", over.0);
}

/// The network may still have a connection for it.
#[test]
fn it_says_which_phones_are_gone() {
    let steps = "  dead: {at: 2500ms, for: 1s, who: phone-1, do: vanish}
";
    let gone = |from| json(&part_with(steps, from), "start.json")["phones"][0]["vanished"].clone();
    let found = [2, 3, 4].map(|second| gone(second * 1000));
    assert_eq!(found, [Value::Null, json!(true), Value::Null]);
}

/// The AMF still has the connections of a gNB that failed until it notices.
#[test]
fn it_says_which_gnbs_are_off() {
    let mut run = Run::new(&everything(POWER_CUT));
    let found = [24, 26, 50, 60].map(|second| {
        run.play_to(second * 1000);
        run.record();
        let start = json(&run.finish(Rest::Never), "start.json");
        let nodes = start["nodes"].as_array().unwrap();
        let middle = nodes.iter().find(|node| node["node"] == "middle").unwrap();
        let connections = start["connections"].as_array().unwrap();
        let of_middle = connections.iter().filter(|it| it["gnb"] == "middle");
        let is_connected = of_middle.clone().count() > 0;
        let has_tunnels = of_middle
            .filter_map(|it| it["data_sessions"].as_array())
            .any(|sessions| !sessions.is_empty());
        let ready = middle["ready"].as_bool().unwrap();
        (ready, middle["off"] == true, is_connected, has_tunnels)
    });
    assert_eq!(found[0], (true, false, true, true));
    assert_eq!(found[1], (false, true, true, false));
    assert_eq!(found[2], (false, true, false, false));
    assert_eq!((found[3].0, found[3].1), (true, false));
}

/// It gets 40 dB weaker from 25 s to 45 s, and goes back from 85 s to 105 s.
#[test]
fn it_says_how_much_weaker_gnbs_send() {
    let mut run = Run::new(&everything(WEAK));
    let found = [24, 35, 50, 90, 106].map(|second| {
        run.play_to(second * 1000);
        run.record();
        let start = json(&run.finish(Rest::Never), "start.json");
        let nodes = start["nodes"].as_array().unwrap();
        let middle = nodes.iter().find(|node| node["node"] == "middle").unwrap();
        middle["weakened"].clone()
    });
    let weakened =
        |now, by, seconds: u64| json!({ "now": now, "by": by, "over_ns": seconds * 1_000_000_000 });
    let expected = [
        Value::Null,
        weakened(2000, 4000, 10),
        weakened(4000, 4000, 0),
        weakened(3000, 0, 15),
        Value::Null,
    ];
    assert_eq!(found, expected);
}

#[test]
fn its_snapshot_leads_to_what_is_missing() {
    let yaml = everything(PING);
    let mut run = Run::new(&yaml);
    run.record();
    run.play_to(2000);
    run.record();
    run.play_to(3000);
    let whole = run.finish(Rest::Never);
    let part = run.finish(Rest::Unrecorded);

    let snapshot = Snapshot::from_json(&part.files["snapshot.json"]).unwrap();
    let (playback, restoring) = Restoring::start(snapshot).unwrap();
    let mut again = Run::of(playback);
    again.record();
    while !restoring
        .advance(&mut again.playback, 1000, &mut again.watching)
        .unwrap()
    {
        again.learn();
    }
    assert_eq!(again.finish(Rest::Never).files, whole.files);
}

#[test]
fn a_recording_can_end_before_the_run() {
    let mut run = Run::new(&everything(PING));
    run.play_to(1000);
    run.record();
    run.play_to(2000);
    let dataset = run.finish(Rest::Unrecorded);
    let manifest = json(&dataset, "manifest.json");
    assert_eq!(manifest["ended"]["time_ns"], 2_000_000_000_u64);
    assert!(manifest.get("stopped").is_none());
    let report = json(&dataset, "validation.json");
    assert_eq!(report["valid"], true, "{report}");
    for check in ["faults", "outcome"] {
        assert_eq!(report["checks"][check]["result"], "not_checked");
    }

    // The next one has what came after.
    run.record();
    run.play_to(5000);
    let next = run.finish(Rest::Unrecorded);
    let next = json(&next, "manifest.json");
    assert_eq!(next["started"], manifest["ended"]);
    assert!(next.get("ended").is_none(), "the scenario has ended");
}

#[test]
fn what_went_wrong_before_is_no_problem_of_it() {
    let yaml = everything(PING).replace(
        "\ntimeline:",
        "\ntimeline:\n  early: {at: 1ms, who: phone-1, do: ping}",
    );
    let mut run = Run::new(&yaml);
    run.record();
    run.play_to(3500);
    run.record();
    run.play_to(5000);
    let [whole, part] = [Rest::Never; 2].map(|rest| json(&run.finish(rest), "validation.json"));
    assert_eq!(whole["checks"]["steps"]["result"], "failed", "{whole}");
    assert_eq!(part["checks"]["steps"]["result"], "passed", "{part}");
}

/// Orders to the phone met before, but it was told to register again since then.
#[test]
fn what_met_before_excuses_nothing_in_it() {
    let limits = "\nlimits: {links: {n2: {delay: 4ms}}}\ntimeline:
  met-1: {at: 3200ms, who: phone-1, do: close_session}
  met-2: {at: 3210ms, who: phone-1, do: ping}
  new: {at: 4s, who: phone-1, do: register}
  late: {at: 4600ms, who: phone-1, do: ping}";
    let mut run = Run::new(&everything(PING).replace("\ntimeline:", limits));
    run.record();
    run.play_to(4100);
    run.record();
    run.play_to(5000);
    let [whole, part] = [Rest::Never; 2].map(|rest| json(&run.finish(rest), "validation.json"));
    let problems = serde_json::json!(["phone-1 could not send a ping at 4.600000000 s"]);
    // The example has another ping before the phone registers again.
    let notes = "phone-1 could not send a ping at 3.210000000 s, 2 times in all";
    let notes = serde_json::json!([notes]);
    assert_eq!(whole["checks"]["steps"]["problems"], problems);
    assert_eq!(whole["checks"]["steps"]["notes"], notes);
    assert_eq!(part["checks"]["steps"]["problems"], problems);
    assert_eq!(part["checks"]["steps"]["notes"], serde_json::json!([]));
}

/// The step that limits the network is added when orders to the phone are about to meet, and begins later.
#[test]
fn a_limit_that_is_added_does_not_take_an_excuse_away() {
    let limits = "\nlimits: {links: {n2: {delay: 4ms}}}\ntimeline:
  met-1: {at: 3200ms, who: phone-1, do: close_session}
  met-2: {at: 3210ms, who: phone-1, do: ping}";
    let mut run = Run::new(&everything(PING).replace("\ntimeline:", limits));
    run.record();
    run.play_to(3205);
    run.change("timeline: {busy: {at: 1s, who: gnb-1, do: change_limits, downlink: 10Mbps}}");
    run.play_to(5000);
    let report = json(&run.finish(Rest::Never), "validation.json");
    assert_eq!(report["checks"]["steps"]["result"], "passed", "{report}");
    assert_ne!(report["checks"]["steps"]["notes"], serde_json::json!([]));
}

/// The scenario of a ping with more steps, and a recording from this time on.
fn part_with(steps: &str, from: u64) -> Dataset<Vec<u8>> {
    let yaml = everything(PING).replace("\ntimeline:", &format!("\ntimeline:\n{steps}"));
    let mut run = Run::new(&yaml);
    run.play_to(from);
    run.record();
    run.play_to(5000);
    run.finish(Rest::Never)
}

#[test]
fn steps_that_were_over_before_are_no_problem_of_it() {
    // Nothing is on N3 so early.
    let idle = "  idle: {at: 1ms, for: 100ms, who: {interface: n3}, do: drop}";
    let gave_up = "  gave-up: {when: {kind: reported, name: SessionRefused}, within: 1s, who: phone-1, do: ping}";
    let again = "  again: {at: 1ms, for: 1ms, every: 3s, times: 2, who: {interface: n3}, do: drop}";
    let on = "  still-on: {at: 1ms, who: {interface: n3}, do: drop, skip: 1000}";
    for (step, check, before, after) in [
        (idle, "faults", 50, 200),
        (gave_up, "steps", 900, 1200),
        (again, "faults", 2000, 3500),
        (on, "faults", 2000, u64::MAX),
    ] {
        let result = |from| {
            let report = json(&part_with(step, from), "validation.json");
            report["checks"][check]["result"].clone()
        };
        assert_eq!(result(before), "failed", "{step}");
        if after < u64::MAX {
            assert_eq!(result(after), "passed", "{step}");
        }
    }
}

#[test]
fn it_lists_sessions_that_only_the_network_has() {
    let lost =
        "  lose: {at: 2s, who: {interface: radio, from: gnb-1, to: phone-1}, do: drop, count: 1}";
    let start = json(&part_with(lost, 2500), "start.json");
    assert_eq!(start["phones"][0]["data_sessions"], json!([]));
    let [session] = &start["network_sessions"].as_array().unwrap()[..] else {
        panic!("{start}");
    };
    assert_eq!(session["number"], 1);
    assert_eq!(session["address"], "10.0.0.1");
    assert_eq!(session["data_network"], "internet");
    assert!(session["slice"].is_string());
    assert!(session["n4"]["smf_seid"].is_u64());
    assert!(session["n4"]["upf_seid"].is_u64());
}

/// The scenario alone would make a longer dataset, or none that starts in the middle.
#[test]
fn it_has_a_snapshot_if_the_scenario_is_not_enough() {
    for (from, until, rest, expected) in [
        (0, 2000, Rest::Unrecorded, true),
        (1000, 2000, Rest::Unrecorded, true),
        (1000, 5000, Rest::Never, true),
        (0, 5000, Rest::Unrecorded, false),
        // The manifest says where the run was stopped.
        (0, 2000, Rest::Never, false),
        (0, 5000, Rest::Never, false),
    ] {
        let mut run = Run::new(&everything(PING));
        if from > 0 {
            run.play_to(from);
        }
        run.record();
        run.play_to(until);
        let files = run.finish(rest).files;
        let found = files.contains_key("snapshot.json");
        assert_eq!(found, expected, "from {from} until {until}, {rest:?}");
    }
}

/// Adds steps to a scenario.
fn with(yaml: &str, steps: &str) -> String {
    let changed = yaml.replacen("\ntimeline:\n", &format!("\ntimeline:\n{steps}\n"), 1);
    assert_ne!(changed, yaml);
    changed
}

const CLOSE: &str = "  slow: {at: 2900ms, who: {interface: n4}, do: delay, by: 500ms}
  close: {at: 3s, who: phone-1, do: close_session}";
const LEAVE: &str = "  slow: {at: 2900ms, who: {interface: n2}, do: delay, by: 100ms}
  leave: {at: 3s, who: phone-1, do: deregister}";
const CRASH: &str = "  slow: {at: 2900ms, who: {interface: n4}, do: delay, by: 500ms}
  crash: {at: 3s, who: smf, do: restart}";

/// The list from this time on, of a ping with more steps.
fn start_at(steps: &str, millis: u64) -> Value {
    let mut run = Run::new(&everything(&with(PING, steps)));
    run.play_to(millis);
    run.record();
    json(&run.finish(Rest::Unrecorded), "start.json")
}

/// In the west, three UPFs pass packets on.
#[test]
fn it_lists_all_upfs_of_a_session() {
    let mut run = Run::new(&everything(CHAINED));
    run.play_to(9000);
    run.record();
    let start = json(&run.finish(Rest::Unrecorded), "start.json");
    let sessions = start["network_sessions"].as_array().unwrap();
    let of = |phone: &str| sessions.iter().find(|it| it["phone"] == phone).unwrap();
    // Nothing is left over that only a UPF would have.
    assert_eq!(sessions.len(), 12);
    let session = of("people-1");
    let near = &session["n4"];
    let [regional, central] = &session["n4_behind"].as_array().unwrap()[..] else {
        panic!("{session}");
    };
    let names = [near, regional, central].map(|it| it["upf"].as_str().unwrap());
    assert_eq!(names, ["near-west", "regional", "central"]);
    assert_eq!(near["to_gnbs"][0]["gnb"], "west");
    // Each one sends to where the next one gets its packets, in both directions.
    for (from, to) in [
        (near, regional),
        (regional, near),
        (regional, central),
        (central, regional),
    ] {
        let next = from["to_upfs"].as_array().unwrap().iter();
        let next = next.filter(|it| it["upf"] == to["upf"]);
        let teids: Vec<_> = next.map(|it| &it["upf_teid"]).collect();
        let [teid] = teids[..] else {
            panic!("{from}");
        };
        assert!(
            to["upf_teids"].as_array().unwrap().contains(teid),
            "{from} {to}"
        );
    }
    assert_eq!(regional["to_gnbs"], json!([]));
    assert_eq!(regional["to_upfs"].as_array().unwrap().len(), 2);
    let behind = &of("people-2")["n4_behind"];
    assert_eq!(behind.as_array().unwrap().len(), 1);
}

#[test]
fn it_lists_what_only_one_side_still_has() {
    // The phone and the SMF are done with it, but the UPF has not said so.
    let start = start_at(CLOSE, 3200);
    assert_eq!(start["phones"][0]["data_sessions"], json!([]));
    assert_eq!(start["connections"][0]["data_sessions"], json!([]));
    let [ending] = &start["network_sessions"].as_array().unwrap()[..] else {
        panic!("{start}");
    };
    assert_eq!(ending["phone"], "phone-1");
    assert_eq!(ending["number"], 1);
    assert_eq!(ending["address"], "10.0.0.1");
    assert!(ending.get("context").is_none());
    assert!(ending["n4"]["upf_seid"].is_u64());

    // The SMF has forgotten everything, and the UPF does not know that yet.
    let start = start_at(CRASH, 3200);
    let [forgotten, at_amf] = &start["network_sessions"].as_array().unwrap()[..] else {
        panic!("{start}");
    };
    assert_eq!(forgotten["address"], "10.0.0.1");
    assert_eq!(forgotten["smf"], "smf");
    for key in ["phone", "number", "context"] {
        assert!(forgotten.get(key).is_none(), "{key}: {forgotten}");
    }
    let tunnel = &start["connections"][0]["data_sessions"][0]["upf_teid"];
    assert_eq!(forgotten["n4"]["upf_teids"], json!([tunnel]));

    // Nor does the AMF.
    assert_eq!(at_amf["phone"], "phone-1");
    assert_eq!(at_amf["number"], 1);
    assert_eq!(at_amf["smf"], "smf");
    assert!(at_amf["context"].is_u64());
    assert!(at_amf.get("n4").is_none());

    // The gNB has let the phone go with the AMF, and the UPF does not know that.
    let start = start_at("  crash: {at: 3s, who: amf, do: restart}", 3200);
    assert_eq!(start["connections"], json!([]));
    let [session] = &start["network_sessions"].as_array().unwrap()[..] else {
        panic!("{start}");
    };
    assert_eq!(session["n4"]["to_gnbs"][0]["gnb"], "gnb-1");
    assert!(session["n4"]["to_gnbs"][0]["gnb_teid"].is_string());

    // The gNB has let the phone go, and the AMF does not know that yet.
    let has_left = |millis| {
        let start = start_at(LEAVE, millis);
        let connections = start["connections"].as_array().unwrap().clone();
        let count = connections.len();
        (count == 1 && connections[0]["data_sessions"] == json!([])).then(|| start.clone())
    };
    let start = (3000..3600).step_by(50).find_map(has_left).unwrap();
    let connection = &start["connections"][0];
    assert_eq!(connection["phone"], "phone-1", "{start}");
    assert_eq!(connection["ran_ue_ngap_id"], 0);
    assert_eq!(connection["amf_ue_ngap_id"], 1);
}

/// The AMF gives numbers that the gNB does not know at first.
#[test]
fn it_lists_what_a_gnb_was_asked_for() {
    let slow = "  slow: {at: 0s, who: {interface: n2}, do: delay, by: 100ms, fault: false}";
    let mut run = Run::new(&everything(&with(PING, slow)));
    run.play_to(1010);
    run.change(LATE);
    run.play_to(1180);
    run.record();
    let start = json(&run.finish(Rest::Unrecorded), "start.json");
    let connections = start["connections"].as_array().unwrap().iter();
    let numbers = connections.map(|it| (&it["ran_ue_ngap_id"], &it["amf_ue_ngap_id"]));
    let numbers: Vec<_> = numbers.collect();
    assert_eq!(
        numbers,
        [(&json!(0), &json!(1)), (&json!(1), &json!(2))],
        "{start}"
    );

    let area = "tracking_area: \"000001\"";
    let over_n2 = STOLEN.replace(area, &format!("{area}\n    xn: []"));
    let mut run = Run::new(&everything(&with(&over_n2, slow)));
    let mut found = false;
    for millis in (10_000..14_000).step_by(20) {
        run.play_to(millis);
        run.record();
        let start = json(&run.finish(Rest::Unrecorded), "start.json");
        let connections = start["connections"].as_array().unwrap();
        for it in connections.iter().filter(|it| it["phone"] == "bus-1") {
            assert!(it["amf_ue_ngap_id"].is_u64(), "{start}");
            let same = |other: &&Value| {
                (&other["gnb"], &other["amf_ue_ngap_id"]) == (&it["gnb"], &it["amf_ue_ngap_id"])
            };
            assert_eq!(connections.iter().filter(same).count(), 1, "{start}");
            found |= it["gnb"] == "east" && it.get("ran_ue_ngap_id").is_none();
        }
    }
    assert!(found);
}

/// The AMF does not know it then, but the phone uses it later.
#[test]
fn it_lists_the_identity_of_a_phone_that_registers_again() {
    let again = "  crash: {at: 3s, who: amf, do: restart}
  lose: {at: 3100ms, who: {interface: radio, from: gnb-1}, do: drop}
  again: {at: 3100ms, who: phone-1, do: DO}";
    for what in ["register", "deregister"] {
        let steps = again.replace("DO", what);
        let gutis =
            [2900, 3050, 3200].map(|millis| start_at(&steps, millis)["phones"][0]["gutis"].clone());
        assert_eq!(gutis[0].as_array().unwrap().len(), 1);
        assert_eq!(gutis[0], gutis[1]);
        assert_eq!(gutis[0], gutis[2], "{what}");
    }
}

/// The numbers in a row that functions call phones and data sessions by. Those of the AMF count from 1, and
/// the others are large.
fn numbers_in(row: &Value) -> BTreeSet<(bool, u64)> {
    fn search(value: &Value, found: &mut BTreeSet<(bool, u64)>) {
        match value {
            Value::Number(number) => {
                let large = number.as_u64().filter(|number| *number >= 1 << 32);
                found.extend(large.map(|number| (false, number)));
            }
            Value::Array(values) => values.iter().for_each(|value| search(value, found)),
            Value::Object(values) => {
                for (key, value) in values {
                    // The numbers of requests.
                    if key != "id" && key != "after" {
                        search(value, found);
                    }
                }
            }
            _ => {}
        }
    }
    let mut found = BTreeSet::new();
    let (kind, data) = (row["kind"].as_str().unwrap(), &row["data"]);
    // What it calls streams of packets is only for itself.
    if row["node"] == "internet" || kind == "started" || kind == "measured" {
        return found;
    }
    search(data, &mut found);
    let is_count = row["name"] == "RegisteredPhones";
    if row["node"] == "amf" && (kind == "reported" || kind == "timer_set") && !is_count {
        let number = data.as_u64().or_else(|| data["phone"].as_u64());
        found.extend(number.map(|number| (true, number)));
    }
    found
}

/// All numbers in a value.
fn all_numbers(value: &Value) -> Vec<u64> {
    match value {
        Value::Number(number) => number.as_u64().into_iter().collect(),
        Value::Array(values) => values.iter().flat_map(all_numbers).collect(),
        Value::Object(values) => values.values().flat_map(all_numbers).collect(),
        _ => Vec::new(),
    }
}

/// Starts recordings at many places of a run. Whatever has a number then and is called by it later has to be in
/// their lists.
fn check_numbers(yaml: &str) {
    let mut run = Run::new(&everything(yaml));
    run.record();
    let mut starts = Vec::new();
    let mut steps = 5;
    while !run.playback.has_ended() {
        run.go(Until::Steps(steps));
        steps += steps / 8 + 1;
        run.record();
        let whole = run.watching.recorders.remove(0);
        let start = json(&run.finish(Rest::Unrecorded), "start.json");
        run.watching.recorders.push(whole);
        starts.push((run.playback.moment().next_event.as_u64(), start));
    }
    let table = run
        .finish(Rest::Never)
        .files
        .remove("events.jsonl")
        .unwrap();
    let mut seen = BTreeMap::<_, Vec<_>>::new();
    for row in String::from_utf8(table).unwrap().lines() {
        let row: Value = serde_json::from_str(row).unwrap();
        for number in numbers_in(&row) {
            seen.entry(number).or_default().push(row.clone());
        }
    }
    let (starts_made, numbers) = (starts.len(), seen.len());
    assert!(starts_made > 5 && numbers > 2, "{starts_made}, {numbers}");
    for (next, start) in starts {
        let is_before = |row: &Value| row["id"].as_u64().unwrap() < next;
        let of_amf = (start["connections"].as_array().unwrap().iter())
            .filter_map(|it| Some((true, it["amf_ue_ngap_id"].as_u64()?)));
        let large = ["nodes", "phones", "network_sessions"].map(|list| all_numbers(&start[list]));
        let large = large.into_iter().flatten().map(|number| (false, number));
        let listed: BTreeSet<_> = of_amf.chain(large).collect();
        for (number, rows) in &seen {
            let Some(row) = rows.iter().find(|row| !is_before(row)) else {
                continue;
            };
            // After a restart, the AMF begins again. The SMF can call a session what it called something
            // else.
            let is_new = ["PhoneConnected", "SessionEstablished"]
                .iter()
                .any(|it| row["name"] == *it);
            let is_known = listed.contains(number) || is_new || !is_before(&rows[0]);
            assert!(is_known, "{number:?} is not in {start}, but in {row}");
        }
    }
}

#[test]
fn it_explains_the_numbers_that_follow() {
    for steps in [CLOSE, LEAVE, CRASH] {
        check_numbers(&with(PING, steps));
    }
    let slow = "  slow-n2: {at: 0s, who: {interface: n2}, do: delay, by: 30ms, fault: false}
  slow-n4: {at: 0s, who: {interface: n4}, do: delay, by: 300ms, fault: false}
  slow-n11: {at: 0s, who: {interface: sbi}, do: delay, by: 70ms, fault: false}";
    for yaml in [SLICES, STOLEN, UPFS, CHAINED, OUTAGES, POWER_CUT] {
        check_numbers(yaml);
        check_numbers(&with(yaml, slow));
    }
    check_numbers(FAULTS);
    // Sessions that give their radio back and get it again while the phone stays connected.
    for yaml in [UPFS, CHAINED, FAULTS] {
        check_numbers(&with_quiet_sessions(yaml));
    }
}
