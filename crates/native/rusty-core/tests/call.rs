//! Tests of the command `call` against the command `serve`.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "a test fails if anything goes wrong, also in its helpers"
)]

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Command;

use live::{Core, TOKEN};
use serde_json::Value;

mod live;

const PING: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../scenarios/one-ping.yaml"
);

impl Core {
    /// Runs `call` with this standard input. Returns its status, what it printed and its errors.
    fn enter(&self, args: &[&str], input: &str) -> (i32, String, String) {
        self.run(&[&["call"], args].concat(), input)
    }

    /// What a call that works prints.
    fn call(&self, args: &[&str]) -> String {
        let (status, printed, errors) = self.enter(args, "");
        assert_eq!((status, &*errors), (0, ""), "{args:?}");
        printed
    }

    /// The error of a call that does not work.
    fn fail(&self, args: &[&str], expected: i32) -> String {
        let (status, printed, errors) = self.enter(args, "");
        assert_eq!((status, &*printed), (expected, ""), "{args:?} {errors}");
        errors
    }

    /// Ends the core as somebody would who stops a service.
    fn end(&mut self) {
        let id = self.server.id().to_string();
        let sent = Command::new("kill").args(["-TERM", &id]).status();
        assert!(sent.unwrap().success());
        assert!(self.server.wait().unwrap().success());
    }

    fn with_ping(name: &str) -> Self {
        let core = Self::start(name);
        let created = core.call(&["create-run", &format!("scenario=@{PING}")]);
        let first = "run: run-1\nstate: RUN_STATE_PAUSED\ntime_ns: 0 (0.000000000 s)\n";
        assert!(created.starts_with(first), "{created}");
        core
    }
}

#[test]
fn a_run_can_be_controlled_from_a_script() {
    let core = Core::with_ping("call-script");
    // The whole time of a step passes at once, so it is there after the answer.
    let stepped = core.call(&["--json", "Step", "run=run-1", "steps=20"]);
    let stepped: Value = serde_json::from_str(&stepped).unwrap();
    assert_eq!(stepped["steps"], "20");

    let events = [
        "stream-events",
        "run=run-1",
        "stop_at_newest=true",
        "filter.kinds=sent",
        "filter.kinds=started",
        "filter.nodes=gnb-1",
    ];
    let shown = core.call(&events);
    let (last, rows) = shown.trim_end().rsplit_once('\n').unwrap();
    assert!(rows.starts_with("-- cursor="), "{shown}");
    assert!(last.lines().count() > 1, "{shown}");
    for row in last.lines() {
        let is_right = row.contains(" kind=sent ") || row.contains(" kind=started");
        assert!(row.starts_with("id=") && is_right, "{row}");
    }

    let nodes = core.call(&["list-nodes", "run=run-1", "kinds=NODE_KIND_PHONE"]);
    let start =
        "nodes:\n  - name: phone-1\n    kind: NODE_KIND_PHONE\n    phone:\n      registered:";
    assert!(nodes.starts_with(start), "{nodes}");
    let node = core.call(&["list-nodes", "run=run-1", "names=amf"]);
    let start = "nodes:\n  - name: amf\n    kind: NODE_KIND_AMF\n";
    assert!(node.starts_with(start), "{node}");
    assert!(!node.contains("phone:"), "{node}");
    assert_eq!(core.call(&["delete-run", "run=run-1"]), "");
    assert_eq!(core.call(&["list-runs"]), "");
}

#[test]
fn files_go_in_and_out() {
    let core = Core::with_ping("call-files");
    assert_eq!(
        core.call(&["save-run", "run=run-1", "--to", "saved.json"]),
        ""
    );
    let saved = fs::read_to_string(core.directory.join("saved.json")).unwrap();
    let snapshot: Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(snapshot["place"]["steps"], 0);
    // It never writes over another file.
    let again = core.fail(&["save-run", "run=run-1", "--to", "saved.json"], 1);
    assert!(again.starts_with("cannot write saved.json: "), "{again}");
    let restored = core.call(&["restore-run", "snapshot=@saved.json"]);
    assert!(restored.starts_with("run: run-2\n"), "{restored}");
    // Nor does it leave an empty one.
    core.fail(&["save-run", "run=run-9", "--to", "none.json"], 1);
    assert!(!core.directory.join("none.json").exists());
    core.call(&["--json", "get-run", "run=run-1", "--to", "run.json"]);
    let run = fs::read_to_string(core.directory.join("run.json")).unwrap();
    assert!(run.starts_with('{') && run.ends_with("}\n"), "{run}");

    let change = "phones: {late: {supi: imsi-999700000000901, gnb: gnb-1}}";
    let (status, changed, errors) = core.enter(&["change-run", "run=run-1", "change=@-"], change);
    assert_eq!((status, &*errors), (0, ""));
    assert!(changed.contains("\n  phones: 2\n"), "{changed}");
    let missing = core.fail(&["change-run", "run=run-1", "change=@none"], 1);
    assert!(missing.starts_with("none: "), "{missing}");
    // Two mean one that belongs to the text.
    let text = core.fail(&["get-run", "run=@@none"], 1);
    assert_eq!(text, "NOT_FOUND: there is no run \"@none\"\n");
}

/// The recordings of a core in this directory, with the names of their files.
fn recordings(directory: &Path) -> Vec<(String, Vec<String>)> {
    let names = |directory: &Path| {
        let entries = fs::read_dir(directory).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    };
    let all = names(directory).into_iter();
    all.map(|name| {
        let files = names(&directory.join(&name));
        (name, files)
    })
    .collect()
}

#[test]
fn runs_are_recorded_where_the_configuration_says() {
    let mut core = Core::start_with("call-record", "recordings: {directory: runs/all}\n");
    let hello = core.call(&["hello"]);
    assert!(hello.contains("recording_octets: 1073741824"), "{hello}");
    assert!(
        hello.contains("all_recordings_octets: 10737418240"),
        "{hello}"
    );
    let scenario = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../scenarios/traffic.yaml");
    let scenario = scenario.to_str().unwrap();
    let (status, _, errors) = core.run(&["sim", scenario, "expected"], "");
    assert_eq!(status, 0, "{errors}");
    let made = core.call(&[
        "create-run",
        &format!("scenario=@{scenario}"),
        "record=true",
    ]);
    assert!(made.contains("RECORDING_STATE_RECORDING"), "{made}");
    core.call(&["play", "run=run-1"]);
    let get = ["--json", "get-run", "run=run-1"];
    let run = loop {
        let run: Value = serde_json::from_str(&core.call(&get)).unwrap();
        if run["state"] != "RUN_STATE_PLAYING" {
            break run;
        }
    };
    assert_eq!(run["state"], "RUN_STATE_ENDED");
    let recording = &run["recording"];
    assert_eq!(recording["state"], "RECORDING_STATE_COMPLETE");
    assert_eq!(recording["name"], "recording-1");
    // Nothing differs from what the command `sim` records, except when and where that was.
    let all = core.directory.join("runs/all");
    let files = recordings(&all).remove(0).1;
    let expected = core.directory.join("expected");
    assert!(files.contains(&"events.parquet".to_owned()), "{files:?}");
    for file in &files {
        let same = fs::read(all.join("recording-1").join(file)).unwrap()
            == fs::read(expected.join(file)).unwrap();
        assert!(same || file == "host.json", "{file}");
    }
    assert_eq!(files.len(), fs::read_dir(&expected).unwrap().count());

    // Another one starts and ends in the middle, and the last one is complete once the core ends.
    core.call(&["create-run", &format!("scenario=@{scenario}")]);
    for call in ["start-recording", "stop-recording", "start-recording"] {
        core.call(&["step", "run=run-2", "steps=500"]);
        core.call(&[call, "run=run-2"]);
    }
    core.call(&["step", "run=run-2", "steps=500"]);
    let refused = core.fail(&["start-recording", "run=run-2"], 1);
    assert!(refused.contains("recording-3"), "{refused}");
    core.end();
    let recorded = recordings(&all);
    let names: Vec<_> = recorded.iter().map(|(name, _)| &**name).collect();
    assert_eq!(names, ["recording-1", "recording-2", "recording-3"]);
    for (name, files) in recorded {
        assert_eq!(
            files.contains(&"start.json".to_owned()),
            name != "recording-1"
        );
        let read = |file| fs::read(all.join(&name).join(file)).unwrap();
        let report: Value = serde_json::from_slice(&read("validation.json")).unwrap();
        // The run had more to do when the core ended.
        assert_eq!(report["valid"], name != "recording-3", "{name}: {report}");
        let manifest: Value = serde_json::from_slice(&read("manifest.json")).unwrap();
        let ends = |key| manifest.get(key).is_some();
        assert_eq!(ends("ended"), name == "recording-2", "{name}");
        assert_eq!(ends("stopped"), name == "recording-3", "{name}");
    }
}

/// A run that is restored makes the same changes again, and `restore` records that on its own.
#[test]
fn a_recording_has_what_was_added_to_the_run() {
    const CHANGE: &str = "change={phones: {late: {supi: imsi-999700000000901, gnb: gnb-1}}, \
        timeline: {late-joins: {at: 0s, who: late, do: register}}}";
    let core = Core::start_with("call-record-change", "recordings: {directory: runs}\n");
    let scenario = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../scenarios/one-ping.yaml");
    let scenario = scenario.to_str().unwrap();
    core.call(&[
        "create-run",
        &format!("scenario=@{scenario}"),
        "record=true",
    ]);
    core.call(&["step", "run=run-1", "steps=50"]);
    core.call(&["change-run", "run=run-1", CHANGE]);
    core.call(&["play", "run=run-1"]);
    while core.call(&["get-run", "run=run-1"]).contains("PLAYING") {}
    core.call(&["save-run", "run=run-1", "--to", "saved.json"]);

    let (status, _, errors) = core.run(&["restore", "saved.json", "again"], "");
    assert_eq!(status, 0, "{errors}");
    let (name, files) = recordings(&core.directory.join("runs")).remove(0);
    let read =
        |directory: &str, file: &str| fs::read(core.directory.join(directory).join(file)).unwrap();
    let recorded = format!("runs/{name}");
    assert!(files.contains(&"snapshot.json".to_owned()), "{files:?}");
    for file in files.iter().filter(|file| *file != "host.json") {
        assert!(read(&recorded, file) == read("again", file), "{file}");
    }
    let manifest: Value = serde_json::from_slice(&read("again", "manifest.json")).unwrap();
    assert_eq!(manifest["changes"], 1);
    let keys: Value = serde_json::from_slice(&read("again", "keys.json")).unwrap();
    assert!(keys["added_phones"]["late"].is_object());
}

#[test]
fn runs_have_the_limits_of_the_configuration() {
    let limits = "limits: {events: 100, time: 2min, memory_mib: 3}\n";
    let core = Core::start_with("call-limits", limits);
    let hello: Value = serde_json::from_str(&core.call(&["--json", "Hello"])).unwrap();
    for (name, expected) in [
        ("events", "100"),
        ("seconds", "120"),
        ("memory_octets", "3145728"),
    ] {
        assert_eq!(hello["limits"][name], expected, "{hello}");
    }
    let scenario = format!("scenario=@{PING}");
    let refused = core.fail(&["create-run", &scenario, "limits.events=101"], 1);
    assert!(refused.contains("`events` can be at most 100"), "{refused}");
    core.call(&["create-run", &scenario]);
    let run = core.call(&["step", "run=run-1", "steps=1000"]);
    let problem = "problem: the run has reached the limit of 100 events\n";
    assert!(run.contains(problem), "{run}");
}

#[test]
fn the_log_says_where_a_recording_failed() {
    let core = Core::start_with(
        "failed",
        "recordings: {directory: runs, keep_free_mib: 0}\n",
    );
    let scenario = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../scenarios/one-ping.yaml"
    );
    core.call(&[
        "create-run",
        &format!("scenario=@{scenario}"),
        "record=true",
    ]);
    let recording = core.directory.join("runs/recording-1");
    fs::remove_dir_all(recording).unwrap();
    let state = core.call(&["stop-recording", "run=run-1"]);
    let problem = "cannot write it: its directory is gone";
    assert!(state.contains(problem), "{state}");
    let log = fs::read_to_string(core.directory.join("errors")).unwrap();
    let expected = format!("warning: the recording in runs/recording-1 failed: {problem}\n");
    assert_eq!(log, expected);
}

#[test]
fn a_core_that_does_not_record_says_so() {
    let core = Core::with_ping("call-no-record");
    let refused = core.fail(&["start-recording", "run=run-1"], 1);
    assert!(refused.contains("this core does not record"), "{refused}");
}

#[test]
fn calls_follow_one_another_until_one_fails() {
    let core = Core::with_ping("call-lines");
    let lines = "\nstep 'run=run-1'\nlist-runs\nget-run run=\"run-9\"\ndelete-run run=run-1\n";
    let (status, printed, errors) = core.enter(&["--json"], lines);
    assert_eq!(status, 1);
    assert_eq!(errors, "line 4: NOT_FOUND: there is no run \"run-9\"\n");
    let answers = printed
        .lines()
        .map(|line| serde_json::from_str(line).unwrap());
    let answers: Vec<Value> = answers.collect();
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0]["steps"], "1");
    assert_eq!(answers[1]["runs"][0], answers[0]);
    // The last one was not made.
    assert!(core.call(&["list-runs"]).contains("run: run-1\n"));

    let (status, _, errors) = core.enter(&[], "\n--help\n");
    assert_eq!(status, 0);
    assert!(errors.contains("\n  create-run\n"), "{errors}");
    let (_, _, same) = core.enter(&[], "step --help\n");
    let (status, printed, errors) = core.enter(&[], "help step\nquit\nlist-runs\n");
    assert_eq!((status, &*printed, &same), (0, "", &errors));
    assert!(
        errors.starts_with("step\n  Goes on by a little"),
        "{errors}"
    );
    for (line, expected) in [
        ("create-run scenario=@-", "standard input has the calls"),
        ("get-run 'run=run-1", "a second ' is missing"),
        ("quit now", "there is no call `quit`"),
        ("hello --token other", "there is no option `--token` here"),
    ] {
        let (status, printed, errors) = core.enter(&[], line);
        assert_eq!((status, &*printed), (1, ""), "{line}");
        let expected = format!("line 1: {expected}");
        assert!(errors.starts_with(&expected), "{errors}");
    }
}

#[test]
fn an_answer_with_nothing_in_it_prints_nothing_for_scripts() {
    let core = Core::with_ping("call-empty");
    for call in ["delete-run run=run-1", "list-runs"] {
        let (status, printed, errors) = core.enter(&[], call);
        assert_eq!((status, &*printed), (0, ""), "{call}");
        assert_eq!(errors, "", "{call}");
    }
    assert_eq!(core.call(&["--json", "list-runs"]).lines().count(), 1);
}

#[test]
fn mistakes_are_explained() {
    let core = Core::with_ping("call-mistakes");
    for (args, expected) in [
        (
            &["fly"][..],
            "there is no call `fly`, only hello, create-run,",
        ),
        (
            &["get-run", "ru=1"],
            "`get-run` has no field `ru`, only run\n",
        ),
        (&["hello", "a=1"], "`hello` has no fields\n"),
        (
            &["get-run", "run-1"],
            "`run-1` has to be a field and its value",
        ),
        (&["hello", "--fly"], "there is no option `--fly` here\n"),
        (&["hello", "--to"], "`--to` needs a value after it\n"),
        (&["--to", "file"], "`--to` needs a call\n"),
        (&["get-run"], "`run` has to be there\n"),
        (&["get-run", "run="], "`run` has to be there\n"),
        (&["get-run", "run=a", "run=b"], "`run` is there twice\n"),
        (
            &["hello", "--to", "a", "--to", "b"],
            "`--to` is there twice\n",
        ),
        (
            &["--core", "a", "--core", "b", "hello"],
            "`--core` is there twice\n",
        ),
        (&["help", "fly"], "there is no call `fly`"),
    ] {
        let error = core.fail(args, 2);
        assert!(error.starts_with(expected), "{error}");
        let known = args
            .iter()
            .find(|it| ["hello", "step", "get-run", "create-run", "play"].contains(it));
        let place = known.map_or_default(|call| format!("{call} "));
        let end = format!("See `rusty-core call {place}--help`.\n");
        assert!(error.ends_with(&end), "{error}");
    }
    for (args, expected) in [
        (
            &["step", "run=run-1", "next_message=yes"][..],
            "`next_message` has to be true or false",
        ),
        (
            &["stream-events", "run=run/../1"],
            "NOT_FOUND: there is no run \"run/../1\"",
        ),
        (&["--token", "none", "hello"], "none: "),
        (&["--certificates", "nothing", "hello"], "nothing: "),
        (
            &["--token", "server.yaml", "hello"],
            "server.yaml: a token has",
        ),
        (
            &["--core", "http://name:secret@localhost", "hello"],
            "the address of the core has to be like http",
        ),
        (
            &["--core", "http://192.0.2.1", "hello"],
            "no connection to the core: it is on another machine, so it needs https",
        ),
    ] {
        let error = core.fail(args, 1);
        assert!(error.starts_with(expected), "{error}");
        assert!(!error.contains("secret"), "{error}");
    }
    let warned = core.directory.join("open");
    fs::write(&warned, TOKEN.replace('a', "b")).unwrap();
    fs::set_permissions(&warned, fs::Permissions::from_mode(0o644)).unwrap();
    let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", nobody.local_addr().unwrap());
    drop(nobody);
    let refused = core.fail(&["--core", &address, "hello"], 1);
    assert!(
        refused.contains("`--core` says where it is, and `rusty-core serve` starts one"),
        "{refused}"
    );
    let refused = core.fail(&["--token", "open", "hello"], 1);
    assert!(refused.starts_with("warning: other users of this machine can read open"));
    assert!(refused.contains("\nUNAUTHENTICATED: "), "{refused}");
    assert!(
        refused.contains("`--token` has to name the file"),
        "{refused}"
    );
}

/// Wherever it is, also where a value belongs or next to a mistake. The prompt does the same.
#[test]
fn who_asks_for_help_makes_no_call() {
    let core = Core::with_ping("call-asks");
    let place = core.directory.join("--help");
    let expected = "delete-run\n  Ends a run";
    for args in [
        &["delete-run", "run=run-1", "--to", "--help"][..],
        &["delete-run", "run=run-1", "--bogus", "-h"],
        &["--token", "-h", "delete-run", "run=run-1"],
        &["--to", "x", "delete-run", "--help", "--to"],
    ] {
        let (status, printed, _) = core.enter(args, "");
        assert_eq!(status, 0, "{args:?}");
        assert!(printed.starts_with(expected), "{args:?}: {printed}");
    }
    let (_, _, told) = core.enter(&[], "delete-run run=run-1 --to --help\n");
    assert!(told.starts_with(expected), "{told}");
    assert!(!place.exists());
    core.call(&["get-run", "run=run-1"]);
}

/// Everything in it comes from the definition, so it is the same for a call to come.
#[test]
fn every_call_has_help() {
    let help = |args: &[&str]| {
        let mut call = Command::new(env!("CARGO_BIN_EXE_rusty-core"));
        // It needs no core.
        let output = call.arg("call").args(args).output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let all = help(&["--help"]);
    assert!(all.lines().all(|line| line.len() <= 80), "{all}");
    assert_eq!(help(&["help"]), all);
    assert_eq!(help(&["help", "step"]), help(&["step", "--help"]));
    let (_, calls) = all.split_once("--help`:\n").unwrap();
    let calls: Vec<_> = calls.lines().collect();
    let calls: Vec<_> = calls
        .chunks(2)
        .map(|it| (it[0].trim(), it[1].trim()))
        .collect();
    assert!(calls.len() >= 14, "{all}");
    for (call, about) in calls {
        assert!(!about.is_empty(), "{call}");
        // These are for the prompt.
        assert!(!matches!(call, "help" | "quit"), "{call}");
        assert!(
            help(&[call, "--help"]).starts_with(&format!("{call}\n  ")),
            "{call}"
        );
    }
    let step = help(&["stream-events", "--help"]);
    for line in [
        "  run=...\n      text, needed\n",
        "  after=...\n      number\n      `cursor` of the last answer",
        "  filter.kinds=...\n      text, can be repeated\n",
        "  stop_at_newest=...\n      true or false\n",
    ] {
        assert!(step.contains(line), "{step}");
    }
    let nodes = help(&["list-nodes", "--help"]);
    assert!(
        nodes.contains("  kinds=...\n      NODE_KIND_AMF, NODE_KIND_AUSF,"),
        "{nodes}"
    );
}

#[test]
fn nothing_that_answers_steers_the_terminal() {
    let core = Core::start("call-steers");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let evil = r"\u001b[2J\u007f\u009b2J";
    let error = format!(r#"{{"error": {{"status": "NO{evil}", "message": "a\nb{evil}"}}}}"#);
    let answers = [
        ("404 Not Found", error.clone()),
        ("200 OK", error + "\n"),
        ("200 OK", format!(r#"{{"run": "{evil}"}}"#)),
        ("200 OK", format!(r#"{{"run": "{evil}"}}"#)),
    ];
    let server = std::thread::spawn(move || {
        for (status, body) in answers {
            let (mut connection, _) = listener.accept().unwrap();
            let mut head = BufReader::new(connection.try_clone().unwrap()).lines();
            while !head.next().unwrap().unwrap().is_empty() {}
            let length = body.len();
            let head = format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\n\r\n");
            connection.write_all((head + &body).as_bytes()).unwrap();
        }
    });
    let run = ["get-run", "run=run-1"];
    let ask = |args: &[&str]| core.enter(&[&["--core", &address], args].concat(), "");

    // The line break of a list of problems stays.
    let error = format!("NO{evil}: a\nb{evil}\n");
    assert_eq!(ask(&run), (1, String::new(), error.clone()));
    let stream = ask(&["stream-events", "run=run-1"]);
    assert_eq!(stream, (1, String::new(), error));
    let (status, printed, _) = ask(&run);
    assert_eq!(
        (status, printed.trim_end().contains(char::is_control)),
        (0, false)
    );
    let (status, printed, _) = ask(&["--json", "get-run", "run=run-1"]);
    assert_eq!((status, printed), (0, format!("{{\"run\":\"{evil}\"}}\n")));
    server.join().unwrap();
}

/// What somebody at a terminal sees.
#[cfg(target_os = "linux")]
#[test]
fn a_prompt_goes_on_after_mistakes_and_ends_streams_with_the_next_line() {
    use std::fs::File;
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::Duration;

    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

    let core = Core::with_ping("call-prompt");
    let ours = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&ours).unwrap();
    unlockpt(&ours).unwrap();
    let theirs = ptsname(&ours, Vec::new()).unwrap();
    let theirs = File::options()
        .read(true)
        .write(true)
        .open(theirs.to_str().unwrap());
    let call = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(["call", "--json"])
        .current_dir(&core.directory)
        .env("RUSTY_CORE_ADDRESS", &core.address)
        .env("RUSTY_CORE_TOKEN_FILE", "token")
        .stdin(theirs.unwrap())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut call = call.unwrap();
    let mut terminal = File::from(ours);
    let mut enter = |line: &[u8]| terminal.write_all(line).unwrap();
    let (sender, answers) = mpsc::channel();
    let stdout = BufReader::new(call.stdout.take().unwrap());
    std::thread::spawn(move || {
        stdout
            .lines()
            .all(|line| sender.send(line.unwrap()).is_ok())
    });
    let until = |sign: &str| {
        loop {
            let line = answers.recv_timeout(Duration::from_secs(20));
            let line = line.unwrap_or_else(|_| panic!("{sign} does not come"));
            if line.contains(sign) {
                break;
            }
        }
    };

    core.call(&["step", "run=run-1"]);
    enter(b"\xff\nfly\nstream-events run=run-1\n");
    until("\"started\"");
    // It still runs, so it shows what others do.
    core.call(&["step", "run=run-1", "steps=19"]);
    until("\"RegistrationRequest\"");
    // This ends it, and is a call of its own.
    enter(b"get-run run=run-1\n");
    until("\"steps\":\"20\"");
    // Several at once, as somebody pastes them. Only a stream ends because of the next, and this
    // one has the time to show what there is.
    let step = "step run=run-1\n";
    let pasted = format!("{step}{step}{step}{step}stream-events run=run-1\n{step}\n");
    enter(pasted.as_bytes());
    until("\"steps\":\"24\"");
    until("\"RegistrationRequest\"");
    until("\"steps\":\"25\"");
    enter(b"save-run run=run-1 --to pasted.json\nlist-runs\n");
    until("\"steps\":\"25\"");
    let saved = std::fs::read(core.directory.join("pasted.json")).unwrap();
    assert!(serde_json::from_slice::<Value>(&saved).is_ok());
    enter(b"stream-events run=run-1 --to part.txt\nget-run run=run-1\n");
    until("\"steps\":\"25\"");
    enter(b"quit\n");
    let output = call.wait_with_output().unwrap();
    assert!(output.status.success());
    let errors = String::from_utf8(output.stderr).unwrap();
    assert!(errors.contains("this is not UTF-8"), "{errors}");
    assert!(errors.contains("there is no call `fly`"), "{errors}");
    let part = "because of the next line, so part.txt has only a part\n";
    assert!(errors.contains(part), "{errors}");
}
