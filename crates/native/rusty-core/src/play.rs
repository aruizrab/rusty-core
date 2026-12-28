//! Plays a scenario step by step or in real time, as somebody says on standard input.
//!
//! Standard output gets what `sim` would print. Answers to commands go to standard error, so that
//! they do not mix.

use std::fs::{self, File};
use std::io::{self, BufWriter, StdoutLock, Write};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, RecvTimeoutError},
};
use std::thread;
use std::time::{Duration, Instant};

use rusty_core_dataset::Recorder;
use rusty_core_node::Time;
use rusty_core_playback::{Pace, Playback, Progress, Restoring, Snapshot, Speed, Until};

use crate::{
    cannot_write_output, identity, judge, load, note_nothing_is_recorded, print,
    record::{Options, Recording},
    sim::{Printer, conclude},
};

const HELP: &str = "\
step [n]        Make n steps, or 1. In a step, one node handles one input, or a fault acts
message [n]     Go on until n messages have arrived, or 1
event <number>  Go on until the event with this number, as `id` in the event table
to <time>       Go on until everything up to this time has happened, such as 1.5, 1.5s or 1500ms
play [speed]    Play in real time, or that many times as fast. The next line that you enter pauses it
end             Go on until the scenario ends
save <file>     Save where the run is, for the commands `restore` and `fork` of the program
where           Say where the run is
help            Show this
quit            Stop here
An empty line repeats the last step or message.";

/// Steps between two looks at what somebody enters.
const SLICE: u64 = 1_000;

/// How long an interrupt can go unnoticed while nobody enters anything.
const WAIT: Duration = Duration::from_millis(50);

/// The longest time in which a playing run shows nothing of what is due.
const FRAME: Duration = Duration::from_millis(20);

/// Plays a scenario from its start, and records it if there is a directory.
pub(crate) fn play(path: &Path, directory: Option<&Path>) -> Result<(), String> {
    let (yaml, _) = load(path)?;
    let playback = Playback::new(&yaml);
    let playback = playback.map_err(|error| format!("{}: {error}", path.display()))?;
    session(path, Origin::Start(playback), directory)
}

/// Goes on from a snapshot. As a fork, the run names the saved one as its parent.
pub(crate) fn restore(path: &Path, directory: Option<&Path>, is_fork: bool) -> Result<(), String> {
    let json = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let explain = |error| format!("{}: {error}", path.display());
    let snapshot = Snapshot::from_json(&json).map_err(explain)?;
    // A recorder learns at the start which nodes there are, and a dataset has one scenario.
    if !snapshot.actions().is_empty() {
        return Err(format!(
            "{}: something was added to this run while it was running, which only `serve` can \
             restore",
            path.display()
        ));
    }
    let (playback, restoring) = Restoring::start(snapshot).map_err(explain)?;
    let origin = Origin::Snapshot {
        playback,
        restoring,
        is_fork,
    };
    session(path, origin, directory)
}

/// Where a run comes from.
enum Origin {
    /// It has not started yet.
    Start(Playback),
    /// It has to get to where it was first.
    Snapshot {
        playback: Playback,
        restoring: Restoring,
        is_fork: bool,
    },
}

impl Origin {
    const fn playback(&self) -> &Playback {
        match self {
            Self::Start(playback) | Self::Snapshot { playback, .. } => playback,
        }
    }

    /// The run, where it should be. The recording gets everything that happened before.
    fn arrive(
        self,
        mut recording: Option<&mut Recording>,
        interrupted: &AtomicBool,
    ) -> Result<Playback, String> {
        let (mut playback, restoring, is_fork) = match self {
            Self::Start(playback) => return Ok(playback),
            Self::Snapshot {
                playback,
                restoring,
                is_fork,
            } => (playback, restoring, is_fork),
        };
        loop {
            let is_there = match &mut recording {
                Some(recording) => {
                    restoring.advance(&mut playback, SLICE, &mut recording.observer())
                }
                None => restoring.advance(&mut playback, SLICE, &mut ()),
            };
            if is_there.map_err(|error| error.to_string())? {
                break;
            }
            if interrupted.load(Ordering::Relaxed) {
                return Err("interrupted before the run was where it was saved".to_owned());
            }
        }
        if is_fork {
            playback.fork().map_err(|error| error.to_string())
        } else {
            Ok(playback)
        }
    }
}

/// Does what standard input says until the run ends or nobody has anything more to say.
fn session(path: &Path, origin: Origin, directory: Option<&Path>) -> Result<(), String> {
    let playback = origin.playback();
    let scenario = playback.scenario().clone();
    let yaml = playback.yaml().to_owned();
    let (names, addresses) = {
        let simulation = playback.simulation();
        (simulation.names.clone(), simulation.addresses.clone())
    };
    let steps = playback.simulation().steps.clone();
    let cannot_record = |error: io::Error| {
        let directory = directory.unwrap_or(path);
        format!("cannot record in {}: {error}", directory.display())
    };
    let start = |directory| {
        let new = |create| Recorder::new(&scenario, &yaml, names.clone(), addresses, create);
        Recording::start(directory, &Options::simulation(1), new)
    };
    // Before there is a directory, which has to go if somebody interrupts.
    let interrupted = interrupts()?;
    let mut recording = directory.map(start).transpose().map_err(cannot_record)?;
    if recording.is_none() {
        note_nothing_is_recorded(&scenario);
    }

    let playback = match origin.arrive(recording.as_mut(), &interrupted) {
        Ok(playback) => playback,
        Err(error) => {
            // There is no run that anybody could want to keep.
            let abandoned = recording.map_or(Ok(()), Recording::abandon);
            abandoned.map_err(cannot_record)?;
            return Err(format!("{}: {error}", path.display()));
        }
    };
    let out = BufWriter::new(io::stdout().lock());
    let mut session = Session {
        playback,
        printer: Printer::new(&names, &steps, out),
        recording,
        directory,
        input: lines(),
        interrupted,
        again: Command::Step(1),
    };
    // From here on, whatever happens, what was recorded is worth keeping.
    let ended = print(format_args!("{}\n", identity(&scenario))).and_then(|()| session.serve());
    let Session {
        playback,
        printer,
        mut recording,
        ..
    } = session;
    drop(printer);
    let mut result = ended;
    if playback.has_ended() && result.is_ok() {
        let out = BufWriter::new(io::stdout().lock());
        result = conclude(playback.simulation(), out)
            .map_err(cannot_write_output)
            .and_then(|failed| judge(path, &scenario, &failed));
    }
    let (Some(directory), Some(mut recording)) = (directory, recording.take()) else {
        return result;
    };
    if let Some(recorder) = recording.recorder() {
        if let Some(parent) = playback.parent() {
            recorder.forked_from(parent.clone());
        }
        if !playback.has_ended() {
            recorder.stopped_at(playback.moment());
        }
    }
    // A run that did not end as it should is worth keeping too.
    let checksum = recording.finish().map_err(cannot_record)?;
    let place = directory.display();
    let printed = print(format_args!("recorded in {place}, sha256:{checksum}\n"));
    result.and(printed)
}

/// What somebody can enter.
#[derive(Clone, Debug, PartialEq)]
enum Command {
    Step(u64),
    Message(u64),
    Event(u64),
    To(Time),
    Play(Speed),
    End,
    Save(String),
    Where,
    Help,
    Quit,
}

struct Session<'a> {
    playback: Playback,
    printer: Printer<'a, BufWriter<StdoutLock<'static>>>,
    recording: Option<Recording>,
    /// Where it is recorded.
    directory: Option<&'a Path>,
    input: Receiver<String>,
    /// Somebody wants the program to end.
    interrupted: Arc<AtomicBool>,
    /// What an empty line does.
    again: Command,
}

impl Session<'_> {
    /// Returns once the run has ended, or somebody wants to stop.
    fn serve(&mut self) -> Result<(), String> {
        self.tell_place();
        let mut next = None;
        while !self.playback.has_ended() {
            let Some(line) = next.take().or_else(|| self.wait()) else {
                break;
            };
            let command = match Command::parse(&line) {
                Ok(command) => command.unwrap_or_else(|| self.again.clone()),
                Err(problem) => {
                    tell(&problem);
                    continue;
                }
            };
            if matches!(command, Command::Step(_) | Command::Message(_)) {
                self.again = command.clone();
            }
            match command {
                Command::Step(steps) => self.go(Until::Steps(steps))?,
                Command::Message(messages) => {
                    for _ in 0..messages {
                        self.go(Until::Message)?;
                        if self.is_over() {
                            break;
                        }
                    }
                }
                Command::Event(number) => {
                    let next = self.playback.moment().next_event.as_u64();
                    if number < next {
                        tell(&format!("event {number} does not come: the next is {next}"));
                    } else {
                        self.go(Until::Event(number))?;
                        if self.playback.moment().next_event.as_u64() <= number
                            && self.playback.has_ended()
                        {
                            tell(&format!("the run ended before event {number}"));
                        }
                    }
                }
                Command::To(time) => {
                    let now = self.playback.place().time;
                    if time < now {
                        tell(
                            "a run cannot go back, but one from an earlier snapshot can start there",
                        );
                    } else {
                        self.go(Until::Time(time))?;
                    }
                }
                // An empty line only pauses.
                Command::Play(speed) => {
                    next = self.play(speed)?.filter(|line| !line.trim().is_empty());
                }
                Command::End => self.go(Until::Time(Time::MAX))?,
                Command::Save(file) => self.save(Path::new(&file)),
                Command::Where => {}
                Command::Help => {
                    tell(HELP);
                    continue;
                }
                Command::Quit => break,
            }
            self.tell_place();
        }
        Ok(())
    }

    fn is_interrupted(&self) -> bool {
        self.interrupted.load(Ordering::Relaxed)
    }

    fn is_over(&self) -> bool {
        self.playback.has_ended() || self.is_interrupted()
    }

    /// The next line, or `None` if there will be none or somebody interrupts the program.
    fn wait(&self) -> Option<String> {
        while !self.is_interrupted() {
            match self.input.recv_timeout(WAIT) {
                Ok(line) => return Some(line),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
        None
    }

    /// Goes there as fast as it can, unless somebody interrupts the program.
    fn go(&mut self, until: Until) -> Result<(), String> {
        // In slices, the steps have to be counted here.
        let goal = match until {
            Until::Steps(steps) => Some(self.playback.place().steps.saturating_add(steps)),
            Until::Message | Until::Event(_) | Until::Time(_) => None,
        };
        loop {
            let until = goal.map_or(until, |goal| {
                Until::Steps(goal.saturating_sub(self.playback.place().steps))
            });
            if self.advance(until, SLICE)? != Progress::Limited || self.is_interrupted() {
                return Ok(());
            }
        }
    }

    /// Goes on, and shows and records what happens.
    fn advance(&mut self, until: Until, most: u64) -> Result<Progress, String> {
        let printer = &mut self.printer;
        let progress = match &mut self.recording {
            Some(recording) => {
                let mut observers = (printer, recording.observer());
                self.playback.advance(until, most, &mut observers)
            }
            None => self.playback.advance(until, most, printer),
        };
        self.printer.flush().map_err(cannot_write_output)?;
        if let Some(recording) = &mut self.recording {
            recording.flush();
        }
        let problem = self.recording.as_mut().and_then(Recording::problem);
        problem.map_or(Ok(progress), |error| Err(format!("cannot record: {error}")))
    }

    /// Plays until the run ends or somebody enters something, and returns that.
    fn play(&mut self, speed: Speed) -> Result<Option<String>, String> {
        tell("playing, press Enter to pause");
        let pace = Pace::new(self.playback.place().time, speed);
        let started = Instant::now();
        // Without anybody to pause it, it plays to its end.
        let mut is_attended = true;
        loop {
            let due = pace.due(started.elapsed());
            let wait = match self.advance(Until::Time(due), SLICE)? {
                Progress::Ended => return Ok(None),
                // It is behind.
                Progress::Limited => Duration::ZERO,
                Progress::Reached => {
                    let next = self.playback.next_step().unwrap_or(self.playback.end());
                    pace.until(next)
                        .saturating_sub(started.elapsed())
                        .min(FRAME)
                }
            };
            if self.is_interrupted() {
                return Ok(None);
            }
            if !is_attended {
                thread::sleep(wait);
                continue;
            }
            match self.input.recv_timeout(wait) {
                Ok(line) => return Ok(Some(line)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => is_attended = false,
            }
        }
    }

    /// Writes a snapshot, and never over another file.
    fn save(&self, path: &Path) {
        if self.is_in_recording(path) {
            tell("only the recording can write in its directory, so save it somewhere else");
            return;
        }
        let write = |json: String| File::create_new(path)?.write_all(json.as_bytes());
        let file = path.display();
        let told = match self.playback.snapshot() {
            Ok(snapshot) => match write(snapshot.to_json()) {
                Ok(()) => format!("saved in {file}, sha256:{}", snapshot.sha256()),
                Err(error) => format!("cannot save in {file}: {error}"),
            },
            Err(error) => error.to_string(),
        };
        tell(&told);
    }

    fn is_in_recording(&self, path: &Path) -> bool {
        let Some(directory) = self.directory.and_then(|path| path.canonicalize().ok()) else {
            return false;
        };
        let parent = match path.parent() {
            Some(parent) if parent != Path::new("") => parent,
            _ => Path::new("."),
        };
        let parent = parent.canonicalize();
        parent.is_ok_and(|parent| parent.starts_with(directory))
    }

    fn tell_place(&self) {
        let (place, moment) = (self.playback.place(), self.playback.moment());
        let (time, steps) = (place.time, place.steps);
        let done = match steps {
            1 => "1 step".to_owned(),
            _ => format!("{steps} steps"),
        };
        if self.playback.has_ended() {
            tell(&format!("ended at {time} after {done}"));
            return;
        }
        let next = match self.playback.next_step() {
            Some(next) => format!("The next step is at {next}"),
            None => format!("No step is left until the end at {}", self.playback.end()),
        };
        let event = moment.next_event.as_u64();
        tell(&format!(
            "paused at {time} after {done}. {next}, and the next event has number {event}"
        ));
    }
}

impl Command {
    /// `None` for an empty line.
    fn parse(line: &str) -> Result<Option<Self>, String> {
        let line = line.trim();
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        let count = || match rest {
            "" => Ok(1),
            _ => rest
                .parse()
                .map_err(|_| format!("`{rest}` is not a number, so use it like `{word} 5`")),
        };
        let command = match word {
            "" => return Ok(None),
            "step" => Self::Step(count()?),
            "message" => Self::Message(count()?),
            "event" if !rest.is_empty() => Self::Event(count()?),
            "to" if !rest.is_empty() => Self::To(time(rest).ok_or_else(|| {
                format!("`{rest}` is not a time, so use it like `to 1.5` or `to 1500ms`")
            })?),
            "play" if rest.is_empty() => Self::Play(Speed::REAL_TIME),
            "play" => {
                let speed = rest.parse().ok().and_then(Speed::new);
                Self::Play(speed.ok_or_else(|| {
                    format!("`{rest}` is not a speed above zero, so use it like `play 2`")
                })?)
            }
            "save" if !rest.is_empty() => Self::Save(rest.to_owned()),
            "end" | "where" | "help" | "quit" if !rest.is_empty() => {
                return Err(format!("`{word}` stands alone"));
            }
            "end" => Self::End,
            "where" => Self::Where,
            "help" => Self::Help,
            "quit" => Self::Quit,
            "to" => return Err("use it like `to 1.5` or `to 1500ms`".to_owned()),
            "event" => return Err("use it like `event 100`".to_owned()),
            "save" => return Err("use it like `save here.json`".to_owned()),
            _ => return Err(format!("there is no command `{word}`, see `help`")),
        };
        Ok(Some(command))
    }
}

/// Reads seconds, as they are printed, or a number with the unit `s` or `ms`.
fn time(text: &str) -> Option<Time> {
    let (number, decimals) = match text.strip_suffix("ms") {
        Some(number) => (number, 6),
        None => (text.strip_suffix('s').unwrap_or(text), 9),
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, "0"));
    let is_number =
        |digits: &str| !digits.is_empty() && digits.bytes().all(|digit| digit.is_ascii_digit());
    if !is_number(whole) || !is_number(fraction) || fraction.len() > decimals {
        return None;
    }
    let nanos = format!("{whole}{fraction:0<decimals$}").parse().ok()?;
    Some(Time::from_nanos(nanos))
}

/// Answers somebody who enters commands.
fn tell(text: &str) {
    #[expect(
        clippy::let_underscore_must_use,
        reason = "the run matters more than an answer that nobody can read"
    )]
    let _ = writeln!(io::stderr(), "{text}");
}

/// Becomes true when somebody interrupts or terminates the program. The second time ends it at once.
#[cfg(unix)]
fn interrupts() -> Result<Arc<AtomicBool>, String> {
    use signal_hook::consts::{SIGINT, SIGTERM};
    use signal_hook::flag;

    let interrupted = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM] {
        flag::register_conditional_shutdown(signal, 1, Arc::clone(&interrupted))
            .and_then(|_| flag::register(signal, Arc::clone(&interrupted)))
            .map_err(|error| format!("cannot wait for signals: {error}"))?;
    }
    Ok(interrupted)
}

/// Elsewhere, an interrupt ends the program at once.
#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps, reason = "it can fail elsewhere")]
fn interrupts() -> Result<Arc<AtomicBool>, String> {
    Ok(Arc::default())
}

/// The lines of standard input. They come from a thread, so that a run can play meanwhile.
fn lines() -> Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lines() {
            // Whatever cannot be read ends the input.
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_times() {
        let nanos = |text| time(text).map(Time::as_nanos);
        for (text, expected) in [
            ("0", 0),
            ("2", 2_000_000_000),
            ("2s", 2_000_000_000),
            ("1.500000001", 1_500_000_001),
            ("1500ms", 1_500_000_000),
            ("0.000001ms", 1),
        ] {
            assert_eq!(nanos(text), Some(expected), "{text}");
        }
        for wrong in [
            "",
            ".",
            "1.",
            ".5",
            "-1",
            "+1",
            "1e3",
            "1 s",
            "ms",
            "1.0000000001",
            "1m",
        ] {
            assert_eq!(nanos(wrong), None, "{wrong}");
        }
        assert_eq!(nanos("99999999999999999999"), None);
    }

    #[test]
    fn reads_commands() {
        let read = |line| Command::parse(line).unwrap();
        assert_eq!(read("  "), None);
        assert_eq!(read("step"), Some(Command::Step(1)));
        assert_eq!(read(" message  3 "), Some(Command::Message(3)));
        assert_eq!(read("event 7"), Some(Command::Event(7)));
        assert_eq!(read("play"), Some(Command::Play(Speed::REAL_TIME)));
        let file = "a file.json".to_owned();
        assert_eq!(read("save a file.json"), Some(Command::Save(file)));
        for wrong in [
            "step x", "step -1", "event", "to", "to x", "play 0", "play -1", "play nan", "save",
            "quit now", "fly",
        ] {
            assert!(Command::parse(wrong).is_err(), "{wrong}");
        }
    }
}
