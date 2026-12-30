//! The manifest, and the checksums in it.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::io::{self, Write};
use std::time::Duration;

use rusty_core_node::{EventId, HideKeys, RunEvent, Time};
use rusty_core_scenario::{LiveCapture, Scenario, TableFormat};
use rusty_core_setup::Simulation;
use serde::{Deserialize, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::tables::{self, parquet};
use crate::version::{COMMIT, VERSION};

/// Version of the layout of the directory and of the files that are JSON. It changes when a reader
/// of the old layout would go wrong. A new file or a new key does not change it.
const FORMAT: u32 = 1;

/// A moment between two events of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moment {
    /// The virtual time in nanoseconds.
    #[serde(rename = "time_ns")]
    pub time: Time,
    /// The number of the next event. Every event before has a lower one.
    pub next_event: EventId,
}

impl Moment {
    /// Where a run is.
    #[must_use]
    pub fn of(simulation: &Simulation) -> Self {
        Self {
            time: simulation.sim.now(),
            next_event: simulation.sim.next_event(),
        }
    }
}

/// The run that another one was forked from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parent {
    /// SHA-256 of the snapshot of it, in hexadecimal.
    pub snapshot: String,
    /// Up to when the two are the same.
    pub until: Moment,
}

/// What a run or its recording had to stay within, and did not. Whoever started the run chose it, or the program
/// did. The numbers are the limits, not what there was.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReachedLimit {
    /// How many events there may be.
    Events(u64),
    /// For how long it may go on, in real time. This one strikes at another place each time.
    #[serde(serialize_with = "as_seconds")]
    Seconds(Duration),
    /// How much memory it may take, roughly.
    MemoryOctets(u64),
    /// How many messages and timers may wait for their time.
    Waiting(u64),
    /// How large the recording may get.
    RecordingOctets(u64),
    /// How much of the disk has to stay free.
    FreeDiskOctets(u64),
}

impl fmt::Display for ReachedLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Events(1) => f.write_str("1 event"),
            Self::Events(count) => write!(f, "{count} events"),
            Self::Seconds(time) => write!(f, "{} s of real time", time.as_secs_f64()),
            Self::MemoryOctets(octets) => write!(f, "{} of memory", Octets(octets)),
            Self::Waiting(count) => write!(f, "{count} messages and timers that wait"),
            Self::RecordingOctets(octets) => write!(f, "{} for a recording", Octets(octets)),
            Self::FreeDiskOctets(octets) => {
                write!(f, "{} of the disk that stay free", Octets(octets))
            }
        }
    }
}

struct Octets(u64);

impl fmt::Display for Octets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(octets) = *self;
        let units = [("GiB", 30), ("MiB", 20), ("KiB", 10)];
        let whole = |(_, shift): &(&str, u32)| octets > 0 && octets.trailing_zeros() >= *shift;
        match units.into_iter().find(whole) {
            Some((unit, shift)) => write!(f, "{} {unit}", octets >> shift),
            None => write!(f, "{octets} octets"),
        }
    }
}

fn as_seconds<S: Serializer>(time: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_f64(time.as_secs_f64())
}

/// Events in a row that were not recorded, because the run did not wait for that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Missing {
    /// The first of them.
    first_event: EventId,
    last_event: EventId,
    /// How many there are. Those between the first and the last that have measurements are recorded.
    events: u64,
    /// When the first and the last happened, in nanoseconds.
    from_ns: Time,
    until_ns: Time,
}

impl Missing {
    /// Only this event is missing.
    #[must_use]
    pub const fn new<M: HideKeys, T, E>(event: &RunEvent<'_, M, T, E>) -> Self {
        Self {
            first_event: event.id,
            last_event: event.id,
            events: 1,
            from_ns: event.time,
            until_ns: event.time,
        }
    }

    /// How many there are.
    pub(crate) const fn events(&self) -> u64 {
        self.events
    }

    /// The last of them.
    #[must_use]
    pub const fn last_event(&self) -> EventId {
        self.last_event
    }

    /// This event is missing too. It came after those before.
    pub const fn add<M: HideKeys, T, E>(&mut self, event: &RunEvent<'_, M, T, E>) {
        self.last_event = event.id;
        self.until_ns = event.time;
        self.events += 1;
    }
}

/// The content of `manifest.json`. Nothing in it may depend on where or when the
/// scenario runs.
#[derive(Serialize)]
pub(crate) struct Manifest {
    format: u32,
    /// [`VERSION`].
    version: &'static str,
    /// [`COMMIT`].
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<&'static str>,
    /// [`Scenario::hash`]. Only a simulation has a scenario and a seed.
    #[serde(skip_serializing_if = "Option::is_none")]
    scenario: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
    /// Says so if the same version cannot make the same dataset again.
    #[serde(skip_serializing_if = "Clone::clone")]
    repeatable: bool,
    /// Whether permanent identities are replaced by others.
    #[serde(skip_serializing_if = "is_false")]
    replaced_identities: bool,
    /// Whether the packets of phones are zeros.
    #[serde(skip_serializing_if = "is_false")]
    hidden_user_packets: bool,
    /// Where the run was forked from another one, if it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) parent: Option<Parent>,
    /// Where the recording started, if that was not at the start of the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) started: Option<Moment>,
    /// Where the recording ended, if the run could go on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ended: Option<Moment>,
    /// Where somebody stopped it, if that was before the scenario ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) stopped: Option<Moment>,
    /// The limit at which that was, if it was at one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reached_limit: Option<ReachedLimit>,
    /// How often somebody added something to it, if anybody did.
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) changes: usize,
    /// Which events are missing, if any are.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) missing: Vec<Missing>,
    tables: Tables,
    /// Every other file of the dataset, by name.
    files: BTreeMap<&'static str, FileEntry>,
}

/// What somebody has to know about the event tables to read or repeat them.
#[derive(Serialize)]
struct Tables {
    /// [`tables::SCHEMA`].
    schema: u32,
    /// The program that wrote the Parquet file, if there is one. Another version of it gives
    /// other octets.
    #[serde(skip_serializing_if = "Option::is_none")]
    parquet_writer: Option<&'static str>,
}

#[derive(Serialize)]
pub(crate) struct FileEntry {
    octets: u64,
    sha256: String,
}

impl Manifest {
    pub(crate) fn new(scenario: &Scenario) -> Self {
        Self {
            scenario: Some(scenario.hash()),
            seed: Some(scenario.seed),
            repeatable: true,
            ..Self::empty(&scenario.capture.tables)
        }
    }

    /// For a run with radios outside, which nobody can repeat.
    pub(crate) fn live(capture: &LiveCapture) -> Self {
        Self {
            replaced_identities: !capture.real_identities,
            hidden_user_packets: !capture.user_packets,
            ..Self::empty(&capture.tables)
        }
    }

    /// `formats` are those of the event table.
    fn empty(formats: &[TableFormat]) -> Self {
        Self {
            format: FORMAT,
            version: VERSION,
            commit: COMMIT,
            scenario: None,
            seed: None,
            repeatable: false,
            replaced_identities: false,
            hidden_user_packets: false,
            parent: None,
            started: None,
            ended: None,
            stopped: None,
            reached_limit: None,
            changes: 0,
            missing: Vec::new(),
            tables: Tables {
                schema: tables::SCHEMA,
                parquet_writer: (formats.contains(&TableFormat::Parquet))
                    .then_some(parquet::WRITER),
            },
            files: BTreeMap::new(),
        }
    }

    pub(crate) fn add(&mut self, name: &'static str, entry: FileEntry) {
        self.files.insert(name, entry);
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde calls it like this"
)]
fn is_false(value: &bool) -> bool {
    !value
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde calls it like this"
)]
const fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// Counts and hashes what passes through it.
pub(crate) struct Hashing<W> {
    out: W,
    octets: u64,
    hash: Sha256,
}

impl<W: Write> Hashing<W> {
    pub(crate) fn new(out: W) -> Self {
        Self {
            out,
            octets: 0,
            hash: Sha256::new(),
        }
    }

    /// Makes sure that everything is written.
    pub(crate) fn finish(mut self) -> io::Result<(W, FileEntry)> {
        self.out.flush()?;
        let mut sha256 = String::new();
        for octet in self.hash.finalize() {
            write!(sha256, "{octet:02x}").expect("writing to a string never fails");
        }
        let octets = self.octets;
        Ok((self.out, FileEntry { octets, sha256 }))
    }
}

impl FileEntry {
    pub(crate) fn into_sha256(self) -> String {
        self.sha256
    }
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, octets: &[u8]) -> io::Result<usize> {
        let written = self.out.write(octets)?;
        self.octets += written as u64;
        self.hash.update(&octets[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}
