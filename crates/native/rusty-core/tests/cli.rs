//! Tests of the `rusty-core` binary.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::io::{BufRead as _, Write as _};
use std::process::{Command, Output, Stdio};

use rusty_core_node::Time;
use rusty_core_playback::{Playback, Until};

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

const THOUSAND_PHONES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../scenarios/first-dataset.yaml"
);

const PING: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../scenarios/one-ping.yaml"
);

fn run(args: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(args)
        .output()
        .expect("the binary should start");
    if args.first() == Some(&"sim") {
        assert_tells_in_words(&String::from_utf8_lossy(&output.stdout));
    }
    output
}

/// No line about an event is the debug text of a type, which starts with its name, and none has the
/// debug text of a type with fields in it, such as `Nas(Deregister)`.
fn assert_tells_in_words(printed: &str) {
    for line in printed.lines() {
        let mut words = line.split_whitespace();
        if words.next().is_none_or(|time| time.parse::<f64>().is_err()) {
            // It is not about an event.
            continue;
        }
        let first = words.nth(1).unwrap_or_default();
        assert!(!first.starts_with(char::is_uppercase), "{line}");
        for sign in ["{", "Some(", "<redacted>"] {
            assert!(!line.contains(sign), "{line}");
        }
        let mut before = line.split('(').rev().skip(1);
        assert!(
            !before.any(|text| text.ends_with(char::is_alphanumeric)),
            "{line}"
        );
    }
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
        &["serve", "a", "b"],
        &["play"],
        &["restore", "a", "b", "c"],
        &["fly"],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let usage = String::from_utf8(output.stderr).unwrap();
        if let Some(command) = args.first().filter(|it| **it != "fly") {
            // Nobody has to look for the command among all others.
            let start = format!("Usage: rusty-core {command} ");
            assert!(usage.contains(&start), "{usage}");
            let end = format!("\nSee `rusty-core {command} --help`.\n");
            assert!(usage.ends_with(&end), "{usage}");
            continue;
        }
        let usage = if args.is_empty() {
            &*usage
        } else {
            let (problem, usage) = usage.split_once('\n').unwrap();
            assert!(problem.starts_with("there is no command `fly`, only sim, "));
            usage
        };
        assert!(usage.starts_with("Usage:\n"), "{usage}");
        let mut commands = usage.lines().skip(1);
        assert!(commands.all(|line| line.starts_with("  ")), "{usage}");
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
fn lists_and_prints_presets() {
    let text = |args: &[&str]| {
        let output = run(args);
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let list = text(&["presets"]);
    assert_eq!(list.lines().count(), 16, "{list}");
    for line in list.lines() {
        let (name, about) = line.split_once(' ').unwrap();
        let profile = text(&["presets", name]);
        let title = format!("# {name}: {}.\n", about.trim());
        assert!(profile.starts_with(&title), "{profile}");
        assert!(
            profile.contains(&format!("\nbased_on: {name}\n")),
            "{profile}"
        );
    }

    let output = run(&["presets", "simple_phone"]);
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("write simple_phone/1"), "{error}");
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

    assert_eq!(output.status.code(), Some(2));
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
0.000000000  smf       sends AssociationSetupRequest (30 octets) to upf
0.000000000  gnb-1     connected to AMF amf
0.000000000  upf       works for smf
0.000000000  upf       sends AssociationSetupResponse (38 octets) to smf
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

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stdout, b"");
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(
        text.contains(":16:9: this gNB and something else are both called phone-1"),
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
        "1.000000000  amf       registered phone 1 as 5g-guti-",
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
3.000000000  timeline  step ping begins for 1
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
    let refused = "who: honest, do: open_session, dnn: elsewhere";
    let broken = short.replacen("who: honest, do: open_session", refused, 1);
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
    let faults = "timeline:
  leave: {at: 4200ms, who: phone-1, do: deregister}
  copy: {at: 1s, do: duplicate, by: 20ms, who: {interface: n4, from: smf}, count: 1}
  crash: {at: 3500ms, do: restart, who: smf}
  cut: {at: 4500ms, do: disconnect, who: gnb-1}
  held: {at: 4s, do: delay, by: 5s, who: {interface: n2}}
  late: {at: 2s, do: delay, by: 10ms, who: {interface: n4, from: upf}, count: 1}
  lost: {at: 3s, do: drop, who: {interface: n6, to: internet}}
  noise: {at: 4s, do: change, who: {interface: n3}}";
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("faults.yaml");
    std::fs::write(&path, example.replace("timeline:", faults)).unwrap();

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
    let session = "  connect:\n    at: 2s\n    who: phone-1\n    do: open_session\n";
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
    assert!(
        text.ends_with("1 of 1 phones registered, 2 pings not sent\n"),
        "{text}"
    );
}

/// The core calls a sleeping phone, and the UPF keeps the packet meanwhile. Later the core restarts,
/// and the phone asks for nothing after five requests without an answer.
#[test]
fn a_sleeping_phone_is_shown_in_words() {
    let example = std::fs::read_to_string(PING).unwrap();
    let (network, _) = example.split_once("\ncapture:").unwrap();
    let gnb = "    tracking_area: \"000001\"\n";
    assert!(network.contains(gnb), "{network}");
    let network = network.replace(gnb, &format!("{gnb}    inactivity_timer: 10s\n"));
    let steps = "
timeline:
  join: {at: 1s, who: phone-1, do: register}
  connect: {at: 2s, who: phone-1, do: open_session}
  ping: {at: 3s, who: phone-1, do: ping}
  late: {at: 3s, for: 1ms, do: delay, by: 27s, who: {interface: n6, from: internet}}
  silence: {at: 50s, do: drop, who: {interface: n2, from: gnb-1}}
  ping-again: {at: 60s, who: phone-1, do: ping}
  second: {at: 140s, who: phone-1, do: open_session, session: 2}

capture: {interfaces: []}
stop: {at: 150s}
";
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("sleeping.yaml");
    std::fs::write(&path, format!("{network}{steps}")).unwrap();

    let output = run(&["sim", path.to_str().unwrap()]);

    let text = String::from_utf8(output.stdout).unwrap();
    for line in [
        "amf       calls a phone that is not connected\n",
        "upf       keeps 1 packet (84 octets) for session ",
        "phone-1   could not open data session 2: the phone asks for nothing for a minute, \
         because the network did not answer\n",
    ] {
        assert!(text.contains(line), "{line} is not in {text}");
    }
}

/// Changed octets make messages of N3 and N4 that cannot be read.
#[test]
fn what_cannot_be_read_is_shown_in_words() {
    let example = std::fs::read_to_string(PING).unwrap();
    let (network, _) = example.split_once("\ncapture:").unwrap();
    for (interface, line) in [
        ("n4", "got a message it cannot read: invalid PFCP message: "),
        (
            "n3",
            "got a tunnel packet it cannot read: invalid GTP-U packet: ",
        ),
    ] {
        let steps = format!(
            "
timeline:
  join: {{at: 1s, who: phone-1, do: register}}
  connect: {{at: 2s, who: phone-1, do: open_session}}
  ping: {{at: 3s, who: phone-1, do: ping, every: 1s, times: 30}}
  change: {{at: 2s, who: {{interface: {interface}}}, do: change}}

capture: {{interfaces: []}}
stop: {{at: 60s}}
"
        );
        let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
        let path = path.join(format!("changed-{interface}.yaml"));
        std::fs::write(&path, format!("{network}{steps}")).unwrap();

        let output = run(&["sim", path.to_str().unwrap()]);

        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains(line), "{line} is not in {text}");
    }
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
                "timeline  sends command to remove a phone from the network (ServicesNotAllowed) \
                 to amf\n",
                "amf       removed a phone from the network: ServicesNotAllowed\n",
                "phone-1   is not registered any more: the network made it leave \
                 (ServicesNotAllowed)\n",
            ],
        ),
    ] {
        let leave = format!("timeline:\n  leave: {{at: 4500ms, who: phone-1, do: {step}}}");
        let path = directory.join(format!("{step}.yaml"));
        std::fs::write(&path, example.replace("timeline:", &leave)).unwrap();

        let output = run(&["sim", path.to_str().unwrap()]);

        assert!(output.status.success(), "{step}");
        let text = String::from_utf8(output.stdout).unwrap();
        for line in lines.into_iter().chain([
            "udm       recorded that no AMF serves a phone any more\n",
            "smf       ended session 1 of a phone\n",
            "phone-1   has no data session 1 any more: ",
            "gnb-1     released phone-1: the AMF wanted it (NAS cause Deregister)\n",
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
    let release = "timeline:\n  end: {at: 4500ms, who: phone-1, do: network_close_session}";
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("network-close.yaml");
    std::fs::write(&path, example.replace("timeline:", release)).unwrap();

    let output = run(&["sim", path.to_str().unwrap()]);

    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    for line in [
        "timeline  sends command to end session 1 of a phone (RegularDeactivation) to smf\n",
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
        (
            "wrong_key\n    authentication: eap_aka_prime",
            [
                "phone-1   does not accept the challenge of the network: its home network did not \
                 make it, or not for this network\n",
                "ausf      denied authentication 0\n",
                "phone-1   could not register: the network rejected the authentication\n",
            ],
        ),
    ] {
        let words: Vec<_> = subscription.split_whitespace().collect();
        let file = format!("{}.yaml", words.join("-").replace(':', ""));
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
    for name in ["scenario.yaml", "events.parquet", "n2.pcapng", "keys.json"] {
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
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stdout, b"");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.ends_with(": there is something already, so choose another name\n"),
        "{error}"
    );
    let names = std::fs::read_dir(parent.join("runs")).unwrap();
    assert_eq!(names.count(), 1, "nothing is left next to it");
    assert_eq!(read("manifest.json"), manifest.as_bytes());
}

/// The exit code says it all the same.
#[test]
fn errors_that_nobody_reads_change_no_exit_code() {
    for (args, code) in [
        (&["sim", RUNNABLE][..], 0),
        (&["sim", "missing.yaml"], 1),
        (&["validate"], 2),
        (&["call", "--fast"], 2),
        (&["batch", "--fast"], 2),
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let status = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
            .args(args)
            .stdout(Stdio::null())
            .stderr(writer)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(code), "{args:?}");
    }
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

#[cfg(not(target_os = "linux"))]
#[test]
fn says_that_run_needs_linux() {
    let output = run(&["run", "core.yaml", "keys.yaml"]);

    assert_eq!(output.status.code(), Some(2));
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(text.contains("docs/run.md"), "{text}");
}

#[cfg(target_os = "linux")]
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

    fn try_to_run(configuration: &Path, keys: &Path, code: i32) -> String {
        let output = run(&[
            "run",
            configuration.to_str().expect("a simple path"),
            keys.to_str().expect("a simple path"),
        ]);
        assert_eq!(output.status.code(), Some(code));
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
            let text = try_to_run(&configuration, &keys, 1);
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
        let text = try_to_run(&configuration, &keys, 2);
        assert!(text.contains("wrong-keys.yaml:3:"), "{text}");
        assert!(!text.contains(KEY), "{text}");
    }
}

/// The first run is recorded alone from what the batch says that it ran.
#[test]
fn each_run_of_a_batch_is_the_same_as_alone() {
    let place = directory("batch");
    let batch = place("runs");

    let args = ["--jobs", "3", "--seeds", "1-3", "--record", &batch];
    let output = run(&[&["batch", PING, RUNNABLE][..], &args].concat());

    assert_eq!(output.stderr, b"");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 7, "{text}");
    let mut checksums = rusty_core_types::collections::BTreeSet::new();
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

    // Nothing is left of the places where they were made.
    assert!(!std::path::Path::new(&batch).join(".unfinished").exists());
}

/// Each file of the datasets in a directory and of their records, without `host.json`, which
/// always differs.
fn recorded(batch: &str) -> rusty_core_types::collections::BTreeMap<String, Vec<u8>> {
    let mut files = rusty_core_types::collections::BTreeMap::new();
    for entry in std::fs::read_dir(batch).unwrap() {
        let path = entry.unwrap().path();
        let paths = if path.is_dir() {
            let entries = std::fs::read_dir(&path).unwrap();
            entries.map(|entry| entry.unwrap().path()).collect()
        } else {
            vec![path]
        };
        for path in paths.iter().filter(|path| !path.ends_with("host.json")) {
            let name = path.strip_prefix(batch).unwrap().to_str().unwrap();
            files.insert(name.to_owned(), std::fs::read(path).unwrap());
        }
    }
    files
}

/// So a program that starts it knows which seed it gets, and needs no file for each.
#[test]
fn a_seed_on_the_command_line_is_that_of_batch() {
    let place = directory("sim-seed");
    let (whole, runs) = (place("whole"), place("runs"));
    let batch = ["batch", PING, "--seeds", "7", "--record", &whole];
    assert!(run(&batch).status.success());
    let one = format!("{runs}/one-ping-seed-7");
    let output = run(&["sim", "--seed", "7", PING, &one]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("\nseed 7\n"), "{text}");

    let mut expected = recorded(&whole);
    expected.retain(|name, _| name.contains('/'));
    assert!(recorded(&runs) == expected, "the files differ");
    // What it recorded gives the same again, without the option.
    std::fs::rename(&runs, place("first")).unwrap();
    let recorded_one = place("first/one-ping-seed-7/scenario.yaml");
    assert!(run(&["sim", &recorded_one, &one]).status.success());
    assert!(recorded(&runs) == expected, "the files differ");

    for (args, expected) in [
        (&["--seed", "x", PING][..], "--seed x: expected a number"),
        (&["--seed", "-1", PING], "--seed -1: expected a number"),
        (&[PING, "--seed"], "--seed needs a value"),
        (&["--seed", "1", "--seed", "1", PING], "there twice"),
        (&["--seed", "1"], "sim needs a scenario"),
        (&["--sed", "1", PING], "sim has no option --sed"),
        (&[PING, "a", "b"], "one scenario and one directory"),
    ] {
        let output = run(&[&["sim"], args].concat());
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(expected), "{error}");
    }
}

/// Whoever finds a recording can rely on it, and a program can start a run again that was killed.
#[test]
fn a_recording_has_its_name_only_once_it_is_complete() {
    let place = directory("sim-killed");
    let runs = place("runs");
    let names = || {
        let names = std::fs::read_dir(&runs).into_iter().flatten();
        let names = names.map(|name| name.unwrap().file_name().into_string().unwrap());
        rusty_core_types::collections::BTreeSet::from_iter(names)
    };
    // Long enough to look at it.
    let example = std::fs::read_to_string(THOUSAND_PHONES).unwrap();
    let long = place("long.yaml");
    let changed = example.replace("stop:\n  at: 60s", "stop:\n  at: 100h");
    assert_ne!(changed, example);
    std::fs::write(&long, changed).unwrap();
    let one = format!("{runs}/7.b");
    let mut child = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(["sim", &long, &one])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let unfinished = std::path::Path::new(&runs).join(".7.b.unfinished");
    while !unfinished.join("events.parquet").exists() {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    let second = run(&["sim", PING, &one]);
    let while_it_runs = names();
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(second.status.code(), Some(1));
    let error = String::from_utf8(second.stderr).unwrap();
    assert!(error.contains("another run is being recorded"), "{error}");
    let expected = [".7.b.lock", ".7.b.unfinished"].map(str::to_owned);
    assert_eq!(while_it_runs, expected.into());

    assert!(run(&["sim", PING, &one]).status.success());
    assert_eq!(names(), ["7.b".to_owned()].into());
}

/// Only what a run left there goes away, and never what is of somebody else.
#[test]
fn a_recording_leaves_the_files_of_others_alone() {
    let place = directory("sim-others");
    let write = |name: &str, text: &str| std::fs::write(place(name), text).unwrap();
    std::fs::create_dir(place(".a.unfinished")).unwrap();
    write(".a.unfinished/mine", "a");
    write(".b.unfinished", "b");
    write(".c.lock", "c");
    std::fs::create_dir(place(".d.lock")).unwrap();
    for (name, in_the_way) in [
        ("a", ".a.unfinished"),
        ("b", ".b.unfinished"),
        ("c", ".c.lock"),
        ("d", "Is a directory"),
    ] {
        // A second try is no different.
        for _ in 0..2 {
            let output = run(&["sim", PING, &place(name)]);
            assert_eq!(output.status.code(), Some(2), "{name}");
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(cfg!(not(unix)) || error.contains(in_the_way), "{error}");
        }
    }
    // As long as a name can be, and one more.
    for (length, code) in [(200, 0), (201, 0), (255, 0), (256, 2)] {
        let output = run(&["sim", PING, &place(&"e".repeat(length))]);
        assert!(
            cfg!(not(target_os = "linux")) || output.status.code() == Some(code),
            "{length}"
        );
    }

    let names = std::fs::read_dir(place("")).unwrap();
    let mut names: Vec<_> = names.map(|name| name.unwrap().file_name()).collect();
    names.retain(|name| name.len() < 200);
    names.sort();
    assert_eq!(
        names,
        [".a.unfinished", ".b.unfinished", ".c.lock", ".d.lock"]
    );
    assert_eq!(std::fs::read(place(".a.unfinished/mine")).unwrap(), b"a");
    assert_eq!(std::fs::read(place(".c.lock")).unwrap(), b"c");
}

/// Together with the test above and those of wrong commands, each code that a program can see.
#[test]
fn the_exit_code_says_whether_trying_again_can_help() {
    let place = directory("exit-codes");
    let example = std::fs::read_to_string(REGISTRATION).unwrap();
    let write = |name: &str, from: &str, to: &str| {
        let path = place(name);
        std::fs::write(&path, example.replace(from, to)).unwrap();
        path
    };
    let broken = write("broken.yaml", "gnb: gnb-1", "gnb: gnb-9");
    let open = "do: register\n  \
                open: {at: 1500ms, who: phone-1, do: open_session, session_type: ipv6}";
    let wrong = write("wrong.yaml", "do: register", open);
    let file = write("file", "", "");
    let below_a_file = format!("{file}/run");
    let made = place("made");
    let binary = place("binary.yaml");
    std::fs::write(&binary, [0xff, 0xfe]).unwrap();

    for (args, code) in [
        (&["sim", &broken][..], 2),
        (&["sim", &wrong], 3),
        (&["sim", &wrong, &made], 3),
        (&["sim", "missing.yaml"], 1),
        (&["sim", REGISTRATION, &below_a_file], 2),
        (&["sim", &binary], 2),
        (&["batch", &binary], 3),
        (&["restore", &binary], 2),
        (&["serve", &broken], 2),
        (&["serve", "missing.yaml"], 1),
        #[cfg(target_os = "linux")]
        (&["run", &broken, &broken], 2),
        (&["sim", PING, &format!("{made}-too/.")], 0),
        (&["batch", &broken, REGISTRATION], 3),
        (&["batch", &wrong], 3),
        (&["batch", &wrong, "missing.yaml"], 1),
        (&["batch", REGISTRATION, "--record", &below_a_file], 2),
    ] {
        assert_eq!(run(args).status.code(), Some(code), "{args:?}");
    }
    let manifest = std::path::Path::new(&made).join("manifest.json");
    assert!(manifest.exists(), "a run that failed is recorded too");
    // Nothing is left where a run could not be recorded.
    assert!(!std::path::Path::new(&place(".file.lock")).exists());
}

/// docs/clusters.md says what a program can rely on that starts many runs by itself.
#[test]
fn runs_that_another_program_starts_at_once_share_nothing() {
    let place = directory("side-by-side");
    let batch = [
        "batch",
        PING,
        "--seeds",
        "1-12",
        "--record",
        &place("whole"),
    ];
    assert!(run(&batch).status.success());

    let example = std::fs::read_to_string(PING).unwrap();
    let runs: Vec<_> = (1..=12)
        .map(|seed| {
            let scenario = place(&format!("{seed}.yaml"));
            std::fs::write(
                &scenario,
                example.replace("seed: 1\n", &format!("seed: {seed}\n")),
            )
            .unwrap();
            // Nobody has made the directory above it yet.
            let dataset = place(&format!("runs/one-ping-seed-{seed}"));
            Command::new(env!("CARGO_BIN_EXE_rusty-core"))
                .args(["sim", &scenario, &dataset])
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for run in runs {
        let output = run.wait_with_output().unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success() && error.is_empty(), "{error}");
    }

    let mut expected = recorded(&place("whole"));
    expected.retain(|name, _| name.contains('/')); // Only `batch` has files next to the datasets.
    assert!(recorded(&place("runs")) == expected, "the files differ");
}

#[test]
fn the_parts_of_a_batch_are_the_batch() {
    let place = directory("batch-parts");
    let (whole, parts) = (place("whole"), place("parts"));
    let batch = |directory: &str, others: &[&str]| {
        // Each part gets the files in another order, as `*.yaml` can give them.
        let mut files = [RUNNABLE, PING];
        if others.last().is_some_and(|part| part.starts_with('1')) {
            files.reverse();
        }
        let args = ["batch", "--seeds", "1-4", "--record", directory];
        let output = run(&[&args[..], &files, others].concat());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{text}");
        text
    };
    batch(&whole, &[]);

    // Two processes do the same part at the same time, as can happen on a cluster.
    let first = std::thread::scope(|scope| {
        let twice = [(); 2].map(|()| scope.spawn(|| batch(&parts, &["--part", "0/3"])));
        twice.map(|thread| thread.join().unwrap())
    });
    for text in &first {
        assert!(text.contains("\npart 0/3: 3 of 3 runs succeeded"), "{text}");
    }
    let second = batch(&parts, &["--part", "1/3"]);
    let names: Vec<_> = second.lines().map(|line| line.split(':').next()).collect();
    let expected = [
        "one-gnb-seed-2",
        "one-ping-seed-1",
        "one-ping-seed-4",
        "part 1/3",
    ];
    assert_eq!(names, expected.map(Some));
    batch(&parts, &["--part", "2/3"]);

    let expected = recorded(&whole);
    assert_eq!(
        expected
            .keys()
            .filter(|name| !name.contains('/') && !name.starts_with('.'))
            .count(),
        8
    );
    assert!(recorded(&parts) == expected, "the files differ");

    // One without runs is no mistake.
    let text = batch(&parts, &["--part", "8/9"]);
    assert!(text.starts_with("part 8/9: 0 of 0 runs"), "{text}");
}

#[test]
fn a_batch_goes_on_where_it_was() {
    let place = directory("batch-again");
    let runs = place("runs");
    let batch = |seeds| {
        let output = run(&["batch", PING, "--seeds", seeds, "--record", &runs]);
        let text = String::from_utf8(output.stdout).unwrap();
        (output.status.success(), text)
    };
    let (_, first) = batch("1-3");
    let file = |name: &str| std::path::Path::new(&runs).join(name);
    let before = recorded(&runs);

    // The first was sent away. The second was killed right before it wrote down that it is done.
    std::fs::remove_dir_all(file("one-ping-seed-1")).unwrap();
    std::fs::remove_file(file("one-ping-seed-2.json")).unwrap();
    let host = std::fs::read(file("one-ping-seed-2/host.json")).unwrap();
    let (succeeded, text) = batch("1-4");
    assert!(succeeded, "{text}");
    let lines: Vec<_> = text.lines().zip(first.lines()).collect();
    assert_eq!(lines[0].0, format!("{}, finished before", lines[0].1));
    assert_eq!(lines[1].0, lines[1].1);
    assert_eq!(lines[2].0, format!("{}, finished before", lines[2].1));
    assert!(text.contains("\n4 of 4 runs succeeded, 2 finished before, "));
    assert!(!file("one-ping-seed-1").exists());
    let after = recorded(&runs);
    for (name, content) in &before {
        assert!(name.starts_with("one-ping-seed-1/") || after[name] == *content);
    }
    let kept = std::fs::read(file("one-ping-seed-2/host.json")).unwrap();
    assert_eq!(kept, host, "the dataset that was there stays");

    // What is not the same run is never overwritten, and never taken for it.
    std::fs::create_dir(file("one-ping-seed-5")).unwrap();
    std::fs::write(file("one-ping-seed-5/mine"), "").unwrap();
    std::fs::write(file("one-ping-seed-6.json"), "mine").unwrap();
    let edit = |name: &str, key: &str| {
        let text = std::fs::read_to_string(file("one-ping-seed-4.json")).unwrap();
        let mut record: serde_json::Value = serde_json::from_str(&text).unwrap();
        record[key] = "other".into();
        std::fs::write(file(name), record.to_string()).unwrap();
    };
    edit("one-ping-seed-7.json", "scenario");
    edit("one-ping-seed-8.json", "version");
    let (succeeded, text) = batch("4-9");
    assert!(!succeeded);
    for (line, expected) in text.lines().zip([
        ", finished before",
        "one-ping-seed-5 holds something else, so record in another directory",
        "one-ping-seed-6.json does not say how a run ended: expected value at line 1 column 1",
        "is of a run of another scenario, so record in another directory",
        "is of a run of version other, so record in another directory",
        "",
        "",
    ]) {
        assert!(line.ends_with(expected), "{line}");
    }
    assert!(
        text.contains("\n2 of 6 runs succeeded, 1 finished before"),
        "{text}"
    );
    assert!(!file("one-ping-seed-7").exists());
}

/// The hash of a scenario leaves out the seed.
#[test]
fn another_seed_in_the_file_is_another_run() {
    let place = directory("batch-seed");
    let (file, runs) = (place("a.yaml"), place("runs"));
    let example = std::fs::read_to_string(PING).unwrap();
    assert!(example.contains("\nseed: 1\n"), "{example}");
    for (seed, code) in [("1", 0), ("2", 3)] {
        let yaml = example.replace("\nseed: 1\n", &format!("\nseed: {seed}\n"));
        std::fs::write(&file, yaml).unwrap();
        let output = run(&["batch", &file, "--record", &runs]);
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(code), "{text}");
        assert_eq!(text.contains("is of a run of seed 1"), code == 3, "{text}");
    }
}

/// Tests of the program that gets each dataset of a batch.
#[cfg(unix)]
mod then {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    /// A place with a program that takes datasets, and a way to run a batch there.
    struct Batch {
        directory: String,
        program: String,
        runs: String,
    }

    impl Batch {
        fn new(name: &str, script: &str) -> Self {
            let place = directory(name);
            let batch = Self {
                directory: place(""),
                program: place("take it"),
                runs: place("runs"),
            };
            batch.replace_program(script);
            batch
        }

        fn replace_program(&self, script: &str) {
            // A new file, because a program that runs cannot be written.
            let new = format!("{}.new", self.program);
            std::fs::write(&new, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&new, PermissionsExt::from_mode(0o755)).unwrap();
            std::fs::rename(new, &self.program).unwrap();
        }

        /// Whether it succeeded, and what it printed.
        fn run(&self, others: &[&str]) -> (bool, String, String) {
            let args = ["batch", "--record", &self.runs, "--then", &self.program];
            let output = run(&[&args[..], others].concat());
            let text = |octets| String::from_utf8(octets).unwrap();
            let (out, err) = (text(output.stdout), text(output.stderr));
            (output.status.success(), out, err)
        }

        fn has(&self, name: &str) -> bool {
            Path::new(&self.directory).join(name).exists()
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(Path::new(&self.directory).join(name)).unwrap()
        }
    }

    #[test]
    fn it_gets_each_dataset_once_and_then_the_copy_is_deleted() {
        // The names of files are only text, and what it prints is apart from the lines of the runs.
        let batch = Batch::new(
            "then-delete",
            "cp -R \"$1\" \"$(dirname \"$0\")/sent\"; echo called; echo \"$1\" >>\"$0.log\"",
        );
        std::fs::create_dir(Path::new(&batch.directory).join("sent")).unwrap();
        let odd = Path::new(&batch.directory).join("a $(touch hit); b.yaml");
        std::fs::copy(PING, &odd).unwrap();
        let odd = odd.to_str().unwrap();
        for (jobs, before) in [("4", ""), ("1", ", finished before")] {
            let args = [
                odd,
                RUNNABLE,
                "--seeds",
                "1-2",
                "--jobs",
                jobs,
                "--then-delete",
            ];
            let (succeeded, out, err) = batch.run(&args);
            assert!(succeeded, "{out}{err}");
            assert!(!out.contains("called"), "{out}");
            assert_eq!(err.contains("called"), before.is_empty());
            assert!(out.lines().take(4).all(|line| line.ends_with(before)));
        }
        assert_eq!(batch.read("take it.log").lines().count(), 4);
        for name in ["a $(touch hit); b-seed-1", "one-gnb-seed-2"] {
            assert!(!batch.has(&format!("runs/{name}")));
            assert!(
                batch
                    .read(&format!("runs/{name}.json"))
                    .contains("take it\"],\"deleted\":true}")
            );
            assert!(batch.has(&format!("sent/{name}/manifest.json")));
        }
        assert!(!batch.has("hit") && !Path::new("hit").exists());
    }

    #[test]
    fn what_it_does_not_take_stays_and_is_offered_again() {
        let batch = Batch::new(
            "then-fails",
            "echo x >>\"$0.log\"; echo mine >\"$1/added\"; case $1 in *-2) exit 3; esac",
        );
        let args = [PING, "--seeds", "1-3", "--then-delete"];

        let (succeeded, out, err) = batch.run(&args);

        assert!(!succeeded);
        let failed = format!(
            "one-ping-seed-2: failed: {} failed with exit status: 3",
            batch.program
        );
        assert!(out.contains(&failed), "{out}");
        assert!(out.contains("\n2 of 3 runs succeeded"), "{out}");
        assert!(err.starts_with("1 of 3 runs failed\n"), "{err}");
        assert!(
            err.ends_with("did not take these datasets: one-ping-seed-2\n"),
            "{err}"
        );
        let there = [1, 2, 3].map(|seed| batch.has(&format!("runs/one-ping-seed-{seed}")));
        assert_eq!(there, [false, true, false]);

        // Only the program runs again. Without --then-delete, the copy stays.
        batch.replace_program("echo x >>\"$0.log\"");
        let (succeeded, out, err) = batch.run(&args[..3]);
        assert!(succeeded, "{out}{err}");
        assert!(
            out.contains("3 of 3 runs succeeded, 3 finished before"),
            "{out}"
        );
        assert_eq!(batch.read("take it.log").lines().count(), 4);
        assert!(batch.has("runs/one-ping-seed-2"));
        // It can still be deleted later, without another call.
        assert!(batch.run(&args).0);
        assert_eq!(batch.read("take it.log").lines().count(), 4);
        assert!(!batch.has("runs/one-ping-seed-2"));
    }

    #[test]
    fn another_program_gets_the_dataset_too_before_it_is_deleted() {
        let batch = Batch::new("then-another", "echo x >>\"$0.log\"");
        let record = ["batch", PING, "--record", &batch.runs, "--then"];
        let trial = [&record[..], &["true"]].concat();
        assert!(run(&trial).status.success());

        assert!(batch.run(&[PING, "--then-delete"]).0);

        assert_eq!(batch.read("take it.log").lines().count(), 1);
        assert!(!batch.has("runs/one-ping"));
        assert!(run(&trial).status.success());
        assert!(!batch.has("runs/one-ping"));
    }

    #[test]
    fn what_is_left_of_a_deleted_dataset_is_given_to_nobody() {
        let batch = Batch::new(
            "then-left",
            "echo x >>\"$0.log\"; mkdir \"$1/a\"; echo >\"$1/a/b\"; chmod 555 \"$1/a\"",
        );
        let closed = Path::new(&batch.directory).join("closed");
        std::fs::create_dir(&closed).unwrap();
        std::fs::set_permissions(&closed, PermissionsExt::from_mode(0o555)).unwrap();
        if std::fs::write(closed.join("a"), "").is_ok() {
            return; // Nothing is in the way of root.
        }
        let (succeeded, out, err) = batch.run(&[PING, "--then-delete"]);
        assert!(!succeeded);
        assert!(out.contains("one-ping: failed: cannot delete "), "{out}");
        let expected = "or they could not be deleted: one-ping\n";
        assert!(err.ends_with(expected), "{err}");

        // Another program would get only a part of it.
        let output = run(&["batch", PING, "--record", &batch.runs, "--then", "false"]);
        assert!(output.status.success());
        let kept = Path::new(&batch.runs).join("one-ping/a");
        std::fs::set_permissions(kept, PermissionsExt::from_mode(0o755)).unwrap();
        assert!(batch.run(&[PING, "--then-delete"]).0);
        assert_eq!(batch.read("take it.log").lines().count(), 1);
        assert!(!batch.has("runs/one-ping"));
    }

    #[test]
    fn it_also_gets_a_dataset_whose_run_failed_and_those_of_before() {
        let batch = Batch::new("then-before", "echo x >>\"$0.log\"");
        let example = std::fs::read_to_string(REGISTRATION).unwrap();
        let open = "do: register\n  open: {at: 1500ms, who: phone-1, do: open_session, session_type: ipv6}";
        let wrong = Path::new(&batch.directory).join("wrong.yaml");
        std::fs::write(&wrong, example.replace("do: register", open)).unwrap();
        let wrong = wrong.to_str().unwrap();
        assert!(
            run(&["batch", PING, "--record", &batch.runs])
                .status
                .success()
        );

        let (succeeded, _, err) = batch.run(&[PING, wrong]);

        assert!(!succeeded);
        assert_eq!(err, "1 of 2 runs failed\n");
        assert_eq!(batch.read("take it.log").lines().count(), 2);
    }

    #[test]
    fn two_processes_do_not_hand_over_the_same_dataset() {
        let batch = Batch::new("then-twice", "echo x >>\"$0.log\"; sleep 0.2");
        let args = [PING, "--seeds", "1-2", "--then-delete"];
        std::thread::scope(|scope| {
            for thread in [(); 3].map(|()| scope.spawn(|| batch.run(&args))) {
                let (succeeded, out, err) = thread.join().unwrap();
                assert!(succeeded, "{out}{err}");
            }
        });
        assert_eq!(batch.read("take it.log").lines().count(), 2);
        assert!(!batch.has("runs/one-ping-seed-1"));
    }

    #[test]
    fn a_program_that_cannot_run_ends_the_batch_before_it_starts() {
        let batch = Batch::new("then-missing", "");
        let set_mode = |mode| {
            std::fs::set_permissions(&batch.program, PermissionsExt::from_mode(mode)).unwrap();
        };
        set_mode(0o644);
        let (succeeded, out, err) = batch.run(&[PING]);
        assert!(!succeeded && out.is_empty());
        assert!(err.contains("no such program that you may run"), "{err}");
        assert!(!batch.has("runs"));
        for (name, expected) in [
            ("no-such-program", "in PATH"),
            ("./nowhere", "no such program"),
        ] {
            let output = run(&["batch", PING, "--record", &batch.runs, "--then", name]);
            let err = String::from_utf8(output.stderr).unwrap();
            assert!(err.contains(expected), "{err}");
        }
        let output = run(&["batch", PING, "--record", &batch.runs, "--then", "true"]);
        assert!(output.status.success());
    }
}

/// A run that did not end as it should is not better when it is made again.
#[test]
fn a_batch_remembers_what_failed() {
    let place = directory("batch-remembers");
    let example = std::fs::read_to_string(REGISTRATION).unwrap();
    let open = "do: register\n  \
                open: {at: 1500ms, who: phone-1, do: open_session, session_type: ipv6}";
    let wrong = place("wrong.yaml");
    std::fs::write(&wrong, example.replace("do: register", open)).unwrap();
    for end in ["", ", finished before"] {
        let output = run(&["batch", &wrong, "--record", &place("runs")]);
        assert_eq!(output.status.code(), Some(3));
        let text = String::from_utf8(output.stdout).unwrap();
        let line = text.lines().next().unwrap();
        assert!(line.starts_with("wrong: failed: phone-1"), "{line}");
        assert_eq!(line.ends_with(", finished before"), !end.is_empty());
    }
}

#[test]
fn what_a_killed_batch_left_is_deleted_but_not_what_a_running_one_makes() {
    let runs = directory("batch-killed")("runs");
    let unfinished = std::path::Path::new(&runs).join(".unfinished");
    let mut long = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(["batch", THOUSAND_PHONES, "--seeds", "1-1000", "--record"])
        .arg(&runs)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let count = || std::fs::read_dir(&unfinished).map_or(0, Iterator::count);
    // Its lock, and its directory once it is locked.
    while count() < 2 {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let short = |seed| run(&["batch", PING, "--seeds", seed, "--record", &runs]);

    let output = short("1");
    let while_it_runs = count();
    long.kill().unwrap();
    long.wait().unwrap();
    assert!(output.status.success());
    assert_eq!(while_it_runs, 2);

    assert!(short("2").status.success());
    assert!(!unfinished.exists());
}

#[test]
fn a_run_that_fails_does_not_stop_the_others() {
    let place = directory("batch-failures");
    let example = std::fs::read_to_string(REGISTRATION).unwrap();
    let write = |name: &str, yaml: &str| {
        let path = place(name);
        std::fs::write(&path, yaml).unwrap();
        path
    };
    let broken = write("broken.yaml", &example.replace("gnb: gnb-1", "gnb: gnb-9"));
    let open = "do: register\n  \
                open: {at: 1500ms, who: phone-1, do: open_session, session_type: ipv6}";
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

#[test]
fn says_which_datasets_are_invalid() {
    let place = directory("invalid");
    let example = std::fs::read_to_string(REGISTRATION).unwrap();
    // Its one message is never skipped, so this strikes nothing.
    let idle = "  idle: {at: 0s, who: {interface: n2}, do: drop, skip: 1000}";
    let path = place("idle.yaml");
    let changed = example.replace("\ncapture:", &format!("{idle}\n\ncapture:"));
    std::fs::write(&path, changed).unwrap();

    let output = run(&["sim", &path, &place("alone")]);

    // The run itself did not fail.
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("\ninvalid dataset: faults: fault `idle` struck nothing\nrecorded in "),
        "{text}"
    );

    let output = run(&["batch", &path, REGISTRATION, "--record", &place("batch")]);

    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.ends_with("\n1 dataset is invalid: idle\n"), "{text}");
    assert!(text.contains(", invalid dataset, sha256:"), "{text}");
    let report = std::fs::read_to_string(place("batch/idle/validation.json")).unwrap();
    assert!(report.contains("\"valid\": false"), "{report}");
}

/// As `sim` does, because nobody can say what should happen then.
#[test]
fn a_run_with_faults_only_has_to_end() {
    let example = std::fs::read_to_string(REGISTRATION).unwrap();
    let faults = "timeline:\n  silence: {at: 0s, do: drop, who: {interface: radio}}";
    let path = directory("batch-faults")("silent.yaml");
    std::fs::write(&path, example.replace("timeline:", faults)).unwrap();

    let output = run(&["batch", &path]);

    let text = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{text}");
    let end =
        "without faults this would be wrong: phone-1 is not registered\n1 of 1 runs succeeded";
    assert!(text.contains(end), "{text}");
}

/// The time must not grow with the square of the length of a file.
#[test]
fn many_steps_that_name_each_other_are_read_quickly() {
    const STEPS: usize = 20_000;
    let example = std::fs::read_to_string(REGISTRATION).unwrap();
    let place = directory("many-steps");
    for (name, key) in [
        ("chosen", "at: 1s, who: {step: "),
        ("each", "each_after: "),
        ("after", "who: phone-1, after: "),
    ] {
        let end = if name == "chosen" { "}" } else { "" };
        let steps = (1..STEPS).map(|number| {
            let before = number - 1;
            format!("  s{number:05}: {{{key}s{before:05}{end}, do: ping}}\n")
        });
        let first = "timeline:\n  s00000: {at: 1s, who: phone-1, do: ping}\n";
        let steps = first.to_owned() + &steps.collect::<String>();
        let path = place(name);
        std::fs::write(&path, example.replace("timeline:\n", &steps)).unwrap();
        let start = std::time::Instant::now();
        let output = run(&["validate", &path]);
        let time = start.elapsed();
        assert!(output.status.success(), "{name}: {output:?}");
        // It takes about two seconds without optimization, and minutes if it grows like that.
        assert!(time.as_secs() < 40, "{name} took {time:?}");
    }
}

/// Also with faults, because it is certain that the steps should begin.
#[test]
fn a_run_fails_if_a_step_never_begins() {
    let place = directory("never-begins");
    let example = std::fs::read_to_string(REGISTRATION).unwrap();
    // The first by name is not the reason for the second.
    let steps = |optional: &str| {
        format!(
            "timeline:
  after: {{after: crash, wait: 1s, who: smf, do: restart}}
  crash: {{when: {{kind: reported, node: phone-1, name: Registered, nth: 2}}, who: amf, do: restart{optional}}}"
        )
    };
    let write = |name: &str, optional: &str| {
        let path = place(name);
        std::fs::write(&path, example.replace("timeline:", &steps(optional))).unwrap();
        path
    };
    let needed = write("needed.yaml", "");
    let optional = write("optional.yaml", ", optional: true");

    let output = run(&["sim", &needed]);
    assert_eq!(output.status.code(), Some(3));
    let why = "step crash never began, ";
    let text = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
    assert!(text.contains(why), "{text}");
    assert!(run(&["sim", &optional]).status.success());

    let output = run(&["batch", &needed, &optional]);
    let text = String::from_utf8(output.stdout).unwrap();
    let expected = format!("needed: failed: {why}");
    assert!(text.starts_with(&expected), "{text}");
    assert!(text.contains("\noptional: 1 of 1 gNBs"), "{text}");
}

#[test]
fn a_batch_needs_a_name_for_each_run() {
    for args in [&["batch"][..], &["batch", "--seeds", "x", PING]] {
        assert_eq!(run(args).status.code(), Some(2), "{args:?}");
    }
    let output = run(&["batch", PING, PING]);
    assert_eq!(output.status.code(), Some(2));
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(text.contains("would both be called one-ping"), "{text}");
    for name in ["one-ping.json", ".unfinished", ".lock"] {
        let args = ["batch", &format!("{name}.yaml"), "--record", "never-made"];
        let text = String::from_utf8(run(&args).stderr).unwrap();
        let expected = format!("cannot be called {name}, because");
        assert!(text.contains(&expected), "{text}");
    }
}

/// Runs a command that reads `input`, and returns what it printed and what it answered.
fn enter(input: &str, args: &[&str]) -> (Option<i32>, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the binary should start");
    let mut stdin = child.stdin.take().unwrap();
    // It may refuse to start before it reads anything.
    drop(stdin.write_all(input.as_bytes()));
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    let text = |octets| String::from_utf8(octets).unwrap();
    (
        output.status.code(),
        text(output.stdout),
        text(output.stderr),
    )
}

/// A new directory for a test, and a way to name files in it.
fn directory(name: &str) -> impl Fn(&str) -> String {
    let directory = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    move |file| directory.join(file).to_str().unwrap().to_owned()
}

/// The last line of a run that was recorded has its checksum.
fn checksum(printed: &str) -> &str {
    printed.trim_end().rsplit_once("sha256:").unwrap().1
}

fn without_last_line(printed: &str) -> &str {
    printed.trim_end().rsplit_once('\n').unwrap().0
}

#[test]
fn plays_pauses_saves_and_restores_the_run_of_sim() {
    let path = directory("play");
    let sim = run(&["sim", PING, &path("sim")]);
    let sim = String::from_utf8(sim.stdout).unwrap();

    let snapshot = path("saved run.json");
    let input = format!(
        "event 5\nstep 3\nmessage\n\nto 1.5\nsave {snapshot}\nsave {snapshot}\nto 1\nfly\nplay 1000\nend\n"
    );
    let (code, printed, answers) = enter(&input, &["play", PING, &path("played")]);
    assert_eq!(code, Some(0), "{answers}");
    assert_eq!(without_last_line(&printed), without_last_line(&sim));
    assert_eq!(checksum(&printed), checksum(&sim));
    for answer in [
        // The first numbers belong to what is there before the run starts.
        "event 5 does not come: the next is ",
        "paused at 0.000000000 after 3 steps. ",
        "paused at 1.500000000 after 46 steps. The next step is at 2.000000000, ",
        "saved in ",
        "cannot save in ",
        "a run cannot go back",
        "there is no command `fly`",
        "ended at 5.000000000 after 86 steps\n",
    ] {
        assert!(answers.contains(answer), "{answer} is not in {answers}");
    }

    // The control API judges what it gets, and says it here.
    for speed in ["0.0", "-1.0", "nan", "inf", "1001.0"] {
        let input = format!("step\nplay {speed}\n");
        let (code, _, answers) = enter(&input, &["play", PING]);
        let refused = format!("a speed of {speed} is not from 0.001 to 1000\n");
        assert!(answers.to_lowercase().contains(&refused), "{answers}");
        assert_eq!((code, answers.contains("playing")), (Some(0), false));
        assert_eq!(answers.matches("after 1 step.").count(), 2, "{answers}");
    }

    let (_, _, answers) = enter("to 0.9\nstep\n", &["play", RUNNABLE]);
    assert!(answers.contains("steps. No step is left until the end at 1.000000000, "));
    assert!(answers.contains("ended at 1.000000000"));

    let (code, printed, answers) = enter("end\n", &["restore", &snapshot, &path("restored")]);
    assert_eq!(code, Some(0), "{answers}");
    assert_eq!(checksum(&printed), checksum(&sim));
    let first = printed.lines().nth(2).unwrap();
    assert!(first.starts_with("2.000000000"), "{first} is not new");
    let rest = printed.split_once("\nseed 1\n").unwrap().1;
    assert!(sim.contains(without_last_line(rest)), "{printed}");
}

#[test]
fn a_command_of_play_ends_with_the_run() {
    let (_, _, one) = enter("message\nmessage\nmessage\n", &["play", PING]);
    let (_, _, all) = enter("message 3\nmessage 100000\n", &["play", PING]);
    let place = one.lines().last().unwrap();
    let lines: Vec<_> = all.lines().skip(2).collect();
    assert_eq!(lines, [place, "ended at 5.000000000 after 86 steps"]);

    // The last step of this run has events, and has them before the run ends.
    let moving = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../scenarios/moving-phones.yaml"
    );
    let (_, _, paused) = enter("to 29.999\nstep 9\n", &["play", moving]);
    let (_, last) = paused.trim_end().rsplit_once(' ').unwrap();
    let (_, _, ended) = enter(&format!("event {last}\n"), &["play", moving]);
    assert!(ended.contains("No step is left until the end"), "{ended}");
    assert!(!ended.contains("ended"), "{ended}");
}

#[test]
fn a_fork_names_its_parent() {
    let path = directory("fork");
    let (snapshot, second) = (path("first.json"), path("second.json"));
    enter(&format!("to 1.5\nsave {snapshot}\n"), &["play", PING]);
    let manifest = |name: &str| -> serde_json::Value {
        let file = std::fs::read(path(&format!("{name}/manifest.json"))).unwrap();
        serde_json::from_slice(&file).unwrap()
    };
    let sha256 = |file: &str| {
        let octets = std::fs::read(file).unwrap();
        rusty_core_playback::Snapshot::from_json(&octets)
            .unwrap()
            .sha256()
    };

    let input = format!("to 2\nsave {second}\nend\n");
    let (code, ..) = enter(&input, &["fork", &snapshot, &path("one")]);
    assert_eq!(code, Some(0));
    let mut one = manifest("one");
    let expected = serde_json::json!({
        "snapshot": sha256(&snapshot),
        "until": {"time_ns": 1_500_000_000, "next_event": 161},
    });
    assert_eq!(one["parent"], expected);

    // To go on with a fork is not to fork it again.
    enter("end\n", &["restore", &second, &path("restored")]);
    assert_eq!(manifest("restored"), one);
    enter("end\n", &["fork", &second, &path("two")]);
    assert_eq!(manifest("two")["parent"]["snapshot"], sha256(&second));

    run(&["sim", PING, &path("sim")]);
    one.as_object_mut().unwrap().remove("parent");
    assert_eq!(manifest("sim"), one, "everything else is the same");
}

#[test]
fn a_run_to_which_something_was_added_is_recorded_whole() {
    let path = directory("changed");
    let mut run = Playback::new(&std::fs::read_to_string(PING).unwrap()).unwrap();
    let to = |run: &mut Playback, millis: u64| {
        let time = Time::from_nanos(millis * 1_000_000);
        run.advance(Until::Time(time), u64::MAX, &mut ());
    };
    to(&mut run, 1500);
    let added = "
phones: {late: {supi: imsi-999700000000901, gnb: gnb-1}}
timeline:
  late-registers: {at: 0s, who: late, do: register}
  late-connects: {at: 2s, who: late, do: open_session}
  cut: {at: 1s, do: disconnect, who: gnb-1}
";
    run.change(added, &mut ()).unwrap();
    to(&mut run, 2000);
    let saved = path("saved.json");
    std::fs::write(&saved, run.snapshot().unwrap().to_json()).unwrap();

    let (code, printed, answers) = enter("end\n", &["restore", &saved, &path("one")]);
    assert_eq!(code, Some(0), "{answers}");
    assert!(printed.contains("\nchanges 1\n"), "{printed}");
    // What comes after the snapshot has the names of what came before.
    assert!(printed.contains("  late  "), "{printed}");
    assert!(printed.contains("cut"), "{printed}");
    assert!(
        printed.contains(", 2 of 2 phones registered, "),
        "{printed}"
    );
    assert!(
        printed.contains("\nwithout faults, this would be wrong: "),
        "{printed}"
    );
    let snapshot = path("one/snapshot.json");
    let (code, again, _) = enter("quit\n", &["restore", &snapshot, &path("again")]);
    assert_eq!(code, Some(0));
    assert_eq!(checksum(&again), checksum(&printed));

    let (code, fork, _) = enter("end\n", &["fork", &saved, &path("fork")]);
    assert_eq!(code, Some(0));
    assert_ne!(checksum(&fork), checksum(&printed));
    let manifest = std::fs::read(path("fork/manifest.json")).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(manifest["changes"], 1);
    assert_eq!(manifest["parent"]["until"]["time_ns"], 2_000_000_000_u64);
}

#[test]
#[cfg(unix)]
fn a_run_goes_on_after_a_recording_that_cannot_be_written() {
    use std::io::BufRead as _;

    let path = directory("lost-recording");
    let lost = path("lost");
    let mut child = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(["play", PING])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let answers = std::io::BufReader::new(child.stderr.take().unwrap());
    let mut answers = answers.lines().map(Result::unwrap);
    writeln!(input, "to 1\nrecord {lost}").unwrap();
    // At the start, and after each of the commands.
    let mut places = answers
        .by_ref()
        .filter(|line| line.starts_with("paused at"));
    places.nth(2).unwrap();
    std::fs::remove_dir_all(&lost).unwrap();
    let next = path("next");
    writeln!(input, "stop\nrecord {next}\nend").unwrap();
    let answers: Vec<_> = answers.collect();
    let problem = format!("cannot record in {lost}: ");
    let told = answers.iter().filter(|line| line.contains(&problem));
    assert_eq!(
        told.count(),
        2,
        "when it happens and at the end: {answers:?}"
    );
    assert!(answers.iter().any(|line| line.starts_with("ended at")));
    assert_eq!(child.wait().unwrap().code(), Some(1));
    assert!(std::path::Path::new(&next).join("manifest.json").exists());
}

#[test]
fn a_recording_can_start_and_end_while_a_run_goes_on() {
    let path = directory("parts");
    let [one, two, whole] = ["one", "two", "whole"].map(&path);
    let input = format!(
        "stop\nto 1.5\nrecord {one}\nrecord {two}\nto 2.5\nsave {one}/saved.json\nstop\nstop\n\
         record {one}\nto 3\nrecord {two}\nend\n"
    );
    let (code, printed, answers) = enter(&input, &["play", PING]);
    assert_eq!(code, Some(0), "{answers}");
    let sim = String::from_utf8(run(&["sim", PING, &whole]).stdout).unwrap();
    // It prints the same as ever, and at the end which recording was still going on.
    let last = printed.lines().last().unwrap();
    assert!(
        last.starts_with(&format!("recorded in {two}, sha256:")),
        "{last}"
    );
    assert_eq!(without_last_line(&printed), without_last_line(&sim));

    let nothing = "nothing is recorded, but `record` can start that";
    assert_eq!(answers.matches(nothing).count(), 2, "{answers}");
    assert!(
        answers.contains(&format!("this is recorded in {one} already")),
        "{answers}"
    );
    assert!(
        answers.contains("only the recording can write in its directory"),
        "{answers}"
    );
    assert!(
        answers.contains(&format!(
            "cannot record in {one}: there is something already, so choose another name"
        )),
        "{answers}"
    );
    let told = answers
        .lines()
        .find(|line| line.starts_with("recorded in "));
    let manifest = |name: &str| std::fs::read(path(&format!("{name}/manifest.json"))).unwrap();
    let expected = format!("recorded in {one}, sha256:");
    assert!(
        told.is_some_and(|told| told.starts_with(&expected)),
        "{answers}"
    );
    assert!(!answers.contains("invalid"), "{answers}");

    let read =
        |name: &str| -> serde_json::Value { serde_json::from_slice(&manifest(name)).unwrap() };
    let (one, two) = (read("one"), read("two"));
    let times = [&one["started"], &one["ended"], &two["started"]].map(|it| it["time_ns"].as_u64());
    assert_eq!(
        times,
        [1_500_000_000, 2_500_000_000, 3_000_000_000].map(Some)
    );
    assert!(
        two.get("ended").is_none() && two.get("stopped").is_none(),
        "{two}"
    );
}

#[test]
fn a_run_that_was_stopped_says_so() {
    let path = directory("stopped");
    // The end of the input stops it as `quit` does.
    for (name, input) in [("quit", "to 2\nquit\nend\n"), ("closed", "to 2\n")] {
        let (code, printed, _) = enter(input, &["play", PING, &path(name)]);
        assert_eq!(code, Some(0));
        assert!(!printed.contains("  end: "), "{printed}");
        let file = std::fs::read(path(&format!("{name}/manifest.json"))).unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&file).unwrap();
        assert_eq!(manifest["stopped"]["time_ns"], 2_000_000_000_u64);
    }
}

#[test]
fn plays_at_the_speed_of_the_clock() {
    let started = std::time::Instant::now();
    let (code, printed, _) = enter("play 10\n", &["play", PING]);
    assert_eq!(code, Some(0));
    assert!(printed.contains("5.000000000  end: 1 of 1"), "{printed}");
    // The scenario lasts 5 s. Only a lower bound is certain on a busy machine.
    assert!(started.elapsed() >= std::time::Duration::from_millis(500));
}

#[test]
fn refuses_what_is_not_a_snapshot() {
    let (code, printed, answers) = enter("end\n", &["restore", PING]);
    assert_eq!((code, printed.as_str()), (Some(2), ""));
    assert!(answers.contains("one-ping.yaml: this is not a whole snapshot"));

    let path = directory("edited");
    let saved = path("saved.json");
    enter(&format!("to 1.5\nsave {saved}\n"), &["play", PING]);
    let snapshot = std::fs::read_to_string(&saved).unwrap();
    let edited = path("edited.json");

    // Only its replay shows that this one was edited. Then there is no recording either.
    let other = snapshot.replace("export_keys: true", "export_keys: false");
    assert_ne!(other, snapshot);
    std::fs::write(&edited, other).unwrap();
    let recording = path("new/directories/recorded");
    let (code, _, answers) = enter("end\n", &["restore", &edited, &recording]);
    assert_eq!(code, Some(2));
    assert!(answers.contains("its checksum does not fit"), "{answers}");
    assert!(!std::path::Path::new(&path("new")).exists());

    // Nor if the recording cannot even start.
    let (code, _, _) = enter("end\n", &["restore", &saved, &path("new/directory/..")]);
    assert_eq!(code, Some(2));
    assert!(!std::path::Path::new(&path("new")).exists());

    // What was there before stays, however the path gets there.
    std::fs::create_dir(path("keep")).unwrap();
    let recording = path("new/../keep/recorded");
    let (code, _, _) = enter("end\n", &["restore", &edited, &recording]);
    assert_eq!(code, Some(2));
    assert!(std::path::Path::new(&path("keep")).exists());
    assert!(!std::path::Path::new(&path("new")).exists());
}

/// Interrupts a run once it has said `after`, and returns its exit code.
#[cfg(unix)]
fn interrupt(input: &str, after: &str, args: &[&str]) -> Option<i32> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It stays open, so that nothing but the signal ends the program.
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    let mut answers = std::io::BufReader::new(child.stderr.take().unwrap()).lines();
    assert!(answers.any(|line| line.unwrap().starts_with(after)));
    send_interrupt(&child);
    child.wait().unwrap().code()
}

#[cfg(unix)]
fn send_interrupt(child: &std::process::Child) {
    let pid = child.id().to_string();
    let killed = Command::new("kill").args(["-INT", &pid]).status();
    assert!(killed.unwrap().success());
}

#[cfg(unix)]
#[test]
fn an_interrupt_keeps_the_recording() {
    let path = directory("interrupted");
    for (name, input, after) in [
        ("paused", "to 2\n", "paused at 2"),
        ("playing", "to 2\nplay 0.001\n", "playing"),
    ] {
        let code = interrupt(input, after, &["play", PING, &path(name)]);
        assert_eq!(code, Some(0), "{name}");
        let file = std::fs::read(path(&format!("{name}/manifest.json"))).unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&file).unwrap();
        assert!(manifest["stopped"]["time_ns"].as_u64() >= Some(2_000_000_000));
    }
}

/// The run is not yet where somebody wanted it, so there is nothing to keep.
#[cfg(unix)]
#[test]
fn an_interrupted_restore_leaves_nothing() {
    let path = directory("interrupted-restore");
    let (saved, recording) = (path("saved.json"), path("recorded"));
    // Its lines are written as the run goes on, and Parquet only in large parts.
    let yaml = std::fs::read_to_string(THOUSAND_PHONES).unwrap();
    let yaml = yaml.replace("\ncapture:", "\ncapture:\n  tables: [jsonl]");
    let scenario = path("scenario.yaml");
    std::fs::write(&scenario, yaml).unwrap();
    enter(&format!("to 20\nsave {saved}\n"), &["play", &scenario]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(["restore", &saved, &recording])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Once there is an event, the replay goes on, and it takes much longer than this.
    let events = path("recorded/events.jsonl");
    while !std::fs::metadata(&events).is_ok_and(|file| file.len() > 0) {
        assert_eq!(child.try_wait().unwrap(), None);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    send_interrupt(&child);
    let output = child.wait_with_output().unwrap();
    let answers = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{answers}");
    assert!(
        answers.contains("interrupted before the run was where it was saved"),
        "{answers}"
    );
    assert!(!std::path::Path::new(&recording).exists());
}

/// The last measurements come with the end.
#[test]
fn an_event_can_come_with_the_end() {
    let (_, _, answers) = enter("event 333\n", &["play", PING]);
    assert!(answers.contains("ended at 5"), "{answers}");
    assert!(!answers.contains("before event"), "{answers}");
    let (_, _, answers) = enter("event 334\n", &["play", PING]);
    assert!(answers.contains("the run ended before event 334"));
}

#[test]
fn nothing_else_is_saved_in_a_recording() {
    let path = directory("in-recording");
    let recording = path("recorded");
    let input = format!("save {recording}/manifest.json\nevent 99999\n");
    let (code, _, answers) = enter(&input, &["play", PING, &recording]);
    assert_eq!(code, Some(0), "{answers}");
    assert!(answers.contains("save it somewhere else"), "{answers}");
    assert!(answers.contains("the run ended before event 99999"));
}

#[cfg(target_os = "linux")]
#[test]
fn output_that_cannot_be_written_does_not_lose_the_recording() {
    let path = directory("full");
    let status = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .args(["play", PING, &path("recorded")])
        .stdin(Stdio::null())
        .stdout(std::fs::File::create("/dev/full").unwrap())
        .stderr(Stdio::null())
        .status();
    assert_eq!(status.unwrap().code(), Some(1));
    assert!(std::path::Path::new(&path("recorded/manifest.json")).exists());
}

/// The skill for AI agents carries this page, so they rely on it.
#[test]
#[cfg(target_os = "linux")] // Elsewhere the program lacks `run`.
fn the_documentation_has_the_help() {
    let page = include_str!("../../../../docs/command-line.md");
    let check = |args: &[&str]| {
        let output = run(args);
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(
            page.contains(&format!("```text\n{help}```\n")),
            "docs/command-line.md needs this for {args:?}:\n{help}"
        );
    };
    check(&["--help"]);
    for command in COMMANDS {
        check(&[command, "--help"]);
    }
}

const COMMANDS: [&str; 11] = [
    "sim", "batch", "run", "play", "restore", "fork", "serve", "call", "validate", "presets",
    "schema",
];

#[test]
fn each_command_explains_itself() {
    let help = |args: &[&str]| {
        let output = run(args);
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        assert!(output.stderr.is_empty(), "{args:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let all = help(&["--help"]);
    for args in [&["help"][..], &["-h"], &["--help", "-h"]] {
        assert_eq!(help(args), all, "{args:?}");
    }
    for command in COMMANDS {
        let long = help(&[command, "--help"]);
        assert!(long.starts_with(&format!("Usage: rusty-core {command}")));
        for part in [
            "\nOutput:\n",
            "\nExample:\n",
            "\nExit codes:\n  0  ",
            "\nMore:\n",
        ] {
            assert!(long.contains(part), "{command}: {part}");
        }
        for args in [
            &[command, "-h"][..],
            &["help", command],
            &["--help", command],
        ] {
            assert_eq!(help(args), long, "{args:?}");
        }
    }
    assert_eq!(
        help(&["help", "call", "step"]),
        help(&["call", "step", "-h"])
    );
}

/// Also if everything else is there that a run needs.
#[test]
fn who_asks_for_help_starts_nothing() {
    let recorded = directory("asked")("recorded");
    for args in [
        &["sim", PING, &recorded, "--help"][..],
        &["sim", "--max-events", "0", "-h"],
        &["batch", "--record", &recorded, PING, "-h"],
        &["play", PING, &recorded, "-h"],
        &["validate", "--help", "missing.yaml"],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        assert!(output.stdout.starts_with(b"Usage: rusty-core "), "{args:?}");
    }
    assert!(!std::path::Path::new(&recorded).exists());
}

#[test]
fn a_file_above_a_new_directory_is_no_recording() {
    let path = directory("above");
    std::fs::write(path("file"), "").unwrap();
    for (name, command) in [("one", "sim"), ("two", "play")] {
        let place = path(&format!("file/{name}"));
        let output = run(&[command, REGISTRATION, &place]);
        assert_eq!(output.status.code(), Some(2), "{command}");
        let error = String::from_utf8(output.stderr).unwrap();
        let expected = format!(
            "cannot record in {place}: {} is a file and no directory\n",
            path("file")
        );
        assert!(error.ends_with(&expected), "{error}");
    }
}

/// Also with a slash at the end, with which the system looks for a directory.
#[test]
fn a_recording_never_replaces_a_file() {
    let path = directory("replaces");
    std::fs::write(path("file"), "").unwrap();
    let file = path("file");
    let slash = path("file/");
    for args in [
        ["sim", REGISTRATION, &slash],
        ["play", REGISTRATION, &file],
        ["play", REGISTRATION, &slash],
    ] {
        let output = run(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        let expected = ": there is something already, so choose another name\n";
        assert!(error.ends_with(expected), "{error}");
    }
    let output = run(&["batch", "--record", &file, REGISTRATION]);
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("so choose another name"), "{error}");
}

#[test]
fn the_option_for_the_version_takes_nothing_else() {
    for args in [
        ["--version", "--help"],
        ["--help", "--version"],
        ["help", "--version"],
    ] {
        let output = run(&args);
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        assert_eq!(output.stdout, run(&["--help"]).stdout, "{args:?}");
    }

    let output = run(&["--version", "sim"]);
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.starts_with("--version takes nothing else\nUsage"),
        "{error}"
    );
}

#[test]
fn there_is_help_only_for_what_there_is() {
    for (args, expected, place) in [
        (
            &["help", "fly"][..],
            "there is no command `fly`, only sim, ",
            "rusty-core",
        ),
        (
            &["help", "sim", "play"],
            "help is about one command",
            "rusty-core",
        ),
        (
            &["help", "call", "fly"],
            "there is no call `fly`, only ",
            "rusty-core call",
        ),
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.starts_with(expected), "{error}");
        let end = format!("See `{place} --help`.\n");
        assert!(error.ends_with(&end), "{error}");
    }
}

/// Trying again cannot help, as it could with a file that is missing.
#[test]
fn no_command_takes_an_unknown_option_for_a_file() {
    for command in [
        "sim",
        "batch",
        "play",
        "restore",
        "fork",
        "serve",
        "validate",
        #[cfg(target_os = "linux")]
        "run",
    ] {
        let output = run(&[command, "--fast"]);
        assert_eq!(output.status.code(), Some(2), "{command}");
        let error = String::from_utf8(output.stderr).unwrap();
        let expected = format!("{command} has no option --fast\n");
        assert!(error.starts_with(&expected), "{error}");
    }
}

/// Runs the example of each command that ends by itself, in the order in which they need each
/// other, with the scenario that the help has.
#[test]
#[cfg(unix)]
fn the_examples_work() {
    let place = directory("examples")("");
    let text = |command: &str| String::from_utf8(run(&[command, "--help"]).stdout).unwrap();
    let sim = text("sim");
    let (_, scenario) = sim.split_once("\nA scenario to start from:\n").unwrap();
    let (scenario, _) = scenario.split_once("\n\n").unwrap();
    std::fs::write(
        format!("{place}/my.yaml"),
        scenario.replace("\n  ", "\n").trim_start(),
    )
    .unwrap();
    for command in [
        "validate", "sim", "batch", "play", "restore", "fork", "presets", "schema",
    ] {
        let help = text(command);
        let (_, example) = help.split_once("\nExample:\n  ").unwrap();
        let example = example.lines().next().unwrap();
        let script = example.replace("rusty-core ", "\"$CORE\" ");
        let output = Command::new("sh")
            .args(["-c", &script])
            .env("CORE", env!("CARGO_BIN_EXE_rusty-core"))
            .current_dir(&place)
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{example}: {errors}");
    }
    for made in [
        "runs/first/phones.parquet",
        "runs/first/n4.pcapng",
        "runs/many/my-seed-3.json",
        "runs/restored/validation.json",
        "runs/forked/manifest.json",
        "scenario.schema.json",
    ] {
        assert!(std::path::Path::new(&place).join(made).exists(), "{made}");
    }
}
