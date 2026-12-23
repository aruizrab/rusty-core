//! Tests of the `rusty-core` binary.

use std::process::{Command, Output};

const EXAMPLE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../scenarios/one-phone.yaml"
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
        format!("rusty-core {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn explains_itself_when_misused() {
    for args in [&[][..], &["validate"], &["validate", "a", "b"], &["fly"]] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8(output.stderr).unwrap().contains("Usage:"));
    }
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
