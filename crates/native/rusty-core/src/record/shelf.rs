//! Records the runs of the control API, side by side in one directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rusty_core_control::{self as control, Code, Error, Recorded, RecordingLimits, State};
use rusty_core_dataset::{History, News, ReachedLimit};
use rusty_core_node::{Observer as _, RunEvent};
use rusty_core_playback::{Playback, Rest};
use rusty_core_scenario::RecordingsConfiguration;
use rusty_core_setup::{Event, Message, Timer};
use rusty_core_types::collections::BTreeMap;

use crate::warn;

use super::{Options, Recording, complete, join};

/// What the names of recordings start with, before their number.
const NAME: &str = "recording-";
/// With less space than this, it makes no sense to start one, unless each may only have less.
const LEAST: u64 = 1 << 20;
/// How often somebody else can take the next name before this gives up.
const ATTEMPTS: usize = 100;
/// Names with a higher number are not from here, because nobody makes as many recordings.
const HIGHEST: u64 = u32::MAX as u64;

/// Where the recordings are, and how much they may take.
pub(crate) struct Shelf {
    directory: PathBuf,
    limits: RecordingLimits,
    /// How much of the disk has to stay free.
    keep_free: u64,
    /// The number of the newest recording. No other gets it, also once somebody has deleted that one.
    newest: u64,
    open: Open,
}

/// The recordings that go on, and how large they may become.
#[derive(Clone, Default)]
struct Open(Arc<Mutex<BTreeMap<String, u64>>>);

impl Open {
    fn get(&self) -> MutexGuard<'_, BTreeMap<String, u64>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Shelf {
    /// Makes the directory if it is not there.
    ///
    /// # Errors
    ///
    /// If there can be no recordings in it.
    pub(crate) fn new(
        directory: PathBuf,
        configuration: &RecordingsConfiguration,
    ) -> io::Result<Self> {
        if let Err(error) = fs::create_dir_all(&directory) {
            let is_there = error.kind() == io::ErrorKind::AlreadyExists;
            let why = "it is a file, or a link that leads nowhere";
            return Err(if is_there {
                io::Error::new(error.kind(), why)
            } else {
                error
            });
        }
        fs::read_dir(&directory)?;
        // Only an attempt shows it, because some file systems refuse what the permissions allow.
        let attempt = directory.join(format!(".rusty-core-{}", std::process::id()));
        // It is there already if a core in another container tries the same, or one was killed here.
        let unless = |kind, done: io::Result<()>| match done {
            Err(error) if error.kind() == kind => Ok(()),
            done => done,
        };
        unless(io::ErrorKind::AlreadyExists, fs::create_dir(&attempt))?;
        unless(io::ErrorKind::NotFound, fs::remove_dir(&attempt))?;
        Ok(Self {
            directory,
            limits: RecordingLimits {
                each: configuration.size_limit,
                all: configuration.total_limit,
            },
            keep_free: configuration.keep_free,
            newest: 0,
            open: Open::default(),
        })
    }

    /// Without the path, because only the owner of the core chose it. The owner learns it here.
    fn cannot_record(&self, error: &io::Error) -> Error {
        let directory = self.directory.display();
        warn(format_args!("cannot record in {directory}: {error}"));
        Error::new(Code::Internal, format!("cannot record: {error}"))
    }

    /// How large the next recording may become. Those that go on count with all that they may still
    /// take, and everything else in the directory with what it has.
    fn room(&self) -> Result<u64, Error> {
        fs::create_dir_all(&self.directory).map_err(|error| self.cannot_record(&error))?;
        if !has_free(&self.directory, self.keep_free).map_err(|error| self.cannot_record(&error))? {
            let least = self.keep_free >> 20;
            return Err(full(format!(
                "less than {least} MiB of the disk are free, which have to stay so"
            )));
        }
        let mut used = 0_u64;
        let open = self.open.get();
        for entry in fs::read_dir(&self.directory).map_err(|error| self.cannot_record(&error))? {
            let entry = entry.map_err(|error| self.cannot_record(&error))?;
            let limit = entry.file_name().to_str().and_then(|it| open.get(it));
            let size = match limit {
                Some(&limit) => limit,
                None => size(&entry).map_err(|error| self.cannot_record(&error))?,
            };
            used = used.saturating_add(size);
        }
        let RecordingLimits { each, all } = self.limits;
        let room = all.saturating_sub(used).min(each);
        if room < LEAST.min(each) {
            return Err(full(format!(
                "all recordings together may take {} MiB, and nothing is left of that. Each one that \
                 goes on counts with all that it may take, so end one, or ask whoever started the \
                 core to delete some",
                all >> 20
            )));
        }
        Ok(room)
    }

    /// The first number that no recording has or had, as far as this core or the directory knows.
    fn next(&self) -> io::Result<u64> {
        let mut next = self.newest.saturating_add(1);
        for entry in fs::read_dir(&self.directory)? {
            let name = entry?.file_name();
            let number = name.to_str().and_then(|name| name.strip_prefix(NAME));
            let number = number.and_then(|number| number.parse::<u64>().ok());
            let number = number.filter(|&number| number < HIGHEST);
            next = next.max(number.map_or(0, |number| number + 1));
        }
        Ok(next)
    }
}

impl control::Recordings for Shelf {
    fn limits(&self) -> RecordingLimits {
        self.limits
    }

    fn start(
        &mut self,
        run: &Playback,
        history: &History,
        most: Option<u64>,
    ) -> Result<Box<dyn control::Recording>, Error> {
        let limit = self.room()?.min(most.unwrap_or(u64::MAX));
        let options = Options::simulation(1);
        for number in (self.next().map_err(|error| self.cannot_record(&error))?..).take(ATTEMPTS) {
            let name = format!("{NAME}{number}");
            let directory = self.directory.join(&name);
            match join(&directory, options, run, history) {
                Ok(recording) => {
                    // What there is now can be large.
                    if recording.octets() >= limit {
                        recording
                            .abandon()
                            .map_err(|error| self.cannot_record(&error))?;
                        return Err(full(format!(
                            "the list of what there is alone goes beyond the {limit} octets that \
                             the recording may have"
                        )));
                    }
                    let place = Same::new(recording.directory());
                    let place = place.map_err(|error| self.cannot_record(&error))?;
                    self.newest = number;
                    self.open.get().insert(name.clone(), limit);
                    return Ok(Box::new(Reel {
                        recording: Some(recording),
                        limit,
                        keep_free: self.keep_free,
                        name,
                        directory,
                        place,
                        open: self.open.clone(),
                        reached: None,
                    }));
                }
                // Another program that records here was faster.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(self.cannot_record(&error)),
            }
        }
        let message = "others take every name for a recording".to_owned();
        Err(Error::new(Code::Internal, message))
    }
}

/// One of the recordings, while it goes on.
struct Reel {
    /// `None` only while it ends.
    recording: Option<Recording>,
    limit: u64,
    keep_free: u64,
    name: String,
    directory: PathBuf,
    place: Same,
    open: Open,
    /// The limit that it has reached.
    reached: Option<ReachedLimit>,
}

impl control::Recording for Reel {
    fn name(&self) -> &str {
        &self.name
    }

    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let Some(mut recording) = self.recording.as_mut()
            && recording.wants_events()
        {
            recording.event(event);
        }
    }

    fn learn(&mut self, news: News) {
        if let Some(recording) = &mut self.recording {
            recording.learn(news);
        }
    }

    fn rest(&mut self) {
        if let Some(recording) = &mut self.recording {
            recording.flush();
        }
    }

    fn is_behind(&self) -> bool {
        self.recording.as_ref().is_some_and(Recording::is_behind)
    }

    fn octets(&self) -> u64 {
        self.recording.as_ref().map_or(0, Recording::octets)
    }

    fn state(&mut self) -> State {
        let Some(recording) = &mut self.recording else {
            return State::Failed;
        };
        if recording.problem().is_some() {
            return State::Failed;
        }
        if recording.octets() >= self.limit {
            self.reached = Some(ReachedLimit::RecordingOctets(self.limit));
        } else if !has_free(recording.directory(), self.keep_free).unwrap_or(true) {
            // If nobody can tell, writing will fail once the disk is full.
            self.reached = Some(ReachedLimit::FreeDiskOctets(self.keep_free));
        }
        match self.reached {
            Some(_) => State::Full,
            None => State::Open,
        }
    }

    fn finish(mut self: Box<Self>, run: &Playback, rest: Rest) -> Result<Recorded, String> {
        let recorded = self.end(run, rest);
        if let Err(problem) = &recorded {
            // Whoever can solve that may not be the one who makes the calls.
            let directory = self.directory.display();
            warn(format_args!(
                "the recording in {directory} failed: {problem}"
            ));
        }
        recorded
    }
}

impl Reel {
    fn end(&mut self, run: &Playback, rest: Rest) -> Result<Recorded, String> {
        let recording = self.recording.take();
        let mut recording = recording.ok_or_else(|| "it has ended already".to_owned())?;
        // It would complete the recording of somebody else who has the same name now.
        if !self.place.is_still(recording.directory()) {
            return Err("cannot write it: its directory is gone".to_owned());
        }
        if let Some((limit, recorder)) = self.reached.zip(recording.recorder()) {
            recorder.reached(limit);
        }
        let size = recording.size();
        let completed = complete(recording, run, rest);
        let completed = completed.map_err(|error| format!("cannot write it: {error}"))?;
        Ok(Recorded {
            sha256: completed.checksum,
            invalid: completed.apparent_problems,
            octets: size.octets(),
        })
    }
}

/// From now on, only what it has counts.
impl Drop for Reel {
    fn drop(&mut self) {
        self.open.get().remove(&self.name);
    }
}

/// A directory, to find out whether another one has its name now.
struct Same {
    /// As long as it is open, the system gives its number to no other.
    #[cfg(unix)]
    directory: fs::File,
}

impl Same {
    #[cfg_attr(
        not(unix),
        expect(clippy::unnecessary_wraps, reason = "elsewhere, this can fail")
    )]
    fn new(directory: &Path) -> io::Result<Self> {
        #[cfg(not(unix))]
        let _ = directory;
        Ok(Self {
            #[cfg(unix)]
            directory: fs::File::open(directory)?,
        })
    }

    #[cfg(unix)]
    fn is_still(&self, path: &Path) -> bool {
        use std::os::unix::fs::MetadataExt as _;
        let [now, before] = [fs::metadata(path), self.directory.metadata()]
            .map(|data| data.map(|data| (data.dev(), data.ino())).ok());
        now.is_some() && now == before
    }

    /// Nobody looks here, where a directory with open files cannot be deleted.
    #[cfg(not(unix))]
    #[expect(clippy::unused_self, reason = "elsewhere, it has something")]
    fn is_still(&self, _: &Path) -> bool {
        true
    }
}

fn full(why: String) -> Error {
    Error::new(Code::ResourceExhausted, why)
}

/// How many octets a file has, or all files in a directory. It follows no links, and leaves out what
/// it may not look into, such as `lost+found` on a disk of its own.
fn size(entry: &fs::DirEntry) -> io::Result<u64> {
    let Some(metadata) = if_visible(entry.metadata())? else {
        return Ok(0);
    };
    if !metadata.is_dir() {
        return Ok(metadata.len());
    }
    let mut sum = 0_u64;
    for entry in if_visible(fs::read_dir(entry.path()))?
        .into_iter()
        .flatten()
    {
        sum = sum.saturating_add(size(&entry?)?);
    }
    Ok(sum)
}

/// `None` if somebody deletes it at the moment, or only others may look at it.
fn if_visible<T>(found: io::Result<T>) -> io::Result<Option<T>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(error) => match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => Ok(None),
            _ => Err(error),
        },
    }
}

/// Whether this program can still write as many octets where the directory is.
#[cfg(unix)]
fn has_free(directory: &Path, octets: u64) -> io::Result<bool> {
    let disk = rustix::fs::statvfs(directory)?;
    Ok(disk.f_bavail.saturating_mul(disk.f_frsize) >= octets)
}

/// Nobody looks here.
#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps, reason = "elsewhere, this can fail")]
fn has_free(_: &Path, _: u64) -> io::Result<bool> {
    Ok(true)
}

#[cfg(test)]
mod tests {
    use rusty_core_control::Recordings as _;
    use rusty_core_playback::Until;
    use rusty_core_setup::AnyNode;

    use super::*;

    const PING: &str = include_str!("../../../../../scenarios/one-ping.yaml");
    const TRAFFIC: &str = include_str!("../../../../../scenarios/traffic.yaml");
    const MEBIBYTE: u64 = 1 << 20;

    /// A shelf in a directory that does not exist yet.
    fn shelf(name: &str, each: u64, all: u64) -> Shelf {
        let name = format!("rusty-core-shelf-{name}-{}", std::process::id());
        Shelf {
            directory: std::env::temp_dir().join(name).join("runs"),
            limits: RecordingLimits { each, all },
            keep_free: 0,
            newest: 0,
            open: Open::default(),
        }
    }

    fn remove(shelf: &Shelf) {
        fs::remove_dir_all(shelf.directory.parent().unwrap()).unwrap();
    }

    fn run(yaml: &str) -> (Playback, History) {
        let run = Playback::new(yaml).unwrap();
        let history = History::new(run.scenario(), run.simulation());
        (run, history)
    }

    fn start(shelf: &mut Shelf) -> Result<Box<dyn control::Recording>, Error> {
        let (run, history) = run(PING);
        shelf.start(&run, &history, None)
    }

    #[test]
    fn names_go_up_also_after_some_are_gone() {
        let mut shelf = shelf("names", 100 * MEBIBYTE, 100_000 * MEBIBYTE);
        let first = start(&mut shelf).unwrap();
        assert_eq!(first.name(), "recording-1");
        // What others put there is not touched, and has no number.
        fs::create_dir(shelf.directory.join("recording-7")).unwrap();
        fs::write(shelf.directory.join("recording-x"), "").unwrap();
        fs::write(shelf.directory.join("notes"), "").unwrap();
        let second = start(&mut shelf).unwrap();
        assert_eq!(second.name(), "recording-8");
        let (run, _) = run(PING);
        first.finish(&run, Rest::Never).unwrap();
        fs::remove_dir_all(shelf.directory.join("recording-1")).unwrap();
        assert_eq!(start(&mut shelf).unwrap().name(), "recording-9");
        // Also after the newest is gone, whether it goes on or not.
        let tenth = start(&mut shelf).unwrap();
        for name in ["recording-9", "recording-10"] {
            fs::remove_dir_all(shelf.directory.join(name)).unwrap();
        }
        assert_eq!(start(&mut shelf).unwrap().name(), "recording-11");
        assert_eq!(tenth.name(), "recording-10");
        // Nobody has made that many, and the numbers must not begin again after them.
        for number in [HIGHEST, u64::MAX - 1, u64::MAX] {
            fs::create_dir(shelf.directory.join(format!("{NAME}{number}"))).unwrap();
        }
        assert_eq!(start(&mut shelf).unwrap().name(), "recording-12");
        fs::create_dir(shelf.directory.join(format!("{NAME}{}", HIGHEST - 1))).unwrap();
        for next in [HIGHEST + 1, HIGHEST + 2] {
            let name = format!("{NAME}{next}");
            assert_eq!(start(&mut shelf).unwrap().name(), name);
            fs::remove_dir_all(shelf.directory.join(name)).unwrap();
        }
        remove(&shelf);
    }

    /// Another program that records here can take the name of a directory that somebody has deleted.
    #[cfg(unix)]
    #[test]
    fn a_recording_does_not_end_in_the_directory_of_another() {
        let mut ours = shelf("taken", 100 * MEBIBYTE, 100_000 * MEBIBYTE);
        let mut theirs = shelf("taken", 100 * MEBIBYTE, 100_000 * MEBIBYTE);
        let first = start(&mut ours).unwrap();
        fs::remove_dir_all(ours.directory.join("recording-1")).unwrap();
        let second = start(&mut theirs).unwrap();
        assert_eq!(first.name(), second.name());
        let (run, _) = run(PING);
        let problem = first.finish(&run, Rest::Never).unwrap_err();
        assert_eq!(problem, "cannot write it: its directory is gone");
        assert!(!ours.directory.join("recording-1/manifest.json").exists());
        second.finish(&run, Rest::Never).unwrap();
        remove(&ours);
    }

    #[test]
    fn a_shelf_needs_a_directory_that_it_can_use() {
        let shelf = shelf("place", MEBIBYTE, MEBIBYTE);
        let configuration = "format: 1\nrecordings: {directory: runs}";
        let configuration = rusty_core_scenario::ServerConfiguration::parse(configuration);
        let configuration = configuration.unwrap().recordings.unwrap();
        let new = |directory: &Path| Shelf::new(directory.to_owned(), &configuration);
        assert!(new(&shelf.directory).is_ok());
        assert!(shelf.directory.is_dir());
        // A core that was killed at that moment is no obstacle to the next with its number.
        fs::create_dir(
            shelf
                .directory
                .join(format!(".rusty-core-{}", std::process::id())),
        )
        .unwrap();
        assert!(new(&shelf.directory).is_ok());
        let file = shelf.directory.join("file");
        fs::write(&file, "").unwrap();
        assert_eq!(fs::read_dir(&shelf.directory).unwrap().count(), 1);
        let error = new(&file).err().unwrap();
        assert!(error.to_string().contains("it is a file"), "{error}");
        assert!(new(&file.join("below")).is_err());
        remove(&shelf);
    }

    #[test]
    fn programs_that_share_a_directory_get_other_names() {
        const EACH: usize = 20;
        let ours = shelf("shared", MEBIBYTE, u64::MAX);
        let names = std::thread::scope(|scope| {
            let programs = [(); 2].map(|()| {
                let mut shelf = shelf("shared", MEBIBYTE, u64::MAX);
                scope.spawn(move || {
                    let names = (0..EACH).map(|_| start(&mut shelf).unwrap().name().to_owned());
                    names.collect::<Vec<_>>()
                })
            });
            programs.map(|program| program.join().unwrap()).concat()
        });
        let different: rusty_core_types::collections::BTreeSet<_> = names.iter().collect();
        assert_eq!(different.len(), 2 * EACH, "{names:?}");
        remove(&ours);
    }

    #[test]
    fn all_recordings_together_have_a_limit() {
        let mut shelf = shelf("all", 4 * MEBIBYTE, 10 * MEBIBYTE);
        let room = |shelf: &Shelf| shelf.room().map(|room| room / MEBIBYTE).ok();
        assert_eq!(room(&shelf), Some(4));
        // While they go on, they count with all that they may take.
        let first = start(&mut shelf).unwrap();
        assert_eq!(room(&shelf), Some(4));
        let second = start(&mut shelf).unwrap();
        assert_eq!(room(&shelf), Some(2));
        let third = start(&mut shelf).unwrap();
        assert_eq!(room(&shelf), None);
        let error = start(&mut shelf).err().unwrap();
        assert_eq!(error.code, Code::ResourceExhausted);
        assert!(error.message.contains("10 MiB"), "{error}");
        // Afterwards only with what they have.
        let (run, _) = run(PING);
        third.finish(&run, Rest::Never).unwrap();
        assert_eq!(room(&shelf), Some(1));
        drop(second);
        assert_eq!(room(&shelf), Some(4));
        first.finish(&run, Rest::Never).unwrap();
        // Everything in the directory counts, wherever it is.
        let deep = shelf.directory.join("more/and/more");
        fs::create_dir_all(&deep).unwrap();
        let file = fs::File::create(deep.join("file")).unwrap();
        file.set_len(7 * MEBIBYTE).unwrap();
        assert_eq!(room(&shelf), Some(2));
        remove(&shelf);
    }

    /// A new disk has a directory that only root can read.
    #[cfg(unix)]
    #[test]
    fn what_only_others_can_read_does_not_count() {
        use std::os::unix::fs::PermissionsExt as _;
        let mut shelf = shelf("lost", 4 * MEBIBYTE, 10 * MEBIBYTE);
        let lost = shelf.directory.join("lost+found");
        fs::create_dir_all(&lost).unwrap();
        let file = fs::File::create(lost.join("file")).unwrap();
        file.set_len(20 * MEBIBYTE).unwrap();
        assert!(start(&mut shelf).is_err());
        let set_mode = |mode| fs::set_permissions(&lost, fs::Permissions::from_mode(mode)).unwrap();
        set_mode(0);
        // Root can read it all the same.
        if fs::read_dir(&lost).is_err() {
            assert!(start(&mut shelf).is_ok());
        }
        set_mode(0o700);
        remove(&shelf);
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::NotFound] {
            assert!(matches!(if_visible::<()>(Err(kind.into())), Ok(None)));
        }
        assert!(if_visible::<()>(Err(io::ErrorKind::StorageFull.into())).is_err());
    }

    #[test]
    fn a_small_limit_leaves_room_for_one() {
        let mut shelf = shelf("small", 10_000, 10_000);
        let first = start(&mut shelf).unwrap();
        assert!(start(&mut shelf).is_err());
        drop(first);
        remove(&shelf);
    }

    struct Follow<'a>(&'a mut History);

    impl rusty_core_node::Observer<AnyNode> for Follow<'_> {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            self.0.follow(event);
        }
    }

    #[test]
    fn what_there_is_has_to_fit() {
        let group =
            "groups: {many: {count: 5000, first_supi: imsi-999700000001001, gnbs: [gnb-1]}}";
        let yaml = PING.replace("timeline:", &format!("{group}\ntimeline:"));
        let (mut run, mut history) = run(&yaml);
        run.advance(Until::Steps(1), u64::MAX, &mut Follow(&mut history));
        let mut shelf = shelf("start", MEBIBYTE, 10 * MEBIBYTE);
        let error = shelf.start(&run, &history, None).err().unwrap();
        assert_eq!(error.code, Code::ResourceExhausted);
        assert!(
            error.message.contains("beyond the 1048576 octets"),
            "{error}"
        );
        assert_eq!(fs::read_dir(&shelf.directory).unwrap().count(), 0);
        shelf.limits.each = 5 * MEBIBYTE;
        assert!(shelf.start(&run, &history, None).is_ok());
        remove(&shelf);
    }

    struct Watch<'a>(&'a mut dyn control::Recording);

    impl rusty_core_node::Observer<AnyNode> for Watch<'_> {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            self.0.event(event);
        }
    }

    #[test]
    fn a_recording_says_when_it_is_full() {
        // Less than this run has.
        const SMALL: u64 = 20_000;
        // Its size is only known once the other thread has written something.
        let state = |limit: u64, keep_free: u64| {
            let mut shelf = shelf(&format!("full-{limit}-{keep_free}"), limit, u64::MAX);
            let (mut run, history) = run(TRAFFIC);
            let mut recording = shelf.start(&run, &history, None).unwrap();
            assert_eq!(recording.state(), State::Open);
            run.advance(Until::Steps(3000), u64::MAX, &mut Watch(&mut *recording));
            recording.rest();
            // Everything was handed over, and is recorded in a moment.
            let since = std::time::Instant::now();
            while recording.octets() < SMALL && since.elapsed().as_secs() < 20 {
                std::thread::yield_now();
            }
            assert!(recording.octets() >= SMALL);
            let state = recording.state();
            let recorded = recording.finish(&run, Rest::Unrecorded).unwrap();
            assert_eq!(recorded.invalid, [""; 0]);
            let manifest = shelf.directory.join("recording-1/manifest.json");
            let manifest = fs::read_to_string(manifest).unwrap();
            let manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
            let reached = manifest.get("reached_limit").cloned();
            let written = size_of_all(&shelf);
            remove(&shelf);
            // Two small files do not go through the recorder.
            assert!(recorded.octets <= written && written < recorded.octets + 1000);
            (state, reached)
        };
        assert_eq!(state(100 * MEBIBYTE, 0), (State::Open, None));
        let reached = serde_json::json!({"recording_octets": SMALL});
        assert_eq!(state(SMALL, 0), (State::Full, Some(reached)));
    }

    /// The stricter one of the two counts, and the total has room for what is left then.
    #[test]
    fn a_run_can_want_a_smaller_recording() {
        let mut shelf = shelf("smaller", 10 * MEBIBYTE, 12 * MEBIBYTE);
        let (run, history) = run(PING);
        let first = shelf.start(&run, &history, Some(MEBIBYTE)).unwrap();
        let second = shelf.start(&run, &history, Some(100 * MEBIBYTE)).unwrap();
        let limits: Vec<_> = shelf.open.get().values().copied().collect();
        assert_eq!(limits, [MEBIBYTE, 10 * MEBIBYTE]);
        drop((first, second));
        remove(&shelf);
    }

    fn size_of_all(shelf: &Shelf) -> u64 {
        let entries = fs::read_dir(&shelf.directory).unwrap();
        entries.map(|entry| size(&entry.unwrap()).unwrap()).sum()
    }

    #[cfg(unix)]
    #[test]
    fn some_of_the_disk_stays_free() {
        let mut shelf = shelf("free", 100 * MEBIBYTE, 1000 * MEBIBYTE);
        let (run, history) = run(PING);
        let recording = shelf.start(&run, &history, None);
        assert!(recording.is_ok_and(|mut it| it.state() == State::Open));
        shelf.keep_free = u64::MAX;
        let error = start(&mut shelf).err().unwrap();
        assert_eq!(error.code, Code::ResourceExhausted);
        assert!(error.message.contains("have to stay so"), "{error}");
        // The disk gets full while it goes on.
        shelf.keep_free = 0;
        let options = Options::simulation(1);
        let recording = join(&shelf.directory.join("other"), options, &run, &history);
        let recording = recording.unwrap();
        let mut reel = Reel {
            place: Same::new(recording.directory()).unwrap(),
            recording: Some(recording),
            limit: u64::MAX,
            keep_free: u64::MAX,
            name: "other".to_owned(),
            directory: shelf.directory.join("other"),
            open: shelf.open.clone(),
            reached: None,
        };
        assert_eq!(control::Recording::state(&mut reel), State::Full);
        remove(&shelf);
    }

    #[test]
    fn a_failure_does_not_tell_the_path() {
        let mut shelf = shelf("failure", 100 * MEBIBYTE, 1000 * MEBIBYTE);
        let parent = shelf.directory.parent().unwrap().to_owned();
        fs::write(&parent, "a file, not a directory").unwrap();
        let error = start(&mut shelf).err().unwrap();
        assert_eq!(error.code, Code::Internal);
        assert!(!error.message.contains("rusty-core-shelf"), "{error}");
        fs::remove_file(&parent).unwrap();

        let recording = start(&mut shelf).unwrap();
        fs::remove_dir_all(shelf.directory.join(recording.name())).unwrap();
        let (run, _) = run(PING);
        let problem = recording.finish(&run, Rest::Never).unwrap_err();
        assert!(problem.starts_with("cannot write it: "), "{problem}");
        assert!(!problem.contains("rusty-core-shelf"), "{problem}");
        assert_eq!(shelf.room().unwrap(), 100 * MEBIBYTE);
        remove(&shelf);
    }
}
