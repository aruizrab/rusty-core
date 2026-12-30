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

use crate::limits::RunLimits;
use crate::record::Completed;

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
    /// Whether its dataset is valid, as its `validation.json` says.
    pub(super) valid: bool,
    /// What there is to say about it.
    pub(super) result: String,
    /// The checksum of the manifest of the dataset.
    pub(super) sha256: String,
    /// The programs of the user that got the dataset, and succeeded.
    handed_over: Vec<String>,
    /// Whether the user wanted it deleted after that. What is left of it then is incomplete.
    deleted: bool,
    /// The options with the limits of the run, if it reached one of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cut_by: Option<String>,
}

/// Why something is left to do about a dataset that a program of the user should get.
pub(super) enum Left {
    NotTaken(String),
    /// It was taken, but that could not be written down, or it could not be deleted.
    NotFinished(String),
}

impl Record {
    pub(super) fn new(
        name: &str,
        scenario: &Scenario,
        succeeded: bool,
        result: String,
        recorded: Completed,
    ) -> Self {
        Self {
            name: name.to_owned(),
            scenario: scenario.hash(),
            seed: scenario.seed,
            version: VERSION.to_owned(),
            succeeded,
            valid: recorded.problems.is_empty(),
            result,
            sha256: recorded.checksum,
            handed_over: Vec::new(),
            deleted: false,
            cut_by: None,
        }
    }
}

impl Store {
    pub(super) fn open(directory: &Path) -> Result<Self, String> {
        let cannot = |error| format!("cannot record in {}: {error}", directory.display());
        fs::create_dir_all(directory).map_err(cannot)?;
        let store = Self {
            directory: directory.to_owned(),
            workplace: Workplace::new(&directory.join(UNFINISHED)).map_err(cannot)?,
        };
        // If this does not work, it is better to know before anything runs.
        drop(store.lock()?);
        Ok(store)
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
    /// recorded here. One that reached a limit is only finished for a batch with the same `limits`.
    pub(super) fn find(
        &self,
        name: &str,
        scenario: &Scenario,
        limits: &RunLimits,
    ) -> Result<Option<Record>, String> {
        let found = self.look(name, &scenario.hash(), scenario.seed)?;
        let cut_by = found.as_ref().and_then(|found| found.cut_by.as_ref());
        if let Some(before) = cut_by.filter(|before| **before != limits.to_string()) {
            return Err(format!(
                "{} is of a run that reached a limit of {before}. To run it again with other limits, delete \
                 it and the directory {name}",
                self.record_of(name).display()
            ));
        }
        Ok(found)
    }

    fn look(&self, name: &str, scenario: &str, seed: u64) -> Result<Option<Record>, String> {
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
        } else if found.scenario != scenario {
            "another scenario".to_owned()
        } else if found.seed != seed {
            // The hash leaves it out.
            format!("seed {}", found.seed)
        } else {
            return Ok(Some(found));
        };
        Err(format!(
            "{path} is of a run of {other}, so record in another directory"
        ))
    }

    /// Gives a dataset its name, and writes down how its run ended. Returns what is written there.
    ///
    /// If the run is finished already, that stays as it is. This dataset is deleted then, and also
    /// if anything goes wrong.
    pub(super) fn keep(&self, record: Record) -> Result<Record, String> {
        let name = record.name.clone();
        let result = self.publish(record);
        self.discard(&name);
        result
    }

    fn publish(&self, record: Record) -> Result<Record, String> {
        let unfinished = self.unfinished(&record.name);
        let directory = self.directory.join(&record.name);
        let cannot = |error| format!("cannot record in {}: {error}", directory.display());
        // This can take a while, so it is done before anybody has to wait.
        sync(&unfinished).map_err(cannot)?;
        let lock = self.lock()?;
        // Another process may have finished a run with this name since this one began, and that
        // dataset may have been sent away already. So it is the record that counts.
        if let Some(found) = self.look(&record.name, &record.scenario, record.seed)? {
            return Ok(found);
        }
        if let Err(error) = fs::rename(&unfinished, &directory) {
            if !directory.exists() {
                return Err(cannot(error));
            }
            // Whatever the reason was, only the same dataset may be there.
            if !has_files_of(&directory, &unfinished).map_err(cannot)? {
                return Err(format!(
                    "{} holds something else, so record in another directory",
                    directory.display()
                ));
            }
        }
        // Whoever finds the record relies on the dataset, also after a power failure.
        sync_directory(&self.directory).map_err(cannot)?;
        self.write(&record).map_err(cannot)?;
        drop(lock);
        Ok(record)
    }

    /// Waits until no other process or thread gives a dataset its name.
    fn lock(&self) -> Result<File, String> {
        let path = self.directory.join(LOCK);
        let mut options = File::options();
        let new = options.write(true).create(true).truncate(false);
        let file = new.open(&path).or_else(|_| open_to_lock(&path));
        let locked = file.and_then(|file| file.lock().map(|()| file));
        locked.map_err(|error| format!("cannot lock {}: {error}", path.display()))
    }

    /// Lets `take` have a dataset, unless `program` had it before, and then deletes it if `delete`
    /// says so. If `take` fails, the dataset stays, and the next batch tries again.
    pub(super) fn hand_over(
        &self,
        name: &str,
        scenario: &Scenario,
        program: &str,
        delete: bool,
        take: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), Left> {
        let path = self.record_of(name);
        let cannot = |error| Left::NotTaken(format!("cannot lock {}: {error}", path.display()));
        // Another process may do the same now, and only replaces this file while it has this lock.
        let _lock = lock_current(&path).map_err(cannot)?;
        let found = self.look(name, &scenario.hash(), scenario.seed);
        let found = found.map_err(Left::NotTaken)?;
        let mut record = found.ok_or_else(|| cannot(ErrorKind::NotFound.into()))?;
        let dataset = self.directory.join(name);
        // If it is gone, somebody took it, maybe this very program before it was cut short.
        if !dataset.exists() {
            return Ok(());
        }
        let had_it = record.handed_over.iter().any(|other| other == program);
        let takes_it = !had_it && !record.deleted;
        if takes_it {
            take(&dataset).map_err(Left::NotTaken)?;
            record.handed_over.push(program.to_owned());
        }
        let is_new = delete && !record.deleted;
        record.deleted |= delete;
        if takes_it || is_new {
            self.write(&record).map_err(|error| {
                Left::NotFinished(format!("cannot write {}: {error}", path.display()))
            })?;
        }
        if delete {
            remove(&dataset).map_err(|error| {
                Left::NotFinished(format!("cannot delete {}: {error}", dataset.display()))
            })?;
        }
        Ok(())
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

/// NFS only locks what is open for writing, see flock(2). Elsewhere it is enough to read it, which
/// lets several users share a directory.
fn open_to_lock(path: &Path) -> io::Result<File> {
    let file = File::options().write(true).open(path);
    match file {
        Err(error) if error.kind() == ErrorKind::PermissionDenied => File::open(path),
        file => file,
    }
}

/// Locks a file that whoever has the lock may replace by another.
fn lock_current(path: &Path) -> io::Result<File> {
    loop {
        let file = open_to_lock(path)?;
        file.lock()?;
        // If it was replaced while this waited, its lock keeps nobody out who comes later. Opening
        // it again asks a network file system too, which may remember what was there before.
        if is_one_file(&file, &File::open(path)?)? {
            return Ok(file);
        }
    }
}

/// Only Unix says it. Elsewhere, this takes them for the same.
fn is_one_file(one: &File, other: &File) -> io::Result<bool> {
    let [one, other] = [one.metadata()?, other.metadata()?];
    #[cfg(unix)]
    let is_one = {
        use std::os::unix::fs::MetadataExt as _;
        (one.dev(), one.ino()) == (other.dev(), other.ino())
    };
    #[cfg(not(unix))]
    let is_one = one.is_file() == other.is_file();
    Ok(is_one)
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
        if path != own && path.extension().is_some_and(|it| it == "lock") {
            // It may be of another user, or another process deletes it now.
            drop(clean_one(&path));
        }
    }
    Ok(())
}

/// Deletes the directory next to a lock, unless its process lives.
fn clean_one(lock_path: &Path) -> io::Result<()> {
    let lock = open_to_lock(lock_path)?;
    lock.try_lock()?;
    // If its process lives after all, because the file system does not pass on locks to other
    // machines, it must not go on with half a directory.
    let away = lock_path.with_extension("old");
    unless_gone(fs::rename(lock_path.with_extension(""), &away))?;
    remove(&away)?;
    unless_gone(fs::remove_file(lock_path))
}

/// Deletes a directory, unless it is gone.
fn remove(directory: &Path) -> io::Result<()> {
    unless_gone(fs::remove_dir_all(directory))
}

fn unless_gone(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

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
            valid: true,
            result: String::new(),
            sha256: manifest.to_owned(),
            handed_over: Vec::new(),
            deleted: false,
            cut_by: None,
        }
    }

    #[test]
    fn programs_get_a_dataset_one_after_the_other() {
        let store = Store::open(&directory("one-by-one")).unwrap();
        let example = include_str!("../../../../../scenarios/one-ping.yaml");
        let scenario = Scenario::parse(example).unwrap();
        let mut record = make(&store, "a");
        (record.scenario, record.seed) = (scenario.hash(), scenario.seed);
        store.keep(record).unwrap();
        let inside = AtomicUsize::new(0);
        let take = |dataset: &Path| {
            let others = inside.fetch_add(1, Ordering::SeqCst);
            // Some wait already when the first one writes, and others come only after that.
            thread::sleep(Duration::from_millis(20));
            let is_there = dataset.join("manifest.json").exists();
            inside.fetch_sub(1, Ordering::SeqCst);
            assert!(others == 0 && is_there);
            Ok(())
        };
        thread::scope(|scope| {
            for number in 0..16 {
                let (store, scenario, take) = (&store, &scenario, &take);
                scope.spawn(move || {
                    let name = format!("program {number}");
                    let is_last = number == 15;
                    let result = store.hand_over("run", scenario, &name, is_last, take);
                    assert!(result.is_ok());
                });
                thread::sleep(Duration::from_millis(7));
            }
        });
        assert!(!store.directory.join("run").exists());
    }

    #[test]
    fn what_another_process_finished_first_does_not_come_back() {
        let root = directory("twice");
        let [first, second] = [(); 2].map(|()| Store::open(&root).unwrap());
        let (record, same) = (make(&first, "a"), make(&second, "a"));
        first.keep(record.clone()).unwrap();
        fs::remove_dir_all(root.join("run")).unwrap();

        second.keep(same).unwrap();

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
            scope.spawn(|| second.keep(same).unwrap());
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
    fn a_record_that_appears_meanwhile_is_never_replaced() {
        let root = directory("appears");
        fs::create_dir(&root).unwrap();
        let path = root.join("run.json");
        let store = Store::open(&root).unwrap();
        let record = make(&store, "a");
        store.discard("run");
        let changed = |change: fn(&mut Record)| {
            let mut record = record.clone();
            change(&mut record);
            serde_json::to_string(&record).unwrap()
        };
        for (there, expected) in [
            (changed(|it| it.seed = 2), "of a run of seed 2"),
            (changed(|it| it.scenario = "b".into()), "another scenario"),
            (changed(|it| it.version = "0".into()), "version 0"),
            (String::new(), "does not say how a run ended"),
        ] {
            fs::write(&path, &there).unwrap();
            let error = store.keep(make(&store, "a")).unwrap_err();
            assert!(error.contains(expected), "{error}");
            assert_eq!(fs::read_to_string(&path).unwrap(), there);
            assert!(!root.join("run").exists());
            assert!(!store.unfinished("run").exists());
        }
        // The same run, only with another comment in the file. What is written there counts.
        let same = changed(|it| it.sha256 = "b".into());
        fs::write(&path, &same).unwrap();
        assert_eq!(store.keep(make(&store, "a")).unwrap().sha256, "b");
        assert_eq!(fs::read_to_string(&path).unwrap(), same);
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }

    /// Only the user who made it can write to the file, unless the tests run as root.
    #[cfg(unix)]
    #[test]
    fn a_lock_of_another_user_is_enough() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = directory("users");
        drop(Store::open(&root).unwrap());
        let mut rights = fs::metadata(root.join(LOCK)).unwrap().permissions();
        rights.set_mode(0o444);
        fs::set_permissions(root.join(LOCK), rights).unwrap();
        let store = Store::open(&root).unwrap();
        store.keep(make(&store, "a")).unwrap();
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn another_dataset_is_not_replaced() {
        let root = directory("other");
        let [first, second] = [(); 2].map(|()| Store::open(&root).unwrap());
        let (record, other) = (make(&first, "a"), make(&second, "b"));
        first.keep(record).unwrap();
        // As if the first had been killed before it wrote this down.
        fs::remove_file(root.join("run.json")).unwrap();

        let error = second.keep(other).unwrap_err();

        assert!(error.contains("holds something else"), "{error}");
        assert_eq!(fs::read(root.join("run/manifest.json")).unwrap(), b"a");
        assert!(!root.join("run.json").exists());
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
            assert_eq!(store.keep(record).is_ok(), is_same, "{table}");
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
