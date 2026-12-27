//! Records a run in a directory.

use std::env::consts;
use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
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
    recorder: Recorder<'a, BufWriter<File>, Create>,
    started_at: SystemTime,
    started: Instant,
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

/// Creates a file of a dataset.
pub(crate) type Create = Box<dyn FnMut(&str) -> io::Result<BufWriter<File>>>;

/// Records a simulation in a new directory while `run` runs it, and returns what that returned
/// and the checksum. `yaml` is the text of the scenario.
pub(crate) fn record<T>(
    directory: &Path,
    scenario: &Scenario,
    yaml: &str,
    simulation: &mut Simulation,
    run: impl FnOnce(&mut Simulation, &mut Recording<'_>) -> T,
) -> Result<(T, String), String> {
    let cannot_record = |error| format!("cannot record in {}: {error}", directory.display());
    let (names, addresses) = (simulation.names.clone(), simulation.addresses.clone());
    let new = |create| Recorder::new(scenario, yaml, &names, &addresses, create);
    let mut recording = Recording::start(directory, new).map_err(cannot_record)?;
    let result = run(simulation, &mut recording);
    let checksum = recording.finish().map_err(cannot_record)?;
    Ok((result, checksum))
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
        new: impl FnOnce(Create) -> io::Result<Recorder<'a, BufWriter<File>, Create>>,
    ) -> io::Result<Self> {
        let mut above = Vec::new();
        for parent in parents(directory) {
            // Only what this program made itself may ever be removed.
            match fs::create_dir(parent) {
                Ok(()) => above.push(parent.to_owned()),
                Err(_) if parent.is_dir() => {}
                Err(error) => return Err(error),
            }
        }
        fs::create_dir(directory)?;
        let directory = directory.to_owned();
        let files = directory.clone();
        let create: Create = Box::new(move |name| {
            let file = File::create_new(files.join(name))?;
            Ok(BufWriter::with_capacity(BUFFER, file))
        });
        Ok(Self {
            recorder: new(create)?,
            directory,
            above,
            started_at: SystemTime::now(),
            started: Instant::now(),
        })
    }

    /// What has to watch the run.
    pub(crate) fn observer(&mut self) -> impl Observer<AnyNode> {
        &mut self.recorder
    }

    /// The recorder, to tell it about the run.
    pub(crate) fn recorder(&mut self) -> &mut Recorder<'a, BufWriter<File>, Create> {
        &mut self.recorder
    }

    /// What went wrong, if anything did. Nothing is recorded after that.
    pub(crate) fn problem(&self) -> Option<&io::Error> {
        self.recorder.problem()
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
        for directory in above.iter().rev() {
            // Somebody else may use it by now.
            if fs::remove_dir(directory).is_err() {
                break;
            }
        }
        Ok(())
    }

    /// Completes the directory and returns the checksum of the dataset.
    pub(crate) fn finish(self) -> io::Result<String> {
        let since_1970 = self.started_at.duration_since(UNIX_EPOCH);
        let host = Host {
            started_at: since_1970.map_or(0, |time| time.as_secs()),
            seconds: self.started.elapsed().as_secs_f64(),
            os: consts::OS,
            architecture: consts::ARCH,
        };
        let host = serde_json::to_string_pretty(&host)? + "\n";
        fs::write(self.directory.join("host.json"), host)?;
        Ok(self.recorder.finish()?.checksum)
    }
}
