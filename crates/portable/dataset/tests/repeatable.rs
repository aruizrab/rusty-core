//! The central promise: a scenario gives the same bytes in every process and on every
//! platform.
//!
//! The log of a run has a line for each event, then one with the checksum of each file
//! of the dataset. The manifest comes last, as its checksum covers the others.
//! `cargo test` compares two runs in one process.
//! `scripts/check-repeatable.sh` sets `RUN_LOG` to the name of a file, so that runs in
//! several processes, one of them on wasm, compare with the same log.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::fmt::Write as _;

use rusty_core_dataset::Recorder;
use rusty_core_node::{EventKind, FaultEffect, Input, Observed, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use sha2::{Digest, Sha256};

/// Uses every node of the core, and records everything that a scenario can, also the events in
/// both formats. `scripts/check-repeatable.sh` makes the same change.
fn ping() -> String {
    let yaml = include_str!("../../../../scenarios/one-ping.yaml");
    let changed = yaml.replace("\ncapture:\n", "\ncapture:\n  tables: [parquet, jsonl]\n");
    assert_ne!(changed, yaml);
    changed
}

/// Writes every event as a line.
#[derive(Default)]
struct Log(String);

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let what = match &event.kind {
            EventKind::Input(input) => format!("got {}", describe(input)),
            EventKind::Lost(input) => format!("lost {}", describe(input)),
            EventKind::Sent { to, message } => format!("sent to {to}: {}", content(*message)),
            EventKind::TimerSet { at, timer } => format!("set a timer for {at}: {timer:?}"),
            EventKind::TimerCancelled { set } => format!("cancelled timer {}", set.as_u64()),
            EventKind::Reported(report) => format!("reported {report:?}"),
            EventKind::Fault { fault, effect } => match effect {
                FaultEffect::Changed(message) => format!("fault {fault}: {}", content(*message)),
                effect => format!("fault {fault}: {effect:?}"),
            },
        };
        let cause = event
            .cause
            .map_or("nothing".to_owned(), |id| id.as_u64().to_string());
        let (id, time, node) = (event.id.as_u64(), event.time, event.node);
        writeln!(
            self.0,
            "event {id} at {time}, node {node}, caused by {cause}: {what}"
        )
        .unwrap();
    }
}

fn describe(input: &Input<Observed<'_, Message>, &Timer>) -> String {
    match input {
        Input::Start => "started".to_owned(),
        Input::Message { from, message } => format!("from {from}: {}", content(*message)),
        Input::Timer(timer) => format!("timer {timer:?}"),
    }
}

/// The message without its keys, and a hash of all of it, so that a difference in a
/// key shows as well.
fn content(message: Observed<'_, Message>) -> String {
    let shown = match message.without_keys() {
        Message::N2(octets) => format!("N2 {}", hexadecimal(&octets)),
        other => serde_json::to_string(&other).unwrap(),
    };
    let whole = serde_json::to_vec(message.with_keys()).unwrap();
    format!("{shown} sha256:{}", hexadecimal(&Sha256::digest(whole)))
}

fn hexadecimal(octets: &[u8]) -> String {
    let digits: Vec<_> = octets.iter().map(|octet| format!("{octet:02x}")).collect();
    digits.concat()
}

/// Runs and records a scenario.
fn run(yaml: &str) -> String {
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let recorder = Recorder::new(
        &scenario,
        yaml,
        simulation.names.clone(),
        simulation.addresses.clone(),
        |_| Ok(Vec::new()),
    );
    let mut observers = (Log::default(), recorder.expect("memory can be written"));
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut observers);
    let (Log(mut log), recorder) = observers;
    let dataset = recorder
        .finish(Some(&simulation))
        .expect("memory can be written");
    // The manifest differs whenever another file does, so it comes last.
    let mut files: Vec<_> = dataset.files.iter().collect();
    files.sort_by_key(|(name, _)| **name == "manifest.json");
    for (name, file) in files {
        let checksum = hexadecimal(&Sha256::digest(file));
        writeln!(log, "file {name} sha256:{checksum}").unwrap();
    }
    log
}

/// Says where two logs part, or `None` if they are the same.
fn first_difference(expected: &str, actual: &str) -> Option<String> {
    if expected == actual {
        return None;
    }
    let (mut expected, mut actual) = (expected.lines(), actual.lines());
    loop {
        let lines = (expected.next(), actual.next());
        if lines.0 != lines.1 || lines.0.is_none() {
            let [expected, actual] = [lines.0, lines.1].map(|line| line.unwrap_or("nothing more"));
            return Some(format!(
                "the runs differ, first here:\n  expected: {expected}\n  but got:  {actual}"
            ));
        }
    }
}

/// What the run has to match: the log that `RUN_LOG` names, or else another run. If
/// there is no such file yet, `actual` becomes it.
#[cfg(not(target_family = "wasm"))]
#[expect(
    clippy::disallowed_methods,
    reason = "only the native build of this test reads files"
)]
fn expected(actual: &str) -> String {
    let Some(path) = std::env::var_os("RUN_LOG") else {
        return run(&ping());
    };
    if !std::fs::exists(&path).unwrap() {
        std::fs::write(&path, actual).unwrap();
    }
    std::fs::read_to_string(path).unwrap()
}

/// There are no files on wasm, so the log is part of the program.
#[cfg(target_family = "wasm")]
fn expected(_: &str) -> String {
    include_str!(env!("RUN_LOG", "run scripts/check-repeatable.sh")).to_owned()
}

#[cfg_attr(not(target_family = "wasm"), test)]
#[cfg_attr(target_family = "wasm", wasm_bindgen_test::wasm_bindgen_test)]
fn a_ping_gives_the_same_bytes_again() {
    let actual = run(&ping());
    if let Some(difference) = first_difference(&expected(&actual), &actual) {
        panic!("{difference}");
    }
}

/// Another seed changes the first random number, which the SMF uses to number what it
/// sends to the UPF.
#[cfg(not(target_family = "wasm"))]
#[test]
fn a_difference_names_the_first_event() {
    let expected = run(&ping());
    let actual = run(&ping().replace("seed: 1", "seed: 2"));

    let difference = first_difference(&expected, &actual).expect("another seed, another run");

    let same = expected
        .lines()
        .zip(actual.lines())
        .take_while(|(one, other)| one == other)
        .count();
    let line = expected.lines().nth(same).unwrap();
    assert!(line.starts_with("event "), "{line}");
    assert!(line.contains("\"N4\""), "{line}");
    assert!(difference.contains(line), "{difference}");
}

/// Changes a comment of the scenario, which no event depends on.
#[cfg(not(target_family = "wasm"))]
#[test]
fn a_difference_in_a_file_names_the_file() {
    let expected = run(&ping());
    let actual = run(&format!("{}# The end.\n", ping()));

    let difference = first_difference(&expected, &actual).expect("another file");

    assert_eq!(
        difference.matches("file scenario.yaml").count(),
        2,
        "{difference}"
    );
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn a_run_that_ends_early_differs_too() {
    let run = "event 1\nevent 2\n";
    assert_eq!(first_difference(run, run), None);
    for (expected, actual) in [(run, "event 1\n"), ("event 1\n", run)] {
        let difference = first_difference(expected, actual).expect("one is longer");
        assert!(difference.contains("event 2"), "{difference}");
        assert!(difference.contains("nothing more"), "{difference}");
    }
}
