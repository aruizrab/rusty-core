//! Plays a scenario step by step or in real time, as somebody says on standard input.
//!
//! Standard output gets what `sim` would print. Answers to commands go to standard error, so that
//! they do not mix.

use std::fmt;
use std::fs::File;
use std::io::{self, BufWriter, StdoutLock, Write};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, RecvTimeoutError},
};
use std::thread;
use std::time::{Duration, Instant};

use prost::Message;
use rusty_core_control::Control;
use rusty_core_control::v1alpha1::{self as api, step_request::To};
use rusty_core_dataset::{Known, ReachedLimit, Recorder};
use rusty_core_node::{Observer, Time};
use rusty_core_playback::{Playback, Rest, Snapshot};
use rusty_core_setup::AnyNode;

use crate::failure::Failure;
use crate::{
    cannot_write_output, identity, judge,
    limits::{RunLimits, Stopped},
    load_within, note_nothing_is_recorded, print, print_recorded, read_input,
    record::{Completed, Options, Recording},
    sim::{Printer, conclude},
};

const HELP: &str = "\
step [n]        Make n steps, or 1. In a step, one node handles one input, or a fault acts
message [n]     Go on until n messages have arrived, or 1
event <number>  Go on until the event with this number, as `id` in the event table
to <time>       Go on until everything up to this time has happened, such as 1.5, 1.5s or 1500ms
play [speed]    Play in real time, or that many times as fast. The next line that you enter pauses it
end             Go on until the scenario ends
record <dir>    Record what happens from here on, in a new directory
stop            End the recording. The run stays where it is
save <file>     Save where the run is, for the commands `restore` and `fork` of the program
where           Say where the run is
help            Show this
quit            Stop here
An empty line repeats the last step or message.";

/// Steps between two looks at what somebody enters.
const SLICE: u32 = 1_000;

/// How long an interrupt can go unnoticed while nobody enters anything.
const WAIT: Duration = Duration::from_millis(50);

/// The longest time in which a playing run shows nothing of what is due.
const FRAME: Duration = Duration::from_millis(20);

/// Plays a scenario from its start, and records it if there is a directory.
pub(crate) fn play(
    path: &Path,
    directory: Option<&Path>,
    limits: RunLimits,
) -> Result<(), Failure> {
    let (scenario, ..) = load_within(path, &limits)?;
    let create = api::CreateRunRequest {
        scenario,
        ..api::CreateRunRequest::default()
    };
    let core = Core::new("CreateRun", &create, limits);
    let core = core.map_err(|error| Failure::wrong(format!("{}: {error}", path.display())))?;
    session(path, core, false, directory)
}

/// Goes on from a snapshot. As a fork, the run names the saved one as its parent.
pub(crate) fn restore(
    path: &Path,
    directory: Option<&Path>,
    is_fork: bool,
    limits: RunLimits,
) -> Result<(), Failure> {
    let explain = |error: &dyn fmt::Display| format!("{}: {error}", path.display());
    let snapshot = read_input(path)?;
    let restore = api::RestoreRunRequest {
        snapshot,
        ..api::RestoreRunRequest::default()
    };
    let core = Core::new("RestoreRun", &restore, limits);
    session(
        path,
        core.map_err(|error| Failure::wrong(explain(&error)))?,
        is_fork,
        directory,
    )
}

/// A core of the control API in this program, with one run. So whatever is done to the run here,
/// others can do too.
struct Core {
    control: Control,
    /// The name of the run.
    run: String,
    since: Instant,
    limits: RunLimits,
}

impl Core {
    /// With the run that this call makes.
    fn new(method: &str, request: &impl Message, limits: RunLimits) -> Result<Self, String> {
        let mut core = Self {
            control: Control::new(limits.of_core()),
            run: String::new(),
            since: Instant::now(),
            limits,
        };
        let made: api::Run = core.call(method, request, &mut ())?;
        core.run = made.run;
        Ok(core)
    }

    fn call<A: Message + Default>(
        &mut self,
        method: &str,
        request: &impl Message,
        mut observer: &mut dyn Observer<AnyNode>,
    ) -> Result<A, String> {
        let request = request.encode_to_vec();
        let answer = self.control.call_watched(method, &request, &mut observer);
        let answer = answer.map_err(|error| error.message)?;
        A::decode(&*answer).map_err(|error| error.to_string())
    }

    /// Goes on for a moment. Returns how long nothing has to be done, or nothing if it is paused.
    fn advance(&mut self, mut observer: &mut dyn Observer<AnyNode>) -> Option<Duration> {
        let now = self.since.elapsed();
        self.control.advance_watched(now, SLICE, &mut observer)
    }

    /// Why the run cannot go on, if it has reached a limit.
    fn stopped(&self) -> Option<Stopped> {
        self.control.reached(&self.run).map(Stopped)
    }

    /// Starts to record the run as it is now, in a new directory.
    fn record(&self, directory: &Path) -> io::Result<Recording> {
        let playback = self.playback();
        let history = self.control.history(&self.run);
        let history = history.expect("nobody else can delete the run");
        let new = |create| {
            let (scenario, yaml) = (playback.scenario(), playback.yaml());
            Recorder::join(history, playback.simulation(), scenario, yaml, create)
        };
        let options = Options {
            joined: Some(playback.moment().next_event),
            ..Options::simulation(1)
        };
        Recording::start(directory, &options, new)
    }

    /// Ends a recording where the run is now.
    fn complete(&self, mut recording: Recording, rest: Rest) -> io::Result<Completed> {
        let playback = self.playback();
        if let Some(recorder) = recording.recorder() {
            playback.describe(recorder, rest)?;
        }
        recording.finish(Some(playback.simulation()))
    }

    fn playback(&self) -> &Playback {
        let playback = self.control.playback(&self.run);
        playback.expect("nobody else can delete the run")
    }

    /// Goes to where the run was saved, if it comes from a snapshot. The recording gets
    /// everything that happened before.
    fn arrive(
        &mut self,
        is_fork: bool,
        mut recording: Option<&mut Recording>,
        interrupted: &AtomicBool,
    ) -> Result<(), Failure> {
        let mut known = Known::new(self.playback().simulation());
        loop {
            let next = match &mut recording {
                Some(recording) => self.advance(&mut recording.observer()),
                None => self.advance(&mut ()),
            };
            let recorded = recording.as_mut();
            if let Some(limit) = recorded.and_then(|it| self.limits.too_large(it)) {
                return Err(Failure::wrong(Stopped(limit).to_string()));
            }
            if next.is_none() {
                break;
            }
            // It stops right after each change that it repeats.
            if let Some(recording) = &mut recording
                && let Some(news) = known.learn(self.playback().simulation())
            {
                recording.learn(news);
            }
            if interrupted.load(Ordering::Relaxed) {
                return Err("interrupted before the run was where it was saved"
                    .to_owned()
                    .into());
            }
        }
        let run = self.run.clone();
        let now: api::Run = self.call("GetRun", &api::GetRunRequest { run }, &mut ())?;
        if !now.problem.is_empty() {
            // A machine that has less to do can be fast enough the next time.
            return Err(match self.stopped() {
                Some(Stopped(ReachedLimit::Seconds(_))) => now.problem.into(),
                _ => Failure::wrong(now.problem),
            });
        }
        if is_fork {
            let run = self.run.clone();
            let fork: api::Run = self.call("ForkRun", &api::ForkRunRequest { run }, &mut ())?;
            let run = std::mem::replace(&mut self.run, fork.run);
            let gone = self.call("DeleteRun", &api::DeleteRunRequest { run }, &mut ())?;
            let api::DeleteRunResponse {} = gone;
        }
        Ok(())
    }
}

/// Does what standard input says until the run ends or nobody has anything more to say.
fn session(
    path: &Path,
    mut core: Core,
    is_fork: bool,
    directory: Option<&Path>,
) -> Result<(), Failure> {
    let playback = core.playback();
    let scenario = playback.scenario().clone();
    let start = |directory| {
        (core.record(directory))
            .map_err(|error| Failure::of(error.kind(), cannot_record(directory, &error)))
    };
    // Before there is a directory, which has to go if somebody interrupts.
    let interrupted = interrupts()?;
    let mut recording = directory.map(start).transpose()?;
    if recording.is_none() {
        note_nothing_is_recorded(&scenario);
    }

    if let Err(failure) = core.arrive(is_fork, recording.as_mut(), &interrupted) {
        // There is no run that anybody could want to keep.
        if let Some(recording) = recording {
            let directory = recording.directory().to_owned();
            let abandoned = recording.abandon();
            abandoned.map_err(|error| cannot_record(&directory, &error))?;
        }
        let message = format!("{}: {}", path.display(), failure.message);
        return Err(Failure { message, ..failure });
    }
    // With what was added before the run was saved. Nothing more can be added here.
    let simulation = core.playback().simulation();
    let (names, steps) = (simulation.names.clone(), simulation.steps.clone());
    let out = BufWriter::new(io::stdout().lock());
    let mut session = Session {
        core,
        printer: Printer::new(&names, &steps, out),
        recording,
        input: lines(),
        interrupted,
        again: Command::Step(1),
        failed: Ok(()),
    };
    // From here on, whatever happens, what was recorded is worth keeping.
    let changes = match session.core.playback().actions().len() {
        0 => String::new(),
        changes => format!("changes {changes}\n"),
    };
    let ended = print(format_args!("{}\n{changes}", identity(&scenario)));
    let ended = ended.and_then(|()| session.serve());
    // This is a run that failed, like one of `sim` that reaches a limit.
    let mut result = ended.map_err(|message| match session.core.stopped() {
        Some(_) => Failure::ran(message),
        None => message.into(),
    });
    let Session {
        core,
        printer,
        recording,
        failed,
        ..
    } = session;
    drop(printer);
    let playback = core.playback();
    if playback.has_ended() && result.is_ok() {
        let out = BufWriter::new(io::stdout().lock());
        result = conclude(playback.simulation(), out)
            .map_err(|error| cannot_write_output(error).into())
            .and_then(|wrong| judge(path, playback.simulation(), wrong));
    }
    // The run went on, but whoever wanted a recording has to know.
    result = result.and(failed.map_err(Failure::from));
    let Some(recording) = recording else {
        return result;
    };
    let directory = recording.directory().to_owned();
    // A run that did not end as it should is worth keeping too.
    let rest = core
        .stopped()
        .map_or(Rest::Never, |Stopped(limit)| Rest::Beyond(limit));
    let completed = core.complete(recording, rest);
    let completed = completed.map_err(|error| cannot_record(&directory, &error))?;
    let printed = print_recorded(&directory, &completed);
    result.and(printed.map_err(Failure::from))
}

fn cannot_record(directory: &Path, error: &impl fmt::Display) -> String {
    format!("cannot record in {}: {error}", directory.display())
}

/// What somebody can enter.
#[derive(Clone, Debug, PartialEq)]
enum Command {
    Step(u64),
    Message(u64),
    Event(u64),
    To(Time),
    /// As many virtual seconds in each second.
    Play(f64),
    End,
    Record(String),
    Stop,
    Save(String),
    Where,
    Help,
    Quit,
}

struct Session<'a> {
    core: Core,
    printer: Printer<'a, BufWriter<StdoutLock<'static>>>,
    recording: Option<Recording>,
    input: Receiver<String>,
    /// Somebody wants the program to end.
    interrupted: Arc<AtomicBool>,
    /// What an empty line does.
    again: Command,
    /// What was wrong with the first recording that could not be written, if there was one.
    failed: Result<(), String>,
}

impl Session<'_> {
    /// Returns once the run has ended, or somebody wants to stop.
    fn serve(&mut self) -> Result<(), String> {
        self.tell_place();
        let mut next = None;
        while !self.core.playback().has_ended() {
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
                Command::Step(steps) => self.step(To::Steps(steps))?,
                Command::Message(messages) => self.step(To::Messages(messages))?,
                Command::Event(number) => {
                    self.step(To::Event(number))?;
                    let playback = self.core.playback();
                    // The last events come only with the end.
                    if playback.has_ended() && playback.moment().next_event.as_u64() <= number {
                        tell(&format!("the run ended before event {number}"));
                    }
                }
                Command::To(time) => {
                    let (now, end) = {
                        let playback = self.core.playback();
                        (playback.place().time, playback.end())
                    };
                    if time < now {
                        tell(
                            "a run cannot go back, but one from an earlier snapshot can start there",
                        );
                    } else {
                        self.go_to(time.min(end))?;
                    }
                }
                // An empty line only pauses.
                Command::Play(speed) => {
                    next = self.play(speed)?.filter(|line| !line.trim().is_empty());
                }
                Command::End => self.go_to(self.core.playback().end())?,
                Command::Record(directory) => self.record(Path::new(&directory)),
                Command::Stop => self.stop(),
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

    fn step(&mut self, to: To) -> Result<(), String> {
        let run = self.core.run.clone();
        self.go("Step", &api::StepRequest { run, to: Some(to) })
    }

    fn go_to(&mut self, time: Time) -> Result<(), String> {
        let play = api::PlayRequest {
            run: self.core.run.clone(),
            speed: None,
            until_ns: Some(time.as_nanos()),
        };
        self.go("Play", &play)
    }

    /// Makes a call and goes on as fast as it can until it is done, unless somebody interrupts the
    /// program.
    fn go(&mut self, method: &str, request: &impl Message) -> Result<(), String> {
        if !self.call(method, request)? {
            return Ok(());
        }
        while !self.is_interrupted() {
            if self.advance()?.is_none() {
                return Ok(());
            }
        }
        self.pause()
    }

    /// Makes a call that changes the run, and says whether it worked. If not, it tells why.
    fn call(&mut self, method: &str, request: &impl Message) -> Result<bool, String> {
        let called = self.watched(|core, observer| {
            let called: Result<api::Run, _> = core.call(method, request, observer);
            called
        })?;
        if let Err(error) = &called {
            tell(error);
        }
        Ok(called.is_ok())
    }

    fn pause(&mut self) -> Result<(), String> {
        let run = self.core.run.clone();
        self.call("Pause", &api::PauseRequest { run }).map(drop)
    }

    fn advance(&mut self) -> Result<Option<Duration>, String> {
        self.watched(Core::advance)
    }

    /// Lets the core do something, and shows and records what happens.
    fn watched<T>(
        &mut self,
        work: impl FnOnce(&mut Core, &mut dyn Observer<AnyNode>) -> T,
    ) -> Result<T, String> {
        let done = match &mut self.recording {
            Some(recording) => {
                let mut observers = (&mut self.printer, recording.observer());
                work(&mut self.core, &mut observers)
            }
            None => work(&mut self.core, &mut self.printer),
        };
        self.printer.flush().map_err(cannot_write_output)?;
        if let Some(recording) = &mut self.recording {
            recording.flush();
        }
        let problem = self.recording.as_mut().and_then(Recording::problem);
        if let Some(problem) = problem.map(ToString::to_string) {
            // It takes nothing more, and has no manifest, so nobody can take it for a complete one.
            if let Some(recording) = self.recording.take() {
                let problem = cannot_record(recording.directory(), &problem);
                self.fail(problem);
            }
        }
        let recording = self.recording.as_mut();
        if let Some(limit) = recording.and_then(|it| self.core.limits.too_large(it)) {
            tell(&format!("the recording has reached the limit of {limit}"));
            self.end_recording(Some(limit));
        }
        // Whoever plays it cannot do anything more.
        match self.core.stopped() {
            Some(stopped) => Err(stopped.to_string()),
            None => Ok(done),
        }
    }

    /// Plays until the run ends or somebody enters something, and returns that.
    fn play(&mut self, speed: f64) -> Result<Option<String>, String> {
        let play = api::PlayRequest {
            run: self.core.run.clone(),
            speed: Some(speed),
            until_ns: None,
        };
        if !self.call("Play", &play)? {
            return Ok(None);
        }
        tell("playing, press Enter to pause");
        // Without anybody to pause it, it plays to its end.
        let mut is_attended = true;
        let mut line = None;
        while line.is_none() && !self.is_interrupted() {
            let Some(wait) = self.advance()? else {
                return Ok(None);
            };
            let wait = wait.min(FRAME);
            if !is_attended {
                thread::sleep(wait);
                continue;
            }
            match self.input.recv_timeout(wait) {
                Ok(entered) => line = Some(entered),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => is_attended = false,
            }
        }
        // It has played while this waited, too.
        if self.advance()?.is_some() {
            self.pause()?;
        }
        Ok(line)
    }

    /// Starts a recording, unless there is one.
    fn record(&mut self, directory: &Path) {
        if let Some(recording) = &self.recording {
            let place = recording.directory().display();
            tell(&format!(
                "this is recorded in {place} already, which `stop` ends"
            ));
            return;
        }
        match self.core.record(directory) {
            Ok(mut recording) => {
                // What there is now can be large.
                if let Some(limit) = self.core.limits.too_large(&mut recording) {
                    let problem = format!("its start alone goes beyond the limit of {limit}");
                    let problem = match recording.abandon() {
                        Ok(()) => problem,
                        Err(error) => format!("{problem}, and it cannot be removed: {error}"),
                    };
                    tell(&cannot_record(directory, &problem));
                    return;
                }
                self.recording = Some(recording);
                tell(&format!("recording in {}", directory.display()));
            }
            Err(error) => tell(&cannot_record(directory, &error)),
        }
    }

    /// Remembers what was wrong with a recording. The run goes on without it.
    fn fail(&mut self, problem: String) {
        tell(&problem);
        if self.failed.is_ok() {
            self.failed = Err(problem);
        }
    }

    /// Ends the recording, if there is one.
    fn stop(&mut self) {
        if self.recording.is_none() {
            tell("nothing is recorded, but `record` can start that");
        }
        self.end_recording(None);
    }

    /// Completes the recording, if there is one. If it has `reached` a limit, it says so.
    fn end_recording(&mut self, reached: Option<ReachedLimit>) {
        let Some(mut recording) = self.recording.take() else {
            return;
        };
        if let Some((limit, recorder)) = reached.zip(recording.recorder()) {
            recorder.reached(limit);
        }
        let directory = recording.directory().to_owned();
        let completed = match self.core.complete(recording, Rest::Unrecorded) {
            Ok(completed) => completed,
            Err(error) => return self.fail(cannot_record(&directory, &error)),
        };
        for problem in &completed.problems {
            tell(&format!("invalid dataset: {problem}"));
        }
        let (place, checksum) = (directory.display(), completed.checksum);
        tell(&format!("recorded in {place}, sha256:{checksum}"));
    }

    /// Writes a snapshot, and never over another file.
    fn save(&mut self, path: &Path) {
        if self.is_in_recording(path) {
            tell("only the recording can write in its directory, so save it somewhere else");
            return;
        }
        let write = |json: String| File::create_new(path)?.write_all(json.as_bytes());
        let file = path.display();
        let run = self.core.run.clone();
        let saved = self
            .core
            .call("SaveRun", &api::SaveRunRequest { run }, &mut ());
        let saved = saved.and_then(|api::SavedRun { snapshot }| {
            let hash = Snapshot::from_json(snapshot.as_bytes()).map(|saved| saved.sha256());
            let hash = hash.map_err(|error| error.to_string())?;
            let written = write(snapshot).map(|()| format!("saved in {file}, sha256:{hash}"));
            written.map_err(|error| format!("cannot save in {file}: {error}"))
        });
        let (Ok(told) | Err(told)) = saved;
        tell(&told);
    }

    fn is_in_recording(&self, path: &Path) -> bool {
        let directory = self.recording.as_ref().map(Recording::directory);
        let Some(directory) = directory.and_then(|path| path.canonicalize().ok()) else {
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
        let playback = self.core.playback();
        let (place, moment) = (playback.place(), playback.moment());
        let (time, steps) = (place.time, place.steps);
        let done = match steps {
            1 => "1 step".to_owned(),
            _ => format!("{steps} steps"),
        };
        if playback.has_ended() {
            tell(&format!("ended at {time} after {done}"));
            return;
        }
        let next = match playback.next_step() {
            Some(next) => format!("The next step is at {next}"),
            None => format!("No step is left until the end at {}", playback.end()),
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
        let command =
            match word {
                "" => return Ok(None),
                "step" => Self::Step(count()?),
                "message" => Self::Message(count()?),
                "event" if !rest.is_empty() => Self::Event(count()?),
                "to" if !rest.is_empty() => Self::To(time(rest).ok_or_else(|| {
                    format!("`{rest}` is not a time, so use it like `to 1.5` or `to 1500ms`")
                })?),
                "play" if rest.is_empty() => Self::Play(1.0),
                "play" => {
                    let speed = rest.parse().ok();
                    Self::Play(speed.ok_or_else(|| {
                        format!("`{rest}` is not a speed, so use it like `play 2`")
                    })?)
                }
                "record" if !rest.is_empty() => Self::Record(rest.to_owned()),
                "save" if !rest.is_empty() => Self::Save(rest.to_owned()),
                "end" | "stop" | "where" | "help" | "quit" if !rest.is_empty() => {
                    return Err(format!("`{word}` stands alone"));
                }
                "end" => Self::End,
                "stop" => Self::Stop,
                "where" => Self::Where,
                "help" => Self::Help,
                "quit" => Self::Quit,
                "to" => return Err("use it like `to 1.5` or `to 1500ms`".to_owned()),
                "event" => return Err("use it like `event 100`".to_owned()),
                "record" => return Err("use it like `record runs/one`".to_owned()),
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
        assert_eq!(read("play"), Some(Command::Play(1.0)));
        let file = "a file.json".to_owned();
        assert_eq!(read("save a file.json"), Some(Command::Save(file)));
        let directory = "a directory".to_owned();
        assert_eq!(read("record a directory"), Some(Command::Record(directory)));
        assert_eq!(read("stop"), Some(Command::Stop));
        assert_eq!(read("end"), Some(Command::End));
        assert_eq!(read("where"), Some(Command::Where));
        assert_eq!(read("help"), Some(Command::Help));
        assert_eq!(read("quit"), Some(Command::Quit));
        for (wrong, expected) in [
            ("step x", "`x` is not a number, "),
            ("step -1", "`-1` is not a number, "),
            ("event", "use it like `event 100`"),
            ("to", "use it like `to 1.5`"),
            ("to x", "`x` is not a time, "),
            ("play fast", "`fast` is not a speed, "),
            ("save", "use it like `save here.json`"),
            ("record", "use it like `record runs/one`"),
            ("stop now", "`stop` stands alone"),
            ("quit now", "`quit` stands alone"),
            ("fly", "there is no command `fly`"),
        ] {
            let error = Command::parse(wrong).unwrap_err();
            assert!(error.starts_with(expected), "{wrong}: {error}");
        }
    }
}
