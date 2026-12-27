//! However somebody pauses, steps, saves, restores and forks a run, it stays the same run.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_dataset::{Dataset, Recorder, VERSION};
use rusty_core_node::{EventKind, Input, Observer, RunEvent, Time};
use rusty_core_playback::{
    Place, Playback, Progress, RestoreError, Restored, Restoring, Snapshot, StartError, Until,
};
use rusty_core_setup::{AnyNode, Event, Message, Timer};

const REGISTRATION: &str = include_str!("../../../../scenarios/one-registration.yaml");
const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const FAULTS: &str = include_str!("../../../../scenarios/faults.yaml");
const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
const TRAFFIC: &str = include_str!("../../../../scenarios/traffic.yaml");
const MISBEHAVING: &str = include_str!("../../../../scenarios/misbehaving-phones.yaml");

/// The numbers of the events, and of those among them that are messages that arrive.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
struct Log {
    events: Vec<u64>,
    messages: Vec<u64>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let id = event.id.as_u64();
        self.events.push(id);
        if matches!(event.kind, EventKind::Input(Input::Message { .. })) {
            self.messages.push(id);
        }
    }
}

fn start(yaml: &str) -> Playback {
    Playback::new(yaml).expect("a scenario that can run")
}

fn seconds(seconds: f64) -> Time {
    Time::ZERO.after(Duration::from_secs_f64(seconds))
}

fn to_the_end(playback: &mut Playback, observer: &mut impl Observer<AnyNode>) {
    let end = Until::Time(Time::MAX);
    assert_eq!(playback.advance(end, u64::MAX, observer), Progress::Ended);
    assert!(playback.has_ended());
}

/// Restores a snapshot from its file.
fn restore(snapshot: &Snapshot, observer: &mut impl Observer<AnyNode>) -> Playback {
    let snapshot = Snapshot::from_json(snapshot.to_json().as_bytes()).unwrap();
    let restoring = Restoring::new(&snapshot).unwrap();
    restoring.finish(observer).unwrap()
}

/// Records a run while `play` plays it, which returns where it got to.
fn record(
    playback: &Playback,
    play: impl FnOnce(&mut dyn Observer<AnyNode>) -> Playback,
) -> Dataset<Vec<u8>> {
    let names: BTreeMap<_, _> = playback.simulation().names.clone();
    let addresses = playback.simulation().addresses.clone();
    let create = |_: &str| Ok(Vec::new());
    let (scenario, yaml) = (playback.scenario(), playback.yaml());
    let mut recorder = Recorder::new(scenario, yaml, &names, &addresses, create).unwrap();
    let end = play(&mut recorder);
    recorder.finish(Some(end.simulation())).unwrap()
}

#[test]
fn pausing_anywhere_changes_nothing() {
    for yaml in [PING, FAULTS, MOVING, TRAFFIC, MISBEHAVING] {
        let mut whole = start(yaml);
        let expected = record(&whole.clone(), |mut recorder| {
            to_the_end(&mut whole, &mut recorder);
            whole.clone()
        });
        let state = whole.snapshot().unwrap();

        let mut paused = start(yaml);
        let dataset = record(&paused.clone(), |mut recorder| {
            for round in 1_u32.. {
                let now = paused.place().time;
                paused.advance(Until::Steps(7), u64::MAX, &mut recorder);
                paused.advance(Until::Message, u64::MAX, &mut recorder);
                let later = now.after(Duration::from_millis(30) * (round % 5));
                paused.advance(Until::Time(later), 11, &mut recorder);
                // Also where nothing happens at all.
                let later = now.after(Duration::from_nanos(1));
                if paused.advance(Until::Time(later), u64::MAX, &mut recorder) == Progress::Ended {
                    break;
                }
            }
            paused.clone()
        });

        assert_eq!(paused.snapshot().unwrap(), state);
        assert_eq!(dataset.checksum, expected.checksum);
        assert_eq!(dataset.files, expected.files);
    }
}

#[test]
fn a_restored_run_gives_the_same_dataset_as_one_that_never_stopped() {
    for yaml in [PING, FAULTS, MOVING, TRAFFIC] {
        let mut whole = start(yaml);
        let expected = record(&whole.clone(), |mut recorder| {
            to_the_end(&mut whole, &mut recorder);
            whole.clone()
        });

        let steps = whole.place().steps;
        for at in [0, steps / 3, steps - 1, steps] {
            let mut original = start(yaml);
            original.advance(Until::Steps(at), u64::MAX, &mut ());
            let snapshot = original.snapshot().unwrap();
            assert_eq!(snapshot.place().steps, at);

            let snapshot = Snapshot::from_json(snapshot.to_json().as_bytes()).unwrap();
            let restoring = Restoring::new(&snapshot).unwrap();
            let dataset = record(&restoring.playback().clone(), |mut recorder| {
                let mut restored = restoring.finish(&mut recorder).unwrap();
                assert_eq!(restored.place(), original.place());
                assert_eq!(restored.snapshot().unwrap(), snapshot);
                to_the_end(&mut restored, &mut recorder);
                restored
            });

            assert_eq!(dataset.checksum, expected.checksum, "saved at step {at}");
        }
    }
}

/// The state of every node has to be of a kind that can be written down, also while it is busy.
#[test]
fn every_example_can_be_saved_at_any_time() {
    for yaml in [REGISTRATION, PING, FAULTS, MOVING, TRAFFIC, MISBEHAVING] {
        let mut playback = start(yaml);
        for part in 0..=20 {
            let time = playback.end().as_nanos() / 20 * part;
            playback.advance(Until::Time(Time::from_nanos(time)), u64::MAX, &mut ());
            playback.advance(Until::Steps(3), u64::MAX, &mut ());
            playback.snapshot().unwrap();
        }
    }
}

#[test]
fn a_restored_run_can_be_somewhere_between_two_steps() {
    let mut original = start(PING);
    // Nothing happens at this time.
    let time = seconds(0.75);
    let progress = original.advance(Until::Time(time), u64::MAX, &mut ());
    assert_eq!(progress, Progress::Reached);
    let place = original.place();
    assert_eq!((place.time, place.settled), (time, true));

    let mut log = Log::default();
    let restored = restore(&original.snapshot().unwrap(), &mut log);

    assert_eq!(restored.place(), place);
    let mut expected = Log::default();
    start(PING).advance(Until::Time(time), u64::MAX, &mut expected);
    assert_eq!(log, expected, "it sees everything from the start");
}

#[test]
fn a_run_can_be_restored_in_slices() {
    // Nothing else counts but steps, because no interval ends before.
    let yaml = PING.replace("capture:", "capture:\n  measure_every: 1h");
    let mut original = start(&yaml);
    original.advance(Until::Steps(70), u64::MAX, &mut ());
    let snapshot = original.snapshot().unwrap();

    let mut restoring = Restoring::new(&snapshot).unwrap();
    let mut log = Log::default();
    let mut slices = 0;
    let restored = loop {
        slices += 1;
        match restoring.advance(30, &mut log).unwrap() {
            Restored::Done(playback) => break playback,
            Restored::Unfinished(unfinished) => {
                assert_eq!(unfinished.playback().place().steps, slices * 30);
                restoring = unfinished;
            }
        }
    };

    assert_eq!(slices, 3);
    assert_eq!(restored.snapshot().unwrap(), snapshot);
    let mut expected = Log::default();
    start(&yaml).advance(Until::Steps(70), u64::MAX, &mut expected);
    assert_eq!(log, expected);
}

#[test]
fn forks_do_not_influence_each_other() {
    let mut whole = Log::default();
    to_the_end(&mut start(PING), &mut whole);

    let mut parent = start(PING);
    let mut before = Log::default();
    parent.advance(Until::Steps(60), u64::MAX, &mut before);
    let snapshot = parent.snapshot().unwrap();
    let mut forks: Vec<_> = (0..3).map(|_| (parent.clone(), before.clone())).collect();

    // They take turns, each at its own speed.
    while forks.iter().any(|(fork, _)| !fork.has_ended()) {
        for ((fork, log), steps) in forks.iter_mut().zip([1, 5, 40]) {
            fork.advance(Until::Steps(steps), u64::MAX, log);
        }
    }

    assert_eq!(parent.snapshot().unwrap(), snapshot);
    for (_, log) in &forks {
        assert_eq!(log, &whole);
    }
}

#[test]
fn stops_after_the_wanted_event() {
    let mut whole = Log::default();
    to_the_end(&mut start(PING), &mut whole);
    for &event in whole.events.iter().step_by(9) {
        let mut playback = start(PING);
        let mut log = Log::default();
        playback.advance(Until::Event(event), u64::MAX, &mut log);
        assert!(log.events.contains(&event), "{event} is not in {log:?}");
        // Not one step too far.
        let mut shorter = Log::default();
        let steps = playback.place().steps.saturating_sub(1);
        start(PING).advance(Until::Steps(steps), u64::MAX, &mut shorter);
        assert!(!shorter.events.contains(&event), "{event}");

        let place = playback.place();
        let again = playback.advance(Until::Event(event), u64::MAX, &mut ());
        assert_ne!(again, Progress::Limited);
        assert_eq!(playback.place(), place, "it is past that");
    }
}

#[test]
fn stops_after_the_measurements_without_the_next_step() {
    let mut playback = start(PING);
    playback.advance(Until::Time(seconds(1.0)), u64::MAX, &mut ());
    let measured = playback.place();
    let last = playback.moment().next_event.as_u64() - 1;

    // All steps before the end of the interval, and then its measurements.
    let mut before = start(PING);
    before.advance(Until::Steps(measured.steps), u64::MAX, &mut ());
    let first = before.moment().next_event.as_u64();
    assert!(!before.place().settled && first < last);
    for event in [first, last] {
        let mut playback = start(PING);
        playback.advance(Until::Event(event), u64::MAX, &mut ());
        assert_eq!(playback.place(), measured, "event {event}");
    }
}

#[test]
fn steps_from_message_to_message() {
    let mut whole = Log::default();
    to_the_end(&mut start(PING), &mut whole);

    let mut playback = start(PING);
    let mut log = Log::default();
    let mut stops = 0;
    while playback.advance(Until::Message, u64::MAX, &mut log) == Progress::Reached {
        stops += 1;
        assert_eq!(log.messages.len(), stops);
    }

    assert!(stops > 40, "{stops}");
    assert_eq!(log, whole);
    assert!(playback.has_ended());
}

/// Whoever advances a run in slices wants to do something else in between.
#[test]
fn a_long_time_in_which_nothing_happens_is_not_one_slice() {
    let yaml = REGISTRATION.replace("capture:", "capture:\n  measure_every: 1ms");
    let mut whole = start(&yaml);
    let mut expected = Log::default();
    to_the_end(&mut whole, &mut expected);

    for until in [
        Until::Time(Time::MAX),
        Until::Steps(u64::MAX),
        Until::Message,
    ] {
        let mut playback = start(&yaml);
        let mut log = Log::default();
        loop {
            let seen = log.events.len();
            let progress = playback.advance(until, 10, &mut log);
            assert!(log.events.len() - seen < 1000, "that is too much at once");
            if progress == Progress::Ended {
                break;
            }
        }
        assert_eq!(log, expected);
        assert_eq!(playback.snapshot().unwrap(), whole.snapshot().unwrap());
    }

    let mut log = Log::default();
    let mut restoring = Restoring::new(&whole.snapshot().unwrap()).unwrap();
    let restored = loop {
        let seen = log.events.len();
        let next = restoring.advance(10, &mut log).unwrap();
        assert!(log.events.len() - seen < 1000, "that is too much at once");
        match next {
            Restored::Done(playback) => break playback,
            Restored::Unfinished(unfinished) => restoring = unfinished,
        }
    };
    assert_eq!(log, expected);
    assert_eq!(restored.place(), whole.place());
}

#[test]
fn says_how_an_advance_ended() {
    let mut playback = start(PING);
    let mut advance = |until, most| {
        let progress = playback.advance(until, most, &mut ());
        (progress, playback.place())
    };
    let place = |steps, time, settled| Place {
        steps,
        time,
        settled,
    };
    let start = place(0, Time::ZERO, false);
    assert_eq!(advance(Until::Steps(0), 5), (Progress::Reached, start));
    assert_eq!(advance(Until::Steps(5), 0), (Progress::Limited, start));
    let after = place(5, Time::ZERO, false);
    assert_eq!(advance(Until::Steps(9), 5), (Progress::Limited, after));
    assert_eq!(advance(Until::Steps(5), 5).0, Progress::Reached);

    let half = seconds(0.5);
    let (progress, there) = advance(Until::Time(half), u64::MAX);
    assert_eq!((progress, there.time), (Progress::Reached, half));
    // Time never goes back.
    let back = advance(Until::Time(seconds(0.2)), u64::MAX);
    assert_eq!(back, (Progress::Reached, there));

    // The scenario stops at 5 s.
    let (progress, there) = advance(Until::Steps(u64::MAX), u64::MAX);
    assert_eq!(progress, Progress::Ended);
    assert_eq!((there.time, there.settled), (seconds(5.0), true));
    for until in [Until::Steps(1), Until::Message, Until::Time(Time::MAX)] {
        assert_eq!(advance(until, u64::MAX), (Progress::Ended, there));
    }
}

#[test]
fn names_what_is_wrong_with_a_scenario() {
    let error = Playback::new("format: 1\n").err().unwrap();
    assert!(matches!(error, StartError::Scenario(_)), "{error}");
    let error = Playback::new(&PING.replace("gnb-1", "amf")).err().unwrap();
    assert!(matches!(error, StartError::Setup(_)), "{error}");
}

/// The snapshot of a run that has made some steps, as a file.
fn file() -> serde_json::Value {
    let mut playback = start(PING);
    playback.advance(Until::Steps(50), u64::MAX, &mut ());
    serde_json::from_str(&playback.snapshot().unwrap().to_json()).unwrap()
}

fn error(file: &[u8]) -> RestoreError {
    let restored = Snapshot::from_json(file)
        .and_then(|snapshot| Restoring::new(&snapshot))
        .and_then(|restoring| restoring.finish(&mut ()));
    restored.err().expect("the file is wrong")
}

#[test]
fn refuses_files_that_are_not_a_snapshot() {
    let whole = serde_json::to_vec(&file()).unwrap();
    let nested = "[".repeat(1_000_000);
    let files = [
        &[],
        &whole[..whole.len() - 1],
        &[0xff; 9],
        PING.as_bytes(),
        nested.as_bytes(),
    ];
    for wrong in files {
        assert!(matches!(error(wrong), RestoreError::Unreadable(_)));
    }
}

#[test]
fn refuses_another_format_or_version() {
    let mut other = file();
    other["format"] = 2.into();
    // Its content can be anything.
    other["place"] = "elsewhere".into();
    let refused = error(other.to_string().as_bytes());
    assert!(matches!(refused, RestoreError::Format(2)), "{refused}");

    let mut other = file();
    other["version"] = "0.0.1".into();
    let refused = error(other.to_string().as_bytes());
    assert!(matches!(&refused, RestoreError::Version(version) if version == "0.0.1"));
    assert!(refused.to_string().contains(VERSION), "{refused}");
}

#[test]
fn refuses_a_changed_snapshot() {
    let place = |steps: u64, time: u64, settled: bool| serde_json::json!({"steps": steps, "time": time, "settled": settled});
    let original = file();
    let time = original["place"]["time"].as_u64().unwrap();
    let wrong = [
        ("check", "0".repeat(64).into()),
        ("check", "".into()),
        ("scenario", PING.replace("seed: 1", "seed: 2").into()),
        // These do not change the state.
        ("scenario", format!("{PING}# The end.\n").into()),
        (
            "scenario",
            PING.replace("export_keys: true", "export_keys: false")
                .into(),
        ),
        (
            "parent",
            serde_json::json!({"snapshot": "", "until": {"time_ns": 0, "next_event": 0}}),
        ),
        // Another place, also one that does not exist.
        ("place", place(49, time, false)),
        ("place", place(50, time + 1, false)),
        ("place", place(50, time + 1, true)),
        ("place", place(50, time, true)),
        ("place", place(50, 0, true)),
        ("place", place(0, 0, true)),
        ("place", place(50, u64::MAX, true)),
        ("place", place(u64::MAX, u64::MAX, true)),
        ("place", place(u64::MAX, u64::MAX, false)),
        ("place", place(u64::MAX, 0, false)),
        ("place", place(0, u64::MAX, true)),
    ];
    for (key, value) in wrong {
        let mut changed = original.clone();
        changed[key] = value;
        let refused = error(changed.to_string().as_bytes());
        assert!(matches!(refused, RestoreError::Changed), "{key}: {refused}");
    }

    let mut changed = original;
    changed["scenario"] = "format: 1".into();
    let refused = error(changed.to_string().as_bytes());
    assert!(matches!(refused, RestoreError::Start(_)), "{refused}");
}
