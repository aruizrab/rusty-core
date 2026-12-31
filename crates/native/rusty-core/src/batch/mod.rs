//! Runs many scenarios side by side, each on virtual time and isolated from the others.

use std::any::Any;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::ops::RangeInclusive;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rusty_core_node::Time;
use rusty_core_scenario::Scenario;
use rusty_core_setup::Simulation;
use rusty_core_types::collections::BTreeMap;

mod program;
mod store;

use program::Program;
use store::{Left, Record, Store};

use crate::failure::{Failure, Kind};
use crate::limits::{RunLimits, Stopped};
use crate::{STACK, cannot_write_output, problems_in, record, sim};

/// What to run, as the command line says it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Batch {
    files: Vec<PathBuf>,
    /// Every file runs with each of these. Without them, it runs once with its own.
    seeds: Option<RangeInclusive<u64>>,
    /// Which of the runs to do. If absent, all of them.
    part: Option<Part>,
    /// How many runs go on at the same time. If absent, as many as there are processors.
    jobs: Option<NonZeroUsize>,
    /// Where each run gets a directory.
    directory: Option<PathBuf>,
    /// The program that gets each dataset.
    then: Option<OsString>,
    /// Whether a dataset is deleted once the program had it.
    then_delete: bool,
}

/// Where the datasets go.
struct Target {
    store: Store,
    program: Option<Program>,
}

/// One of several parts of a batch. It has every `of`-th run, so that long files are shared evenly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Part {
    /// Counts from 0, as Kubernetes does for the pods of a job.
    index: usize,
    /// Always more than `index`.
    of: usize,
}

impl Part {
    /// How many of the runs of the batch it has.
    fn count(self, all: usize) -> usize {
        all.saturating_sub(self.index).div_ceil(self.of)
    }
}

impl fmt::Display for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.index, self.of)
    }
}

/// One file of a batch.
struct Source {
    /// What its runs are called, before the seed.
    name: String,
    /// The text, or why there is none.
    yaml: Result<String, Failure>,
}

/// A run that came to its end.
struct Ended {
    /// What there is to say about it.
    text: String,
    /// Whether it ended as it should.
    is_right: bool,
    /// Whether its dataset is valid, if there is one.
    is_valid: bool,
    /// How much time was simulated now. Nothing if the run was finished before.
    simulated: Option<Duration>,
    /// What is left to do about the program of the user.
    left: Option<Left>,
}

impl Batch {
    /// Reads the arguments of the command. The error says what is wrong with them.
    pub(crate) fn parse(args: &[OsString]) -> Result<Self, String> {
        let mut batch = Self {
            files: Vec::new(),
            seeds: None,
            part: None,
            jobs: None,
            directory: None,
            then: None,
            then_delete: false,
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
                "--part" => batch.part.replace(part(value()?)?).is_none(),
                "--jobs" => batch.jobs.replace(jobs(value()?)?).is_none(),
                "--then" => batch.then.replace(value()?.clone()).is_none(),
                "--then-delete" => !std::mem::replace(&mut batch.then_delete, true),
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
        if batch.then.is_some() && batch.directory.is_none() {
            return Err("--then needs --record, because it gets what is recorded".to_owned());
        }
        if batch.then_delete && batch.then.is_none() {
            return Err("--then-delete needs --then, or nobody gets the datasets".to_owned());
        }
        Ok(batch)
    }

    /// Runs everything, and prints a line for each run in the order of the list.
    ///
    /// # Errors
    ///
    /// If anything failed. The other runs are done even then, unless the output cannot be written.
    pub(crate) fn run(&self, limits: &RunLimits) -> Result<(), Failure> {
        let sources = self.sources()?;
        let count = self.count(&sources)?;
        let program = self.then.as_deref().map(Program::find).transpose();
        let program = program.map_err(Failure::wrong)?;
        let store = self.directory.as_deref().map(Store::open).transpose()?;
        let target = store.map(|store| Target { store, program });
        let jobs = self.jobs.or_else(|| thread::available_parallelism().ok());
        let jobs = jobs.map_or(1, NonZeroUsize::get);

        let started = Instant::now();
        let (mut failed, mut before) = (0_usize, 0_usize);
        let mut invalid = Vec::new();
        let (mut not_taken, mut not_finished) = (Vec::new(), Vec::new());
        let mut simulated = Duration::ZERO;
        // Whether another try can bring more than this one.
        let mut can_help = false;
        let mut out = io::stdout().lock();
        let threads = side_by_side(
            count,
            jobs,
            |index| {
                self.run_one(
                    &sources,
                    limits,
                    target.as_ref(),
                    self.in_batch(index),
                    jobs.min(count),
                )
            },
            |index, result| {
                let name = self.name(&sources, self.in_batch(index));
                let (text, is_right) = match result {
                    Ok(ended) => {
                        before += usize::from(ended.simulated.is_none());
                        simulated = simulated.saturating_add(ended.simulated.unwrap_or_default());
                        if !ended.is_valid {
                            invalid.push(name.clone());
                        }
                        can_help |= ended.left.is_some();
                        let why = ended.left.map(|left| match left {
                            Left::NotTaken(why) => {
                                not_taken.push(name.clone());
                                why
                            }
                            Left::NotFinished(why) => {
                                not_finished.push(name.clone());
                                why
                            }
                        });
                        match why {
                            None => (ended.text, ended.is_right),
                            Some(why) => (format!("{why}, after {}", ended.text), false),
                        }
                    }
                    Err(failure) => {
                        can_help |= failure.kind == Kind::Hindered;
                        (failure.message, false)
                    }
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
        let part = self.part.map(|part| format!("part {part}: "));
        let part = part.unwrap_or_default();
        let before = match before {
            0 => String::new(),
            _ => format!(", {before} finished before"),
        };
        writeln!(
            out,
            "{part}{done} of {count} runs succeeded{before}, {speed}, {threads} at a time"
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
        if failed == 0 {
            return Ok(());
        }
        let problems = self.explain(failed, count, &not_taken, &not_finished);
        Err(if can_help {
            problems.into()
        } else {
            Failure::ran(problems)
        })
    }

    /// What went wrong in the whole batch.
    fn explain(
        &self,
        failed: usize,
        count: usize,
        not_taken: &[String],
        not_finished: &[String],
    ) -> String {
        let mut problems = vec![format!("{failed} of {count} runs failed")];
        if let Some(program) = self.then.as_ref().filter(|_| !not_taken.is_empty()) {
            let (program, names) = (program.display(), not_taken.join(" "));
            problems.push(format!("{program} did not take these datasets: {names}"));
        }
        if !not_finished.is_empty() {
            let names = not_finished.join(" ");
            problems.push(format!(
                "these datasets were taken, but that could not be noted or they could not be deleted: {names}"
            ));
        }
        problems.join("\n")
    }

    /// How many runs this part has.
    fn count(&self, sources: &[Source]) -> Result<usize, Failure> {
        let count = self
            .seeds_per_file()
            .and_then(|seeds| seeds.checked_mul(sources.len()))
            .ok_or_else(|| Failure::wrong("these are more runs than this machine can count"))?;
        Ok(self.part.map_or(count, |part| part.count(count)))
    }

    /// The place in the whole batch of a run of this part.
    fn in_batch(&self, index: usize) -> usize {
        self.part.map_or(index, |part| part.index + index * part.of)
    }

    /// Reads the files. One that cannot be read only makes its own runs fail.
    fn sources(&self) -> Result<Vec<Source>, Failure> {
        let mut names = BTreeMap::new();
        let mut sources = Vec::new();
        for path in &self.files {
            let stem = path.file_stem().unwrap_or(path.as_os_str());
            let name = stem.to_string_lossy().into_owned();
            if let Some(other) = names.insert(name.clone(), path) {
                return Err(Failure::wrong(format!(
                    "the runs of {} and {} would both be called {name}",
                    other.display(),
                    path.display()
                )));
            }
            if self.directory.is_some() && self.seeds.is_none() && !store::is_free(&name) {
                return Err(Failure::wrong(format!(
                    "the run of {} cannot be called {name}, because batch has files of its own \
                     with such names",
                    path.display()
                )));
            }
            let yaml = fs::read_to_string(path)
                .map_err(|error| Failure::of(error.kind(), error.to_string()));
            sources.push(Source { name, yaml });
        }
        if self.part.is_some() {
            // Each machine must count alike, but `*.yaml` is not in the same order in every language.
            sources.sort_by(|a, b| a.name.cmp(&b.name));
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

    fn run_one(
        &self,
        sources: &[Source],
        limits: &RunLimits,
        target: Option<&Target>,
        index: usize,
        jobs: usize,
    ) -> Result<Ended, Failure> {
        let (source, seed) = self.find(sources, index);
        let yaml = source.yaml.as_ref().map_err(Clone::clone)?;
        let ours = limits.check(yaml).map_err(Failure::ran)?;
        let parsed = match seed {
            Some(seed) => Scenario::parse_with_seed(yaml, seed),
            None => Scenario::parse(yaml).map(|scenario| (yaml.clone(), scenario)),
        };
        let (yaml, scenario) =
            parsed.map_err(|problems| Failure::ran(problems_in(&problems, "", "; ")))?;
        let end = Time::ZERO.after(scenario.stop.at);
        let Some(Target { store, program }) = target else {
            let mut simulation =
                Simulation::new(&scenario).map_err(|error| Failure::ran(error.to_string()))?;
            let ended = ours.run(&mut simulation.sim, end, None, ());
            let (text, is_right) = outcome(&simulation, ended);
            return Ok(Ended {
                text,
                is_right,
                is_valid: true,
                simulated: Some(simulation.sim.now().since(Time::ZERO)),
                left: None,
            });
        };
        let name = self.name(sources, index);
        if let Some(found) = store.find(&name, &scenario, limits)? {
            let left = self.hand_over(&name, &scenario, store, program.as_ref());
            return Ok(ended(&found, None, left));
        }
        let mut simulation =
            Simulation::new(&scenario).map_err(|error| Failure::ran(error.to_string()))?;
        let directory = store.unfinished(&name);
        let recorded = record::record(
            &directory,
            &scenario,
            &yaml,
            &record::Options::simulation(jobs),
            &mut simulation,
            |it, seen| ours.run(&mut it.sim, end, Some(seen), ()),
        );
        // Half a dataset is of no use, and the disk may be full.
        let (stopped, completed) = recorded.map_err(|error| {
            store.discard(&name);
            format!("cannot record in {}: {error}", directory.display())
        })?;
        let cut_by = stopped.is_err().then(|| limits.to_string());
        let (text, is_right) = outcome(&simulation, stopped);
        let mut record = Record::new(&name, &scenario, is_right, text, completed);
        record.cut_by = cut_by;
        let record = store.keep(record)?;
        let left = self.hand_over(&name, &scenario, store, program.as_ref());
        let simulated = simulation.sim.now().since(Time::ZERO);
        Ok(ended(&record, Some(simulated), left))
    }

    /// Gives a dataset to the program, if there is one. Returns why that did not work.
    fn hand_over(
        &self,
        name: &str,
        scenario: &Scenario,
        store: &Store,
        program: Option<&Program>,
    ) -> Option<Left> {
        let program = program?;
        let take = |dataset: &Path| program.run(dataset);
        store
            .hand_over(name, scenario, &program.to_string(), self.then_delete, take)
            .err()
    }
}

/// What there is to say about a run at its end, and whether it ended as it should.
fn outcome(simulation: &Simulation, ended: Result<(), Stopped>) -> (String, bool) {
    if let Err(stopped) = ended {
        return (stopped.to_string(), false);
    }
    let (totals, wrong) = simulation.outcome();
    let wrong = sim::Wrong::new(simulation, wrong);
    let (failed, excused) = wrong.judge(simulation);
    let shorten = |wrong: &[String]| match wrong {
        [] => None,
        [first] => Some(first.clone()),
        [first, others @ ..] => Some(format!("{first}, and {} more", others.len())),
    };
    if let Some(wrong) = shorten(&failed) {
        return (wrong, false);
    }
    let text = match shorten(&excused) {
        Some(wrong) => {
            let without = sim::without(simulation);
            format!("{totals}, {without} this would be wrong: {wrong}")
        }
        None => totals.to_string(),
    };
    (text, true)
}

fn ended(record: &Record, simulated: Option<Duration>, left: Option<Left>) -> Ended {
    let before = if simulated.is_none() {
        ", finished before"
    } else {
        ""
    };
    let invalid = if record.valid {
        ""
    } else {
        ", invalid dataset"
    };
    let Record { result, sha256, .. } = record;
    Ended {
        text: format!("{result}{invalid}, sha256:{sha256}{before}"),
        is_right: record.succeeded,
        is_valid: record.valid,
        simulated,
        left,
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

fn part(value: &OsString) -> Result<Part, String> {
    let text = value.to_string_lossy();
    let numbers = text.split_once('/');
    let numbers = numbers.and_then(|(index, of)| Some((index.parse().ok()?, of.parse().ok()?)));
    match numbers {
        Some((index, of)) if index < of => Ok(Part { index, of }),
        Some((_, of @ 1..)) => Err(format!(
            "--part {text}: parts count from 0, so the last one is {}/{of}",
            of - 1
        )),
        _ => Err(format!(
            "--part {text}: expected a part, counted from 0, and how many there are, such as 0/50"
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
    work: impl Fn(usize) -> Result<T, Failure> + Sync,
    mut done: impl FnMut(usize, Result<T, Failure>) -> Result<(), String>,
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
            let result = result.unwrap_or_else(|panic| Err(Failure::ran(what_panicked(&*panic))));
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
            part: Some(Part { index: 1, of: 4 }),
            jobs: NonZeroUsize::new(2),
            directory: Some("runs".into()),
            then: Some("send".into()),
            then_delete: true,
        };
        let found = parse(
            "--jobs 2 a.yaml --seeds 3-5 b.yaml --record runs --part 1/4 --then-delete --then send",
        )
        .unwrap();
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
            ("a --part 3", "--part 3: expected"),
            ("a --part 0/0", "--part 0/0: expected"),
            ("a --part -1/3", "--part -1/3: expected"),
            ("a --part 3/3", "the last one is 2/3"),
            ("a --then b", "--then needs --record"),
            ("a --record b --then", "--then needs a value"),
            ("a --record b --then-delete", "--then-delete needs --then"),
            (
                "a --then-delete --then-delete",
                "--then-delete is there twice",
            ),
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
    fn parts_have_every_run_once() {
        for all in 0..20 {
            for of in 1..25 {
                let mut found = Vec::new();
                for index in 0..of {
                    let part = Part { index, of };
                    let batch = Batch {
                        part: Some(part),
                        ..parse("a").unwrap()
                    };
                    let runs = (0..part.count(all)).map(|run| batch.in_batch(run));
                    found.extend(runs);
                }
                found.sort_unstable();
                assert_eq!(found, Vec::from_iter(0..all), "{all} runs in {of} parts");
            }
        }
        let last = usize::MAX;
        let part = Part {
            index: last - 1,
            of: last,
        };
        assert_eq!(part.count(last), 1);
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
                return Err(Failure::ran("no six"));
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
                (4, Err(it)) => assert!(it.message.contains("four is bad"), "{it:?}"),
                (6, Err(it)) => assert_eq!(it.message, "no six"),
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
