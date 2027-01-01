//! What somebody adds to a run while it goes on happens, has the addition as its cause, and
//! happens again in the same way when the run is restored.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_dataset::Rows;
use rusty_core_node::{EventId, NodeId, Observer, RunEvent, Time};
use rusty_core_playback::{
    ChangeError, Playback, Progress, RestoreError, Restoring, Snapshot, Until,
};
use rusty_core_setup::{AnyNode, Event, Message, TIMELINE, TIMELINE_NAME, Timer, places};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde_json::{Value, json};

const REGISTRATION: &str = include_str!("../../../../scenarios/one-registration.yaml");
const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const FAULTS: &str = include_str!("../../../../scenarios/faults.yaml");
const SLICES: &str = include_str!("../../../../scenarios/slice-outages.yaml");
const POLICIES: &str = include_str!("../../../../scenarios/policy-changes.yaml");
const TRAFFIC: &str = include_str!("../../../../scenarios/traffic.yaml");
const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
/// Nothing happens in it by itself.
const EMPTY: &str = "
format: 2
seed: 3
network: {plmn: 999-70, slices: ['1'], security: {concealment: profile_a}}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: '000001'}
  gnb-2: {id: 000002/24, tracking_area: '000001'}
phones: {}
timeline: {}
capture: {interfaces: []}
stop: {at: 20s}
";

/// Every event of a run as a line of the event table.
#[derive(Clone)]
struct Lines {
    rows: Rows,
    names: BTreeMap<NodeId, String>,
    steps: usize,
    text: Vec<String>,
}

impl Lines {
    fn new(playback: &Playback) -> Self {
        let simulation = playback.simulation();
        let mut names = simulation.names.clone();
        names.insert(TIMELINE, TIMELINE_NAME.to_owned());
        Self {
            rows: Rows::new(simulation.steps.clone(), places(playback.scenario())),
            names,
            steps: simulation.steps.len(),
            text: Vec::new(),
        }
    }

    /// Has to be called after each change.
    fn learn(&mut self, playback: &Playback) {
        let simulation = playback.simulation();
        self.names.extend(simulation.names.clone());
        let new = simulation.steps.iter().skip(self.steps).cloned();
        self.rows.add_steps(new.collect());
        self.steps = simulation.steps.len();
    }

    fn json(&self) -> impl Iterator<Item = Value> {
        (self.text.iter()).map(|line| serde_json::from_str(line).unwrap())
    }

    /// The name of the message or fault, and the node, of all events that go back to this one.
    fn follow(&self, cause: EventId) -> Vec<(String, String)> {
        let mut known = vec![cause.as_u64()];
        let mut found = Vec::new();
        for row in self.json() {
            if row["cause"]
                .as_u64()
                .is_some_and(|cause| known.contains(&cause))
            {
                known.push(row["id"].as_u64().unwrap());
                let text = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
                found.push((text("node"), text("name")));
            }
        }
        found
    }

    fn has(&self, node: &str, name: &str) -> bool {
        self.json()
            .any(|row| row["node"] == node && row["name"] == name)
    }
}

impl Observer<AnyNode> for Lines {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let Some(row) = self.rows.next(event, &self.names).unwrap() else {
            return;
        };
        let content = row.content;
        let data = content
            .data
            .map(|data| serde_json::from_str(&data).unwrap());
        let line = json!({
            "id": row.id,
            "cause": row.cause,
            "label": row.label,
            "time_ns": row.time_ns,
            "node": row.node,
            "kind": row.kind,
            "peer": row.peer,
            "timer": row.timer,
            "expires_ns": row.expires_ns,
            "interface": content.interface,
            "name": content.name,
            "octets": content.octets,
            "data": data.unwrap_or(Value::Null),
        });
        self.text.push(line.to_string());
    }
}

fn start(yaml: &str) -> Playback {
    Playback::new(yaml).expect("a scenario that can run")
}

fn play_to(playback: &mut Playback, millis: u64, lines: &mut Lines) {
    let time = Time::ZERO.after(Duration::from_millis(millis));
    playback.advance(Until::Time(time), u64::MAX, lines);
}

fn to_the_end(playback: &mut Playback, lines: &mut Lines) {
    let end = playback.advance(Until::Time(Time::MAX), u64::MAX, lines);
    assert_eq!(end, Progress::Ended);
}

fn change(playback: &mut Playback, yaml: &str, lines: &mut Lines) -> EventId {
    let event = playback.change(yaml, lines).unwrap_or_else(|error| {
        panic!("{error}\n{yaml}");
    });
    lines.learn(playback);
    event
}

/// Restores a snapshot from its file.
fn restore(snapshot: &Snapshot) -> (Playback, Lines) {
    let snapshot = Snapshot::from_json(snapshot.to_json().as_bytes()).unwrap();
    let (mut playback, restoring) = Restoring::start(snapshot).unwrap();
    let mut lines = Lines::new(&playback);
    while !restoring.advance(&mut playback, 1000, &mut lines).unwrap() {
        lines.learn(&playback);
    }
    (playback, lines)
}

fn is_registered(playback: &Playback, name: &str) -> bool {
    let simulation = playback.simulation();
    let mut names = simulation.names.iter();
    let (id, _) = names.find(|(_, other)| *other == name).unwrap();
    let Some(AnyNode::Phone(phone)) = simulation.sim.node(*id) else {
        panic!("{name} is no phone");
    };
    phone.is_registered()
}

const PHONE: &str = "
phones:
  late: {supi: imsi-999700000000901, gnb: gnb-1}
timeline:
  late-registers: {at: 0s, who: late, do: register}
  late-connects: {at: 200ms, who: late, do: open_session}
  late-pings: {at: 400ms, who: late, do: ping}
";

const GROUP: &str = "
groups:
  crowd:
    count: 5
    first_supi: imsi-999700000000910
    gnbs: [gnb-1]
    open_session_after: 100ms
    traffic: {app: {every: {each_time: {average: 200ms}}, uplink: {packets: 2, octets: 100}}}
timeline:
  crowd-arrives: {at: 10ms, who: crowd, do: register, over: 100ms}
";

const TROUBLE: &str = "
timeline:
  b-restart: {at: 50ms, do: restart, who: udm}
  a-lossy: {at: 1ms, do: drop, who: {interface: sbi}, chance: 20%, for: 100ms}
  c-cut: {at: 60ms, do: disconnect, who: gnb-1}
";

fn check_repeats(yaml: &str, pieces: [&str; 4]) {
    let mut whole = start(yaml);
    let mut lines = Lines::new(&whole);
    let mut saved = vec![whole.snapshot().unwrap()];
    let mut at = 0;
    // Also twice at the same place, at places between two steps, and at time zero.
    for piece in pieces {
        change(&mut whole, piece, &mut lines);
        saved.push(whole.snapshot().unwrap());
        whole.advance(Until::Steps(3), u64::MAX, &mut lines);
        saved.push(whole.snapshot().unwrap());
        at += 250;
        play_to(&mut whole, at, &mut lines);
        saved.push(whole.snapshot().unwrap());
    }
    play_to(&mut whole, 3000, &mut lines);
    let end = whole.snapshot().unwrap();
    assert_eq!(end.actions().len(), 4);
    saved.push(end.clone());

    for snapshot in saved {
        let (mut restored, mut again) = restore(&snapshot);
        assert_eq!(restored.snapshot().unwrap(), snapshot);
        assert!(lines.text.starts_with(&again.text));
        // What was still to come is added at the same places.
        for action in &end.actions()[snapshot.actions().len()..] {
            let steps = action.place.steps - restored.place().steps;
            restored.advance(Until::Steps(steps), u64::MAX, &mut again);
            if action.place.settled {
                restored.advance(Until::Time(action.place.time), u64::MAX, &mut again);
            }
            assert_eq!(restored.place(), action.place);
            change(&mut restored, &action.added, &mut again);
        }
        play_to(&mut restored, 3000, &mut again);
        assert!(again.text == lines.text, "saved at {:?}", snapshot.place());
        assert_eq!(restored.snapshot().unwrap(), end);
    }
}

const MOBILITY: &str = "
    points: [{x: 0, y: 30}, {x: 1000, y: 30}]
    mobility:
      model: path
      speed: 500km/h
";

/// A group that goes from one gNB to another.
fn moving(group: &str) -> String {
    let group = group.replace("gnb-1", "west, east");
    group.replace("\ntimeline:", &format!("{MOBILITY}timeline:"))
}

const LEAVE: &str = "timeline: {go: {at: 0s, who: crowd-2, do: deregister}}";

#[test]
fn a_restored_run_repeats_everything_that_was_added() {
    check_repeats(EMPTY, [GROUP, PHONE, TROUBLE, LEAVE]);
}

#[test]
fn it_does_so_with_copies_of_groups() {
    let copy = "copies: {more: {of: crowd, count: 3}}";
    let again = "copies: {most: {of: more, count: 2}}
timeline: {go: {at: 0s, who: more-3, do: deregister}}";
    check_repeats(EMPTY, [GROUP, copy, again, TROUBLE]);
}

#[test]
fn it_does_so_with_faults_that_were_there_before() {
    let flood = "timeline: {go: {at: 0s, who: phone-1, do: flood, every: 1ms, times: 5}}";
    check_repeats(FAULTS, [flood, TROUBLE, PHONE, GROUP]);
}

#[test]
fn it_does_so_with_phones_that_move() {
    let group = moving(GROUP);
    let phone = PHONE.replace("gnb-1", "middle");
    let trouble = TROUBLE.replace("gnb-1", "middle");
    check_repeats(MOVING, [&group, &trouble, &phone, LEAVE]);
}

/// Nobody moves in this one, so its gNBs do not know each other at first.
#[test]
fn new_phones_can_go_from_one_gnb_to_another() {
    let (start_of_file, _) = MOVING.split_once("groups:").unwrap();
    let yaml =
        format!("{start_of_file}timeline: {{}}\ncapture: {{interfaces: []}}\nstop: {{at: 20s}}\n");
    let group = moving(GROUP);
    let restart = "timeline: {again: {at: 3s, do: restart, who: east}}";
    for (first, second) in [(&*group, restart), (restart, &*group)] {
        let mut playback = start(&yaml);
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, 1000, &mut lines);
        assert!(!lines.has("west", "XnSetUp"));
        change(&mut playback, first, &mut lines);
        play_to(&mut playback, 1001, &mut lines);
        let event = change(&mut playback, second, &mut lines);
        play_to(&mut playback, 3000, &mut lines);
        assert!(lines.has("west", "XnSetUp"), "{:#?}", lines.follow(event));
        assert!(!lines.has("middle", "XnSetUp"));
        to_the_end(&mut playback, &mut lines);
        for phone in ["crowd-1", "crowd-5"] {
            assert!(lines.has(phone, "Arrive"), "{phone} stayed");
        }
        let set_up = lines.json().filter(|row| row["name"] == "XnSetUp");
        // At first and after the restart, once on each side.
        assert_eq!(set_up.count(), 4);
        let added = lines
            .json()
            .filter(|row| row["kind"] == "sent" && row["name"] == "AddNeighbor");
        assert_eq!(added.count(), 2);
    }
    let more = group.replace("crowd", "more").replace("910", "920");
    let more = more.replace("east", "middle, east");
    check_repeats(&yaml, [&group, restart, LEAVE, &more]);
}

/// With delays, that takes a moment, in which nothing is wrong. A gNB that does not connect later is.
#[test]
fn gnbs_take_a_moment_to_know_each_other() {
    let (start_of_file, _) = MOVING.split_once("groups:").unwrap();
    let limits = "limits: {links: {n2: {delay: 8ms}, xn: {delay: 8ms}}}";
    let rest = "timeline: {}\ncapture: {interfaces: []}\nstop: {at: 20s}\n";
    let mut playback = start(&format!("{start_of_file}{limits}\n{rest}"));
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 9000, &mut lines);
    change(&mut playback, &moving(GROUP), &mut lines);
    for millis in (9000..9700).step_by(3) {
        play_to(&mut playback, millis, &mut lines);
        assert_eq!(playback.simulation().outcome().1, [""; 0], "{millis}");
    }
    assert!(lines.has("west", "XnSetUp"));
}

/// Whichever of the two is off when they become neighbors, both know it once it is back.
#[test]
fn a_gnb_that_is_off_learns_of_new_neighbors() {
    let (start_of_file, _) = MOVING.split_once("groups:").unwrap();
    let group = moving(GROUP);
    for who in ["west", "east", "west, east"] {
        let fail = format!("timeline: {{gone: {{at: 500ms, for: 2s, do: fail, who: [{who}]}}}}");
        let yaml =
            format!("{start_of_file}{fail}\ncapture: {{interfaces: []}}\nstop: {{at: 20s}}\n");
        let mut playback = start(&yaml);
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, 1000, &mut lines);
        change(&mut playback, &group, &mut lines);
        to_the_end(&mut playback, &mut lines);
        assert!(lines.has("west", "XnSetUp"), "{who}");
        assert!(lines.has("east", "XnSetUp"), "{who}");
        for gnb in ["west", "east"] {
            assert!(lines.has(gnb, "PathSwitched"), "{who}: from {gnb}");
        }
    }
}

/// It gets no message while it is off, but has to know them once it is on.
#[test]
fn a_gnb_that_was_never_on_learns_of_new_neighbors() {
    let (start_of_file, _) = MOVING.split_once("groups:").unwrap();
    let start_of_file = start_of_file.replace("  east:\n", "  east:\n    on_at_start: false\n");
    let yaml =
        format!("{start_of_file}timeline: {{}}\ncapture: {{interfaces: []}}\nstop: {{at: 20s}}\n");
    let mut playback = start(&yaml);
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 1000, &mut lines);
    change(&mut playback, &moving(GROUP), &mut lines);
    play_to(&mut playback, 3000, &mut lines);
    let on = "timeline: {on: {at: 3s, do: switch_on, who: east}}";
    change(&mut playback, on, &mut lines);
    to_the_end(&mut playback, &mut lines);
    for gnb in ["west", "east"] {
        assert!(lines.has(gnb, "XnSetUp"), "{gnb}");
    }
    let off = "timeline: {off: {at: 9s, do: switch_off, who: west}}";
    check_repeats(&yaml, [&moving(GROUP), on, LEAVE, off]);
}

/// Somebody can add it between two messages of the same moment.
#[test]
fn a_fault_begins_before_it_strikes() {
    let yaml = PING.replace("at: 1s", "at: 0s");
    let mut has_struck = false;
    for steps in 0..60 {
        let mut playback = start(&yaml);
        let mut lines = Lines::new(&playback);
        playback.advance(Until::Steps(steps), u64::MAX, &mut lines);
        let piece = "timeline: {odd: {at: 0s, for: 1ns, who: {interface: n2}, do: drop}}";
        change(&mut playback, piece, &mut lines);
        let soon = playback.place().time.after(Duration::from_millis(10));
        playback.advance(Until::Time(soon), u64::MAX, &mut lines);
        let place = |name: &str| lines.json().position(|row| row["name"] == name);
        let began = lines
            .json()
            .position(|row| row["name"] == "Began" && row["data"]["step"] == "odd");
        let struck = place("Dropped");
        assert!(began.is_some());
        assert!(struck.is_none_or(|struck| Some(struck) > began), "{steps}");
        has_struck |= struck.is_some();
    }
    assert!(has_struck);
}

/// Its phones wait at the beginning of their way until somebody tells them to register.
#[test]
fn a_phone_leaves_when_it_registers() {
    let (group, _) = GROUP.split_once("timeline:").unwrap();
    let group = group.replace("gnb-1", "west, east") + MOBILITY;
    let places = |planned: &str| {
        let mut playback = start(MOVING);
        let mut lines = Lines::new(&playback);
        let piece = format!("{group}timeline: {{{planned}}}");
        change(&mut playback, &piece, &mut lines);
        play_to(&mut playback, 4000, &mut lines);
        assert!(!is_registered(&playback, "crowd-1"));
        let step = "timeline: {go: {at: 0s, who: crowd-1, do: register}}";
        change(&mut playback, step, &mut lines);
        play_to(&mut playback, 8000, &mut lines);
        let places = lines
            .json()
            .filter(|row| row["node"] == "crowd-1" && row["name"] == "Measured");
        places
            .map(|row| row["data"]["position"].clone())
            .collect::<Vec<_>>()
    };
    let unplanned = places("");
    assert_eq!(unplanned[0], json!({ "x": 0, "y": 3000 }));
    assert_ne!(unplanned.last(), unplanned.first());
    // Also if it would have done so later.
    let early = places("later: {at: 15s, who: crowd, do: register}");
    assert_eq!(early, unplanned);
}

#[test]
fn new_phones_register_and_reach_the_data_network() {
    for (yaml, first) in [(EMPTY, 0), (EMPTY, 700), (PING, 2500)] {
        let mut playback = start(yaml);
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, first, &mut lines);
        let phone = change(&mut playback, PHONE, &mut lines);
        play_to(&mut playback, first + 900, &mut lines);
        change(&mut playback, GROUP, &mut lines);
        play_to(&mut playback, first + 1500, &mut lines);
        for name in ["late", "crowd-1", "crowd-5"] {
            assert!(is_registered(&playback, name), "{name}");
        }
        assert!(
            lines.has("late", "PingAnswered"),
            "{:#?}",
            lines.follow(phone)
        );

        // What happened goes back to who wanted it.
        let followed = lines.follow(phone);
        let seen = |node: &str, name: &str| followed.contains(&(node.to_owned(), name.to_owned()));
        for (node, name) in [
            ("timeline", "Register"),
            ("late", "RegistrationRequest"),
            ("amf", "InitialUeMessage"),
            ("udm", "GenerateAuthData"),
            ("late", "PingAnswered"),
        ] {
            assert!(seen(node, name), "{name} of {node} in {followed:?}");
        }
        let row = lines
            .json()
            .find(|row| row["id"] == phone.as_u64())
            .unwrap();
        assert_eq!(row["time_ns"], first * 1_000_000);
        assert_eq!(row["kind"], "reported");
        assert_eq!(row["name"], "Changed");
        assert_eq!(row["data"]["phones"], json!(["late"]));
        let steps = json!(["late-connects", "late-pings", "late-registers"]);
        assert_eq!(row["data"]["steps"], steps);
    }
}

/// Each kind of fault and misbehavior, with something that shows that it happened.
#[test]
fn everything_that_a_timeline_can_do_can_be_done_live() {
    for (piece, node, name) in [
        (
            "timeline: {odd: {at: 0s, do: restart, who: udm}}",
            "udm",
            "Restarted",
        ),
        (
            "timeline: {odd: {at: 0s, do: restart, who: amf}}",
            "gnb-1",
            "Disconnected",
        ),
        (
            "timeline: {odd: {at: 5ms, do: disconnect, who: gnb-1}}",
            "gnb-1",
            "Disconnected",
        ),
        (
            "timeline: {odd: {at: 0s, do: drop, who: {interface: n2}}}",
            "gnb-1",
            "Dropped",
        ),
        (
            "timeline: {odd: {at: 0s, do: delay, by: 3ms, who: {interface: n2}}}",
            "gnb-1",
            "Delayed",
        ),
        (
            "timeline: {odd: {at: 0s, do: change, who: {interface: n2}}}",
            "gnb-1",
            "Changed",
        ),
        (
            "timeline: {odd: {at: 0s, do: duplicate, who: {interface: n2}}}",
            "gnb-1",
            "Duplicated",
        ),
    ] {
        let mut playback = start(PING);
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, 2500, &mut lines);
        let event = change(&mut playback, piece, &mut lines).as_u64();
        let step = "timeline: {go: {at: 10ms, who: phone-1, do: deregister}}";
        change(&mut playback, step, &mut lines);
        play_to(&mut playback, 2600, &mut lines);
        let mut rows = lines.json().filter(|row| row["kind"] == "fault");
        let row = rows.find(|row| row["node"] == node).unwrap();
        let text = row.to_string();
        assert!(
            text.contains(name) && text.contains("odd"),
            "{piece}: {text}"
        );
        if text.contains("Restarted") || text.contains("Disconnected") {
            // It is the cause of the step, which is the cause of the fault.
            let began = lines.json().find(|other| other["id"] == row["cause"]);
            assert_eq!(began.unwrap()["cause"], event, "{piece}");
        }
    }
    for (how, name, reaches) in [
        ("replay", "NothingToReplay", "amf"),
        ("flood", "", "amf"),
        ("malformed", "", "amf"),
        ("wrong_keys", "", "amf"),
        ("take_over", "", "gnb-1"),
    ] {
        let mut playback = start(PING);
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, 2500, &mut lines);
        let piece =
            format!("timeline: {{go: {{at: 0s, who: phone-1, do: {how}, every: 1ms, times: 3}}}}");
        let event = change(&mut playback, &piece, &mut lines);
        play_to(&mut playback, 2900, &mut lines);
        let followed = lines.follow(event);
        assert!(
            !followed
                .iter()
                .any(|(_, found)| found == name && !name.is_empty()),
            "{how}"
        );
        let reached = followed.iter().filter(|(node, _)| node == reaches).count();
        assert!(reached >= 3, "{how}: {followed:?}");
    }
}

/// Steps that change the network, and are undone.
#[test]
fn slices_and_policies_change_live_too() {
    for (yaml, piece, node, name) in [
        (
            SLICES,
            "timeline: {odd: {at: 1ms, for: 200ms, who: nssf, do: withdraw_slice, slice: \"1\"}}",
            "amf",
            "SlicesChanged",
        ),
        (
            POLICIES,
            "timeline: {odd: {at: 1ms, for: 200ms, who: pcf, do: change_policy, slice: \"2\", session_rate: {uplink: 3Mbps}}}",
            "pcf",
            "PolicyChanged",
        ),
        (
            POLICIES,
            "timeline: {odd: {at: 1ms, for: 200ms, who: pcf, do: change_policy, phone_rate: {uplink: 3Mbps, downlink: 3Mbps}}}",
            "pcf",
            "PhonesLimited",
        ),
    ] {
        let mut playback = start(yaml);
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, 2500, &mut lines);
        let event = change(&mut playback, piece, &mut lines);
        play_to(&mut playback, 2990, &mut lines);
        let followed = lines.follow(event);
        let seen = |node: &str, name: &str| followed.contains(&(node.to_owned(), name.to_owned()));
        assert!(seen(node, name), "{name} of {node} in {followed:?}");
        let undone = lines.json().find(|row| row["name"] == "Undone").unwrap();
        assert_eq!(undone["cause"], event.as_u64());
        assert_eq!(undone["time_ns"], 2_701_000_000_u64);
        // The third one begins while the second one goes on, and is over later.
        let again = piece.replace("odd", "again").replace("1ms", "0s");
        change(&mut playback, &again, &mut lines);
        change(
            &mut playback,
            &piece.replace("odd", "third").replace("200ms", "300ms"),
            &mut lines,
        );
        play_to(&mut playback, 4000, &mut lines);
        let undone = lines.json().filter(|row| row["name"] == "Undone");
        let undone = undone.filter_map(|row| row["time_ns"].as_u64());
        let undone: Vec<_> = undone.filter(|time| *time > 2_990_000_000).collect();
        assert_eq!(undone, [3_291_000_000], "{piece}");
    }
}

/// New phones use the UPFs and servers of the run, and a step can name them.
#[test]
fn new_phones_reach_the_servers_of_the_run() {
    let user_plane = "servers: {cache: {}}, upfs: {center: {servers: [internet]}, \
                      edge: {gnbs: [gnb-2], servers: [cache], upfs: []}}, security:";
    let yaml = EMPTY.replace("security:", user_plane);
    let mut playback = start(&yaml);
    let mut lines = Lines::new(&playback);
    let phone = |gnb: &str| {
        format!(
            "phones: {{late: {{supi: imsi-999700000000901, gnb: {gnb}}}}}\ntimeline:\n  \
             in: {{at: 0s, who: late, do: register}}\n  \
             open: {{at: 1s, who: late, do: open_session}}\n  \
             ask: {{at: 2s, who: late, do: ping, server: cache}}"
        )
    };
    let Err(ChangeError::Scenario(problems)) = playback.change(&phone("gnb-1"), &mut lines) else {
        panic!("no UPF connects gnb-1 with this server");
    };
    assert_eq!(problems.iter().map(|it| it.line).collect::<Vec<_>>(), [5]);
    change(&mut playback, &phone("gnb-2"), &mut lines);
    play_to(&mut playback, 2500, &mut lines);
    assert!(lines.has("late", "PingAnswered"));
    let restart = "timeline: {odd: {at: 0s, do: restart, who: edge}}";
    let event = change(&mut playback, restart, &mut lines);
    play_to(&mut playback, 2600, &mut lines);
    let followed = lines.follow(event);
    assert!(
        followed.iter().any(|(node, _)| node == "edge"),
        "{followed:?}"
    );
}

/// It has to know what it sent before, although nobody said then that it would misbehave.
#[test]
fn new_phones_can_replay_what_they_sent() {
    let mut playback = start(EMPTY);
    let mut lines = Lines::new(&playback);
    change(&mut playback, PHONE, &mut lines);
    play_to(&mut playback, 900, &mut lines);
    let replay = "timeline: {odd: {at: 0s, who: late, do: replay}}";
    let event = change(&mut playback, replay, &mut lines);
    play_to(&mut playback, 950, &mut lines);
    let followed = lines.follow(event);
    assert!(
        followed.iter().any(|(node, _)| node == "amf"),
        "{followed:?}"
    );
}

/// The phone is new, so a UDM that restarts from its state at the start would not know it.
#[test]
fn a_function_that_restarts_later_knows_the_new_phones() {
    let mut playback = start(EMPTY);
    let mut lines = Lines::new(&playback);
    let restart = "timeline: {odd: {at: 300ms, do: restart, who: udm}}";
    change(&mut playback, restart, &mut lines);
    let late = "phones: {late: {supi: imsi-999700000000901, gnb: gnb-1}}";
    change(&mut playback, late, &mut lines);
    let another = "timeline: {again: {at: 400ms, do: restart, who: udm}}";
    change(&mut playback, another, &mut lines);
    for millis in [350, 450] {
        play_to(&mut playback, millis, &mut lines);
        assert!(!is_registered(&playback, "late"));
        let mut copy = playback.clone();
        let step = "timeline: {go: {at: 0s, who: late, do: register}}";
        change(&mut copy, step, &mut lines.clone());
        copy.advance(
            Until::Time(copy.place().time.after(Duration::from_millis(40))),
            u64::MAX,
            &mut (),
        );
        assert!(is_registered(&copy, "late"), "{millis}");
    }
}

/// Its phones open a session by themselves one second after they register, and send every 100 ms.
fn talkative(steps: &str) -> String {
    let group = GROUP.split_once("timeline:").unwrap().0;
    let group = group.replace("count: 5", "count: 2").replace("100ms", "1s");
    EMPTY.replace(
        "timeline: {}",
        &format!("{}timeline: {{{steps}}}", &group[1..]),
    )
}

/// What the phones say, and what they are told, with the time of each.
fn told(lines: &Lines) -> Vec<String> {
    let rows = lines.json().filter(|row| {
        let is_told = row["interface"] == "command";
        let is_said = row["kind"] == "reported" && row["name"] != "Changed";
        is_told || is_said
    });
    let rows = rows.map(|row| {
        let part = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
        format!(
            "{} {} {} {} {}",
            row["time_ns"],
            part("node"),
            part("peer"),
            part("name"),
            row["data"]
        )
    });
    let mut rows: Vec<_> = rows.collect();
    rows.sort();
    rows
}

/// Everything that happened, in no order for what happens at the same time, and without the
/// numbers of events and the change itself.
fn contents(lines: &Lines) -> Vec<String> {
    let rows = lines.json().filter(|row| row["name"] != "Changed");
    let contents = rows.map(|mut row| {
        let time = row["time_ns"].as_u64().unwrap();
        row["id"].take();
        if let Some(data) = row["data"].as_object_mut() {
            data.remove("request");
        }
        row["cause"].take();
        row["timer"].take();
        row["label"] = (!row["label"].is_null()).into();
        format!("{time:020} {row}")
    });
    let mut contents: Vec<_> = contents.collect();
    contents.sort();
    contents
}

/// Whatever the program works out from several steps, it has to work out again for new ones.
#[test]
fn each_fault_does_the_same_when_it_is_added_later() {
    assert_eq!(each_step_later(FAULTS), 11);
}

#[test]
fn each_step_of_a_thief_does_the_same_when_it_is_added_later() {
    let yaml = include_str!("../../../../scenarios/stolen-handover.yaml");
    assert_eq!(each_step_later(yaml), 4);
}

#[test]
fn each_step_with_several_upfs_does_the_same_when_it_is_added_later() {
    let yaml = include_str!("../../../../scenarios/several-upfs.yaml");
    assert_eq!(each_step_later(yaml), 6);
}

/// The PCF learns of phones and their streams when a step can be about them for the first time.
#[test]
fn each_step_with_flows_does_the_same_when_it_is_added_later() {
    let flows = "flows: {small: {streams: [call], five_qi: 2, guaranteed: {uplink: 500kbps, \
                 downlink: 500kbps}, highest: {uplink: 500kbps, downlink: 500kbps}}}";
    let step = format!("  help: {{at: 10s, for: 4s, who: pcf, do: change_policy, {flows}}}\n");
    let yaml = include_str!("../../../../scenarios/calls.yaml");
    let help = yaml.find("  help:\n").unwrap();
    let end = yaml.find("capture:\n").unwrap();
    let yaml = format!("{}{step}\n{}", &yaml[..help], &yaml[end..]);
    let yaml = yaml.replace("at: 40s", "at: 16s");
    assert_eq!(each_step_later(&yaml), 2);
    // Without a contract that has flows, the PCF knows nothing of them before.
    let flows = yaml.find("    flows:\n").unwrap();
    let end = yaml.find("phones: {}").unwrap();
    let without = format!("{}{}", &yaml[..flows], &yaml[end..]);
    assert_eq!(each_step_later(&without), 2);
}

#[test]
fn each_outage_does_the_same_when_it_is_added_later() {
    assert_eq!(each_step_later(SLICES), 3);
}

#[test]
fn each_group_that_moves_does_the_same_when_it_is_added_later() {
    assert_eq!(each_step_later(MOVING), 3);
}

#[test]
fn each_move_does_the_same_when_it_is_added_later() {
    let moves = "timeline:
  b-go: {at: 12s, who: walkers, do: move, to: {from: {x: 900, y: 0}, to: {x: 990, y: 9}}, speed: 90km/h, over: 5s}
  c-line: {at: 13s, who: bus, do: move, mobility: {model: path, speed: 9m/s}, points: [{x: 1, y: 1}, {x: 9, y: 9}]}
  d-hand: {at: 14s, who: {of: sensors, count: 3}, do: hand_over, to: middle, every: 3s, times: 2}
";
    let yaml = MOVING.replacen("timeline:\n", moves, 1);
    let yaml = yaml.replace("{at: 1s, who", "{at: 0s, who");
    let yaml = yaml.replace("model: still", "model: still\n    open_session_after: 1s");
    let yaml = yaml.replace("{at: 5s, who: sensors", "{at: 0s, who: sensors");
    assert_eq!(each_step_later(&yaml), 3);
}

#[test]
fn each_step_about_a_second_gnb_does_the_same_when_it_is_added_later() {
    let yaml = include_str!("../../../../scenarios/two-gnbs.yaml");
    let more = "timeline:
  b-get: {at: 11s, who: {of: tram, share: \"50%\"}, do: add_second_gnb, to: west, every: 4s, times: 2}
  c-lose: {at: 14s, who: tram, do: release_second_gnb, over: 2s}
";
    let yaml = yaml.replacen("timeline:\n", more, 1);
    let yaml = yaml.replacen("{at: 1s, who: [tram", "{at: 0s, who: [tram", 1);
    let yaml = yaml.replacen("two_gnbs: 50%", "two_gnbs: 100%", 1);
    let yaml = yaml.replacen("count: 10", "count: 3", 1);
    let yaml = yaml.replacen("at: 60s", "at: 25s", 1);
    assert_eq!(each_step_later(&yaml), 4);
}

#[test]
fn each_group_that_vanishes_does_the_same_when_it_is_added_later() {
    let vanishing = "timeline:
  b-gone: {at: 12s, for: 3s, who: walkers, do: vanish, over: 5s}
  c-gone: {at: 13s, who: {of: walkers, share: \"50%\"}, do: vanish}
  d-gone: {at: 14s, for: 2s, who: bus, do: vanish, keeps_keys: true, every: 6s, times: 2}
";
    // Nobody can vanish who has not arrived, so these are always there from the start.
    let yaml = MOVING.replacen("timeline:\n", vanishing, 1);
    let yaml = yaml.replace("{at: 1s, who", "{at: 0s, who");
    assert_eq!(each_step_later(&yaml), 4);
}

#[test]
fn each_failure_of_a_gnb_does_the_same_when_it_is_added_later() {
    let failures = "timeline:
  b-gone: {at: 12s, for: 3s, who: [west, middle], do: fail, gap: 2s}
  c-cut: {at: 13s, for: 6s, who: east, do: disconnect}
  d-gone: {at: 14s, for: 2s, who: east, do: fail, every: 6s, times: 2}
  e-gone: {at: 25s, who: middle, do: fail}
";
    let yaml = MOVING.replacen("timeline:\n", failures, 1);
    let yaml = yaml.replace("{at: 1s, who", "{at: 0s, who");
    assert_eq!(each_step_later(&yaml), 5);
}

/// Some follow one another directly.
#[test]
fn each_change_of_policy_does_the_same_when_it_is_added_later() {
    let changes = "timeline:
  b-first: {at: 5s, for: 1s, who: pcf, do: change_policy, slice: \"1\", session_rate: {uplink: 1Mbps}}
  c-next: {at: 6s, for: 1s, who: pcf, do: change_policy, slice: \"1\", session_rate: {uplink: 2Mbps}}
  d-first: {at: 5s, for: 1s, who: pcf, do: change_policy, phone_rate: {uplink: 1Mbps}}
  e-next: {at: 6s, for: 1s, who: pcf, do: change_policy, phone_rate: {uplink: 2Mbps}}
  f-first: {at: 8s, for: 1s, who: pcf, do: change_policy, slice: \"2\", session_rate: {uplink: 9Mbps}}
  g-other: {at: 9s, for: 1s, who: pcf, do: change_policy, slice: \"1\", session_rate: {uplink: 8Mbps}}
";
    assert_eq!(
        each_step_later(&POLICIES.replacen("timeline:\n", changes, 1)),
        9
    );
}

/// Delays that get shorter, phones that leave again and links that are only slow for a moment.
#[test]
fn each_change_of_limits_does_the_same_when_it_is_added_later() {
    let limits = "limits: {cell: {downlink: 2Mbps, delay: 40ms}, links: {n2: {delay: 30ms}, n6: {delay: 20ms}}}
timeline:
  b-cell: {at: 5s, for: 2s, who: west, do: change_limits, delay: 1ms, uplink: 1Mbps}
  c-links: {at: 5s, for: 2s, who: {interface: n2}, do: change_limits, delay: 0ms}
  d-phones: {at: 6s, for: 3s, who: middle, do: change_limits, phones: 1}
  e-next: {at: 7s, for: 2s, who: west, do: change_limits, downlink: 10%}
  f-servers: {at: 5500ms, for: 1s, who: {interface: n6}, do: change_limits, delay: 1ms, rate: 20kbps, fault: true}
";
    assert_eq!(
        each_step_later(&MOVING.replacen("timeline:\n", limits, 1)),
        8
    );
}

/// Plays a scenario once for each step, which is only added a moment before it begins. Returns how
/// many there were.
fn each_step_later(yaml: &str) -> usize {
    let mut steps = 0;
    for line in yaml.lines() {
        let Some((name, step)) = line.trim().split_once(": {at: ") else {
            continue;
        };
        let (at, rest) = step.split_once(", ").unwrap();
        let millis: u64 = match at.strip_suffix("ms") {
            Some(millis) => millis.parse().unwrap(),
            None => at.strip_suffix('s').unwrap().parse::<u64>().unwrap() * 1000,
        };
        if line.trim().starts_with('#') || millis == 0 {
            continue;
        }
        steps += 1;
        // Steps at the same time go in the order of their names, and new ones come last.
        let whole = yaml.replacen(line, &format!("  zz-{name}: {{at: {at}, {rest}"), 1);
        let mut whole = start(&whole);
        let mut expected = Lines::new(&whole);
        to_the_end(&mut whole, &mut expected);
        let mut playback = start(&yaml.replacen(line, "", 1));
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, millis - 1, &mut lines);
        let piece = format!("timeline:\n  zz-{name}: {{at: 1ms, {rest}");
        change(&mut playback, &piece, &mut lines);
        to_the_end(&mut playback, &mut lines);
        let (found, expected) = (contents(&lines), contents(&expected));
        for (found, expected) in found.iter().zip(&expected) {
            assert_eq!(found, expected, "{line}");
        }
        assert_eq!(found.len(), expected.len(), "{line}");
    }
    steps
}

/// The steps of a crowd. Each row is added a moment after what the one before it needs to know.
const CROWD: [(u64, &str); 4] = [
    (
        0,
        "come: {at: 100ms, who: crowd, do: register, over: 200ms}",
    ),
    (
        500,
        "some: {at: 600ms, who: {of: crowd, count: 6}, do: open_session, gap: 10ms}",
    ),
    (
        1000,
        "ping: {at: 1100ms, who: {step: some}, do: ping, over: 50ms, every: 200ms, times: 4}",
    ),
    // The third round of the pings is over, and the last one is still to come.
    (
        1600,
        "z-leave: {at: 1650ms, who: {of: crowd, except: some}, do: deregister, \
         stages: [{share: 50%, over: 20ms}, {share: 100%, wait: 100ms}]}",
    ),
];

/// It has as many phones as the others need, and nobody does anything by themselves.
fn crowd(steps: &str) -> String {
    let group = "groups: {crowd: {count: 20, first_supi: imsi-999700000000910, gnbs: [gnb-1]}}";
    let timeline = format!("{group}\ntimeline: {{{steps}}}");
    EMPTY.replace("timeline: {}", &timeline)
}

/// Its `at` counts from the moment at which it is added.
fn piece((now, step): (u64, &str)) -> String {
    let (start, rest) = step.split_once("at: ").unwrap();
    let (at, rest) = rest.split_once("ms").unwrap();
    let at = at.parse::<u64>().unwrap() - now;
    format!("timeline: {{{start}at: {at}ms{rest}}}")
}

/// The seed and its name decide who does a step and when, and not how it came into the run.
#[test]
fn the_same_people_do_a_step_that_is_added_later() {
    let steps = CROWD.map(|(_, step)| step).join(", ");
    let mut whole = start(&crowd(&steps));
    let mut expected = Lines::new(&whole);
    to_the_end(&mut whole, &mut expected);
    let mut playback = start(&crowd(""));
    let mut lines = Lines::new(&playback);
    for step in CROWD {
        play_to(&mut playback, step.0, &mut lines);
        change(&mut playback, &piece(step), &mut lines);
    }
    to_the_end(&mut playback, &mut lines);
    assert_eq!(contents(&lines), contents(&expected));
    let count = |name: &str| lines.json().filter(|row| row["name"] == name).count();
    assert_eq!(count("OpenSession"), 2 * 6, "sent and received");
    assert_eq!(count("Ping"), 2 * 6 * 4);
    assert_eq!(count("Deregister"), 2 * 14);
    assert_eq!([count("NextRound"), count("NextStage")], [3, 1]);
}

#[test]
fn a_restored_run_knows_who_has_begun_a_step() {
    check_repeats(
        &crowd("come: {at: 1ms, who: crowd, do: register}"),
        [
            "timeline: {b-some: {at: 50ms, who: {of: crowd, share: 40%}, do: open_session}}",
            "timeline: {a-ping: {at: 0s, who: {step: b-some}, do: ping, every: 100ms}}",
            "timeline: {go: {at: 0s, who: {of: crowd, except: a-ping}, do: deregister, over: 1s}}",
            "timeline: {end: {at: 0s, who: {step: go, count: 3}, do: register, gap: 10ms}}",
        ],
    );
}

/// What a phone does by itself after it registers depends on all steps, whoever wrote them when.
#[test]
fn steps_that_are_added_count_as_if_they_were_there_before() {
    let join = "a-join: {at: 1s, who: crowd, do: register}";
    let again = "b-again: {at: 1500ms, who: crowd-1, do: register}";
    let step = |what: &str, at: &str| format!("c-new: {{at: {at}, who: crowd-1, do: {what}}}");
    for (planned, what, now, at) in [
        // The new step ends a registration of the run, at once or later.
        (join, "switch_off", 1500, 0),
        (join, "deregister", 1500, 0),
        (join, "network_deregister", 1500, 0),
        (join, "switch_off", 500, 900),
        (join, "register", 1500, 0),
        // It comes too late to do so.
        (join, "switch_off", 1500, 600),
        // A step of the run ends the new registration.
        (again, "register", 700, 0),
        (again, "register", 1200, 0),
        (again, "register", 1200, 400),
        // It ends nothing.
        (join, "ping", 1500, 0),
    ] {
        let mut whole = start(&talkative(&format!(
            "{planned}, {}",
            step(what, &format!("{}ms", now + at))
        )));
        let mut expected = Lines::new(&whole);
        play_to(&mut whole, 5000, &mut expected);
        let mut playback = start(&talkative(planned));
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, now, &mut lines);
        let piece = format!("timeline: {{{}}}", step(what, &format!("{at}ms")));
        change(&mut playback, &piece, &mut lines);
        play_to(&mut playback, 5000, &mut lines);
        assert_eq!(
            told(&lines),
            told(&expected),
            "{planned}: {what} at {now} + {at}"
        );
        assert!(told(&lines).len() > 3);
    }
}

/// The same for two changes after each other, one of them for the whole group.
#[test]
fn a_change_ends_what_an_earlier_one_began() {
    let mut playback = start(&talkative(""));
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 500, &mut lines);
    let join = "timeline: {z-join: {at: 0s, who: crowd, do: register}}";
    change(&mut playback, join, &mut lines);
    play_to(&mut playback, 900, &mut lines);
    let leave = "timeline: {a-leave: {at: 0s, who: crowd-2, do: deregister}}";
    change(&mut playback, leave, &mut lines);
    play_to(&mut playback, 3000, &mut lines);
    let opens = |phone: &str| {
        let rows = lines.json();
        let is_told = |row: &Value| row["interface"] == "command" && row["peer"] == phone;
        let rows = rows.filter(|row| is_told(row) && row["name"] == "OpenSession");
        rows.count()
    };
    assert_eq!([opens("crowd-1"), opens("crowd-2")], [1, 0]);
}

/// The names of these phones.
fn names(playback: &Playback, ids: &BTreeSet<NodeId>) -> Vec<String> {
    let names = &playback.simulation().names;
    ids.iter().map(|id| names[id].clone()).collect()
}

#[test]
fn what_phones_should_do_is_known_after_changes_too() {
    for (what, is_there) in [("register", true), ("switch_off", false), ("ping", true)] {
        let mut playback = start(PING);
        let mut lines = Lines::new(&playback);
        change(&mut playback, PHONE, &mut lines);
        play_to(&mut playback, 2500, &mut lines);
        let step = format!("timeline: {{go: {{at: 0s, who: phone-1, do: {what}}}}}");
        change(&mut playback, &step, &mut lines);
        to_the_end(&mut playback, &mut lines);
        let expected = playback.simulation().expected();
        assert_eq!(expected.unpredictable, BTreeSet::new());
        assert_eq!(expected.uncounted_pings, BTreeSet::new());
        let registered = names(&playback, &expected.registered);
        let all = ["phone-1", "late"];
        let there = if is_there { &all[..] } else { &all[1..] };
        assert_eq!(registered, there, "{what}");
        for name in all {
            assert_eq!(is_registered(&playback, name), there.contains(&name));
        }
    }
}

/// Steps that make everything on these interfaces take this long.
fn delays(delay: &str) -> String {
    let steps = ["radio", "n2", "n3", "n4", "n6"].map(|interface| {
        let who = match interface {
            "radio" => "gnb-1".to_owned(),
            _ => format!("{{interface: {interface}}}"),
        };
        let what = format!("do: change_limits, delay: {delay}");
        format!("  delay-{interface}: {{at: 0s, who: {who}, {what}}}\n")
    });
    format!("timeline:\n{}", steps.concat())
}

/// From then on, an order can meet the one before it on the way, also if that came at the moment of the change.
#[test]
fn short_delays_can_come_later() {
    for before in [0, 500] {
        let mut playback = start(PING);
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, 2000, &mut lines);
        let ping = "timeline: {a: {at: 0s, who: phone-1, do: ping}}";
        let leave = "timeline: {b: {at: 0s, who: phone-1, do: deregister}}";
        if before == 0 {
            change(&mut playback, ping, &mut lines);
            play_to(&mut playback, 2000, &mut lines);
        }
        change(&mut playback, &delays("50ms"), &mut lines);
        if before > 0 {
            play_to(&mut playback, 2000 + before, &mut lines);
            change(&mut playback, ping, &mut lines);
        }
        play_to(&mut playback, 2010 + before, &mut lines);
        change(&mut playback, leave, &mut lines);
        play_to(&mut playback, 2900, &mut lines);
        let expected = playback.simulation().expected();
        assert!(!expected.has_limits);
        assert_eq!(
            names(&playback, &expected.unpredictable),
            ["phone-1"],
            "{before}"
        );
    }
}

/// It does not matter whether the delays were there when the first of them came, only that it was at that moment.
#[test]
fn what_came_at_the_moment_of_the_first_delays_can_be_met() {
    let deregister = "timeline: {a: {at: 0s, who: phone-1, do: deregister}}";
    let ping = "timeline: {b: {at: 0s, who: phone-1, do: ping}}";
    let open = "timeline: {a: {at: 0s, who: phone-1, do: open_session, session: 2}}";
    let ping_there = "timeline: {b: {at: 0s, who: phone-1, do: ping, session: 2}}";
    for (first, second, is_unpredictable) in [(deregister, ping, true), (open, ping_there, false)] {
        let mut playback = start(PING);
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, 2500, &mut lines);
        change(&mut playback, first, &mut lines);
        play_to(&mut playback, 2500, &mut lines);
        change(&mut playback, &delays("50ms"), &mut lines);
        play_to(&mut playback, 2510, &mut lines);
        change(&mut playback, second, &mut lines);
        play_to(&mut playback, 2600, &mut lines);
        let expected = playback.simulation().expected();
        assert_eq!(
            !expected.unpredictable.is_empty(),
            is_unpredictable,
            "{first}"
        );
        assert_eq!(
            names(&playback, &expected.uncounted_pings),
            ["phone-1"],
            "{first}"
        );
    }
}

/// What is on its way then is not missing, although the data sessions were open before the delays came.
#[test]
fn packets_can_be_on_their_way_after_short_delays_came_later() {
    let mut playback = start(TRAFFIC);
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 4000, &mut lines);
    change(&mut playback, &delays("8ms"), &mut lines);
    for millis in (4000..6000).step_by(7) {
        play_to(&mut playback, millis, &mut lines);
        let wrong = playback.simulation().outcome().1;
        assert_eq!(wrong, [""; 0], "{millis}");
    }
}

/// It could have done some of what it was told at the same moment, or nothing yet.
#[test]
fn nobody_knows_how_far_a_phone_is_when_a_change_interrupts_it() {
    let yaml = PING.replace("at: 1s", "at: 0s");
    let mut playback = start(&yaml);
    let mut lines = Lines::new(&playback);
    let is_told = |lines: &Lines| {
        let mut rows = lines.json();
        rows.any(|row| row["kind"] == "sent" && row["name"] == "Register")
    };
    while !is_told(&lines) {
        playback.advance(Until::Steps(1), u64::MAX, &mut lines);
    }
    assert_eq!(playback.place().time, Time::ZERO);
    let expected = |playback: &Playback| {
        let expected = playback.simulation().expected();
        names(playback, &expected.unpredictable)
    };
    assert_eq!(expected(&playback).len(), 0);
    let again = "timeline: {go: {at: 0s, who: phone-1, do: deregister}}";
    change(&mut playback, again, &mut lines);
    change(&mut playback, PHONE, &mut lines);
    play_to(&mut playback, 500, &mut lines);
    assert_eq!(expected(&playback), ["phone-1"]);
}

/// All phones use the slice, new ones too, and nobody knows when they lose it.
#[test]
fn no_phone_has_to_be_there_after_its_slice_went_away() {
    let mut playback = start(&PING.replace("network:", "network:\n  nssf: {}"));
    let mut lines = Lines::new(&playback);
    let registered = |playback: &Playback| {
        let expected = playback.simulation().expected();
        names(playback, &expected.registered)
    };
    play_to(&mut playback, 2000, &mut lines);
    assert_eq!(registered(&playback), ["phone-1"]);
    let outage = "timeline: {away: {at: 2500ms, who: nssf, do: withdraw_slice, slice: \"1\"}}";
    change(&mut playback, outage, &mut lines);
    assert_eq!(registered(&playback).len(), 0);
    change(&mut playback, PHONE, &mut lines);
    to_the_end(&mut playback, &mut lines);
    assert_eq!(registered(&playback).len(), 0);
}

/// Only what happens at once has to wait for new phones.
#[test]
fn later_steps_begin_before_all_else_of_their_moment() {
    let mut playback = start(PING);
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 1500, &mut lines);
    // The first message of the ping arrives at the moment at which the second step begins.
    let slow = "timeline: {slow: {at: 0s, who: {interface: n3}, do: delay, by: 5ms}}";
    change(&mut playback, slow, &mut lines);
    let step = "timeline: {odd: {at: 1505ms, who: udm, do: restart}}";
    change(&mut playback, step, &mut lines);
    play_to(&mut playback, 3100, &mut lines);
    let moment: Vec<_> = lines
        .json()
        .filter(|row| row["time_ns"] == 3_005_000_000_u64)
        .collect();
    assert!(moment.len() > 3, "{moment:?}");
    assert_eq!(moment[0]["data"]["step"], "odd");
}

#[test]
fn what_is_added_can_happen_at_once() {
    let mut playback = start(PING);
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 1500, &mut lines);
    assert!(playback.place().settled);
    let step = "timeline: {go: {at: 0s, who: phone-1, do: ping}}";
    let added = change(&mut playback, step, &mut lines);
    play_to(&mut playback, 1500, &mut lines);
    assert_ne!(lines.follow(added).len(), 0);
}

/// The gNB hears of it, but the AMF restarts at the same time and never had the association.
#[test]
fn faults_that_are_added_apart_know_of_each_other() {
    for order in [[0, 1], [1, 0]] {
        let mut playback = start(REGISTRATION);
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, 500, &mut lines);
        for piece in order {
            let piece = [
                "timeline: {cut: {at: 1ms, do: disconnect, who: gnb-1}}",
                "timeline: {again: {at: 1ms, do: restart, who: amf}}",
            ][piece];
            change(&mut playback, piece, &mut lines);
        }
        play_to(&mut playback, 502, &mut lines);
        let told = lines
            .json()
            .filter(|row| row["kind"] == "sent" && row["name"] == "N2Lost" && row["peer"] == "amf");
        assert_eq!(told.count(), 0);
    }
}

/// Also if the AMF has restarted already, but its moment is not over.
#[test]
fn a_new_amf_never_hears_of_associations_of_the_old_one() {
    let both = "timeline:\n  zz-a: {at: 1500ms, do: restart, who: amf}\n  \
                zz-b: {at: 1500ms, do: disconnect, who: gnb-1}\n";
    let one = both.lines().take(2).collect::<Vec<_>>().join("\n") + "\n";
    let later = "timeline: {other: {at: 100ms, do: disconnect, who: gnb-1}}";
    let now = "timeline: {other: {at: 0s, do: disconnect, who: gnb-1}}";
    for (planned, piece) in [(both, later), (&one, now)] {
        for steps in 0..10 {
            let mut playback = start(&REGISTRATION.replacen("timeline:\n", planned, 1));
            let mut lines = Lines::new(&playback);
            play_to(&mut playback, 1499, &mut lines);
            playback.advance(Until::Steps(steps), u64::MAX, &mut lines);
            if playback.has_ended() {
                break;
            }
            change(&mut playback, piece, &mut lines);
            play_to(&mut playback, 1550, &mut lines);
            let hears = |row: &Value| {
                row["kind"] == "received" && row["name"] == "N2Lost" && row["node"] == "amf"
            };
            let is_then = |row: &Value| row["time_ns"].as_u64() == Some(1_500_000_000);
            let told = lines.json().find(|row| hears(row) && is_then(row));
            assert_eq!(told, None, "{piece} after {steps} steps");
        }
    }
}

#[test]
fn what_does_not_fit_changes_nothing() {
    let mut playback = start(PING);
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 1500, &mut lines);
    let before = (playback.snapshot().unwrap(), lines.text.len());
    for (piece, message) in [
        ("", "1:1: there is nothing in this, so nothing would happen"),
        (
            "phones: {amf: {supi: imsi-999700000000901, gnb: gnb-1}}",
            "1:10: the run already has something named amf",
        ),
        (
            "phones: {gnb-1: {supi: imsi-999700000000901, gnb: gnb-1}}",
            "1:10: the run already has something named gnb-1",
        ),
    ] {
        let error = playback.change(piece, &mut lines).unwrap_err();
        assert_eq!(error.to_string(), message);
        assert_eq!((playback.snapshot().unwrap(), lines.text.len()), before);
    }
    to_the_end(&mut playback, &mut lines);
    let error = playback.change(PHONE, &mut lines).unwrap_err();
    assert_eq!(error, ChangeError::Ended);
}

#[test]
fn refuses_a_snapshot_whose_actions_were_changed() {
    let mut playback = start(EMPTY);
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 100, &mut lines);
    change(&mut playback, PHONE, &mut lines);
    play_to(&mut playback, 800, &mut lines);
    change(&mut playback, GROUP, &mut lines);
    play_to(&mut playback, 900, &mut lines);
    let file: Value = serde_json::from_str(&playback.snapshot().unwrap().to_json()).unwrap();
    let restored = |file: &Value| {
        let snapshot = Snapshot::from_json(file.to_string().as_bytes()).unwrap();
        let (mut playback, restoring) = Restoring::start(snapshot).unwrap();
        while !restoring.advance(&mut playback, u64::MAX, &mut ())? {}
        Ok::<_, RestoreError>(())
    };
    assert!(restored(&file).is_ok());

    let changed = |change: fn(&mut Value)| {
        let mut file = file.clone();
        change(&mut file["actions"]);
        restored(&file).expect_err("somebody changed it")
    };
    for change in [
        |actions: &mut Value| actions.as_array_mut().unwrap().reverse(),
        |actions: &mut Value| actions.as_array_mut().unwrap().truncate(1),
        |actions: &mut Value| actions[0]["place"]["steps"] = 1_000_000.into(),
        |actions: &mut Value| actions[0]["place"]["settled"] = false.into(),
        |actions: &mut Value| actions[1]["place"]["time"] = 1.into(),
        |actions: &mut Value| {
            let added = PHONE.replace("200ms", "201ms");
            actions[0]["added"] = added.into();
        },
    ] {
        assert!(matches!(changed(change), RestoreError::Changed));
    }
    let error = changed(|actions| actions[1]["added"] = "phones: 3".into());
    assert!(matches!(
        error,
        RestoreError::Action {
            number: 2,
            error: ChangeError::Scenario(_)
        }
    ));
}

#[test]
fn a_fork_keeps_what_was_added() {
    let mut playback = start(PING);
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 1500, &mut lines);
    change(&mut playback, GROUP, &mut lines);
    let fork = playback.fork().unwrap();
    assert_eq!(fork.actions(), playback.actions());
    let saved = fork.snapshot().unwrap();
    assert_eq!(saved.actions().len(), 1);
    let (restored, _) = restore(&saved);
    assert_eq!(restored.parent(), fork.parent());
    assert_eq!(restored.snapshot().unwrap(), saved);
}

/// What the timeline says about steps, with the time in milliseconds.
fn said(lines: &Lines) -> Vec<(u64, String, String)> {
    let rows = lines.json().filter(|row| row["kind"] == "step");
    let rows = rows.map(|row| {
        let time = row["time_ns"].as_u64().unwrap() / 1_000_000;
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        (time, text(&row["name"]), text(&row["data"]["step"]))
    });
    rows.collect()
}

/// When the steps with this name began, in milliseconds.
fn began(lines: &Lines, step: &str) -> Vec<u64> {
    let rows = said(lines).into_iter();
    rows.filter(|(_, name, of)| name == "Began" && of == step)
        .map(|(time, ..)| time)
        .collect()
}

/// It takes from 100 ms to 300 ms.
const COMES: &str = "come: {at: 100ms, who: crowd, do: register, over: 200ms}";

/// They can be ahead, going on, or over when the new steps come.
#[test]
fn new_steps_can_follow_those_of_the_run() {
    for (now, with, after) in [(50, 110, 310), (200, 200, 310), (1000, 1000, 1000)] {
        let mut playback = start(&crowd(COMES));
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, now, &mut lines);
        let piece = "timeline:
  a-behind: {after: b-after, wait: 5ms, who: crowd-1, do: ping}
  b-after: {after: come, wait: 10ms, who: crowd-2, do: ping}
  c-with: {with: come, wait: 10ms, who: crowd-3, do: ping}
  d-each: {each_after: come, wait: 10ms, do: ping}";
        let event = change(&mut playback, piece, &mut lines);
        to_the_end(&mut playback, &mut lines);
        assert_eq!(began(&lines, "c-with"), [with], "at {now}");
        assert_eq!(began(&lines, "b-after"), [after], "at {now}");
        assert_eq!(began(&lines, "a-behind"), [after + 5], "at {now}");
        // Everybody does it a moment after they registered, but not in the past.
        let told = |name: &str| -> BTreeMap<_, _> {
            let rows = lines.json().filter(|row| {
                row["node"] == "timeline" && row["kind"] == "sent" && row["name"] == name
            });
            let rows = rows.map(|row| {
                let time = row["time_ns"].as_u64().unwrap();
                (row["peer"].to_string(), time)
            });
            // Only the first three do another step, too.
            let rows = rows.filter(|(phone, _)| phone.len() > r#""crowd-3""#.len());
            rows.collect()
        };
        let mut expected = told("Register");
        for time in expected.values_mut() {
            *time = (*time + 10_000_000).max(now * 1_000_000);
        }
        assert_eq!(expected.len(), 11);
        assert_eq!(told("Ping"), expected, "at {now}");
        let rows = lines.follow(event);
        for step in ["a-behind", "b-after", "c-with", "d-each"] {
            let cause = lines.json().find(|row| row["data"]["step"] == step);
            assert_eq!(cause.unwrap()["cause"], event.as_u64(), "{step}");
        }
        assert!(rows.len() > 20);
    }
}

#[test]
fn new_steps_see_only_what_happens_from_then_on() {
    let mut playback = start(&crowd(COMES));
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 1000, &mut lines);
    let registered = "when: {kind: reported, name: Registered, node: crowd-1";
    let piece = format!(
        "timeline:
  behind: {{after: gives-up, who: crowd-3, do: ping}}
  gives-up: {{{registered}}}, within: 200ms, who: crowd-2, do: ping}}
  sees: {{{registered}}}, who: crowd-4, do: ping}}
  too-late: {{{registered}, nth: 2}}, optional: true, who: crowd-2, do: ping}}"
    );
    let event = change(&mut playback, &piece, &mut lines);
    play_to(&mut playback, 1500, &mut lines);
    let again = "timeline: {again: {at: 0s, who: crowd-1, do: register}}";
    change(&mut playback, again, &mut lines);
    // What names a step that never begins never does either, and says so at once.
    let hopeless = "timeline:
  a: {after: b, who: crowd-5, do: ping}
  b: {each_after: c, do: ping}
  c: {with: behind, who: crowd-5, do: ping}
  d: {after: c, who: crowd-5, do: ping}
  x: {when: {kind: reported, name: AmfLost}, optional: true, who: crowd-5, do: ping}";
    let last = change(&mut playback, hopeless, &mut lines);
    to_the_end(&mut playback, &mut lines);

    let never = said(&lines).into_iter();
    let never: Vec<_> = never.filter(|(_, name, _)| name == "NeverBegan").collect();
    let row = |time, step: &str| (time, "NeverBegan".to_owned(), step.to_owned());
    assert_eq!(
        never,
        [
            row(1200, "gives-up"),
            row(1200, "behind"),
            row(1500, "c"),
            row(1500, "b"),
            row(1500, "a"),
            row(1500, "d"),
            row(20_000, "too-late"),
            row(20_000, "x"),
        ]
    );
    assert_eq!(began(&lines, "sees").len(), 1);
    let cause = |step: &str| {
        let row = lines.json().find(|row| row["data"]["step"] == step);
        row.unwrap()["cause"].as_u64().unwrap()
    };
    assert_eq!(cause("gives-up"), event.as_u64());
    assert_eq!(cause("a"), last.as_u64());
}

/// What the run has comes first, whatever the names are.
#[test]
fn a_new_step_knows_who_does_one_of_the_run_at_the_same_moment() {
    let planned = format!("{COMES}, z: {{at: 1s, who: {{of: crowd, count: 4}}, do: open_session}}");
    let mut playback = start(&crowd(&planned));
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 500, &mut lines);
    let piece = "timeline: {a: {at: 500ms, who: {step: z}, do: ping}}";
    change(&mut playback, piece, &mut lines);
    to_the_end(&mut playback, &mut lines);
    let a = lines
        .json()
        .find(|row| row["name"] == "Began" && row["data"]["step"] == "a");
    assert_eq!(a.unwrap()["data"]["members"], 4);
    let steps = said(&lines).into_iter().map(|(_, _, step)| step);
    assert_eq!(steps.collect::<Vec<_>>(), ["come", "z", "a"]);
}

#[test]
fn a_restored_run_knows_for_what_new_steps_wait() {
    check_repeats(
        &crowd("come: {at: 1ms, who: crowd, do: register, over: 600ms}"),
        [
            "timeline: {each: {each_after: come, wait: {from: 1ms, to: 90ms}, do: open_session}}",
            "timeline: {third: {when: {kind: reported, name: Registered, nth: 3}, within: 1s, \
             who: crowd, do: ping}}",
            "timeline: {odd: {after: third, wait: {from: 0s, to: 1s}, who: amf, do: restart}}",
            "timeline: {end: {each_after: each, do: deregister}}",
        ],
    );
}

/// The end of a run goes through all of them, which must not fill the stack.
#[test]
fn a_run_can_have_a_long_chain_of_steps() {
    const STEPS: usize = 20_000;
    let steps = (1..STEPS).map(|number| {
        let before = number - 1;
        format!("s{number:05}: {{after: s{before:05}, who: crowd-1, do: ping}}, ")
    });
    let first = "s00000: {at: 1s, who: crowd-1, do: ping}, ";
    let chain = first.to_owned() + &steps.collect::<String>();
    let chain = chain.trim_end_matches(", ");
    let mut playback = start(&crowd(chain));
    let mut lines = Lines::new(&playback);
    to_the_end(&mut playback, &mut lines);
    assert_eq!(said(&lines).len(), STEPS);
}

/// Somebody can add steps in the middle of a moment, and they can follow what was long ago.
#[test]
fn new_steps_come_after_the_rest_of_the_moment() {
    let planned = format!(
        "{COMES}, y: {{at: 1s, who: crowd-9, do: ping}}, z: {{at: 1s, who: crowd-9, do: ping}}"
    );
    let mut playback = start(&crowd(&planned));
    let mut lines = Lines::new(&playback);
    while began(&lines, "y").is_empty() {
        playback.advance(Until::Steps(1), u64::MAX, &mut lines);
    }
    assert_eq!(began(&lines, "z"), [0; 0]);
    let piece = "timeline:
  a: {after: come, who: crowd-1, do: ping}
  b: {each_after: come, do: ping}";
    change(&mut playback, piece, &mut lines);
    to_the_end(&mut playback, &mut lines);
    let steps = said(&lines).into_iter().map(|(_, _, step)| step);
    assert_eq!(steps.collect::<Vec<_>>(), ["come", "y", "z", "a", "b"]);
    let told = lines
        .json()
        .filter(|row| row["node"] == "timeline" && row["name"] == "Ping");
    let told: Vec<_> = told.map(|row| row["peer"].clone()).take(3).collect();
    assert_eq!(told, ["crowd-9", "crowd-9", "crowd-1"]);
}

/// Each phone counts from when it does the new step, and not from when it could have done so.
#[test]
fn rounds_of_new_steps_begin_when_they_are_added() {
    let mut playback = start(&crowd(COMES));
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 1000, &mut lines);
    let piece = "timeline:
  a: {each_after: come, do: ping, every: 2s, times: 2}
  b: {each_after: a, wait: 500ms, do: deregister}";
    change(&mut playback, piece, &mut lines);
    to_the_end(&mut playback, &mut lines);
    let told = lines.json().filter(|row| {
        row["node"] == "timeline" && row["kind"] == "sent" && row["name"] == "Deregister"
    });
    let times: Vec<_> = told.map(|row| row["time_ns"].as_u64().unwrap()).collect();
    assert_eq!(times, [3_500_000_000; 20]);
}

/// Two phones that send and get more than what is usual.
const FAST: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"], pcf: {}}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001"}
phones: {}
groups:
  old:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb-1]
    open_session_after: 100ms
    traffic: {app: {every: 1s, uplink: {packets: 9000, octets: 1358}}}
    real_packets: "0%"
  viewer:
    count: 1
    first_supi: imsi-999700000000201
    gnbs: [gnb-1]
    open_session_after: 100ms
    traffic: {app: {every: 1s, uplink: {packets: 1, octets: 60}, downlink: {packets: 9900, octets: 1358}}}
    real_packets: "0%"
timeline:
  start: {at: 1s, who: [old, viewer], do: register}
  gone: {at: 20s, who: [gnb-1, upf], do: restart}
  again: {at: 25s, who: [old, viewer], do: register}
capture: {interfaces: []}
stop: {at: 60s}
"#;

/// A rate that comes later counts for everybody from then on, also after a restart, and for the phones that come with it.
#[test]
fn a_rate_that_is_added_counts_for_all() {
    let mut playback = start(FAST);
    let mut lines = Lines::new(&playback);
    let by = |lines: &Lines, from: u64| -> BTreeSet<String> {
        let rows = lines.json().filter(|row| row["kind"] == "limit");
        let rows = rows.filter(|row| row["time_ns"].as_u64().unwrap() >= from * 1_000_000_000);
        rows.map(|row| row["node"].as_str().unwrap().to_owned())
            .collect()
    };
    play_to(&mut playback, 10_000, &mut lines);
    assert_eq!(by(&lines, 0), BTreeSet::new());
    let rate = "timeline: {tight: {at: 0s, who: pcf, do: change_policy, phone_rate: {downlink: 1Mbps}}, \
                slow: {at: 0s, who: pcf, do: change_policy, slice: \"1\", session_rate: {downlink: 10Mbps}}}";
    change(&mut playback, rate, &mut lines);
    let added = "groups: {new: {count: 1, first_supi: imsi-999700000000101, gnbs: [gnb-1], \
                 open_session_after: 100ms, traffic: {app: {every: 1s, \
                 uplink: {packets: 9000, octets: 1358}}}, real_packets: \"0%\"}}\n\
                 timeline: {join: {at: 0s, who: new, do: register}, \
                 return: {at: 25s, who: new, do: register}}";
    change(&mut playback, added, &mut lines);
    let all = ["gnb-1", "new-1", "old-1", "upf"].map(str::to_owned);
    play_to(&mut playback, 19_000, &mut lines);
    assert_eq!(by(&lines, 10), BTreeSet::from(all.clone()));
    play_to(&mut playback, 60_000, &mut lines);
    assert_eq!(by(&lines, 40), BTreeSet::from(all));
}

/// Also a contract that says nothing.
#[test]
fn a_contract_that_is_added_makes_all_rates_count() {
    let mut playback = start(FAST);
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 5_000, &mut lines);
    let is_limit = |row: &Value| row["kind"] == "limit";
    assert!(!lines.json().any(|row| is_limit(&row)));
    let added = "contracts: {usual: {}}\n\
                 phones: {new: {supi: imsi-999700000000101, gnb: gnb-1, contract: usual}}";
    change(&mut playback, added, &mut lines);
    play_to(&mut playback, 19_500, &mut lines);
    let rows = lines.json().filter(is_limit);
    let nodes: BTreeSet<_> = rows.map(|row| row["node"].to_string()).collect();
    assert_eq!(
        nodes,
        BTreeSet::from(["\"old-1\"", "\"upf\""].map(str::to_owned))
    );
}

/// The PCF knows the streams of new phones too, whatever holds at that time.
#[test]
fn new_phones_have_the_flows_of_their_contract_and_of_steps() {
    let yaml = include_str!("../../../../scenarios/calls.yaml");
    let mut playback = start(yaml);
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 15_000, &mut lines);
    let group = |name: &str, first: u32, contract: &str| {
        format!(
            "  {name}: {{count: 1, first_supi: imsi-999700000000{first}, gnbs: [gnb-1], profile: person, \
             contract: {contract}, real_packets: \"0%\"}}\n"
        )
    };
    let added = format!(
        "groups:\n{}{}timeline: {{join: {{at: 0s, who: [rich, poor], do: register}}}}",
        group("rich", 101, "caller"),
        group("poor", 102, "plain"),
    );
    change(&mut playback, &added, &mut lines);
    to_the_end(&mut playback, &mut lines);
    let flows = |phone: u32| -> Vec<(u64, u64)> {
        let rows = lines.json().filter(|row| {
            let name = row["name"].as_str().unwrap_or_default();
            let is_said = ["DataSessionOpened", "DataSessionChanged"].contains(&name);
            is_said && row["data"]["supi"] == format!("imsi-999700000000{phone}")
        });
        let of = |row: Value| {
            let flows = row["data"]["flows"].as_array().map_or(0, Vec::len);
            (
                row["time_ns"].as_u64().unwrap() / 1_000_000_000,
                flows as u64,
            )
        };
        rows.map(of).collect()
    };
    assert_eq!(flows(101), [(15, 1)]);
    assert_eq!(flows(102), [(15, 0), (20, 1), (30, 0)]);
}

const OTHER_TRAFFIC: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs: {west: {id: 000001/24, tracking_area: "000001", inactivity_timer: 4s}}
phones:
  solo: {supi: imsi-999700000000900, gnb: west, open_session_after: 100ms}
groups:
  g:
    count: 4
    first_supi: imsi-999700000000001
    gnbs: [west]
    open_session_after: 100ms
    traffic:
      up: {every: 1s, uplink: {packets: 1, octets: 100}, downlink: {packets: 2, octets: 300}}
      news: {every: {each_time: {average: 2s}}, downlink: {packets: 2, octets: 500}}
timeline:
  a-join: {at: 0s, who: [g, solo], do: register}
  b-none: {at: 5s, for: 3s, who: g, do: change_traffic, traffic: none}
  c-film: {at: 6s, for: 9s, who: {of: g, share: 50%}, do: change_traffic, traffic: {film: {every: {from: 200ms, to: 900ms}, first: random, downlink: {packets: 3, octets: 900}}}, over: 1s}
  d-solo: {at: 7s, for: 2s, who: solo, do: change_traffic, every: 5s, times: 3, traffic: {up: {every: 300ms, uplink: {packets: 1, octets: 100}}, push: {every: 700ms, downlink: {packets: 1, octets: 90}}}}
  e-again: {at: 12s, who: g-2, do: resume_habits}
  f-late: {at: 18s, who: [solo, g-1], do: change_traffic, traffic: {push: {every: 700ms, downlink: {packets: 1, octets: 90}}}}
capture: {interfaces: []}
stop:
  at: 30s
"#;

#[test]
fn each_change_of_traffic_does_the_same_when_it_is_added_later() {
    assert_eq!(each_step_later(OTHER_TRAFFIC), 5);
}

const SWITCHED: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_macro}
gnbs: {west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, inactivity_timer: 4s}}
gnb_groups:
  extra: {count: 3, first_id: 000100/24, tracking_area: "000001", grid: {from: {x: 300, y: 0}, spacing: 200, columns: 4}, on_at_start: false}
phones: {}
groups:
  g:
    count: 6
    first_supi: imsi-999700000000001
    gnbs: [west, extra]
    area: {from: {x: 300, y: 0}, to: {x: 900, y: 9}}
    open_session_after: 100ms
    traffic: {up: {every: 1s, uplink: {packets: 1, octets: 100}, downlink: {packets: 2, octets: 300}}}
timeline:
  a-join: {at: 0s, who: g, do: register}
  b-more: {at: 5s, for: 15s, who: extra, do: switch_on, over: 1s}
  c-less: {at: 9s, for: 4s, who: [west, extra-2], do: switch_off}
  d-on: {at: 11s, who: west, do: switch_on}
  e-off: {at: 16s, who: {of: extra, count: 1}, do: switch_off}
capture: {interfaces: []}
stop:
  at: 30s
"#;

#[test]
fn each_switch_of_gnbs_does_the_same_when_it_is_added_later() {
    assert_eq!(each_step_later(SWITCHED), 4);
}

const AVERAGES: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_macro}
gnbs: {west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}}}
gnb_groups:
  extra: {count: 4, first_id: 000100/24, tracking_area: "000001", grid: {from: {x: 300, y: 0}, spacing: 200, columns: 4}}
phones: {}
groups:
  g:
    count: 10
    first_supi: imsi-999700000000001
    gnbs: [west, extra]
    area: {from: {x: 300, y: 0}, to: {x: 900, y: 9}}
    open_session_after: 100ms
    traffic: {up: {every: 1s, uplink: {packets: 1, octets: 100}, downlink: {packets: 2, octets: 300}}}
timeline:
  a-some: {at: 0s, who: g, do: keep_online, average: 50%, stay: 8s}
  b-more: {at: 5s, who: g, do: keep_online, average: 80%, stay: 4s, ramp: 3s, abrupt: 30%}
  c-gnbs: {at: 7s, who: extra, do: keep_online, average: 2, stay: 5s, abrupt: 50%}
  d-less: {at: 16s, who: g, do: keep_online, average: {from: 10%, to: 40%}, stay: 3s, every: 6s, times: 2}
capture: {interfaces: []}
stop:
  at: 30s
"#;

#[test]
fn each_average_does_the_same_when_it_is_added_later() {
    assert_eq!(each_step_later(AVERAGES), 3);
}
