//! The program of the user that gets each finished dataset.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf, absolute};
use std::process::{Command, Stdio};

/// A program that is there.
pub(super) struct Program {
    /// As the user wrote it.
    name: OsString,
    path: PathBuf,
}

impl Program {
    /// Finds it as a shell would, before anything runs: a mistake in the name should not cost a
    /// whole batch, and fill the disk with datasets that nobody takes.
    pub(super) fn find(name: &OsStr) -> Result<Self, String> {
        let is_path = Path::new(name).components().count() > 1 || Path::new(name).is_absolute();
        let found = if is_path {
            Some(PathBuf::from(name)).filter(|path| can_run(path))
        } else {
            let directories = env::var_os("PATH").unwrap_or_default();
            env::split_paths(&directories)
                .map(|directory| directory.join(name))
                .find(|path| can_run(path))
        };
        let missing = || {
            let place = if is_path { "" } else { " in PATH" };
            let name = name.display();
            format!("--then {name}: there is no such program{place} that you may run")
        };
        let path = absolute(found.ok_or_else(missing)?).map_err(|error| error.to_string())?;
        Ok(Self {
            name: name.to_owned(),
            path,
        })
    }

    /// Runs it with a dataset, and waits for its end. The error says why it did not succeed.
    pub(super) fn run(&self, dataset: &Path) -> Result<(), String> {
        let status = absolute(dataset).and_then(|dataset| {
            Command::new(&self.path)
                .arg(dataset)
                .stdin(Stdio::null())
                // Standard output has one line for each run and nothing else.
                .stdout(io::stderr())
                .status()
        });
        match status {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("{self} failed with {status}")),
            Err(error) => Err(format!("{self} did not start: {error}")),
        }
    }
}

impl fmt::Display for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.name.display().fmt(f)
    }
}

fn can_run(path: &Path) -> bool {
    let Ok(found) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    let has_right = {
        use std::os::unix::fs::PermissionsExt as _;
        found.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let has_right = true;
    found.is_file() && has_right
}
