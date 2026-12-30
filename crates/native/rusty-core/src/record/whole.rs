//! Gives a recording its name only once it is complete.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use super::{create, remove_empty};
use crate::failure::Failure;
use crate::files::{is_one_file, sync, sync_directory};

/// Where a run is recorded until its recording is complete: for `runs/7`, that is
/// `runs/.7.unfinished`.
///
/// Whoever records there has a lock on `runs/.7.lock`. If its process is killed, the system unlocks
/// that, and the next one with the same name deletes what is left.
pub(crate) struct Unfinished {
    /// Where the recording belongs.
    place: PathBuf,
    directory: PathBuf,
    lock_path: PathBuf,
    /// The directories above it that were made for it, from the outside to the inside.
    above: Vec<PathBuf>,
    _lock: File,
}

impl Unfinished {
    /// Fails if something is at this place already, so that no run is ever overwritten, or if
    /// another process records a run for it now.
    pub(crate) fn start(place: &Path) -> Result<Self, Failure> {
        let cannot = |error: &dyn std::fmt::Display| {
            format!("cannot record in {}: {error}", place.display())
        };
        let refuse = || Failure::wrong(cannot(&"there is something already"));
        if is_there(place) {
            return Err(refuse());
        }
        let name = place
            .file_name()
            .ok_or_else(|| Failure::wrong(cannot(&"this is no name for a new directory")))?;
        let beside = |end| place.with_file_name(hidden(name, end));
        let (directory, lock_path) = (beside(".unfinished"), beside(".lock"));

        let mut lock = None;
        let above = create(&lock_path, |it| {
            if it == lock_path {
                lock = Some(take(it)?);
                return Ok(());
            }
            fs::create_dir(it)
        });
        let above = above.map_err(|error| cannot(&error))?;
        let (lock, is_locked) = lock.ok_or_else(|| cannot(&"it is not locked"))?;
        if !is_locked && is_there(&directory) {
            return Err(cannot(&format!(
                "{} is there, and this file system cannot say whether another run uses it. \
                 If none does, delete it",
                directory.display()
            ))
            .into());
        }
        // From here on, what is there belongs to this run, and goes away with it.
        let unfinished = Self {
            place: place.to_owned(),
            directory,
            lock_path,
            above,
            _lock: lock,
        };
        // Another process may have completed it before this one got the lock.
        if is_there(place) {
            return Err(refuse());
        }
        if is_there(&unfinished.directory) {
            fs::remove_dir_all(&unfinished.directory).map_err(|error| cannot(&error))?;
        }
        Ok(unfinished)
    }

    /// Where the files go for now.
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    /// Gives the recording its name, once it is on the disk. So it is whole if it is there, also
    /// after a power failure.
    pub(crate) fn complete(self) -> io::Result<()> {
        sync(&self.directory)?;
        // Linux would replace an empty directory.
        if is_there(&self.place) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        fs::rename(&self.directory, &self.place)?;
        let parent = self.place.parent();
        let parent = parent.filter(|parent| !parent.as_os_str().is_empty());
        sync_directory(parent.unwrap_or(Path::new(".")))
    }
}

/// What is not complete is of no use, and the disk may be full.
impl Drop for Unfinished {
    fn drop(&mut self) {
        // What cannot be deleted now is deleted by the next run with this name.
        let removed = fs::remove_dir_all(&self.directory);
        let is_gone = removed.map_or_else(|error| error.kind() == ErrorKind::NotFound, |()| true);
        if is_gone && fs::remove_file(&self.lock_path).is_ok() {
            remove_empty(&self.above);
        }
    }
}

/// Also if it is a link to nothing.
fn is_there(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn hidden(name: &OsStr, end: &str) -> OsString {
    let mut hidden = OsString::from(".");
    hidden.push(name);
    hidden.push(end);
    hidden
}

/// Locks a file that whoever has the lock deletes at the end. Also returns whether the file system
/// can lock.
fn take(path: &Path) -> io::Result<(File, bool)> {
    loop {
        let mut options = File::options();
        let file = options
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let why = "another run is being recorded there now";
                return Err(io::Error::new(ErrorKind::ResourceBusy, why));
            }
            Err(TryLockError::Error(_)) => return Ok((file, false)),
        }
        // If it was deleted meanwhile, this lock keeps nobody out who comes later.
        match File::open(path) {
            Ok(now) if is_one_file(&file, &now)? => return Ok((file, true)),
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
}
