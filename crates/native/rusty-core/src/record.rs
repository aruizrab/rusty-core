//! Records a run in a directory.

use std::env::consts;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rusty_core_dataset::Recorder;
use rusty_core_node::Observer;
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Simulation};
use serde::Serialize;

/// A run that is being recorded.
pub(crate) struct Recording<'a> {
    directory: PathBuf,
    /// The directories above it that were made for it, from the outside to the inside.
    above: Vec<PathBuf>,
    recorder: Recorder<'a, BufWriter<Counted>, Create>,
    started_at: SystemTime,
    started: Instant,
    /// How many octets its files have so far.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(dead_code, reason = "only a run in real time can have any length")
    )]
    size: Arc<AtomicU64>,
}

/// A file that adds what is written to it to the size of the recording.
pub(crate) struct Counted {
    file: File,
    size: Arc<AtomicU64>,
}

impl Write for Counted {
    fn write(&mut self, octets: &[u8]) -> io::Result<usize> {
        let written = self.file.write(octets)?;
        self.size.fetch_add(written as u64, Ordering::Relaxed);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// The content of `host.json`: what differs between two runs that are otherwise the
/// same. The manifest does not mention this file.
#[derive(Serialize)]
struct Host {
    /// Seconds since 1970.
    started_at: u64,
    seconds: f64,
    os: &'static str,
    architecture: &'static str,
}

/// Octets that are written to a file at once.
const BUFFER: usize = 1 << 16;

/// How often a directory is tried again that somebody else removes at the same time.
const ATTEMPTS: u32 = 10;

/// Creates a file of a dataset.
pub(crate) type Create = Box<dyn FnMut(&str) -> io::Result<BufWriter<Counted>>>;

/// Creates a directory, which must not exist yet, and those above it that are missing. Returns
/// these, from the outside to the inside. `make` creates one directory.
fn create(
    directory: &Path,
    mut make: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<Vec<PathBuf>> {
    let mut attempts = 0;
    loop {
        let mut above = Vec::new();
        let mut result = Ok(());
        for parent in parents(directory) {
            // Only what this program made itself may ever be removed.
            let Err(error) = make(parent) else {
                above.push(parent.to_owned());
                continue;
            };
            result = match fs::metadata(parent) {
                Ok(found) if found.is_dir() => continue,
                // It was there a moment ago.
                Err(gone) if error.kind() == io::ErrorKind::AlreadyExists => Err(gone),
                _ => Err(error),
            };
            break;
        }
        let Err(error) = result.and_then(|()| make(directory)) else {
            return Ok(above);
        };
        remove_empty(&above);
        attempts += 1;
        // Another run may have removed a directory that it made, just before it was used here.
        if error.kind() != io::ErrorKind::NotFound || attempts == ATTEMPTS {
            return Err(error);
        }
    }
}

/// Removes directories, given from the outside to the inside, unless somebody else uses them by now.
fn remove_empty(directories: &[PathBuf]) {
    for directory in directories.iter().rev() {
        if fs::remove_dir(directory).is_err() {
            break;
        }
    }
}

/// What there is to say about a complete recording.
pub(crate) struct Completed {
    /// SHA-256 of the manifest.
    pub(crate) checksum: String,
    /// Why the dataset is not valid. Empty if it is.
    pub(crate) problems: Vec<String>,
}

/// Records a simulation in a new directory while `run` runs it, and returns what that returned
/// and what there is to say about the recording. `yaml` is the text of the scenario.
pub(crate) fn record<T>(
    directory: &Path,
    scenario: &Scenario,
    yaml: &str,
    simulation: &mut Simulation,
    run: impl FnOnce(&mut Simulation, &mut Recording<'_>) -> T,
) -> Result<(T, Completed), String> {
    let cannot_record = |error| format!("cannot record in {}: {error}", directory.display());
    let (names, addresses) = (simulation.names.clone(), simulation.addresses.clone());
    let new = |create| Recorder::new(scenario, yaml, &names, &addresses, create);
    let mut recording = Recording::start(directory, Readers::Usual, new).map_err(cannot_record)?;
    let result = run(simulation, &mut recording);
    let completed = recording.finish(Some(simulation)).map_err(cannot_record)?;
    Ok((result, completed))
}

/// Who can read a recording.
#[derive(Clone, Copy)]
pub(crate) enum Readers {
    /// Those that the system of the user lets read new files.
    Usual,
    /// Only the user, because it is about people.
    #[cfg(target_os = "linux")]
    OnlyUser,
}

/// Creates a directory that only these can open. Nobody else reaches the files in it then.
fn create_for(readers: Readers, directory: &Path) -> io::Result<()> {
    match readers {
        Readers::Usual => fs::create_dir(directory),
        #[cfg(target_os = "linux")]
        Readers::OnlyUser => {
            use std::os::unix::fs::DirBuilderExt as _;
            fs::DirBuilder::new().mode(0o700).create(directory)
        }
    }
}

/// The directories above this one, from the outside to the inside.
fn parents(directory: &Path) -> impl Iterator<Item = &Path> {
    let parents: Vec<_> = directory.ancestors().skip(1).collect();
    let parents = parents.into_iter().rev();
    parents.filter(|parent| !parent.as_os_str().is_empty())
}

impl<'a> Recording<'a> {
    /// Creates the directory, which must not exist yet, so that no run is ever
    /// overwritten or mixed with another.
    ///
    /// `new` starts the recorder, which creates its files through what it is given.
    pub(crate) fn start(
        directory: &Path,
        readers: Readers,
        new: impl FnOnce(Create) -> io::Result<Recorder<'a, BufWriter<Counted>, Create>>,
    ) -> io::Result<Self> {
        let above = create(directory, |it| {
            // Those above are of the user, and may hold other things.
            let readers = if it == directory {
                readers
            } else {
                Readers::Usual
            };
            create_for(readers, it)
        })?;
        let directory = directory.to_owned();
        let files = directory.clone();
        let size = Arc::<AtomicU64>::default();
        let sum = Arc::clone(&size);
        let create: Create = Box::new(move |name| {
            let file = File::create_new(files.join(name))?;
            let size = Arc::clone(&sum);
            Ok(BufWriter::with_capacity(BUFFER, Counted { file, size }))
        });
        let recorder = match new(create) {
            Ok(recorder) => recorder,
            Err(error) => {
                // What cannot be removed either is not worse than the first problem.
                if fs::remove_dir_all(&directory).is_ok() {
                    remove_empty(&above);
                }
                return Err(error);
            }
        };
        Ok(Self {
            recorder,
            directory,
            above,
            started_at: SystemTime::now(),
            started: Instant::now(),
            size,
        })
    }

    /// What has to watch the run.
    pub(crate) fn observer(&mut self) -> impl Observer<AnyNode> {
        &mut self.recorder
    }

    /// The recorder, to tell it about the run.
    pub(crate) fn recorder(&mut self) -> &mut Recorder<'a, BufWriter<Counted>, Create> {
        &mut self.recorder
    }

    /// What went wrong, if anything did. Nothing is recorded after that.
    pub(crate) fn problem(&self) -> Option<&io::Error> {
        self.recorder.problem()
    }

    /// How many octets its files have so far, with what is written at the end and grows with the
    /// run. Up to 16 MiB of rows for the event table in Parquet, and little else, are not counted.
    #[cfg(target_os = "linux")]
    pub(crate) fn size(&self) -> u64 {
        self.size.load(Ordering::Relaxed) + self.recorder.waiting()
    }

    /// Removes the directory, which has nothing but what was recorded, and those that were made for
    /// it.
    pub(crate) fn abandon(self) -> io::Result<()> {
        let Self {
            recorder,
            directory,
            above,
            ..
        } = self;
        drop(recorder);
        fs::remove_dir_all(directory)?;
        remove_empty(&above);
        Ok(())
    }

    /// Completes the directory and returns the checksum of the dataset.
    pub(crate) fn finish(self, end: Option<&Simulation>) -> io::Result<Completed> {
        let since_1970 = self.started_at.duration_since(UNIX_EPOCH);
        let host = Host {
            started_at: since_1970.map_or(0, |time| time.as_secs()),
            seconds: self.started.elapsed().as_secs_f64(),
            os: consts::OS,
            architecture: consts::ARCH,
        };
        let host = serde_json::to_string_pretty(&host)? + "\n";
        fs::write(self.directory.join("host.json"), host)?;
        let dataset = self.recorder.finish(end)?;
        Ok(Completed {
            checksum: dataset.checksum,
            problems: dataset.problems,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Creates a directory below one of another run, which removes that one right after it was
    /// found here, or, with `is_late`, once it was looked at.
    fn create_below_a_removed_one(name: &str, is_late: bool) {
        let root = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let parent = root.join("parent");
        fs::create_dir_all(&parent).unwrap();
        let directory = parent.join("run");
        let mut removes = true;

        let above = create(&directory, |it| {
            if is_late && it == directory && std::mem::take(&mut removes) {
                fs::remove_dir(&parent).unwrap();
            }
            let result = fs::create_dir(it);
            if !is_late && it == parent && std::mem::take(&mut removes) {
                fs::remove_dir(&parent).unwrap();
            }
            result
        });

        assert_eq!(above.unwrap(), [parent]);
        assert!(directory.is_dir());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_parent_that_goes_away_once_it_was_found_is_made_again() {
        create_below_a_removed_one("removed-early", false);
    }

    #[test]
    fn a_parent_that_goes_away_before_it_is_used_is_made_again() {
        create_below_a_removed_one("removed-late", true);
    }
}
