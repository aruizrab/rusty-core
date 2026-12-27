//! Where a batch keeps its datasets, so that it can be cut short and started again, and shared
//! with other processes and machines.
//!
//! A dataset is made in a directory that only this process uses, and gets its name once it is
//! complete. A [`Record`] next to it says how the run ended, and stays if the dataset goes away.

use std::collections::hash_map::RandomState;
use std::fs::{self, File, TryLockError};
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::{self, BufRead as _, BufReader, ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use rusty_core_dataset::VERSION;
use rusty_core_scenario::Scenario;
use serde::{Deserialize, Serialize};

/// Below the directory of the batch, where the processes that work there have what is unfinished.
const UNFINISHED: &str = ".unfinished";

/// Below the directory of the batch, locked by whoever gives a dataset its name. It stays, because
/// a lock on a file that is deleted and made again would keep nobody out.
const LOCK: &str = ".lock";

/// How often a place to work in is tried again that another process cleans up at the same time.
const ATTEMPTS: u32 = 10;

/// The directory of a batch.
pub(super) struct Store {
    directory: PathBuf,
    workplace: Workplace,
}

/// Whether a run may have this name, or it would be in the way of other files here.
pub(super) fn is_free(name: &str) -> bool {
    let extension = Path::new(name).extension();
    let is_record = extension.is_some_and(|it| it.eq_ignore_ascii_case("json"));
    ![UNFINISHED, LOCK].contains(&name) && !is_record
}

/// What was run, and how it ended. One line of JSON, so that those of a batch are a table together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Record {
    pub(super) name: String,
    /// The hash of the scenario.
    scenario: String,
    seed: u64,
    version: String,
    /// Whether it ended as it should.
    pub(super) succeeded: bool,
    /// What there is to say about it.
    pub(super) result: String,
    /// The checksum of the manifest of the dataset.
    pub(super) sha256: String,
}

impl Record {
    pub(super) fn new(
        name: &str,
        scenario: &Scenario,
        succeeded: bool,
        result: String,
        sha256: String,
    ) -> Self {
        Self {
            name: name.to_owned(),
            scenario: scenario.hash(),
            seed: scenario.seed,
            version: VERSION.to_owned(),
            succeeded,
            result,
            sha256,
        }
    }
}

impl Store {
    pub(super) fn open(directory: &Path) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        let workplace = Workplace::new(&directory.join(UNFINISHED))?;
        Ok(Self {
            directory: directory.to_owned(),
            workplace,
        })
    }

    /// Where the dataset of a run is made.
    pub(super) fn unfinished(&self, name: &str) -> PathBuf {
        self.workplace.directory.join(name)
    }

    /// Deletes what there is of a dataset that cannot be completed.
    pub(super) fn discard(&self, name: &str) {
        // What cannot be deleted now goes away with the workplace.
        drop(fs::remove_dir_all(self.unfinished(name)));
    }

    /// How a run ended that is finished already, if it is. The error says why this run cannot be
    /// recorded here.
    pub(super) fn find(&self, name: &str, scenario: &Scenario) -> Result<Option<Record>, String> {
        let path = self.record_of(name);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
        };
        let path = path.display();
        let found: Record = serde_json::from_str(&text)
            .map_err(|error| format!("{path} does not say how a run ended: {error}"))?;
        let other = if found.version != VERSION {
            format!("version {}", found.version)
        } else if found.scenario != scenario.hash() {
            "another scenario".to_owned()
        } else if found.seed != scenario.seed {
            // The hash leaves it out.
            format!("seed {}", found.seed)
        } else {
            return Ok(Some(found));
        };
        Err(format!(
            "{path} is of a run of {other}, so record in another directory"
        ))
    }

    /// Gives a dataset its name, and writes down how its run ended.
    ///
    /// If the same dataset is there already, it stays, and this one is deleted.
    pub(super) fn keep(&self, record: &Record) -> Result<(), String> {
        let unfinished = self.unfinished(&record.name);
        let directory = self.directory.join(&record.name);
        let cannot = |error| format!("cannot record in {}: {error}", directory.display());
        // This can take a while, so it is done before anybody has to wait.
        sync(&unfinished).map_err(cannot)?;
        let lock = self.lock().map_err(cannot)?;
        if self.is_written(record) {
            // Another process was faster, and its dataset may have been sent away already.
            return fs::remove_dir_all(&unfinished).map_err(cannot);
        }
        if let Err(error) = fs::rename(&unfinished, &directory) {
            if !directory.exists() {
                return Err(cannot(error));
            }
            // Whatever the reason was, only the same dataset may be there.
            let is_same = has_files_of(&directory, &unfinished).map_err(cannot)?;
            fs::remove_dir_all(&unfinished).map_err(cannot)?;
            if !is_same {
                return Err(format!(
                    "{} holds something else, so record in another directory",
                    directory.display()
                ));
            }
        }
        // Whoever finds the record relies on the dataset, also after a power failure.
        sync_directory(&self.directory).map_err(cannot)?;
        self.write(record).map_err(cannot)?;
        drop(lock);
        Ok(())
    }

    /// Waits until no other process or thread gives a dataset its name.
    fn lock(&self) -> io::Result<File> {
        let mut options = File::options();
        // NFS only locks what is open for writing, see flock(2).
        let options = options.write(true).create(true).truncate(false);
        let file = options.open(self.directory.join(LOCK))?;
        file.lock()?;
        Ok(file)
    }

    fn is_written(&self, record: &Record) -> bool {
        let text = fs::read_to_string(self.record_of(&record.name));
        text.is_ok_and(|text| serde_json::from_str(&text).is_ok_and(|it: Record| it == *record))
    }

    fn write(&self, record: &Record) -> io::Result<()> {
        let path = self.record_of(&record.name);
        let unfinished = self.unfinished(&format!("{}.json", record.name));
        let mut file = File::create(&unfinished)?;
        file.write_all((serde_json::to_string(record)? + "\n").as_bytes())?;
        file.sync_all()?;
        fs::rename(unfinished, path)?;
        sync_directory(&self.directory)
    }

    fn record_of(&self, name: &str) -> PathBuf {
        self.directory.join(format!("{name}.json"))
    }
}

/// Whether a directory has each file of a dataset. Only `host.json` may differ, as it always does.
fn has_files_of(directory: &Path, dataset: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(dataset)? {
        let name = entry?.file_name();
        let own = File::open(dataset.join(&name))?;
        let other = match File::open(directory.join(&name)) {
            Ok(other) => other,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if name != "host.json" && !is_same(own, other)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Compares two files piece by piece, because they can be larger than the memory.
fn is_same(one: File, other: File) -> io::Result<bool> {
    let (mut one, mut other) = (BufReader::new(one), BufReader::new(other));
    loop {
        let (a, b) = (one.fill_buf()?, other.fill_buf()?);
        let length = a.len().min(b.len());
        if a[..length] != b[..length] {
            return Ok(false);
        }
        if length == 0 {
            return Ok(a.len() == b.len());
        }
        one.consume(length);
        other.consume(length);
    }
}

/// Waits until the files in a directory are on the disk.
fn sync(directory: &Path) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        File::open(entry?.path())?.sync_all()?;
    }
    sync_directory(directory)
}

/// Waits until the names in a directory are on the disk, where the system can do that.
fn sync_directory(directory: &Path) -> io::Result<()> {
    if cfg!(unix) {
        File::open(directory)?.sync_all()?;
    }
    Ok(())
}

/// A directory that only this process uses, and that goes away with it.
///
/// It is locked by a file next to it. If its process is killed, the system unlocks it, and the
/// next one deletes it.
struct Workplace {
    directory: PathBuf,
    lock_path: PathBuf,
    _lock: File,
}

impl Workplace {
    fn new(all: &Path) -> io::Result<Self> {
        let mut attempts = 0;
        loop {
            attempts += 1;
            match Self::try_new(all) {
                Ok(Some(workplace)) => {
                    clean(all, &workplace.lock_path)?;
                    return Ok(workplace);
                }
                Ok(None) if attempts < ATTEMPTS => {}
                Ok(None) => return Err(ErrorKind::ResourceBusy.into()),
                Err(error) if error.kind() == ErrorKind::NotFound && attempts < ATTEMPTS => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Returns nothing if another process took it for one that was left behind, which it can do
    /// until it is locked.
    fn try_new(all: &Path) -> io::Result<Option<Self>> {
        fs::create_dir_all(all)?;
        // Processes in different containers can have the same number, so it has to be random.
        let name = format!("{:016x}", RandomState::new().build_hasher().finish());
        let lock_path = all.join(format!("{name}.lock"));
        let lock = File::create_new(&lock_path)?;
        match lock.try_lock() {
            Ok(()) if lock_path.exists() => {}
            Ok(()) | Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => {
                fs::remove_file(&lock_path)?;
                let why = format!("its file system cannot lock files: {error}");
                return Err(io::Error::new(error.kind(), why));
            }
        }
        let directory = all.join(name);
        fs::create_dir(&directory)?;
        Ok(Some(Self {
            directory,
            lock_path,
            _lock: lock,
        }))
    }
}

impl Drop for Workplace {
    fn drop(&mut self) {
        // What cannot be deleted now is left behind, and the next process deletes it.
        if remove(&self.directory).is_ok() && fs::remove_file(&self.lock_path).is_ok() {
            // Fails if others work there.
            if let Some(all) = self.directory.parent() {
                drop(fs::remove_dir(all));
            }
        }
    }
}

/// Deletes what processes left behind that do not live any more.
fn clean(all: &Path, own: &Path) -> io::Result<()> {
    for entry in fs::read_dir(all)? {
        let path = entry?.path();
        if path == own || path.extension().is_none_or(|it| it != "lock") {
            continue;
        }
        // NFS only locks what is open for writing, see flock(2).
        let lock = match File::options().write(true).open(&path) {
            Ok(lock) => lock,
            // Another process deleted it.
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if lock.try_lock().is_ok() {
            let directory = path.with_extension("");
            // If its process lives after all, because the file system does not pass on locks to
            // other machines, it must not go on with half a directory.
            let away = path.with_extension("old");
            match fs::rename(&directory, &away) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            remove(&away)?;
            remove_file(&path)?;
        }
    }
    Ok(())
}

/// Deletes a directory, unless it is gone.
fn remove(directory: &Path) -> io::Result<()> {
    unless_gone(fs::remove_dir_all(directory))
}

fn remove_file(path: &Path) -> io::Result<()> {
    unless_gone(fs::remove_file(path))
}

fn unless_gone(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory(name: &str) -> PathBuf {
        let name = format!("store-{name}-{}", std::process::id());
        std::env::temp_dir().join(name)
    }

    /// Makes something that looks like a dataset, and says that it is one.
    fn make(store: &Store, manifest: &str) -> Record {
        let dataset = store.unfinished("run");
        fs::create_dir(&dataset).unwrap();
        fs::write(dataset.join("manifest.json"), manifest).unwrap();
        Record {
            name: "run".to_owned(),
            scenario: String::new(),
            seed: 1,
            version: VERSION.to_owned(),
            succeeded: true,
            result: String::new(),
            sha256: manifest.to_owned(),
        }
    }

    #[test]
    fn what_another_process_finished_first_does_not_come_back() {
        let root = directory("twice");
        let [first, second] = [(); 2].map(|()| Store::open(&root).unwrap());
        let (record, same) = (make(&first, "a"), make(&second, "a"));
        first.keep(&record).unwrap();
        fs::remove_dir_all(root.join("run")).unwrap();

        second.keep(&same).unwrap();

        assert!(!root.join("run").exists());
        assert!(!second.unfinished("run").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nobody_looks_while_another_process_finishes_a_dataset() {
        let root = directory("waits");
        let [first, second] = [(); 2].map(|()| Store::open(&root).unwrap());
        let (record, same) = (make(&first, "a"), make(&second, "a"));
        let lock = first.lock().unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| second.keep(&same).unwrap());
            // Time enough to look too early, and to put the dataset there.
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert!(!root.join("run").exists());
            // The first writes this down, and its dataset is sent away at once.
            first.write(&record).unwrap();
            drop(lock);
        });
        assert!(!root.join("run").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn another_dataset_is_not_replaced() {
        let root = directory("other");
        let [first, second] = [(); 2].map(|()| Store::open(&root).unwrap());
        let (record, other) = (make(&first, "a"), make(&second, "b"));
        first.keep(&record).unwrap();

        let error = second.keep(&other).unwrap_err();

        assert!(error.contains("holds something else"), "{error}");
        assert_eq!(fs::read(root.join("run/manifest.json")).unwrap(), b"a");
        assert!(first.is_written(&record));
        assert!(!second.unfinished("run").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_damaged_dataset_is_not_taken_for_a_whole_one() {
        let root = directory("damaged");
        let store = Store::open(&root).unwrap();
        for (table, host, is_same) in [("1", "x", true), ("2", "", false), ("", "", false)] {
            let record = make(&store, "a");
            fs::write(store.unfinished("run/table"), "1").unwrap();
            fs::write(store.unfinished("run/host.json"), "").unwrap();
            let there = root.join("run");
            fs::create_dir(&there).unwrap();
            for (name, content) in [
                ("manifest.json", "a"),
                ("host.json", host),
                ("table", table),
            ] {
                if !(name == "table" && content.is_empty()) {
                    fs::write(there.join(name), content).unwrap();
                }
            }
            assert_eq!(store.keep(&record).is_ok(), is_same, "{table}");
            fs::remove_dir_all(there).unwrap();
            drop(fs::remove_file(root.join("run.json")));
        }
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_what_nobody_uses_is_deleted() {
        let root = directory("clean");
        let used = Store::open(&root).unwrap();
        make(&used, "a");
        // One was killed while it worked, and one while it deleted that of another.
        let left = root.join(UNFINISHED);
        for name in ["dead", "half.old"] {
            fs::create_dir_all(left.join(name).join("run")).unwrap();
        }
        for name in ["dead.lock", "half.lock"] {
            fs::write(left.join(name), "").unwrap();
        }

        drop(Store::open(&root).unwrap());

        assert!(used.unfinished("run/manifest.json").exists());
        assert_eq!(fs::read_dir(&left).unwrap().count(), 2);
        drop(used);
        assert!(!left.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
