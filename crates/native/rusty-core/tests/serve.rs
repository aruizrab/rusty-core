//! Tests of the command `serve`. Those of the API itself are in the crate of the server.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "a test fails if anything goes wrong, also in its helpers"
)]

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

const TOKEN: &str = "a-token-of-32-characters-or-more";

fn directory(name: &str) -> PathBuf {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    // What an earlier test run left.
    drop(fs::remove_dir_all(&directory));
    fs::create_dir_all(&directory).unwrap();
    directory
}

/// A server that ends with the test, whatever happens.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

/// Starts it and reads the two lines that it prints.
fn start(configuration: &Path) -> (Running, String, String) {
    let child = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .arg("serve")
        .arg(configuration)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut server = Running(child.unwrap());
    let mut lines = BufReader::new(server.0.stdout.take().unwrap()).lines();
    let address = lines.next().unwrap().unwrap();
    let address = address.strip_prefix("listening at http://").unwrap();
    let token = lines.next().unwrap().unwrap();
    (server, address.to_owned(), token)
}

fn hello(address: &str, token: &str) -> String {
    let mut connection = TcpStream::connect(address).unwrap();
    let request = format!(
        "GET /v1alpha1/hello HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\
         Authorization: Bearer {token}\r\n\r\n"
    );
    connection.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    connection.read_to_string(&mut answer).unwrap();
    answer
}

#[test]
fn each_start_has_a_new_token_and_a_signal_ends_it() {
    let directory = directory("serve-random");
    let configuration = directory.join("server.yaml");
    fs::write(&configuration, "format: 1\nlisten: 127.0.0.1:0").unwrap();
    let mut tokens = Vec::new();
    for signal in ["-TERM", "-INT"] {
        let (mut server, address, token) = start(&configuration);
        let token = token.strip_prefix("token ").unwrap().to_owned();
        assert_eq!(token.len(), 64);
        let answer = hello(&address, &token);
        assert!(answer.contains(rusty_core_dataset::VERSION), "{answer}");
        // Nothing on the way keeps it.
        assert!(answer.contains("cache-control: no-store"), "{answer}");
        // Nor does a browser take it for a page.
        let header = "x-content-type-options: nosniff";
        assert!(answer.contains(header), "{answer}");
        assert!(hello(&address, TOKEN).starts_with("HTTP/1.1 401"));
        let id = server.0.id().to_string();
        let sent = Command::new("kill").args([signal, &id]).status();
        assert!(sent.unwrap().success());
        assert!(server.0.wait().unwrap().success());
        tokens.push(token);
    }
    assert_ne!(tokens[0], tokens[1]);
}

#[test]
fn a_token_can_come_from_a_file_and_is_not_shown() {
    let directory = directory("serve-token");
    let configuration = directory.join("server.yaml");
    let text = "format: 1\nlisten: 127.0.0.1:0\ntoken_file: token";
    fs::write(&configuration, text).unwrap();
    // The end of the line is not a part of it.
    fs::write(directory.join("token"), format!("{TOKEN}\n")).unwrap();
    for (mode, warns) in [(0o644, true), (0o600, false)] {
        fs::set_permissions(directory.join("token"), fs::Permissions::from_mode(mode)).unwrap();
        let (mut server, address, shown) = start(&configuration);
        assert!(shown.starts_with("token is in ") && !shown.contains(TOKEN));
        assert!(hello(&address, TOKEN).starts_with("HTTP/1.1 200"));
        server.0.kill().unwrap();
        let mut errors = String::new();
        let mut output = server.0.stderr.take().unwrap();
        output.read_to_string(&mut errors).unwrap();
        assert_eq!(errors.contains("other users of this machine"), warns);
        assert!(!errors.contains(TOKEN));
    }
}

#[test]
fn it_says_what_is_wrong_and_does_not_start() {
    let directory = directory("serve-wrong");
    let configuration = directory.join("server.yaml");
    fs::write(directory.join("short"), "secret").unwrap();
    fs::write(directory.join("token"), TOKEN).unwrap();
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let used = other.local_addr().unwrap();
    let tls = "tls: {certificate: token, key: token}";
    for (text, problem, code) in [
        ("format: 1\nport: 80", "server.yaml:2", 2),
        ("format: 1\nlisten: 0.0.0.0:0", "it needs `tls`", 2),
        ("format: 1\ntoken_file: missing", "missing", 1),
        ("format: 1\ntoken_file: short", "32", 2),
        (&*format!("format: 1\n{tls}"), "there is no certificate", 2),
        (
            &*format!("format: 1\nlisten: {used}"),
            "cannot listen at",
            1,
        ),
    ] {
        fs::write(&configuration, text).unwrap();
        let Output { status, stderr, .. } = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
            .arg("serve")
            .arg(&configuration)
            .output()
            .unwrap();
        let stderr = String::from_utf8(stderr).unwrap();
        assert_eq!(status.code(), Some(code), "{text}: {stderr}");
        assert!(stderr.contains(problem), "{text}: {stderr}");
        assert!(!stderr.contains("secret") && !stderr.contains(TOKEN));
        // Files are open to others by default, so also the key.
        assert_eq!(stderr.contains("which holds a key"), text.contains("key: "));
    }
}

#[test]
fn it_needs_no_configuration() {
    let child = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
        .arg("serve")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut server = Running(child.unwrap());
    let mut said = String::new();
    let output = server.0.stdout.take().unwrap();
    BufReader::new(output).read_line(&mut said).unwrap();
    if said.is_empty() {
        // Its port is fixed, so another program may have it.
        let mut errors = server.0.stderr.take().unwrap();
        errors.read_to_string(&mut said).unwrap();
        let expected = "cannot listen at 127.0.0.1:5117: ";
        assert!(said.contains(expected), "{said}");
    } else {
        assert_eq!(said, "listening at http://127.0.0.1:5117\n");
    }
}
