//! What somebody adds to a run while it goes on happens, has the addition as its cause, and
//! happens again in the same way when the run is restored.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_dataset::Rows;
use rusty_core_node::{EventId, NodeId, Observer, RunEvent, Time};
use rusty_core_playback::{
    ChangeError, Playback, Progress, RestoreError, Restoring, Snapshot, Until,
};
use rusty_core_setup::{AnyNode, Event, Message, TIMELINE, TIMELINE_NAME, Timer, antennas};
use serde_json::{Value, json};

const REGISTRATION: &str = include_str!("../../../../scenarios/one-registration.yaml");
const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const FAULTS: &str = include_str!("../../../../scenarios/faults.yaml");
const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
/// Nothing happens in it by itself.
const EMPTY: &str = "
format: 1
seed: 3
network: {plmn: 999-70, slices: ['1'], security: {concealment: profile_a}}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: '000001'}
  gnb-2: {id: 000002/24, tracking_area: '000001'}
phones: {}
timeline: []
capture: {interfaces: []}
stop: {at: 20s}
";

/// Every event of a run as a line of the event table.
#[derive(Clone)]
struct Lines {
    rows: Rows,
    names: BTreeMap<NodeId, String>,
    faults: usize,
    text: Vec<String>,
}

impl Lines {
    fn new(playback: &Playback) -> Self {
        let simulation = playback.simulation();
        let mut names = simulation.names.clone();
        names.insert(TIMELINE, TIMELINE_NAME.to_owned());
        Self {
            rows: Rows::new(simulation.faults.clone(), antennas(playback.scenario())),
            names,
            faults: simulation.faults.len(),
            text: Vec::new(),
        }
    }

    /// Has to be called after each change.
    fn learn(&mut self, playback: &Playback) {
        let simulation = playback.simulation();
        self.names.extend(simulation.names.clone());
        let new = simulation.faults.iter().skip(self.faults).cloned();
        self.rows.add_faults(new);
        self.faults = simulation.faults.len();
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
        let row = self.rows.next(event, &self.names).unwrap();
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
  - {at: 0s, phone: late, do: register}
  - {at: 200ms, phone: late, do: open_session}
  - {at: 400ms, phone: late, do: ping}
";

const GROUP: &str = "
groups:
  crowd:
    count: 5
    first_supi: imsi-999700000000910
    gnbs: [gnb-1]
    arrival: {start: 10ms, pattern: random, within: 100ms}
    open_session_after: 100ms
    traffic: {every: 200ms, uplink: {packets: 2, octets: 100}}
";

const TROUBLE: &str = "
faults:
  b-restart: {at: 50ms, do: restart, node: udm}
  a-lossy: {at: 1ms, do: drop, interface: sbi, chance: 20%, for: 100ms}
  c-cut: {at: 60ms, do: disconnect, node: gnb-1}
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

const MOBILITY: &str = "    mobility:
      model: path
      points: [{x: 0, y: 30}, {x: 1000, y: 30}]
      speed: 500km/h
";

const LEAVE: &str = "timeline: [{at: 0s, phone: crowd-2, do: deregister}]";

#[test]
fn a_restored_run_repeats_everything_that_was_added() {
    check_repeats(EMPTY, [GROUP, PHONE, TROUBLE, LEAVE]);
}

#[test]
fn it_does_so_with_copies_of_groups() {
    let copy = "copies: {more: {of: crowd, count: 3}}";
    let again = "copies: {most: {of: more, count: 2}}
timeline: [{at: 0s, phone: more-3, do: deregister}]";
    check_repeats(EMPTY, [GROUP, copy, again, TROUBLE]);
}

#[test]
fn it_does_so_with_faults_that_were_there_before() {
    let flood = "timeline: [{at: 0s, phone: phone-1, do: flood}]";
    check_repeats(FAULTS, [flood, TROUBLE, PHONE, GROUP]);
}

#[test]
fn it_does_so_with_phones_that_move() {
    let group = GROUP.replace("gnb-1", "west, east") + MOBILITY;
    let phone = PHONE.replace("gnb-1", "middle");
    let trouble = TROUBLE.replace("gnb-1", "middle");
    check_repeats(MOVING, [&group, &trouble, &phone, LEAVE]);
}

/// Nobody moves in this one, so its gNBs do not know each other at first.
#[test]
fn new_phones_can_go_from_one_gnb_to_another() {
    let (start_of_file, _) = MOVING.split_once("groups:").unwrap();
    let yaml =
        format!("{start_of_file}timeline: []\ncapture: {{interfaces: []}}\nstop: {{at: 20s}}\n");
    let group = GROUP.replace("gnb-1", "west, east") + MOBILITY;
    let restart = "faults: {again: {at: 3s, do: restart, node: east}}";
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
        assert_eq!(row["name"], "Change");
        assert_eq!(row["data"]["phones"], json!(["late"]));
        assert_eq!(row["data"]["steps"], 3);
    }
}

/// Each kind of fault and misbehavior, with something that shows that it happened.
#[test]
fn everything_that_a_timeline_can_do_can_be_done_live() {
    for (piece, node, name) in [
        (
            "faults: {odd: {at: 0s, do: restart, node: udm}}",
            "udm",
            "Restarted",
        ),
        (
            "faults: {odd: {at: 0s, do: restart, node: amf}}",
            "gnb-1",
            "Disconnected",
        ),
        (
            "faults: {odd: {at: 5ms, do: disconnect, node: gnb-1}}",
            "gnb-1",
            "Disconnected",
        ),
        (
            "faults: {odd: {at: 0s, do: drop, interface: n2}}",
            "gnb-1",
            "Dropped",
        ),
        (
            "faults: {odd: {at: 0s, do: delay, by: 3ms, interface: n2}}",
            "gnb-1",
            "Delayed",
        ),
        (
            "faults: {odd: {at: 0s, do: change, interface: n2}}",
            "gnb-1",
            "Changed",
        ),
        (
            "faults: {odd: {at: 0s, do: duplicate, interface: n2}}",
            "gnb-1",
            "Duplicated",
        ),
    ] {
        let mut playback = start(PING);
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, 2500, &mut lines);
        let event = change(&mut playback, piece, &mut lines).as_u64();
        let step = "timeline: [{at: 10ms, phone: phone-1, do: deregister}]";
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
            assert_eq!(row["cause"], event, "{piece}");
        }
    }
    for (how, name) in [
        ("replay", "NothingToReplay"),
        ("flood", ""),
        ("malformed", ""),
        ("wrong_keys", ""),
    ] {
        let mut playback = start(PING);
        let mut lines = Lines::new(&playback);
        play_to(&mut playback, 2500, &mut lines);
        let piece = format!("timeline: [{{at: 0s, phone: phone-1, do: {how}, count: 3}}]");
        let event = change(&mut playback, &piece, &mut lines);
        play_to(&mut playback, 2900, &mut lines);
        let followed = lines.follow(event);
        assert!(
            !followed
                .iter()
                .any(|(_, found)| found == name && !name.is_empty()),
            "{how}"
        );
        let reached = followed.iter().filter(|(node, _)| node == "amf").count();
        assert!(reached >= 3, "{how}: {followed:?}");
    }
}

/// The phone is new, so a UDM that restarts from its state at the start would not know it.
#[test]
fn a_function_that_restarts_later_knows_the_new_phones() {
    let mut playback = start(EMPTY);
    let mut lines = Lines::new(&playback);
    let restart = "faults: {odd: {at: 300ms, do: restart, node: udm}}";
    change(&mut playback, restart, &mut lines);
    let late = "phones: {late: {supi: imsi-999700000000901, gnb: gnb-1}}";
    change(&mut playback, late, &mut lines);
    let another = "faults: {again: {at: 400ms, do: restart, node: udm}}";
    change(&mut playback, another, &mut lines);
    for millis in [350, 450] {
        play_to(&mut playback, millis, &mut lines);
        assert!(!is_registered(&playback, "late"));
        let mut copy = playback.clone();
        let step = "timeline: [{at: 0s, phone: late, do: register}]";
        change(&mut copy, step, &mut lines.clone());
        copy.advance(
            Until::Time(copy.place().time.after(Duration::from_millis(40))),
            u64::MAX,
            &mut (),
        );
        assert!(is_registered(&copy, "late"), "{millis}");
    }
}

/// Also if all that belongs to this moment has happened already.
#[test]
fn only_phones_that_get_new_steps_may_end_in_any_state() {
    let mut playback = start(PING);
    let mut lines = Lines::new(&playback);
    let expected = |playback: &Playback| {
        let simulation = playback.simulation();
        let ids = simulation.registered_at_end.iter();
        ids.map(|id| simulation.names[id].clone())
            .collect::<Vec<_>>()
    };
    let phone = expected(&playback).pop().unwrap();
    change(&mut playback, PHONE, &mut lines);
    assert_eq!(expected(&playback), [&*phone, "late"]);
    let leave = format!("timeline: [{{at: 0s, phone: {phone}, do: deregister}}]");
    change(&mut playback, &leave, &mut lines);
    assert_eq!(expected(&playback), ["late"]);
}

#[test]
fn what_is_added_can_happen_at_once() {
    let mut playback = start(PING);
    let mut lines = Lines::new(&playback);
    play_to(&mut playback, 1500, &mut lines);
    assert!(playback.place().settled);
    let step = "timeline: [{at: 0s, phone: phone-1, do: ping}]";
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
                "faults: {cut: {at: 1ms, do: disconnect, node: gnb-1}}",
                "faults: {again: {at: 1ms, do: restart, node: amf}}",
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
            "1:10: the run already has a node named amf",
        ),
        (
            "phones: {gnb-1: {supi: imsi-999700000000901, gnb: gnb-1}}",
            "1:10: the run already has a node named gnb-1",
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
