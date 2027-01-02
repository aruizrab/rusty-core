//! Gives a recording its name only once it is complete.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, TryLockError};
use std::hash::{DefaultHasher, Hasher as _};
use std::io::{self, ErrorKind, Read, Write as _};
use std::path::{Path, PathBuf};

use super::{create, remove_empty};
use crate::failure::{Failure, TAKEN, file_above};
use crate::files::{is_one_file, sync, sync_directory};

/// In the lock file before there is a directory, so that nobody takes that of somebody else for
/// what a run left.
const MARK: &[u8] = b"rusty-core sim\n";

const BUSY: &str = "another run is being recorded there now";

/// The longest name, in octets, that the names of what is unfinished repeat.
const LONGEST: usize = 200;

/// Where a run is recorded until its recording is complete: for `runs/7`, that is
/// `runs/.7.unfinished`.
///
/// Whoever records there has a lock on `runs/.7.lock`. If its process is killed, the system unlocks
/// that, and the next one with the same name deletes what is left. On a file system without locks,
/// only the one that makes the directory records there.
pub(crate) struct Unfinished {
    /// Where the recording belongs.
    place: PathBuf,
    directory: PathBuf,
    /// Whether this process made what is in that place now, so that it may delete it.
    is_mine: bool,
    lock_path: PathBuf,
    /// The directories above it that were made for it, from the outside to the inside.
    above: Vec<PathBuf>,
    _lock: File,
}

impl Unfinished {
    /// Makes the directory for the files. Fails if something is at this place already, so that no
    /// run is ever overwritten, or if another process records a run for it now.
    pub(crate) fn start(place: &Path) -> Result<Self, Failure> {
        // A `.` at the end is no part of the name, but the system would look for it.
        let place = &*place.components().collect::<PathBuf>();
        let cannot = |error: &dyn std::fmt::Display| {
            format!("cannot record in {}: {error}", place.display())
        };
        let refuse = || Failure::wrong(cannot(&TAKEN));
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
        let above = above.map_err(|error| {
            let why = match file_above(place) {
                Some(file) => cannot(&file),
                None => cannot(&error),
            };
            Failure::of(error.kind(), why)
        })?;
        let Lock {
            mut file,
            is_locked,
            is_marked,
        } = lock.ok_or_else(|| cannot(&"it is not locked"))?;
        let shown = directory.display();
        if let Ok(found) = fs::symlink_metadata(&directory) {
            if found.is_dir() && !is_locked {
                return Err(cannot(&format!(
                    "{shown} is there, and this file system cannot say whether another run uses \
                     it. If none does, delete it"
                ))
                .into());
            }
            if !is_marked {
                // What cannot be deleted is only an empty file.
                drop(fs::remove_file(&lock_path));
            }
            if !is_marked || !found.is_dir() {
                return Err(Failure::wrong(cannot(&format!(
                    "{shown} is in the way, and no run left it there"
                ))));
            }
        }
        let marked = if is_marked {
            Ok(())
        } else {
            // If the power fails, a directory without the mark would look like that of somebody else.
            file.write_all(MARK)
                .and_then(|()| file.sync_all())
                .and_then(|()| sync_directory(parent(place)))
        };
        // From here on, the lock file goes away with this run.
        let mut unfinished = Self {
            place: place.to_owned(),
            directory,
            is_mine: false,
            lock_path,
            above,
            _lock: file,
        };
        marked.map_err(|error| cannot(&error))?;
        let failed = |error: io::Error| Failure::of(error.kind(), cannot(&error));
        if is_locked && is_there(&unfinished.directory) {
            fs::remove_dir_all(&unfinished.directory).map_err(failed)?;
        }
        fs::create_dir(&unfinished.directory).map_err(|error| match error.kind() {
            // Only where nothing can be locked.
            ErrorKind::AlreadyExists => cannot(&BUSY).into(),
            _ => failed(error),
        })?;
        unfinished.is_mine = true;
        // Another process may have completed it before this one had the lock and the directory.
        if is_there(place) {
            return Err(refuse());
        }
        Ok(unfinished)
    }

    /// Where the files go for now. It is empty at first.
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    /// Gives the recording its name, once it is on the disk. So it is whole if it is there, also
    /// after a power failure.
    pub(crate) fn complete(mut self) -> io::Result<()> {
        sync(&self.directory)?;
        // Linux would replace an empty directory.
        if is_there(&self.place) {
            let why = "something else is there since this run began";
            return Err(io::Error::new(ErrorKind::AlreadyExists, why));
        }
        fs::rename(&self.directory, &self.place)?;
        self.is_mine = false;
        sync_directory(parent(&self.place))
    }
}

/// What is not complete is of no use, and the disk may be full.
impl Drop for Unfinished {
    fn drop(&mut self) {
        // What cannot be deleted now is deleted by the next run with this name.
        if self.is_mine {
            drop(fs::remove_dir_all(&self.directory));
        }
        // As long as there is a directory, the mark in the lock file says that a run made it.
        if !is_there(&self.directory) && fs::remove_file(&self.lock_path).is_ok() {
            remove_empty(&self.above);
        }
    }
}

/// The directory that this is in.
fn parent(path: &Path) -> &Path {
    let parent = path.parent();
    let parent = parent.filter(|parent| !parent.as_os_str().is_empty());
    parent.unwrap_or(Path::new("."))
}

/// Also if it is a link to nothing.
fn is_there(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn hidden(name: &OsStr, end: &str) -> OsString {
    let mut hidden = OsString::from(".");
    // File systems allow 255 octets, and `end` needs some of them.
    if name.len() > LONGEST {
        let mut hasher = DefaultHasher::new();
        hasher.write(name.as_encoded_bytes());
        hidden.push(format!("{:016x}", hasher.finish()));
    } else {
        hidden.push(name);
    }
    hidden.push(end);
    hidden
}

/// A file that whoever has locked it deletes at the end.
struct Lock {
    file: File,
    /// Whether the file system can lock.
    is_locked: bool,
    /// Whether a run had it that may have made a directory.
    is_marked: bool,
}

/// Makes the file if it is missing, and locks it unless another process has it.
fn take(path: &Path) -> io::Result<Lock> {
    loop {
        let mut options = File::options();
        let new = options.read(true).write(true).create(true).truncate(false);
        let mut file = new.open(path)?;
        let is_locked = match file.try_lock() {
            Ok(()) => true,
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(ErrorKind::ResourceBusy, BUSY));
            }
            Err(TryLockError::Error(_)) => false,
        };
        // If it was deleted meanwhile, this lock keeps nobody out who comes later.
        let is_current = match File::open(path) {
            Ok(now) => is_one_file(&file, &now)?,
            Err(error) if error.kind() == ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        if !is_current {
            continue;
        }
        let mut found = Vec::new();
        let most = MARK.len() as u64 + 1;
        Read::by_ref(&mut file).take(most).read_to_end(&mut found)?;
        if !found.is_empty() && found != MARK {
            let why = format!("{} is in the way, and is of something else", path.display());
            return Err(io::Error::new(ErrorKind::AlreadyExists, why));
        }
        return Ok(Lock {
            file,
            is_locked,
            is_marked: !found.is_empty(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What only its own process can see, and other tests of the program not.
    #[test]
    fn what_appears_during_a_run_is_not_replaced() {
        let root = std::env::temp_dir().join(format!("appears-{}", std::process::id()));
        let place = root.join("run");
        let unfinished = Unfinished::start(&place).unwrap();
        fs::create_dir(&place).unwrap();

        let error = unfinished.complete().unwrap_err();

        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        let names = fs::read_dir(&root).unwrap();
        let names: Vec<_> = names.map(|name| name.unwrap().file_name()).collect();
        assert_eq!(names, ["run"], "only what was not made by the run stays");
        fs::remove_dir_all(root).unwrap();
    }

    /// Another process may take the lock file before the one that made it, or be killed before
    /// it had a directory.
    #[test]
    fn a_lock_alone_does_not_make_a_directory_that_of_a_run() {
        let root = std::env::temp_dir().join(format!("alone-{}", std::process::id()));
        let foreign = root.join(".run.unfinished");
        fs::create_dir_all(foreign.join("mine")).unwrap();
        fs::write(root.join(".run.lock"), "").unwrap();

        let failure = Unfinished::start(&root.join("run")).err().unwrap();

        assert!(failure.message.contains("is in the way"), "{failure:?}");
        assert!(foreign.join("mine").exists());
        fs::remove_dir_all(root).unwrap();
    }

    /// Without locks, several can get as far as making the directory, but only one makes it.
    #[test]
    fn a_run_that_did_not_make_the_directory_leaves_it_alone() {
        let root = std::env::temp_dir().join(format!("other-{}", std::process::id()));
        let of_another = Unfinished::start(&root.join("run")).unwrap();
        fs::write(of_another.directory().join("file"), "").unwrap();
        let lock_path = of_another.lock_path.clone();

        drop(Unfinished {
            place: of_another.place.clone(),
            directory: of_another.directory.clone(),
            is_mine: false,
            lock_path: lock_path.clone(),
            above: vec![root.clone()],
            _lock: File::open(&lock_path).unwrap(),
        });

        assert!(of_another.directory().join("file").exists());
        assert!(lock_path.exists());
        drop(of_another);
        assert!(!root.exists(), "the one that made it takes everything away");
    }
}
