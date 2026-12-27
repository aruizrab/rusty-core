//! Tests of the `rusty-core` binary.

use std::process::{Command, Output};

const EXAMPLE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../scenarios/one-phone.yaml"
);

const RUNNABLE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../scenarios/one-gnb.yaml"
);

const REGISTRATION: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../scenarios/one-registration.yaml"
);

const PING: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../scenarios/one-ping.yaml"
);

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(args)
        .output()
        .expect("the binary should start")
}

#[test]
fn prints_its_version() {
    let output = run(&["--version"]);

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("rusty-core {}\n", rusty_core_dataset::VERSION)
    );
}

#[test]
fn explains_itself_when_misused() {
    for args in [
        &[][..],
        &["validate"],
        &["validate", "a", "b"],
        &["sim"],
        &["sim", "a", "b", "c"],
        &["fly"],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8(output.stderr).unwrap().contains("Usage:"));
    }
}

#[test]
fn prints_the_published_schema() {
    let output = run(&["schema"]);

    assert!(output.status.success());
    let published = include_str!("../../../../docs/scenario.schema.json");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), published);
}

#[test]
fn accepts_a_valid_scenario() {
    let output = run(&["validate", EXAMPLE]);

    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains(": valid\nscenario sha256:"), "{text}");
}

#[test]
fn points_at_the_line_of_a_problem() {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("invalid.yaml");
    let example = std::fs::read_to_string(EXAMPLE).unwrap();
    std::fs::write(&path, example.replace("seed: 1", "sed: 1")).unwrap();
    let path = path.to_str().unwrap();

    let output = run(&["validate", path]);

    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(
        text.starts_with(&format!("{path}:6:1: unknown field `sed`")),
        "{text}"
    );
}

#[test]
fn reports_a_file_it_cannot_read() {
    let output = run(&["validate", "no-such-file.yaml"]);

    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("no-such-file.yaml: ")
    );
}

#[test]
fn runs_a_scenario_and_tells_what_happens() {
    let output = run(&["sim", RUNNABLE]);

    assert!(output.status.success());
    assert_eq!(output.stderr, b"");
    let text = String::from_utf8(output.stdout.clone()).unwrap();
    let (identity, events) = text.split_once("\nseed 1\n").expect("the seed");
    assert!(identity.starts_with("scenario sha256:"), "{text}");
    assert_eq!(
        events,
        "\
0.000000000  smf       sends HeartbeatRequest (16 octets) to upf
0.000000000  gnb-1     sends NgSetupRequest (52 octets) to amf
0.000000000  upf       sends HeartbeatResponse (16 octets) to smf
0.000000000  amf       sends NgSetupResponse (45 octets) to gnb-1
0.000000000  amf       accepted gNB 000001/24 of network 999-70
0.000000000  smf       sends AssociationSetupRequest (25 octets) to upf
0.000000000  gnb-1     connected to AMF amf
0.000000000  upf       works for smf
0.000000000  upf       sends AssociationSetupResponse (36 octets) to smf
0.000000000  upf       sends HeartbeatRequest (16 octets) to smf
0.000000000  smf       can use upf
0.000000000  smf       sends HeartbeatResponse (16 octets) to upf
1.000000000  end: 1 of 1 gNBs connected
"
    );
    assert_eq!(run(&["sim", RUNNABLE]).stdout, output.stdout);
}

#[test]
fn refuses_to_run_what_it_cannot_simulate() {
    let yaml = std::fs::read_to_string(PING).unwrap();
    let file = std::env::temp_dir().join(format!("same-name-{}.yaml", std::process::id()));
    std::fs::write(&file, yaml.replace("gnb-1", "phone-1")).unwrap();
    let output = run(&["sim", file.to_str().unwrap()]);
    std::fs::remove_file(&file).unwrap();

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"");
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(
        text.contains("two nodes would be called `phone-1`"),
        "{text}"
    );
}

#[test]
fn registers_a_phone() {
    let output = run(&["sim", REGISTRATION]);

    assert!(output.status.success());
    let note = "note: nothing is recorded, because no directory was given\n";
    assert_eq!(String::from_utf8(output.stderr).unwrap(), note);
    let text = String::from_utf8(output.stdout.clone()).unwrap();
    for line in [
        "1.000000000  phone-1   sends radio connection request to gnb-1\n",
        "1.000000000  ausf      sends authentication challenge to amf\n",
        "1.000000000  phone-1   is registered as 5g-guti-",
        "1.000000000  amf       registered phone 0 as 5g-guti-",
    ] {
        assert!(text.contains(line), "{line} is not in {text}");
    }
    assert!(
        text.ends_with("end: 1 of 1 gNBs connected, 1 of 1 phones registered\n"),
        "{text}"
    );
    assert_eq!(run(&["sim", REGISTRATION]).stdout, output.stdout);
}

#[test]
fn sends_a_ping_through_the_core() {
    let output = run(&["sim", PING]);

    assert!(output.status.success());
    let text = String::from_utf8(output.stdout.clone()).unwrap();
    let start = text.find("3.000000000").expect("the first ping");
    let end = text.find("4.000000000").expect("the second ping");
    assert_eq!(
        text[start..end],
        *"\
3.000000000  timeline  sends command to ping 198.51.100.1 in data session 1 to phone-1
3.000000000  phone-1   sends IP packet (84 octets) to gnb-1
3.000000000  gnb-1     sends tunnel packet (100 octets) to upf
3.000000000  upf       sends IP packet (84 octets) to internet
3.000000000  internet  answered a ping from 10.0.0.1
3.000000000  internet  sends IP packet (84 octets) to upf
3.000000000  upf       sends tunnel packet (100 octets) to gnb-1
3.000000000  gnb-1     sends IP packet (84 octets) to phone-1
3.000000000  phone-1   got the answer of 198.51.100.1 to a ping in data session 1 after 0ns
"
    );
    let end = "1 of 1 phones registered, 1 data sessions open, 2 pings answered\n";
    assert!(text.ends_with(end), "{text}");
    assert_eq!(run(&["sim", PING]).stdout, output.stdout);
}

/// Phones that misbehave may end in any state, but a run still fails if an honest one does not
/// get what it asked for.
#[test]
fn only_honest_phones_have_to_succeed() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../scenarios/misbehaving-phones.yaml"
    );
    let example = std::fs::read_to_string(path).unwrap();
    let directory = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    // Stops before they register again.
    let (start, _) = example.split_once("  # Whoever stops").unwrap();
    let short = format!("{start}capture: {{interfaces: []}}\nstop: {{at: 24s}}\n");
    // The core refuses this session.
    let refused = "phone: honest, do: open_session, dnn: elsewhere";
    let broken = short.replacen("phone: honest, do: open_session", refused, 1);
    assert_ne!(broken, short);
    for (name, yaml, success) in [("short", short, true), ("broken", broken, false)] {
        let path = directory.join(format!("misbehaving-{name}.yaml"));
        std::fs::write(&path, yaml).unwrap();
        let output = run(&["sim", path.to_str().unwrap()]);
        let errors = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.success(), success, "{errors}");
        let text = String::from_utf8(output.stdout).unwrap();
        for line in [
            "timeline   sends command to use wrong keys to impostor\n",
            "flooder    starts to flood the core with registrations\n",
            "replayer   starts to replay messages\n",
            "broken     starts to send malformed messages\n",
        ] {
            assert!(text.contains(line), "{line} is not in {text}");
        }
    }
}

/// Nobody can say what should happen with faults, so the run is a success.
#[test]
fn faults_are_shown_by_name() {
    let example = std::fs::read_to_string(PING).unwrap();
    let faults = "  - {at: 4200ms, phone: phone-1, do: deregister}

faults:
  copy: {at: 1s, do: duplicate, by: 20ms, interface: n4, from: smf, count: 1}
  crash: {at: 3500ms, do: restart, node: smf}
  cut: {at: 4500ms, do: disconnect, node: gnb-1}
  held: {at: 4s, do: delay, by: 5s, interface: n2}
  late: {at: 2s, do: delay, by: 10ms, interface: n4, from: upf, count: 1}
  lost: {at: 3s, do: drop, interface: n6, to: internet}
  noise: {at: 4s, do: change, interface: n3}

capture:";
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("faults.yaml");
    std::fs::write(&path, example.replace("\ncapture:", faults)).unwrap();

    let output = run(&["sim", path.to_str().unwrap()]);

    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    for line in [
        "smf       fault copy: also sends a copy, 20ms later, which later faults do not touch\n",
        "smf       fault crash: loses its state and starts again\n",
        "gnb-1     fault cut: loses its association with amf\n",
        "gnb-1     fault cut: UplinkNasTransport (67 octets) to amf is lost on the way\n",
        "upf       fault late: this message is 10ms late\n",
        "upf       fault lost: this message is lost\n",
        "gnb-1     fault noise: this message changes to ",
        "without faults, this would be wrong: gnb-1 is not connected to the core, \
         phone-1 has 0 of 2 answers to its pings",
    ] {
        assert!(text.contains(line), "{line} is not in {text}");
    }
}

/// The run does what it should, so it is a success.
#[test]
fn a_phone_without_a_data_session_gets_no_answer() {
    let example = std::fs::read_to_string(PING).unwrap();
    let session = "  - at: 2s\n    phone: phone-1\n    do: open_session\n";
    let without = example.replace(session, "");
    assert_ne!(without, example);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-session.yaml");
    std::fs::write(&path, without).unwrap();

    let output = run(&["sim", path.to_str().unwrap()]);

    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let line = "phone-1   could not send a ping in data session 1: the session is not open\n";
    assert_eq!(text.matches(line).count(), 2, "{text}");
    assert!(!text.contains("IP packet"), "{text}");
    assert!(text.ends_with("1 of 1 phones registered\n"), "{text}");
}

/// The run does what it should, so it is a success.
#[test]
fn a_phone_can_leave_in_every_way() {
    let example = std::fs::read_to_string(PING).unwrap();
    let directory = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    for (step, lines) in [
        (
            "deregister",
            [
                "timeline  sends command to leave the network to phone-1\n",
                "amf       let a phone leave\n",
                "phone-1   is not registered any more: the phone wanted to leave\n",
            ],
        ),
        (
            "switch_off",
            [
                "timeline  sends command to switch off to phone-1\n",
                "amf       learned that a phone is switched off\n",
                "phone-1   is not registered any more: the phone is switched off\n",
            ],
        ),
        (
            "network_deregister",
            [
                "timeline  sends command to remove a phone from the network: ServicesNotAllowed \
                 to amf\n",
                "amf       removed a phone from the network: ServicesNotAllowed\n",
                "phone-1   is not registered any more: the network made it leave \
                 (ServicesNotAllowed)\n",
            ],
        ),
    ] {
        let leave = format!("  - {{at: 4500ms, phone: phone-1, do: {step}}}\n\ncapture:");
        let path = directory.join(format!("{step}.yaml"));
        std::fs::write(&path, example.replace("\ncapture:", &leave)).unwrap();

        let output = run(&["sim", path.to_str().unwrap()]);

        assert!(output.status.success(), "{step}");
        let text = String::from_utf8(output.stdout).unwrap();
        for line in lines.into_iter().chain([
            "udm       recorded that no AMF serves a phone any more\n",
            "smf       ended session 1 of a phone\n",
            "phone-1   has no data session 1 any more: ",
            "gnb-1     released phone-1: Command(Some(Nas(Deregister)))\n",
            ", 0 of 1 phones registered, 2 pings answered\n",
        ]) {
            assert!(text.contains(line), "{line} is not in {text}");
        }
        assert!(!text.contains("999700000000001"), "{text}");
    }
}

#[test]
fn the_network_can_end_a_data_session() {
    let example = std::fs::read_to_string(PING).unwrap();
    let release = "  - {at: 4500ms, phone: phone-1, do: network_close_session}\n\ncapture:";
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("network-close.yaml");
    std::fs::write(&path, example.replace("\ncapture:", release)).unwrap();

    let output = run(&["sim", path.to_str().unwrap()]);

    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    for line in [
        "timeline  sends command to end session 1 of a phone: RegularDeactivation to smf\n",
        "smf       ended session 1 of a phone\n",
        "phone-1   has no data session 1 any more: the network released it (RegularDeactivation)\n",
        ", 1 of 1 phones registered, 2 pings answered\n",
    ] {
        assert!(text.contains(line), "{line} is not in {text}");
    }
    assert!(!text.contains("999700000000001"), "{text}");
}

/// The run does what it should, so it is a success.
#[test]
fn tells_why_a_phone_is_refused() {
    let example = std::fs::read_to_string(REGISTRATION).unwrap();
    for (subscription, lines) in [
        (
            "unknown",
            [
                "udm       sends authentication data error to ausf\n",
                "ausf      sends authentication error to amf\n",
                "phone-1   could not register: the network rejected it (IllegalUe)\n",
            ],
        ),
        (
            "wrong_key",
            [
                "phone-1   does not accept the challenge of the network: MacFailure\n",
                "ausf      denied authentication 0\n",
                "phone-1   could not register: the network rejected the authentication\n",
            ],
        ),
    ] {
        let file = format!("{subscription}.yaml");
        let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(file);
        let line = format!("gnb: gnb-1\n    subscription: {subscription}");
        std::fs::write(&path, example.replace("gnb: gnb-1", &line)).unwrap();

        let output = run(&["sim", path.to_str().unwrap()]);

        assert!(output.status.success(), "{subscription}");
        let text = String::from_utf8(output.stdout).unwrap();
        for line in lines {
            assert!(text.contains(line), "{line} is not in {text}");
        }
        let end = "end: 1 of 1 gNBs connected, 0 of 1 phones registered\n";
        assert!(text.ends_with(end), "{text}");
    }
}

#[test]
fn does_not_run_a_broken_file() {
    let output = run(&["sim", "no-such-file.yaml"]);

    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(text.starts_with("no-such-file.yaml: "), "{text}");
}

#[test]
fn records_a_run_in_a_new_directory() {
    let parent = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("recorded");
    if parent.exists() {
        std::fs::remove_dir_all(&parent).unwrap();
    }
    let directory = parent.join("runs/first");
    let record = || run(&["sim", REGISTRATION, directory.to_str().unwrap()]);

    let output = record();

    assert!(output.status.success());
    assert_eq!(output.stderr, b"");
    let text = String::from_utf8(output.stdout).unwrap();
    let last = text.lines().last().unwrap();
    let start = format!("recorded in {}, sha256:", directory.display());
    assert!(last.starts_with(&start), "{text}");
    let read = |name| std::fs::read(directory.join(name)).unwrap();
    let manifest = String::from_utf8(read("manifest.json")).unwrap();
    for name in [
        "scenario.yaml",
        "events.jsonl",
        "events.parquet",
        "n2.pcapng",
        "keys.json",
    ] {
        assert!(!read(name).is_empty(), "{name}");
        assert!(manifest.contains(name), "{manifest}");
    }
    assert_eq!(read("scenario.yaml"), std::fs::read(REGISTRATION).unwrap());
    // Tells about this machine, so it must stay out of the checksum.
    assert!(
        String::from_utf8(read("host.json"))
            .unwrap()
            .contains("started_at")
    );
    assert!(!manifest.contains("host"), "{manifest}");

    // A second run must not touch the first.
    let output = record();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.starts_with("cannot record in "), "{error}");
    assert_eq!(read("manifest.json"), manifest.as_bytes());
}

/// The run is recorded all the same.
#[test]
fn output_that_nobody_reads_is_an_error_and_not_a_panic() {
    let directory = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("unread");
    if directory.exists() {
        std::fs::remove_dir_all(&directory).expect("it is ours");
    }
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);

    let output = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(["sim", REGISTRATION, directory.to_str().unwrap()])
        .stdout(writer)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.starts_with("cannot write output: "), "{error}");
    assert!(directory.join("manifest.json").exists());
}

#[test]
fn output_that_nobody_reads_is_an_error_and_not_a_crash() {
    for args in [
        &["validate", REGISTRATION][..],
        &["schema"],
        &["--version"],
        &["--help"],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
            .args(args)
            .stdout(writer)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.starts_with("cannot write output: "), "{error}");
    }
}

#[test]
fn a_note_that_nobody_reads_does_not_stop_the_run() {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);

    let output = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(["sim", REGISTRATION])
        .stderr(writer)
        .output()
        .unwrap();

    assert!(output.status.success());
    assert_eq!(output.stdout, run(&["sim", REGISTRATION]).stdout);
}

#[cfg(not(all(feature = "run", target_os = "linux")))]
#[test]
fn says_that_run_is_left_out() {
    let output = run(&["run", "core.yaml", "keys.yaml"]);

    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(text.contains("docs/run.md"), "{text}");
}

#[cfg(all(feature = "run", target_os = "linux"))]
mod live {
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use super::*;

    const KEY: &str = "00112233445566778899aabbccddeeff";

    fn file(name: &str, content: &str) -> PathBuf {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::write(&path, content).expect("the directory is there");
        path
    }

    fn try_to_run(configuration: &Path, keys: &Path) -> String {
        let output = run(&[
            "run",
            configuration.to_str().expect("a simple path"),
            keys.to_str().expect("a simple path"),
        ]);
        assert_eq!(output.status.code(), Some(1));
        String::from_utf8(output.stderr).expect("it is text")
    }

    #[test]
    fn warns_of_keys_that_others_can_read_and_names_an_address_that_is_not_there() {
        // An address for documentation, which no machine has.
        let configuration = "format: 1\nnetwork: {plmn: 999-70, slices: [1]}\n\
                             n2: {addresses: [192.0.2.99]}\n";
        let configuration = file("elsewhere.yaml", configuration);
        let keys = format!(
            "format: 1\nsubscribers:\n  - {{supi: imsi-999700000000001, k: {KEY}, opc: {KEY}}}\n"
        );
        let keys = file("open-keys.yaml", &keys);
        for (mode, warns) in [(0o644, true), (0o600, false)] {
            std::fs::set_permissions(&keys, PermissionsExt::from_mode(mode)).unwrap();
            let text = try_to_run(&configuration, &keys);
            assert_eq!(text.contains("chmod 600"), warns, "{text}");
            assert!(text.contains("192.0.2.99"), "{text}");
            assert!(!text.contains(KEY), "{text}");
        }
    }

    #[test]
    fn says_what_a_recording_will_show() {
        let keys = file("few-keys.yaml", "format: 1\nsubscribers: []\n");
        for (capture, what) in [
            ("{}", "but not their permanent identities or packets"),
            (
                "{real_identities: true}",
                "show who the phones are, and where",
            ),
            ("{user_packets: true}", "show what phones sent"),
            (
                "{real_identities: true, user_packets: true}",
                "show who the phones are, what they sent",
            ),
        ] {
            // An address for documentation, so nothing is recorded in the end.
            let configuration = format!(
                "format: 1\nnetwork: {{plmn: 999-70, slices: [1]}}\n\
                 n2: {{addresses: [192.0.2.99]}}\ncapture: {capture}\n"
            );
            let configuration = file("recorded.yaml", &configuration);
            let [configuration, keys] =
                [&configuration, &keys].map(|path| path.to_str().expect("a simple path"));
            for directory in [None, Some("never-made")] {
                let arguments = ["run", configuration, keys].into_iter().chain(directory);
                let output = run(&arguments.collect::<Vec<_>>());
                let text = String::from_utf8(output.stderr).expect("it is text");
                assert!(text.contains("192.0.2.99"), "{text}");
                for part in ["personal data", what] {
                    assert_eq!(text.contains(part), directory.is_some(), "{text}");
                }
            }
        }
    }

    #[test]
    fn a_mistake_in_the_keys_is_not_repeated() {
        let configuration = "format: 1\nnetwork: {plmn: 999-70, slices: [1]}\n";
        let configuration = file("small.yaml", configuration);
        let keys = format!("format: 1\nsubscribers:\n  - {{supi: {KEY}, k: {KEY}, {KEY}: 1}}\n");
        let keys = file("wrong-keys.yaml", &keys);
        let text = try_to_run(&configuration, &keys);
        assert!(text.contains("wrong-keys.yaml:3:"), "{text}");
        assert!(!text.contains(KEY), "{text}");
    }
}

/// A directory for one test, without what an earlier run left there.
fn empty_directory(name: &str) -> std::path::PathBuf {
    let directory = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if directory.exists() {
        std::fs::remove_dir_all(&directory).expect("it is ours");
    }
    std::fs::create_dir(&directory).expect("a new directory");
    directory
}

/// The first run is recorded alone from what the batch says that it ran.
#[test]
fn each_run_of_a_batch_is_the_same_as_alone() {
    let directory = empty_directory("batch");
    let place = |name: &str| directory.join(name).to_str().unwrap().to_owned();
    let batch = place("runs");

    let args = ["--jobs", "3", "--seeds", "1-3", "--record", &batch];
    let output = run(&[&["batch", PING, RUNNABLE][..], &args].concat());

    assert_eq!(output.stderr, b"");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 7, "{text}");
    let mut checksums = std::collections::BTreeSet::new();
    for (index, line) in lines[..6].iter().enumerate() {
        let (file, name) = [(PING, "one-ping"), (RUNNABLE, "one-gnb")][index / 3];
        let name = format!("{name}-seed-{}", index % 3 + 1);
        let start = format!("{name}: 1 of 1 gNBs connected");
        assert!(line.starts_with(&start), "{line}");
        let (_, checksum) = line.split_once("sha256:").expect("a checksum");
        assert!(checksums.insert(checksum.to_owned()), "{line}");

        let alone = place(&format!("alone-{index}"));
        let scenario = format!("{batch}/{name}/scenario.yaml");
        let output = run(&["sim", &scenario, &alone]);
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.ends_with(&format!("sha256:{checksum}\n")), "{text}");
        for entry in std::fs::read_dir(&alone).unwrap() {
            let file = entry.unwrap().file_name();
            if file != "host.json" {
                let in_batch = std::path::Path::new(&batch).join(&name).join(&file);
                let alone = std::path::Path::new(&alone).join(&file);
                let same = std::fs::read(in_batch).unwrap() == std::fs::read(alone).unwrap();
                assert!(same, "{}", file.display());
            }
        }
        if index % 3 == 0 {
            // The file has this seed already, so nothing in it changes.
            let original = std::fs::read(file).unwrap();
            assert_eq!(std::fs::read(scenario).unwrap(), original);
        }
    }
    assert!(
        lines[6].starts_with("6 of 6 runs succeeded, "),
        "{}",
        lines[6]
    );

    // Recording again overwrites nothing, and the run that is new is done.
    let args = ["--seeds", "3-4", "--record", &batch];
    let output = run(&[&["batch", RUNNABLE][..], &args].concat());
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.starts_with("one-gnb-seed-3: failed: cannot record in "),
        "{text}"
    );
    assert!(text.contains("\none-gnb-seed-4: 1 of 1 gNBs"), "{text}");
}

#[test]
fn a_run_that_fails_does_not_stop_the_others() {
    let directory = empty_directory("batch-failures");
    let example = std::fs::read_to_string(REGISTRATION).unwrap();
    let write = |name: &str, yaml: &str| {
        let path = directory.join(name);
        std::fs::write(&path, yaml).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let broken = write("broken.yaml", &example.replace("gnb: gnb-1", "gnb: gnb-9"));
    let open =
        "do: register\n  - {at: 1500ms, phone: phone-1, do: open_session, session_type: ipv6}";
    let wrong = write("wrong.yaml", &example.replace("do: register", open));

    let output = run(&["batch", &broken, "missing.yaml", &wrong, REGISTRATION]);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stderr, b"3 of 4 runs failed\n");
    let text = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<_> = text.lines().collect();
    for (line, expected) in lines.iter().zip([
        "broken: failed: 22:10: ",
        "missing: failed: ",
        "wrong: failed: phone-1 does not have data session 1",
        "one-registration: 1 of 1 gNBs connected, 1 of 1 phones registered",
        "1 of 4 runs succeeded, ",
    ]) {
        assert!(line.starts_with(expected), "{line}");
    }
    assert_eq!(lines.len(), 5);
}

/// As `sim` does, because nobody can say what should happen then.
#[test]
fn a_run_with_faults_only_has_to_end() {
    let example = std::fs::read_to_string(REGISTRATION).unwrap();
    let faults = "faults: {silence: {at: 0s, do: drop, interface: radio}}\n\ncapture:";
    let path = empty_directory("batch-faults").join("silent.yaml");
    std::fs::write(&path, example.replace("\ncapture:", faults)).unwrap();

    let output = run(&["batch", path.to_str().unwrap()]);

    let text = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{text}");
    let end =
        "without faults this would be wrong: phone-1 is not registered\n1 of 1 runs succeeded";
    assert!(text.contains(end), "{text}");
}

#[test]
fn a_batch_needs_a_name_for_each_run() {
    for args in [&["batch"][..], &["batch", "--seeds", "x", PING]] {
        assert_eq!(run(args).status.code(), Some(2), "{args:?}");
    }
    let output = run(&["batch", PING, PING]);
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(text.contains("would both be called one-ping"), "{text}");
}
