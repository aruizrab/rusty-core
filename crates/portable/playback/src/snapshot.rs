use std::fmt;
use std::io::{self, Write};

use rusty_core_dataset::{Parent, VERSION};
use rusty_core_node::Observer;
use rusty_core_setup::AnyNode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{ChangeError, Place, Playback, Recorded, StartError};

/// Version of the file. A release needs another one if [`Snapshot`] is not what it was in the
/// release before.
const FORMAT: u32 = 2;

/// A place in a run, to go on from there later or more than once.
///
/// It has the seed of the scenario, from which all test keys follow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    format: u32,
    /// The build that made it. No other one is sure to do the same.
    version: String,
    /// Where the run was.
    place: Place,
    /// The run that this one is a fork of.
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<Parent>,
    /// The text of the scenario.
    scenario: String,
    /// What was added on the way.
    actions: Vec<Recorded>,
    /// SHA-256 of all of the above, and then of the state of the run there.
    check: String,
}

/// All that every format of the file has in common.
#[derive(Deserialize)]
#[serde(expecting = "a snapshot")]
struct AnyFormat {
    format: u32,
}

/// The state of a run cannot be written down. That is a mistake in this program.
#[derive(Debug)]
pub struct SaveError(serde_json::Error);

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the state of the run cannot be saved: {}", self.0)
    }
}

impl std::error::Error for SaveError {}

/// Why a run cannot go on from a snapshot.
#[derive(Debug)]
#[non_exhaustive]
pub enum RestoreError {
    /// It is not a snapshot, or a damaged one.
    Unreadable(serde_json::Error),
    /// Its file has a format that this version does not know.
    Format(u32),
    /// Another build made it, with this version.
    Version(String),
    /// Its scenario cannot run.
    Start(StartError),
    /// Something was added that does not fit to the run.
    Action {
        /// Which of the additions, from 1.
        number: usize,
        /// What is wrong with it.
        error: ChangeError,
    },
    /// The run of its scenario never gets to its place, or its checksum does not fit.
    Changed,
    /// The state cannot be compared.
    State(SaveError),
}

impl fmt::Display for RestoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(error) => write!(f, "this is not a whole snapshot: {error}"),
            Self::Format(format) => write!(
                f,
                "the snapshot has format {format}, and this version only knows {FORMAT}"
            ),
            Self::Version(version) => write!(
                f,
                "the snapshot was made by version {version:?}, and only the same one can go on \
                 with it. This is {VERSION}"
            ),
            Self::Start(error) => write!(f, "the scenario in the snapshot cannot run: {error}"),
            Self::Action { number, error } => {
                write!(f, "change {number} in the snapshot does not fit to its run: {error}")
            }
            Self::Changed => f.write_str(
                "the snapshot was changed or damaged, or another program made it: its checksum does \
                 not fit the run of its scenario",
            ),
            Self::State(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RestoreError {}

impl Snapshot {
    /// Where the run was.
    #[must_use]
    pub const fn place(&self) -> Place {
        self.place
    }

    /// What was added to the run before it was there, in order.
    #[must_use]
    pub fn actions(&self) -> &[Recorded] {
        &self.actions
    }

    /// The text of the scenario.
    #[must_use]
    pub fn scenario(&self) -> &str {
        &self.scenario
    }

    /// The content of a file, which is JSON.
    ///
    /// # Panics
    ///
    /// Never: numbers and text always serialize.
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut json = serde_json::to_string_pretty(self).expect("numbers and text serialize");
        json.push('\n');
        json
    }

    /// SHA-256 of [the file](Snapshot::to_json) in hexadecimal, by which a fork names it.
    #[must_use]
    pub fn sha256(&self) -> String {
        hexadecimal(&Sha256::digest(self.to_json()))
    }

    /// Reads the content of a file. The file can come from anybody.
    ///
    /// # Errors
    ///
    /// If it is not a snapshot of exactly this version.
    pub fn from_json(json: &[u8]) -> Result<Self, RestoreError> {
        // A file from another version may look different, so the format comes first.
        let AnyFormat { format } =
            serde_json::from_slice(json).map_err(RestoreError::Unreadable)?;
        if format != FORMAT {
            return Err(RestoreError::Format(format));
        }
        let snapshot: Self = serde_json::from_slice(json).map_err(RestoreError::Unreadable)?;
        if snapshot.version != VERSION {
            return Err(RestoreError::Version(snapshot.version));
        }
        Ok(snapshot)
    }
}

impl Playback {
    /// Saves where the run is. This reads the whole state, to be able to check it later.
    ///
    /// # Errors
    ///
    /// Only by a mistake in this program.
    pub fn snapshot(&self) -> Result<Snapshot, SaveError> {
        let mut snapshot = Snapshot {
            format: FORMAT,
            version: VERSION.to_owned(),
            place: self.place(),
            parent: self.parent().cloned(),
            scenario: self.yaml().to_owned(),
            actions: self.actions().to_vec(),
            check: String::new(),
        };
        let mut hash = Hash(Sha256::new());
        hash.0.update(snapshot.to_json());
        // It gets many short pieces, and hashing is faster in long ones.
        let mut out = io::BufWriter::new(&mut hash);
        serde_json::to_writer(&mut out, &self.simulation().sim)
            .and_then(|()| out.flush().map_err(serde_json::Error::io))
            .map_err(SaveError)?;
        drop(out);
        snapshot.check = hexadecimal(&hash.0.finalize());
        Ok(snapshot)
    }
}

/// The way of a run to the place of a snapshot.
///
/// The run is separate, so that it stays where it is when it is there. Copying one that is far takes
/// as much memory again.
pub struct Restoring {
    snapshot: Snapshot,
}

impl Restoring {
    /// Returns a run at its beginning, and its way to the place of the snapshot.
    ///
    /// The run is only sure to be the one that was saved once [`Restoring::advance`] says so. A
    /// recorder needs its scenario and its names before that.
    ///
    /// # Errors
    ///
    /// If the scenario of the snapshot cannot run.
    pub fn start(snapshot: Snapshot) -> Result<(Playback, Self), RestoreError> {
        let mut playback = Playback::new(&snapshot.scenario).map_err(RestoreError::Start)?;
        playback.set_parent(snapshot.parent.clone());
        Ok((playback, Self { snapshot }))
    }

    /// Makes at most `most` steps, as in [`Playback::advance`], of the run that [`Restoring::start`]
    /// returned. Returns whether it is there now. `observer` sees everything that happens.
    ///
    /// It also stops right after something was added to the run again, because that can give new
    /// names to [`Simulation::names`](rusty_core_setup::Simulation::names).
    ///
    /// # Errors
    ///
    /// If the run never gets there, or is in another state there. It stays where it is then.
    pub fn advance(
        &self,
        playback: &mut Playback,
        most: u64,
        observer: &mut (impl Observer<AnyNode> + ?Sized),
    ) -> Result<bool, RestoreError> {
        let Self { snapshot } = self;
        // The run records what was added, so it knows how much of that was repeated.
        let action = snapshot.actions.get(playback.actions().len());
        let place = action.map_or(snapshot.place, |action| action.place);
        for _ in 0..most {
            let now = playback.place();
            if now == place {
                break;
            }
            // Without another step, it can still measure until the time of the place.
            let quiet = playback.next_step().is_none_or(|time| time > place.time);
            if now.steps < place.steps && !quiet {
                playback.step(observer);
            } else if now.steps == place.steps
                && quiet
                && place.settled
                && now.time <= place.time
                && place.time <= playback.end()
            {
                playback.settle_towards(place.time, observer);
            } else {
                return Err(RestoreError::Changed);
            }
        }
        if playback.place() != place {
            return Ok(false);
        }
        if let Some(action) = action {
            let done = playback.change(&action.added, observer);
            done.map_err(|error| RestoreError::Action {
                number: playback.actions().len() + 1,
                error,
            })?;
            return Ok(false);
        }
        if playback.snapshot().map_err(RestoreError::State)? != *snapshot {
            return Err(RestoreError::Changed);
        }
        Ok(true)
    }
}

fn hexadecimal(octets: &[u8]) -> String {
    let digits: Vec<_> = octets.iter().map(|octet| format!("{octet:02x}")).collect();
    digits.concat()
}

/// Hashes what is written to it.
struct Hash(Sha256);

impl Write for Hash {
    fn write(&mut self, octets: &[u8]) -> io::Result<usize> {
        self.0.update(octets);
        Ok(octets.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
