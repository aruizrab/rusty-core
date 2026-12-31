//! Records a run in a directory.

mod beside;
mod shelf;
mod whole;

use std::env::consts;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rusty_core_dataset::{History, Missing, News, ReachedLimit, Recorder};
use rusty_core_node::{EventId, Observer, RunEvent};
use rusty_core_playback::{Playback, Rest};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use serde::Serialize;

use crate::STACK;

use beside::Beside;
pub(crate) use beside::Queue;
pub(crate) use shelf::Shelf;
pub(crate) use whole::Unfinished;

/// A run that is being recorded.
pub(crate) struct Recording {
    directory: PathBuf,
    /// The directories above it that were made for it, from the outside to the inside.
    above: Vec<PathBuf>,
    /// `None` only while it changes.
    place: Option<Place>,
    /// Whether events are missing.
    has_gaps: bool,
    size: Size,
}

/// Where the events of a run become files.
#[expect(clippy::large_enum_variant, reason = "a run has only one")]
enum Place {
    /// On the thread of the run.
    Here(Keeper),
    Beside(Beside),
}

/// Turns the events of a run into files, until these are as large as they may get.
struct Keeper {
    recorder: Option<FileRecorder>,
    directory: PathBuf,
    started_at: SystemTime,
    started: Instant,
    size: Size,
    limit: Option<u64>,
    /// What completing it gave, if it is complete because it was full.
    full: Option<io::Result<Completed>>,
}

type FileRecorder = Recorder<BufWriter<Counted>, Create>;

/// How many octets a recording has.
#[derive(Clone, Default)]
pub(crate) struct Size {
    /// Those of its files so far.
    written: Arc<AtomicU64>,
    /// Those that are written at the end, as far as somebody has looked.
    waiting: Arc<AtomicU64>,
}

impl Size {
    pub(crate) fn octets(&self) -> u64 {
        self.written.load(Ordering::Relaxed) + self.waiting.load(Ordering::Relaxed)
    }

    /// How much memory is needed for what is written at the end, roughly. Nearly all of it are measurements,
    /// which take a fourth of what their text has.
    pub(crate) fn memory(&self) -> u64 {
        self.waiting.load(Ordering::Relaxed) / 4
    }
}

/// How to record.
#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub(crate) readers: Readers,
    /// How many octets the files may have before the recording ends.
    pub(crate) limit: Option<u64>,
    /// To record on another thread, if the system lets this program start one.
    pub(crate) beside: Option<Queue>,
    /// The first event, if the recording starts in the middle of a run.
    pub(crate) joined: Option<EventId>,
    /// Whether the directory is there already, empty and only for this recording. Then whoever made
    /// it also removes it.
    pub(crate) is_made: bool,
}

impl Options {
    /// For a simulation, of which so many go on at the same time.
    pub(crate) fn simulation(jobs: usize) -> Self {
        // A second thread needs a processor that has nothing else to do.
        let is_idle = processors() / 2 >= jobs;
        Self {
            readers: Readers::Usual,
            limit: None,
            beside: is_idle.then_some(Queue::SIMULATION),
            joined: None,
            is_made: false,
        }
    }
}

/// How many processors this program can use.
pub(crate) fn processors() -> usize {
    thread::available_parallelism().map_or(1, NonZeroUsize::get)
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
pub(crate) type Create = Box<dyn FnMut(&str) -> io::Result<BufWriter<Counted>> + Send>;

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
    /// The same without what the scenario does.
    pub(crate) apparent_problems: Vec<String>,
}

/// Records a simulation in a directory while `run` runs it, and returns what that returned and what
/// there is to say about the recording. `yaml` is the text of the scenario.
pub(crate) fn record<T>(
    directory: &Path,
    scenario: &Scenario,
    yaml: &str,
    options: &Options,
    simulation: &mut Simulation,
    run: impl FnOnce(&mut Simulation, &mut Recording) -> T,
) -> io::Result<(T, Completed)> {
    let (names, addresses) = (simulation.names.clone(), simulation.addresses.clone());
    let new = |create| Recorder::new(scenario, yaml, names, addresses, create);
    let mut recording = Recording::start(directory, options, new)?;
    let result = run(simulation, &mut recording);
    let completed = recording.finish(Some(simulation))?;
    Ok((result, completed))
}

/// Starts to record a run as it is now, in a new directory. `history` is what happened before.
pub(crate) fn join(
    directory: &Path,
    options: Options,
    run: &Playback,
    history: &History,
) -> io::Result<Recording> {
    let new = |create| {
        Recorder::join(
            history,
            run.simulation(),
            run.scenario(),
            run.yaml(),
            create,
        )
    };
    let options = Options {
        joined: Some(run.moment().next_event),
        ..options
    };
    Recording::start(directory, &options, new)
}

/// Ends a recording where the run is now.
pub(crate) fn complete(
    mut recording: Recording,
    run: &Playback,
    rest: Rest,
) -> io::Result<Completed> {
    if let Some(recorder) = recording.recorder() {
        run.describe(recorder, rest)?;
    }
    recording.finish(Some(run.simulation()))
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

impl Recording {
    /// Creates the directory, which must not exist yet unless the options say so. So no run is ever
    /// overwritten or mixed with another.
    ///
    /// `new` starts the recorder, which creates its files through what it is given.
    pub(crate) fn start(
        directory: &Path,
        options: &Options,
        new: impl FnOnce(Create) -> io::Result<FileRecorder>,
    ) -> io::Result<Self> {
        let Options {
            readers,
            limit,
            beside,
            joined,
            is_made,
        } = *options;
        let make = |it: &Path| {
            // Those above are of the user, and may hold other things.
            let readers = if it == directory {
                readers
            } else {
                Readers::Usual
            };
            create_for(readers, it)
        };
        let above = if is_made {
            Vec::new()
        } else {
            create(directory, make)?
        };
        let directory = directory.to_owned();
        let files = directory.clone();
        let size = Size::default();
        let sum = Arc::clone(&size.written);
        let create: Create = Box::new(move |name| {
            let file = File::create_new(files.join(name))?;
            let size = Arc::clone(&sum);
            Ok(BufWriter::with_capacity(BUFFER, Counted { file, size }))
        });
        let place = new(create).map(|recorder| {
            let keeper = Keeper {
                recorder: Some(recorder),
                directory: directory.clone(),
                started_at: SystemTime::now(),
                started: Instant::now(),
                size: size.clone(),
                limit,
                full: None,
            };
            match beside {
                None => Place::Here(keeper),
                Some(queue) => Beside::start(keeper, queue, joined, STACK),
            }
        });
        let place = match place {
            Ok(place) => place,
            Err(error) => {
                // What cannot be removed either is not worse than the first problem.
                if !is_made && fs::remove_dir_all(&directory).is_ok() {
                    remove_empty(&above);
                }
                return Err(error);
            }
        };
        Ok(Self {
            directory,
            above,
            place: Some(place),
            has_gaps: false,
            size,
        })
    }

    /// Where the files are.
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    /// What has to watch the run.
    pub(crate) fn observer(&mut self) -> impl Observer<AnyNode> {
        self
    }

    /// Learns what was added to the run, before that goes on.
    pub(crate) fn learn(&mut self, news: News) {
        match &mut self.place {
            Some(Place::Here(keeper)) => keeper.learn(news),
            Some(Place::Beside(beside)) => beside.learn(news),
            None => {}
        }
    }

    /// Records what was seen so far, unless that is happening already.
    pub(crate) fn flush(&mut self) {
        match &mut self.place {
            Some(Place::Beside(beside)) => beside.flush(),
            Some(Place::Here(keeper)) => keeper.measure(),
            None => {}
        }
    }

    /// Whether the next events may have to wait until others are recorded.
    pub(crate) fn is_behind(&self) -> bool {
        matches!(&self.place, Some(Place::Beside(beside)) if beside.is_behind())
    }

    /// How many octets it has, with what is written at the end. It is a moment behind, and up to
    /// 16 MiB of rows for the event table in Parquet are missing.
    pub(crate) fn octets(&self) -> u64 {
        self.size.octets()
    }

    /// To look at its size also once it is complete.
    pub(crate) fn size(&self) -> Size {
        self.size.clone()
    }

    /// Waits until everything is recorded that was seen so far. The rest is then recorded on this
    /// thread.
    fn keeper(&mut self) -> Option<&mut Keeper> {
        self.place = self.place.take().and_then(|place| match place {
            Place::Beside(beside) => beside.into_keeper().map(Place::Here),
            Place::Here(keeper) => Some(Place::Here(keeper)),
        });
        match &mut self.place {
            Some(Place::Here(keeper)) => Some(keeper),
            _ => None,
        }
    }

    /// The same, but only if it takes no time, because nothing more is recorded.
    fn ended_keeper(&mut self) -> Option<&mut Keeper> {
        match &self.place {
            Some(Place::Beside(beside)) if !beside.has_ended() => None,
            _ => self.keeper().filter(|keeper| !keeper.is_open()),
        }
    }

    /// Waits until everything is recorded that was seen so far, which can make it full.
    #[cfg(target_os = "linux")]
    pub(crate) fn catch_up(&mut self) {
        self.keeper();
    }

    /// The recorder, to tell it about the run once that has ended.
    pub(crate) fn recorder(&mut self) -> Option<&mut FileRecorder> {
        self.keeper()?.recorder.as_mut()
    }

    /// What went wrong, if anything did. Nothing is recorded after that. It can take a moment
    /// until this knows.
    pub(crate) fn problem(&mut self) -> Option<&io::Error> {
        self.ended_keeper()?.recorder.as_ref()?.problem()
    }

    /// Whether the files were as large as they may get, and what completing them gave then.
    #[cfg(target_os = "linux")]
    pub(crate) fn take_full(&mut self) -> Option<io::Result<Completed>> {
        self.ended_keeper()?.full.take()
    }

    /// Whether events are missing, because they came too fast.
    #[cfg(target_os = "linux")]
    pub(crate) const fn has_gaps(&self) -> bool {
        self.has_gaps
    }

    /// Removes the directory, which has nothing but what was recorded, and those that were made for
    /// it.
    pub(crate) fn abandon(mut self) -> io::Result<()> {
        drop(self.keeper().map(|keeper| keeper.recorder.take()));
        fs::remove_dir_all(self.directory)?;
        remove_empty(&self.above);
        Ok(())
    }

    /// Completes the directory and returns the checksum of the dataset.
    pub(crate) fn finish(mut self, end: Option<&Simulation>) -> io::Result<Completed> {
        let gone = || io::Error::other("it is complete already");
        self.keeper()
            .map_or_else(|| Err(gone()), |keeper| keeper.finish(end))
    }
}

impl Observer<AnyNode> for &mut Recording {
    fn wants_events(&self) -> bool {
        match &self.place {
            Some(Place::Here(keeper)) => keeper.is_open(),
            Some(Place::Beside(beside)) => beside.wants_events(),
            None => false,
        }
    }

    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match &mut self.place {
            Some(Place::Here(keeper)) => keeper.event(event),
            Some(Place::Beside(beside)) => {
                self.has_gaps |= !beside.event(event);
            }
            None => {}
        }
    }
}

impl Keeper {
    /// Whether it records what comes next.
    fn is_open(&self) -> bool {
        let recorder = self.recorder.as_ref();
        recorder.is_some_and(|recorder| recorder.problem().is_none())
    }

    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let Some(recorder) = &mut self.recorder {
            recorder.event(event);
            if let Some(limit) = self.limit.filter(|_| self.is_full()) {
                if let Some(recorder) = &mut self.recorder {
                    recorder.reached(ReachedLimit::RecordingOctets(limit));
                }
                self.full = Some(self.finish(None));
            }
        }
    }

    fn learn(&mut self, news: News) {
        if let Some(recorder) = &mut self.recorder {
            recorder.learn(news);
        }
    }

    fn missed(&mut self, missing: Missing) {
        if let Some(recorder) = &mut self.recorder {
            recorder.missed(missing);
        }
    }

    /// Whether its files have as many octets as they may, with what is written at the end and grows
    /// with the run. Up to 16 MiB of rows for the event table in Parquet, and little else, are not
    /// counted.
    fn is_full(&self) -> bool {
        self.limit.is_some_and(|limit| {
            let size = self.size.written.load(Ordering::Relaxed);
            let recorder = self.recorder.as_ref();
            recorder.is_some_and(|it| it.problem().is_none() && size + it.waiting() >= limit)
        })
    }

    /// Lets others know how much is written at the end.
    fn measure(&self) {
        if let Some(recorder) = &self.recorder {
            (self.size.waiting).store(recorder.waiting(), Ordering::Relaxed);
        }
    }

    /// Completes the files, unless that has happened already.
    fn finish(&mut self, end: Option<&Simulation>) -> io::Result<Completed> {
        let recorder = self.recorder.take();
        let recorder = recorder.ok_or_else(|| io::Error::other("it is complete already"))?;
        let since_1970 = self.started_at.duration_since(UNIX_EPOCH);
        let host = Host {
            started_at: since_1970.map_or(0, |time| time.as_secs()),
            seconds: self.started.elapsed().as_secs_f64(),
            os: consts::OS,
            architecture: consts::ARCH,
        };
        let host = serde_json::to_string_pretty(&host)? + "\n";
        fs::write(self.directory.join("host.json"), host)?;
        let dataset = recorder.finish(end)?;
        self.size.waiting.store(0, Ordering::Relaxed);
        Ok(Completed {
            checksum: dataset.checksum,
            problems: dataset.problems,
            apparent_problems: dataset.apparent_problems,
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
