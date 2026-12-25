//! Records a run in a directory.

use std::collections::BTreeMap;
use std::env::consts;
use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rusty_core_dataset::Recorder;
use rusty_core_node::{NodeId, Observer};
use rusty_core_scenario::Scenario;
use rusty_core_setup::AnyNode;
use serde::Serialize;

/// A run that is being recorded.
pub(crate) struct Recording<'a> {
    directory: PathBuf,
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

/// Creates a file of a dataset.
type Create = Box<dyn FnMut(&str) -> io::Result<BufWriter<File>>>;

impl<'a> Recording<'a> {
    /// Creates the directory, which must not exist yet, so that no run is ever
    /// overwritten or mixed with another.
    pub(crate) fn start(
        directory: &Path,
        scenario: &Scenario,
        yaml: &str,
        names: &'a BTreeMap<NodeId, String>,
        addresses: &'a BTreeMap<NodeId, Ipv4Addr>,
    ) -> io::Result<Self> {
        if let Some(parent) = directory.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::create_dir(directory)?;
        let directory = directory.to_owned();
        let files = directory.clone();
        let create: Create =
            Box::new(move |name| File::create_new(files.join(name)).map(BufWriter::new));
        Ok(Self {
            recorder: Recorder::new(scenario, yaml, names, addresses, create)?,
            directory,
            started_at: SystemTime::now(),
            started: Instant::now(),
        })
    }

    /// What has to watch the run.
    pub(crate) fn observer(&mut self) -> impl Observer<AnyNode> {
        &mut self.recorder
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
