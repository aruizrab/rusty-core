//! Finds out which commit is built, for `src/version.rs`.
//!
//! Sets nothing if Git does not know, for example in an archive of the source. If Git knows later,
//! only a build after `cargo clean` finds out. This program runs on the machine that builds, also if
//! it builds for a browser.

#![expect(
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "nothing of this is in the library"
)]

use std::{env, path::Path, process::Command};

/// What decides about the program, from the root of the repository.
const SOURCE: [&str; 4] = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "crates"];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let version = env::var("CARGO_PKG_VERSION").expect("Cargo sets it");
    let version = match commit() {
        Some((commit, is_modified)) => {
            println!("cargo:rustc-env=RUSTY_CORE_COMMIT={commit}");
            let modified = if is_modified { ".modified" } else { "" };
            let start = commit.get(..12).unwrap_or(&commit);
            format!("{version}+{start}{modified}")
        }
        None => version,
    };
    println!("cargo:rustc-env=RUSTY_CORE_VERSION={version}");
}

/// The commit, and whether the source is another one than there.
fn commit() -> Option<(String, bool)> {
    let root = Path::new("../../..");
    // An archive of the source can be inside another repository.
    if !git(root, &["rev-parse", "--show-cdup"])?.is_empty() {
        return None;
    }
    let commit = git(root, &["rev-parse", "--verify", "HEAD"])?;
    // The settings of a user could hide new files.
    let status = ["status", "--porcelain", "--untracked-files=normal", "--"];
    let status = [&status[..], &SOURCE].concat();
    let is_modified = !git(root, &status)?.is_empty();
    // A commit, a checkout and `git add` change one of these. A repository keeps its branches either
    // in `refs/heads` or in `reftable`, and in the second case `HEAD` never changes.
    for name in ["HEAD", "index", "refs/heads", "reftable"] {
        watch(&root.join(git(root, &["rev-parse", "--git-path", name])?));
    }
    // A second working tree has a `reftable` of its own for `HEAD`. The branches are in the first one's.
    let shared = git(root, &["rev-parse", "--git-common-dir"])?;
    watch(&root.join(shared).join("reftable"));
    for name in SOURCE {
        watch(&root.join(name));
    }
    Some((commit, is_modified))
}

/// Has Cargo run this program again if the file or something in the directory changes.
fn watch(path: &Path) {
    // Cargo would run it every time for a file that does not exist.
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// What Git answers, if it can.
fn git(root: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    // Git sets these for its hooks. They can be about another repository.
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        command.env_remove(name);
    }
    // Without the option, `status` writes to the index, and this would never be up to date.
    let output = command.arg("--no-optional-locks").args(args);
    let output = output.current_dir(root).output().ok()?;
    let answer = String::from_utf8(output.stdout).ok()?;
    output.status.success().then(|| answer.trim().to_owned())
}
