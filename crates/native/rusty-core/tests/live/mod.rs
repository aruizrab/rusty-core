//! A core that offers the control API, and the program that uses it.

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub(crate) const TOKEN: &str = "a-token-of-32-characters-or-more";

/// A core that ends with the test, and the directory of its files.
pub(crate) struct Core {
    pub(crate) server: Child,
    pub(crate) address: String,
    pub(crate) directory: PathBuf,
}

impl Drop for Core {
    fn drop(&mut self) {
        drop(self.server.kill());
        drop(self.server.wait());
    }
}

impl Core {
    pub(crate) fn start(name: &str) -> Self {
        Self::start_with(name, "")
    }

    /// With more in its configuration.
    pub(crate) fn start_with(name: &str, more: &str) -> Self {
        let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        // What an earlier test run left.
        drop(fs::remove_dir_all(&directory));
        fs::create_dir_all(&directory).unwrap();
        let token = directory.join("token");
        fs::write(&token, TOKEN).unwrap();
        fs::set_permissions(&token, fs::Permissions::from_mode(0o600)).unwrap();
        let configuration = format!("format: 1\nlisten: 127.0.0.1:0\ntoken_file: token\n{more}");
        fs::write(directory.join("server.yaml"), configuration).unwrap();
        let server = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
            .args(["serve", "server.yaml"])
            .current_dir(&directory)
            .stdout(Stdio::piped())
            .stderr(fs::File::create(directory.join("errors")).unwrap())
            .spawn();
        let mut server = server.unwrap();
        let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
        let line = lines.next().unwrap().unwrap();
        // It would end if nobody read the second one.
        lines.next().unwrap().unwrap();
        let address = line.strip_prefix("listening at ").unwrap().to_owned();
        Self {
            server,
            address,
            directory,
        }
    }

    /// Runs a command of the program with this standard input. Returns its status, what it
    /// printed and its errors.
    pub(crate) fn run(&self, args: &[&str], input: &str) -> (i32, String, String) {
        let call = Command::new(env!("CARGO_BIN_EXE_rusty-core"))
            .args(args)
            .current_dir(&self.directory)
            .env("RUSTY_CORE_ADDRESS", &self.address)
            .env("RUSTY_CORE_TOKEN_FILE", "token")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut call = call.unwrap();
        let mut stdin = call.stdin.take().unwrap();
        // It may end before it has read everything.
        drop(stdin.write_all(input.as_bytes()));
        drop(stdin);
        let output = call.wait_with_output().unwrap();
        let text = |octets| String::from_utf8(octets).unwrap();
        let status = output.status.code().unwrap();
        (status, text(output.stdout), text(output.stderr))
    }
}
