//! Runs many scenarios side by side, each on virtual time and isolated from the others.

use std::any::Any;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::ops::RangeInclusive;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rusty_core_node::Time;
use rusty_core_scenario::Scenario;
use rusty_core_setup::Simulation;

use crate::{cannot_write_output, problems_in, record, sim};

/// The stack of each thread. The main thread, on which `sim` runs, usually has as much.
const STACK: usize = 8 << 20;

/// What to run, as the command line says it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Batch {
    files: Vec<PathBuf>,
    /// Every file runs with each of these. Without them, it runs once with its own.
    seeds: Option<RangeInclusive<u64>>,
    /// How many runs go on at the same time. If absent, as many as there are processors.
    jobs: Option<NonZeroUsize>,
    /// Where each run gets a directory.
    directory: Option<PathBuf>,
}

/// One file of a batch.
struct Source {
    /// What its runs are called, before the seed.
    name: String,
    /// The text, or why there is none.
    yaml: Result<String, String>,
}

/// A run that came to its end.
struct Ended {
    /// What there is to say about it.
    text: String,
    /// Whether it ended as it should.
    is_right: bool,
    /// Whether its dataset is valid, if it was recorded.
    is_valid: bool,
    simulated: Duration,
}

impl Batch {
    /// Reads the arguments of the command. The error says what is wrong with them.
    pub(crate) fn parse(args: &[OsString]) -> Result<Self, String> {
        let mut batch = Self {
            files: Vec::new(),
            seeds: None,
            jobs: None,
            directory: None,
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let option = arg.to_str().filter(|text| text.starts_with('-'));
            let Some(option) = option else {
                batch.files.push(arg.into());
                continue;
            };
            let mut value = || {
                let is_value = |value: &&OsString| {
                    !value.is_empty() && !value.as_encoded_bytes().starts_with(b"--")
                };
                let value = args.next().filter(is_value);
                value.ok_or_else(|| format!("{option} needs a value"))
            };
            let is_new = match option {
                "--seeds" => batch.seeds.replace(seeds(value()?)?).is_none(),
                "--jobs" => batch.jobs.replace(jobs(value()?)?).is_none(),
                "--record" => batch.directory.replace(value()?.into()).is_none(),
                _ => return Err(format!("batch has no option {option}")),
            };
            if !is_new {
                return Err(format!("{option} is there twice"));
            }
        }
        if batch.files.is_empty() {
            return Err("batch needs at least one scenario".to_owned());
        }
        Ok(batch)
    }

    /// Runs everything, and prints a line for each run in the order of the list.
    ///
    /// # Errors
    ///
    /// If anything failed. The other runs are done even then, unless the output cannot be written.
    pub(crate) fn run(&self) -> Result<(), String> {
        let sources = self.sources()?;
        let count = self
            .seeds_per_file()
            .and_then(|seeds| seeds.checked_mul(sources.len()))
            .ok_or("these are more runs than this machine can count")?;
        if let Some(directory) = &self.directory {
            let created = fs::create_dir_all(directory);
            created
                .map_err(|error| format!("cannot record in {}: {error}", directory.display()))?;
        }
        let jobs = self.jobs.or_else(|| thread::available_parallelism().ok());
        let jobs = jobs.map_or(1, NonZeroUsize::get);

        let started = Instant::now();
        let mut failed = 0_usize;
        let mut invalid = Vec::new();
        let mut simulated = Duration::ZERO;
        let mut out = io::stdout().lock();
        let threads = side_by_side(
            count,
            jobs,
            |index| self.run_one(&sources, index),
            |index, result| {
                let name = self.name(&sources, index);
                let (text, is_right) = match result {
                    Ok(ended) => {
                        simulated = simulated.saturating_add(ended.simulated);
                        if !ended.is_valid {
                            invalid.push(name.clone());
                        }
                        (ended.text, ended.is_right)
                    }
                    Err(problem) => (problem, false),
                };
                failed += usize::from(!is_right);
                let verdict = if is_right { "" } else { "failed: " };
                writeln!(out, "{name}: {verdict}{text}").map_err(cannot_write_output)
            },
        );
        let threads = threads?;
        let speed = Speed {
            simulated,
            took: started.elapsed(),
        };
        let done = count - failed;
        writeln!(
            out,
            "{done} of {count} runs succeeded, {speed}, {threads} at a time"
        )
        .and_then(|()| match &invalid[..] {
            [] => Ok(()),
            [one] => writeln!(out, "1 dataset is invalid: {one}"),
            all => {
                let (number, names) = (all.len(), all.join(", "));
                writeln!(out, "{number} datasets are invalid: {names}")
            }
        })
        .and_then(|()| out.flush())
        .map_err(cannot_write_output)?;
        if failed > 0 {
            return Err(format!("{failed} of {count} runs failed"));
        }
        Ok(())
    }

    /// Reads the files. One that cannot be read only makes its own runs fail.
    fn sources(&self) -> Result<Vec<Source>, String> {
        let mut names = BTreeMap::new();
        let mut sources = Vec::new();
        for path in &self.files {
            let stem = path.file_stem().unwrap_or(path.as_os_str());
            let name = stem.to_string_lossy().into_owned();
            if let Some(other) = names.insert(name.clone(), path) {
                return Err(format!(
                    "the runs of {} and {} would both be called {name}",
                    other.display(),
                    path.display()
                ));
            }
            let yaml = fs::read_to_string(path).map_err(|error| error.to_string());
            sources.push(Source { name, yaml });
        }
        Ok(sources)
    }

    /// How often each file runs, if that is not too much to count.
    fn seeds_per_file(&self) -> Option<usize> {
        let Some(seeds) = &self.seeds else {
            return Some(1);
        };
        let more = seeds.end() - seeds.start();
        usize::try_from(more).ok()?.checked_add(1)
    }

    /// The file and the seed of a run. All seeds of the first file come first.
    fn find<'a>(&self, sources: &'a [Source], index: usize) -> (&'a Source, Option<u64>) {
        // `run` counted them all, so there are not too many.
        let per_file = self.seeds_per_file().unwrap_or(1);
        let seed = self.seeds.as_ref().map(|seeds| {
            let place = index % per_file;
            seeds.start() + place as u64
        });
        (&sources[index / per_file], seed)
    }

    fn name(&self, sources: &[Source], index: usize) -> String {
        let (source, seed) = self.find(sources, index);
        match seed {
            Some(seed) => format!("{}-seed-{seed}", source.name),
            None => source.name.clone(),
        }
    }

    fn run_one(&self, sources: &[Source], index: usize) -> Result<Ended, String> {
        let (source, seed) = self.find(sources, index);
        let yaml = source.yaml.as_ref().map_err(Clone::clone)?;
        let parsed = match seed {
            Some(seed) => Scenario::parse_with_seed(yaml, seed),
            None => Scenario::parse(yaml).map(|scenario| (yaml.clone(), scenario)),
        };
        let (yaml, scenario) = parsed.map_err(|problems| problems_in(&problems, "", "; "))?;
        let mut simulation = Simulation::new(&scenario).map_err(|error| error.to_string())?;
        let end = Time::ZERO.after(scenario.stop.at);
        let completed = match &self.directory {
            None => {
                simulation.sim.run_until(end, &mut ());
                None
            }
            Some(directory) => {
                let directory = directory.join(self.name(sources, index));
                let ((), completed) =
                    record::record(&directory, &scenario, &yaml, &mut simulation, |it, seen| {
                        it.sim.run_until(end, &mut seen.observer());
                    })?;
                Some(completed)
            }
        };
        let (totals, wrong) = simulation.outcome();
        let is_right = !sim::is_failure(&scenario, &wrong);
        let is_valid = completed.as_ref().is_none_or(|it| it.problems.is_empty());
        let checksum = completed.map(|it| {
            let invalid = if it.problems.is_empty() {
                ""
            } else {
                ", invalid dataset"
            };
            format!("{invalid}, sha256:{}", it.checksum)
        });
        let checksum = checksum.unwrap_or_default();
        let wrong = match &wrong[..] {
            [] => String::new(),
            [first] => first.clone(),
            [first, others @ ..] => format!("{first}, and {} more", others.len()),
        };
        let text = match (wrong.is_empty(), is_right) {
            (true, _) => format!("{totals}{checksum}"),
            (false, true) => {
                format!("{totals}, without faults this would be wrong: {wrong}{checksum}")
            }
            (false, false) => format!("{wrong}{checksum}"),
        };
        Ok(Ended {
            text,
            is_right,
            is_valid,
            simulated: scenario.stop.at,
        })
    }
}

fn seeds(value: &OsString) -> Result<RangeInclusive<u64>, String> {
    let text = value.to_string_lossy();
    let (first, last) = text.split_once('-').unwrap_or((&text, &text));
    match (first.parse(), last.parse()) {
        (Ok(first), Ok(last)) if first <= last => Ok(first..=last),
        _ => Err(format!(
            "--seeds {text}: expected a seed, or the first and the last one, such as 1-100"
        )),
    }
}

fn jobs(value: &OsString) -> Result<NonZeroUsize, String> {
    let text = value.to_string_lossy();
    text.parse()
        .map_err(|_| format!("--jobs {text}: expected how many runs go on at a time, such as 4"))
}

/// How much virtual time passed in how much real time.
struct Speed {
    simulated: Duration,
    took: Duration,
}

impl fmt::Display for Speed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (simulated, took) = (self.simulated.as_secs_f64(), self.took.as_secs_f64());
        write!(f, "{simulated:.0} s of virtual time in {took:.2} s")?;
        if took > 0.0 {
            write!(f, " ({:.0} times real time)", simulated / took)?;
        }
        Ok(())
    }
}

/// Does `work` for each number below `count`, on up to `jobs` threads, and gives what came out to
/// `done` in order. Returns how many threads there were.
///
/// Work that panics is a failure like others. Once `done` fails, no more work is started.
fn side_by_side<T: Send>(
    count: usize,
    jobs: usize,
    work: impl Fn(usize) -> Result<T, String> + Sync,
    mut done: impl FnMut(usize, Result<T, String>) -> Result<(), String>,
) -> Result<usize, String> {
    let next = AtomicUsize::new(0);
    let stopped = AtomicBool::new(false);
    let (sender, results) = mpsc::channel();
    let worker = |sender: mpsc::Sender<_>| {
        while !stopped.load(Ordering::Relaxed) {
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= count {
                break;
            }
            // Nothing that the work changed is used after a panic, because it is all its own.
            let result = panic::catch_unwind(AssertUnwindSafe(|| work(index)));
            let result = result.unwrap_or_else(|panic| Err(what_panicked(&*panic)));
            if sender.send((index, result)).is_err() {
                break;
            }
        }
    };
    thread::scope(|scope| {
        let mut threads = 0;
        for _ in 0..jobs.min(count) {
            let (worker, sender) = (&worker, sender.clone());
            let builder = thread::Builder::new().stack_size(STACK);
            match builder.spawn_scoped(scope, move || worker(sender)) {
                Ok(_) => threads += 1,
                // The system has no room for more, so fewer have to do.
                Err(_) if threads > 0 => break,
                Err(error) => return Err(format!("cannot start a thread: {error}")),
            }
        }
        drop(sender);
        let mut waiting = BTreeMap::new();
        let mut following = 0;
        for (index, result) in results {
            waiting.insert(index, result);
            while let Some(result) = waiting.remove(&following) {
                if let Err(error) = done(following, result) {
                    stopped.store(true, Ordering::Relaxed);
                    return Err(error);
                }
                following += 1;
            }
        }
        Ok(threads)
    })
}

fn what_panicked(panic: &(dyn Any + Send)) -> String {
    let text = panic.downcast_ref::<String>().map(String::as_str);
    let text = text.or_else(|| panic.downcast_ref::<&str>().copied());
    let text = text.unwrap_or("no message");
    format!("a bug in this program: {text}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Batch, String> {
        let args: Vec<_> = line.split_whitespace().map(OsString::from).collect();
        Batch::parse(&args)
    }

    #[test]
    fn options_can_be_anywhere() {
        let expected = Batch {
            files: vec!["a.yaml".into(), "b.yaml".into()],
            seeds: Some(3..=5),
            jobs: NonZeroUsize::new(2),
            directory: Some("runs".into()),
        };
        let found = parse("--jobs 2 a.yaml --seeds 3-5 b.yaml --record runs").unwrap();
        assert_eq!(found, expected);
        assert_eq!(parse("a --seeds 7").unwrap().seeds, Some(7..=7));
        let every = parse("a --seeds 0-18446744073709551615").unwrap();
        assert_eq!(every.seeds_per_file(), None);
    }

    #[test]
    fn mistakes_are_explained() {
        for (line, message) in [
            ("", "at least one scenario"),
            ("--seeds 1-2", "at least one scenario"),
            ("a --seeds", "--seeds needs a value"),
            ("--record --seeds a", "--record needs a value"),
            ("a --seeds 2-1", "--seeds 2-1: expected"),
            ("a --seeds -1", "--seeds -1: expected"),
            ("a --seeds 1-", "--seeds 1-: expected"),
            ("a --seeds 1-18446744073709551616", "expected"),
            ("a --jobs 0", "--jobs 0: expected"),
            ("a --jobs 1 --jobs 2", "--jobs is there twice"),
            ("a --fast", "no option --fast"),
        ] {
            let found = parse(line).unwrap_err();
            assert!(found.contains(message), "{line}: {found}");
        }
        let nowhere = ["a", "--record", ""].map(OsString::from);
        let found = Batch::parse(&nowhere).unwrap_err();
        assert_eq!(found, "--record needs a value");
    }

    #[test]
    fn results_come_in_order_and_a_panic_is_only_one_of_them() {
        // The first waits for the last, so they end in another order than they start.
        let last_is_done = AtomicBool::new(false);
        let work = |index| {
            while index == 0 && !last_is_done.load(Ordering::Relaxed) {
                thread::yield_now();
            }
            last_is_done.fetch_or(index == 9, Ordering::Relaxed);
            assert_ne!(index, 4, "four is bad");
            if index == 6 {
                return Err("no six".to_owned());
            }
            Ok(index)
        };
        let mut found = Vec::new();
        let done = |index, result| {
            found.push((index, result));
            Ok(())
        };
        assert_eq!(side_by_side(10, 3, work, done).unwrap(), 3);
        for (place, (index, result)) in found.iter().enumerate() {
            assert_eq!(*index, place);
            match (index, result) {
                (4, Err(text)) => assert!(text.contains("four is bad"), "{text}"),
                (6, Err(text)) => assert_eq!(text, "no six"),
                (_, result) => assert_eq!(*result, Ok(place)),
            }
        }
        assert_eq!(found.len(), 10);
    }

    #[test]
    fn nothing_new_starts_once_nobody_reads() {
        let started = AtomicUsize::new(0);
        let work = |_| {
            started.fetch_add(1, Ordering::Relaxed);
            thread::sleep(Duration::from_millis(1));
            Ok(())
        };
        let done = |_, _| Err("nobody reads".to_owned());
        let error = side_by_side(100_000, 2, work, done).unwrap_err();
        assert_eq!(error, "nobody reads");
        assert!(started.into_inner() < 100_000);
    }
}
