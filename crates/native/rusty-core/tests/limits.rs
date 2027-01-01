//! What a run on the command line may use.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use rusty_core_types::collections::BTreeMap;
use serde_json::{Value, json};

const PING: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../scenarios/one-ping.yaml"
);

/// Runs a command that reads nothing, or this.
fn enter(input: &str, args: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    // It may not read it.
    drop(stdin.write_all(input.as_bytes()));
    drop(stdin);
    child.wait_with_output().unwrap()
}

fn run(args: &[&str]) -> Output {
    enter("", args)
}

fn text(octets: &[u8]) -> &str {
    std::str::from_utf8(octets).unwrap()
}

fn directory(name: &str) -> impl Fn(&str) -> String {
    let directory = std::env::temp_dir().join(format!("limits-{name}-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    move |file| directory.join(file).to_str().unwrap().to_owned()
}

fn read(directory: &str, file: &str) -> Value {
    serde_json::from_slice(&fs::read(Path::new(directory).join(file)).unwrap()).unwrap()
}

/// A file with a run of many pings, whose packets wait for long on their way.
fn many_pings(place: &impl Fn(&str) -> String) -> String {
    let more = "timeline:
  hold: {at: 0s, do: delay, by: 1s, who: {interface: n6}}
  many: {at: 3s, who: phone-1, do: ping, every: 100us, times: 15000}";
    let yaml = fs::read_to_string(PING).unwrap();
    let file = place("many-pings.yaml");
    fs::write(&file, yaml.replace("timeline:", more)).unwrap();
    file
}

/// Each file of a dataset, without the one that says how fast this machine was.
fn files(directory: &str) -> BTreeMap<String, Vec<u8>> {
    let entries = fs::read_dir(directory).unwrap().map(Result::unwrap);
    let entries = entries.filter(|entry| entry.file_name() != "host.json");
    let read = |entry: fs::DirEntry| {
        let name = entry.file_name().into_string().unwrap();
        (name, fs::read(entry.path()).unwrap())
    };
    entries.map(read).collect()
}

fn assert_same(one: &str, other: &str) {
    let (one, other) = (files(one), files(other));
    assert!(one.keys().eq(other.keys()), "{:?}", one.keys());
    for (name, content) in &one {
        let is_same = other[name] == *content;
        assert!(is_same, "{name} differs");
    }
}

#[test]
fn a_run_ends_at_its_limit_and_its_dataset_says_so() {
    let place = directory("sim");
    let whole = run(&["sim", PING, &place("whole")]);
    assert!(whole.status.success());
    for (number, name) in [(1, "first"), (2, "second")] {
        let cut = place(name);
        let output = run(&["sim", "--max-events", "100", PING, &cut]);
        assert_eq!(output.status.code(), Some(3), "{number}");
        let problem = format!("{PING}: the run has reached the limit of 100 events\n");
        assert_eq!(text(&output.stderr), problem);

        // Up to there it is the same run, and then it says what there was.
        let printed = text(&output.stdout);
        let (before, stopped) = printed.split_once("  stopped: ").unwrap();
        let (before, _) = before.rsplit_once('\n').unwrap();
        assert!(before.len() > 500, "{before}");
        assert!(text(&whole.stdout).starts_with(before), "{before}");
        assert!(stopped.starts_with("1 of 1 gNBs connected"), "{stopped}");
        assert!(stopped.contains("sha256:"), "{stopped}");

        let manifest = read(&cut, "manifest.json");
        assert_eq!(manifest["reached_limit"], json!({"events": 100}));
        assert!(manifest["stopped"]["next_event"].as_u64().unwrap() > 100);
        let report = read(&cut, "validation.json");
        assert_eq!(report["valid"], false);
        let problem = report["checks"]["recording"]["problems"][0].as_str();
        let problem = problem.unwrap();
        let start = "the run was stopped at the limit of 100 events at ";
        assert!(problem.starts_with(start), "{problem}");
    }
    assert_same(&place("first"), &place("second"));

    // Limits that a run stays within leave no trace.
    let within = "--max-phones 1 --max-events 100000 --max-time 1h --max-memory-mib 100 \
                  --max-recording-mib 100";
    let within: Vec<_> = within.split_whitespace().collect();
    let output = run(&[&["sim", PING, &place("within")][..], &within].concat());
    assert!(output.status.success());
    assert_same(&place("within"), &place("whole"));
    assert_eq!(
        read(&place("whole"), "manifest.json").get("reached_limit"),
        None
    );
}

#[test]
fn each_limit_ends_a_run() {
    let place = directory("each");
    let pings = many_pings(&place);
    for (number, (limit, problem, key)) in [
        ("--max-time 1ns", "0.000000001 s of real time", "seconds"),
        ("--max-memory-mib 1", "1 MiB of memory", "memory_octets"),
        (
            "--max-recording-mib 1",
            "1 MiB for a recording",
            "recording_octets",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let dataset = place(&number.to_string());
        let mut args = vec!["sim", &pings, &dataset];
        args.extend(limit.split(' '));
        let output = run(&args);
        let printed = text(&output.stderr);
        assert_eq!(output.status.code(), Some(3), "{limit}: {printed}");
        assert!(printed.contains(problem), "{limit}: {printed}");
        let manifest = read(&dataset, "manifest.json");
        assert!(!manifest["reached_limit"][key].is_null(), "{manifest}");
        if key == "recording_octets" {
            let size: usize = files(&dataset).values().map(Vec::len).sum();
            assert!((1 << 20..3 << 20).contains(&size), "{size}");
        }
    }
}

#[test]
fn a_scenario_that_cannot_fit_is_refused_at_once() {
    let place = directory("refused");
    let ping = fs::read_to_string(PING).unwrap();
    let crowd = place("crowd.yaml");
    let many = "groups:\n  many: {count: 1000000, first_supi: imsi-999700000100001, \
                gnbs: [gnb-1]}\nphones:\n";
    fs::write(&crowd, ping.replace("phones:\n", many)).unwrap();
    for (limit, expected) in [
        (
            ["--max-phones", "1000"],
            "1000001 phones, and the limit is 1000",
        ),
        (
            ["--max-memory-mib", "100"],
            "MiB of memory, and the limit is 100",
        ),
    ] {
        for command in ["sim", "batch", "play"] {
            let output = run(&[&[command, &*crowd][..], &limit].concat());
            // The batch itself is right, and others of its runs may be too.
            let code = if command == "batch" { 3 } else { 2 };
            assert_eq!(output.status.code(), Some(code), "{command}");
            let printed = [text(&output.stdout), text(&output.stderr)].concat();
            assert!(printed.contains(expected), "{command}: {printed}");
        }
    }
    // Reading the text alone would take more.
    let long = place("long.yaml");
    let steps = |it| format!("  later-{it}: {{at: 1h, who: phone-1, do: ping}}\n");
    let steps: String = (0..1000).map(steps).collect();
    fs::write(
        &long,
        ping.replace("timeline:\n", &format!("timeline:\n{steps}")),
    )
    .unwrap();
    let output = run(&["sim", &long, "--max-memory-mib", "2"]);
    assert_eq!(output.status.code(), Some(2));
    let printed = text(&output.stderr);
    assert!(
        printed.contains("octets of text, which need about"),
        "{printed}"
    );
}

/// Or a typing error would be the directory of a recording, and the run would have no limit.
#[test]
fn an_option_is_never_a_directory() {
    let place = directory("options");
    let snapshot = place("none.json");
    for (command, file) in [
        ("sim", PING),
        ("play", PING),
        ("restore", &*snapshot),
        ("fork", &*snapshot),
    ] {
        let output = run(&[command, file, "--max-event=1"]);
        assert_eq!(output.status.code(), Some(2));
        let printed = text(&output.stderr);
        let start = format!("{command} has no option --max-event=1\nUsage:");
        assert!(printed.starts_with(&start), "{printed}");
    }
    for command in ["sim", "batch"] {
        let output = run(&[command, PING, "--max-events=100"]);
        assert_eq!(output.status.code(), Some(3));
        let printed = [text(&output.stdout), text(&output.stderr)].concat();
        assert!(printed.contains("limit of 100 events"), "{printed}");
    }
}

/// A file with a long run that is measured often. Measurements are only written at the end.
fn measured(place: &impl Fn(&str) -> String) -> String {
    let file = place("measured.yaml");
    let yaml = fs::read_to_string(PING).unwrap();
    let yaml = yaml.replace("  export_keys: true\n", "  measure_every: 1ms\n");
    let yaml = yaml
        .replace("  decrypted_n1: true\n", "")
        .replace("at: 5s", "at: 100h");
    fs::write(&file, yaml).unwrap();
    file
}

#[test]
fn measurements_that_wait_count_as_memory() {
    let place = directory("measurements");
    let file = measured(&place);
    let dataset = place("dataset");
    let output = run(&["sim", &file, &dataset, "--max-memory-mib", "2"]);
    assert_eq!(output.status.code(), Some(3));
    let printed = text(&output.stderr);
    assert!(printed.contains("limit of 2 MiB of memory"), "{printed}");
    let size = fs::metadata(Path::new(&dataset).join("metrics.txt")).unwrap();
    // They have four times as much text.
    assert!((8 << 20..40 << 20).contains(&size.len()), "{}", size.len());
}

#[test]
fn a_batch_runs_what_was_cut_again_only_if_somebody_deletes_it() {
    let place = directory("batch");
    let runs = place("runs");
    let batch = |limits: &[&str]| {
        let output = run(&[&["batch", PING, "--record", &runs][..], limits].concat());
        let line = text(&output.stdout).lines().next().unwrap().to_owned();
        (output.status.success(), line)
    };
    let few = ["--max-events", "100"];
    let (succeeded, first) = batch(&few);
    assert!(!succeeded);
    let start = "one-ping: failed: the run has reached the limit of 100 events";
    assert!(first.starts_with(start), "{first}");
    let manifest = read(&place("runs/one-ping"), "manifest.json");
    assert_eq!(manifest["reached_limit"], json!({"events": 100}));

    assert_eq!(batch(&few), (false, format!("{first}, finished before")));
    for limits in [&[][..], &["--max-events", "100000"]] {
        let (succeeded, line) = batch(limits);
        assert!(!succeeded);
        assert!(
            line.contains("reached a limit of --max-events 100. "),
            "{line}"
        );
        assert!(
            line.contains("delete it and the directory one-ping"),
            "{line}"
        );
    }
    fs::remove_dir_all(place("runs/one-ping")).unwrap();
    fs::remove_file(place("runs/one-ping.json")).unwrap();
    let (succeeded, whole) = batch(&["--max-events", "100000"]);
    assert!(succeeded, "{whole}");
    // A run that never reached a limit is finished for everybody.
    assert_eq!(batch(&[]), (true, format!("{whole}, finished before")));

    // Without a dataset too.
    let output = run(&["batch", PING, "--max-events", "100"]);
    assert!(text(&output.stdout).starts_with(start));
}

#[test]
fn limits_hold_for_play_restore_and_fork() {
    let place = directory("play");
    let cut = place("cut");
    let args = ["play", PING, &cut, "--max-events", "100"];
    let output = enter("play 1000\n", &args);
    assert_eq!(output.status.code(), Some(3));
    let printed = text(&output.stderr);
    let problem = "the run has reached the limit of 100 events";
    assert!(printed.contains(problem), "{printed}");
    let manifest = read(&cut, "manifest.json");
    assert_eq!(manifest["reached_limit"], json!({"events": 100}));

    let saved = place("saved.json");
    let output = enter(&format!("step 30\nsave {saved}\nquit\n"), &["play", PING]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    for command in ["restore", "fork"] {
        let output = enter("play 1000\n", &[command, &saved, "--max-events", "100"]);
        let printed = text(&output.stderr);
        assert_eq!(output.status.code(), Some(3), "{printed}");
        assert!(printed.contains(problem), "{command}: {printed}");
        let output = enter("play 1000\n", &[command, &saved, "--max-events", "100000"]);
        assert!(output.status.success(), "{}", text(&output.stderr));
    }
}

#[test]
fn play_and_restore_know_the_other_limits_too() {
    let place = directory("others");
    let output = enter("play 0.001\n", &["play", PING, "--max-time", "1ms"]);
    assert_eq!(output.status.code(), Some(3));
    let printed = text(&output.stderr);
    assert!(printed.contains("0.001 s of real time"), "{printed}");
    let pings = many_pings(&place);
    let output = enter("play 1000\n", &["play", &pings, "--max-memory-mib", "1"]);
    assert_eq!(output.status.code(), Some(3));
    let printed = text(&output.stderr);
    assert!(printed.contains("1 MiB of memory"), "{printed}");

    let groups = PING.replace("one-ping", "two-groups");
    let saved = place("saved.json");
    let output = enter(&format!("save {saved}\nquit\n"), &["play", &groups]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let output = enter("quit\n", &["restore", &saved, "--max-phones", "49"]);
    assert_eq!(output.status.code(), Some(2));
    let printed = text(&output.stderr);
    let problem = "the scenario has 50 phones, and the limit is 49";
    assert!(printed.contains(problem), "{printed}");
}

/// The events of the last step count too, although the run is over after them.
#[test]
fn a_limit_that_is_passed_in_the_last_step_counts_everywhere() {
    let place = directory("last-step");
    let file = place("ping.yaml");
    let yaml = fs::read_to_string(PING).unwrap();
    let yaml = yaml.replace("\ncapture:", "\ncapture:\n  tables: [jsonl]");
    fs::write(&file, yaml).unwrap();
    let whole = place("whole");
    assert!(run(&["sim", &file, &whole]).status.success());
    let events = fs::read_to_string(Path::new(&whole).join("events.jsonl")).unwrap();
    let events = events.lines().count();

    for (most, code) in [(events, 0), (events - 1, 3)] {
        let [simulated, played] = ["sim", "play"].map(|command| {
            let dataset = place(&format!("{command}-{most}"));
            let limit = format!("--max-events={most}");
            let output = enter("end\n", &[command, &file, &dataset, &limit]);
            assert_eq!(output.status.code(), Some(code), "{}", text(&output.stderr));
            files(&dataset)
        });
        assert_eq!(simulated, played);
        let reached = read(&place(&format!("play-{most}")), "manifest.json");
        let expected = if code == 0 {
            Value::Null
        } else {
            json!({ "events": most })
        };
        assert_eq!(reached["reached_limit"], expected);
    }
}

/// A small file can say that a run was saved far on its way.
#[test]
fn a_recording_is_limited_before_the_run_is_where_it_was_saved() {
    let place = directory("restored");
    let too_large = ["--max-recording-mib", "1", "1 MiB for a recording"];
    let too_many = ["--max-memory-mib", "1", "1 MiB of memory"];
    for (file, time, [option, most, limit]) in [
        (many_pings(&place), "4.9", too_large),
        (measured(&place), "60", too_many),
    ] {
        let saved = place(&format!("saved-{time}.json"));
        let output = enter(
            &format!("to {time}\nsave {saved}\nquit\n"),
            &["play", &file],
        );
        assert!(output.status.success(), "{}", text(&output.stderr));
        for command in ["restore", "fork"] {
            let dataset = place("dataset");
            let output = enter("quit\n", &[command, &saved, &dataset, option, most]);
            let printed = text(&output.stderr);
            assert_eq!(output.status.code(), Some(2), "{command}: {printed}");
            let problem = format!("{saved}: the run has reached the limit of {limit}");
            assert!(printed.contains(&problem), "{command}: {printed}");
            // Nobody has seen anything of it yet.
            assert!(!Path::new(&dataset).exists());
        }
        let dataset = place(&format!("whole-{time}"));
        let output = enter("quit\n", &["restore", &saved, &dataset, option, "1000"]);
        assert!(output.status.success(), "{}", text(&output.stderr));
    }
}

/// The same command can be faster the next time.
#[test]
fn too_little_real_time_to_restore_is_no_mistake() {
    let place = directory("too-slow");
    let saved = place("saved.json");
    let input = format!("to 4.9\nsave {saved}\nquit\n");
    // Nobody looks at the clock after each step, so there have to be many.
    let played = enter(&input, &["play", &many_pings(&place)]);
    assert!(played.status.success());
    let dataset = place("dataset");
    for command in ["restore", "fork"] {
        for (limit, code) in [("--max-time=1ns", 1), ("--max-events=20", 2)] {
            let output = enter("quit\n", &[command, &saved, &dataset, limit]);
            let printed = text(&output.stderr);
            assert_eq!(output.status.code(), Some(code), "{command}: {printed}");
            assert!(printed.contains("has reached the limit of"), "{printed}");
            assert!(!Path::new(&dataset).exists());
        }
    }
}

#[test]
fn a_recording_does_not_start_if_what_there_is_is_too_large() {
    let place = directory("large-start");
    let yaml = fs::read_to_string(PING).unwrap();
    let more = "groups:
  many: {count: 5000, first_supi: imsi-999700000001001, gnbs: [gnb-1]}
timeline:
  all: {at: 1s, who: many, do: register}";
    let file = place("many-phones.yaml");
    fs::write(&file, yaml.replace("timeline:", more)).unwrap();
    let part = place("part");
    let output = enter(
        &format!("to 2\nrecord {part}\nend\n"),
        &["play", &file, "--max-recording-mib", "1"],
    );
    let printed = text(&output.stderr);
    assert!(output.status.success(), "{printed}");
    let note = format!(
        "cannot record in {part}: its start alone goes beyond the limit of 1 MiB for a recording"
    );
    assert!(printed.contains(&note), "{printed}");
    assert!(!Path::new(&part).exists());
}

/// The run itself has not reached anything, and whoever plays it may want to see more of it.
#[test]
fn a_run_goes_on_after_its_recording_is_full() {
    let place = directory("full");
    let dataset = place("dataset");
    let pings = many_pings(&place);
    let args = ["play", &pings, &dataset, "--max-recording-mib", "1"];
    let output = enter("play 1000\n", &args);
    let printed = text(&output.stderr);
    assert!(output.status.success(), "{printed}");
    let note = "the recording has reached the limit of 1 MiB for a recording";
    assert!(printed.contains(note), "{printed}");
    let manifest = read(&dataset, "manifest.json");
    assert_eq!(
        manifest["reached_limit"],
        json!({"recording_octets": 1 << 20})
    );
    assert!(!manifest["ended"].is_null());
    assert_eq!(manifest.get("stopped"), None);
}
