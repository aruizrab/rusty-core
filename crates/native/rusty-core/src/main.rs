//! Command-line entry point.

use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rusty_core_node::Time;
use rusty_core_scenario::{Preset, Problem, Scenario, json_schema};
use rusty_core_setup::Simulation;

mod batch;
mod call;
mod describe;
mod failure;
mod files;
mod limits;
mod play;
mod record;
#[cfg(target_os = "linux")]
mod run;
mod serve;
mod sim;

use batch::Batch;
use call::End;
use failure::Failure;
use limits::RunLimits;

/// That of musl lets only one thread at a time allocate, so runs side by side would wait for each
/// other most of the time.
#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(target_os = "linux")]
macro_rules! usage_of_run {
    () => {
        "  rusty-core run <configuration> <keys> [<directory>]
                                       Run a core for radios outside until it is
                                       interrupted, and record it in a new directory
"
    };
}
#[cfg(not(target_os = "linux"))]
macro_rules! usage_of_run {
    () => {
        ""
    };
}

/// The stack of each thread that runs or records a simulation. The main thread usually has as much.
const STACK: usize = 8 << 20;

const USAGE: &str = concat!(
    "\
Usage:
  rusty-core sim [--seed <number>] <file> [<directory>]
                                       Run a scenario on virtual time, and record
                                       it in a new directory
  rusty-core batch [--seeds <first>-<last>] [--jobs <count>]
                   [--part <index>/<count>] [--record <directory>]
                   [--then <program> [--then-delete]] <file>...
                                       Run many scenarios side by side, each with
                                       every seed, and record each in a directory
                                       of its own. With --part, do only one of
                                       several parts, counted from 0. With --then,
                                       start a program with each directory, and
                                       with --then-delete, delete it afterwards
",
    usage_of_run!(),
    "  rusty-core play <file> [<directory>] Run a scenario step by step or in real time,
                                       with commands from standard input
  rusty-core restore <snapshot> [<directory>]
                                       Go on from where `save` in `play` saved a run
  rusty-core fork <snapshot> [<directory>]
                                       The same, as a new run that names the saved one
    --max-phones <count>, --max-events <count>, --max-time <time>,
    --max-memory-mib <count>, --max-recording-mib <count>
                                       With sim, batch, play, restore and fork: end a
                                       run that goes beyond, such as one from a file
                                       of somebody else
",
    "  rusty-core serve [<configuration>]   Offer the control API, with which programs
                                       create and watch runs, until it is interrupted
  rusty-core call [<option>...] [<call> [<field>=<value>...]]
                                       Make a call of the control API of a live
                                       core. --help lists the calls and options
  rusty-core validate <file>           Check a scenario without running it
  rusty-core presets [<name>]          List the profiles of phones that a scenario can
                                       use by their names, or print one of them
  rusty-core schema                    Print the JSON Schema of scenario files
  rusty-core --version                 Print the version"
);

#[cfg(not(target_os = "linux"))]
const NO_RUN: &str = "\
only the program for Linux can run a core for radios outside, \
see https://github.com/aruizrab/rusty-core/blob/main/docs/run.md";

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let words: Vec<_> = args.iter().map(|arg| arg.to_str()).collect();
    // The two that are left out end in order by themselves.
    #[cfg(target_os = "linux")]
    if !matches!(words.first(), Some(Some("run" | "serve"))) {
        end_on_signals();
    }
    let has_limits = matches!(
        words.first(),
        Some(Some("sim" | "batch" | "play" | "restore" | "fork"))
    );
    let (limits, args) = if has_limits {
        match RunLimits::take(&args) {
            Ok(taken) => taken,
            Err(message) => {
                say(format_args!("{message}\n{USAGE}"));
                return ExitCode::from(2);
            }
        }
    } else {
        (RunLimits::default(), args)
    };
    let words: Vec<_> = args.iter().map(|arg| arg.to_str()).collect();
    // Or a run would go on without the limit that somebody meant, in a directory with its name.
    let is_option = |word: &&str| word.starts_with("--");
    if has_limits
        && !matches!(words[0], Some("sim" | "batch"))
        && let Some(option) = words.iter().flatten().copied().find(is_option)
    {
        say(format_args!(
            "{} has no option {option}\n{USAGE}",
            words[0].unwrap_or_default()
        ));
        return ExitCode::from(2);
    }
    let result = match words[..] {
        [Some("sim"), _, ..] => match Sim::parse(&args[1..]) {
            Ok(sim) => sim.run(&limits),
            Err(message) => {
                say(format_args!("{message}\n{USAGE}"));
                return ExitCode::from(2);
            }
        },
        [Some("play"), _] => play::play(Path::new(&args[1]), None, limits),
        [Some("play"), _, _] => play::play(Path::new(&args[1]), Some(Path::new(&args[2])), limits),
        [Some("restore"), _] => play::restore(Path::new(&args[1]), None, false, limits),
        [Some("restore"), _, _] => play::restore(
            Path::new(&args[1]),
            Some(Path::new(&args[2])),
            false,
            limits,
        ),
        [Some("fork"), _] => play::restore(Path::new(&args[1]), None, true, limits),
        [Some("fork"), _, _] => {
            play::restore(Path::new(&args[1]), Some(Path::new(&args[2])), true, limits)
        }
        #[cfg(target_os = "linux")]
        [Some("run"), _, _] => run::run(Path::new(&args[1]), Path::new(&args[2]), None),
        #[cfg(target_os = "linux")]
        [Some("run"), _, _, _] => {
            let directory = Some(Path::new(&args[3]));
            run::run(Path::new(&args[1]), Path::new(&args[2]), directory)
        }
        #[cfg(not(target_os = "linux"))]
        [Some("run"), ..] => Err(Failure::wrong(NO_RUN)),
        [Some("serve")] => serve::serve(None),
        [Some("serve"), _] => serve::serve(Some(Path::new(&args[1]))),
        [Some("batch"), ..] => match Batch::parse(&args[1..]) {
            Ok(batch) => batch.run(&limits),
            Err(message) => {
                say(format_args!("{message}\n{USAGE}"));
                return ExitCode::from(2);
            }
        },
        [Some("call"), ..] => match call::call(&args[1..]) {
            Ok(()) => Ok(()),
            Err(End::Failed(message)) => Err(message.into()),
            Err(End::Usage(message)) => {
                say(format_args!("{message}\nSee `rusty-core call --help`."));
                return ExitCode::from(2);
            }
        },
        [Some("validate"), _] => validate(Path::new(&args[1])),
<<<<<<< HEAD
        [Some("presets")] => list_presets(),
        [Some("presets"), name] => print_preset(name.unwrap_or_default()),
        [Some("schema")] => print(format_args!("{}", json_schema())),
        [Some("--version")] => print(format_args!("rusty-core {}\n", rusty_core_dataset::VERSION)),
        [Some("--help")] => print(format_args!("{USAGE}\n")),
=======
        [Some("schema")] => print(format_args!("{}", json_schema())).map_err(Failure::from),
        [Some("--version")] => print(format_args!("rusty-core {}\n", rusty_core_dataset::VERSION))
            .map_err(Failure::from),
        [Some("--help")] => print(format_args!("{USAGE}\n")).map_err(Failure::from),
>>>>>>> origin/main
        _ => {
            say(format_args!("{USAGE}"));
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            say(format_args!("{}", failure.message));
            failure.code()
        }
    }
}

/// Linux ignores a signal to the first process of a container if the process does not say what to
/// do. So this does what happens elsewhere, and exits with the status that shells give for it.
#[cfg(target_os = "linux")]
fn end_on_signals() {
    if std::process::id() != 1 {
        return;
    }
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        let always = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let result = signal_hook::flag::register_conditional_shutdown(signal, 128 + signal, always);
        if let Err(error) = result {
            warn(format_args!("Ctrl+C will not end this: {error}"));
        }
    }
}

/// What the command `sim` runs.
#[derive(Debug, PartialEq, Eq)]
struct Sim {
    file: PathBuf,
    /// Where to record it.
    directory: Option<PathBuf>,
    /// In place of the one in the file.
    seed: Option<u64>,
}

impl Sim {
    /// Reads the arguments of the command. The error says what is wrong with them.
    fn parse(args: &[OsString]) -> Result<Self, String> {
        let (mut paths, mut seed) = (Vec::new(), None);
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if arg == "--seed" {
                let value = args.next().ok_or("--seed needs a value")?.to_string_lossy();
                let number = value.parse();
                let number = number.map_err(|_| {
                    format!("--seed {value}: expected a number from 0 to {}", u64::MAX)
                })?;
                if seed.replace(number).is_some() {
                    return Err("--seed is there twice".to_owned());
                }
            } else if arg.as_encoded_bytes().starts_with(b"--") {
                return Err(format!("sim has no option {}", arg.display()));
            } else {
                paths.push(PathBuf::from(arg));
            }
        }
        let mut paths = paths.into_iter();
        let file = paths.next().ok_or("sim needs a scenario")?;
        let directory = paths.next();
        if paths.next().is_some() {
            return Err("sim takes one scenario and one directory. For more, use batch".to_owned());
        }
        Ok(Self {
            file,
            directory,
            seed,
        })
    }

    /// Runs the scenario, and records it if there is a directory.
    fn run(&self, limits: &RunLimits) -> Result<(), Failure> {
        let path = &*self.file;
        let (yaml, scenario, limits) = match self.seed {
            None => load_within(path, limits)?,
            Some(seed) => {
                let yaml = read_input(path)?;
                let limits = check(path, &yaml, limits)?;
                let (yaml, scenario) = Scenario::parse_with_seed(&yaml, seed)
                    .map_err(|problems| Failure::wrong(explain(path, &problems)))?;
                (yaml, scenario, limits)
            }
        };
        let new = Simulation::new(&scenario);
        let mut simulation =
            new.map_err(|error| Failure::wrong(format!("{}: {error}", path.display())))?;
        let Some(directory) = &self.directory else {
            note_nothing_is_recorded(&scenario);
            return print_run(path, &scenario, &mut simulation, &limits, None);
        };

        let cannot_record = |error: io::Error| {
            let message = format!("cannot record in {}: {error}", directory.display());
            Failure::of(error.kind(), message)
        };
        let unfinished = record::Unfinished::start(directory)?;
        // A run that did not end as it should is worth keeping too.
        let run = |simulation: &mut _, recording: &mut record::Recording| {
            print_run(path, &scenario, simulation, &limits, Some(recording))
        };
        let place = unfinished.directory();
        let options = record::Options {
            is_made: true,
            ..record::Options::simulation(1)
        };
        let (result, completed) =
            record::record(place, &scenario, &yaml, &options, &mut simulation, run)
                .map_err(cannot_record)?;
        unfinished.complete().map_err(cannot_record)?;
        let printed = print_recorded(directory, &completed);
        result.and(printed.map_err(Failure::from))
    }
}

/// Says where a run is recorded, and why the dataset is not valid if it is not.
fn print_recorded(directory: &Path, completed: &record::Completed) -> Result<(), String> {
    let place = directory.display();
    for problem in &completed.problems {
        print(format_args!("invalid dataset: {problem}\n"))?;
    }
    let checksum = &completed.checksum;
    print(format_args!("recorded in {place}, sha256:{checksum}\n"))
}

/// Reminds somebody whose scenario says what to record that nothing is.
fn note_nothing_is_recorded(scenario: &Scenario) {
    let capture = &scenario.capture;
    if capture.export_keys || capture.decrypted_n1 || !capture.interfaces.is_empty() {
        say(format_args!(
            "note: nothing is recorded, because no directory was given"
        ));
    }
}

/// Runs a scenario and prints what happens. Fails if it does not end as it should.
fn print_run(
    path: &Path,
    scenario: &Scenario,
    simulation: &mut Simulation,
    limits: &RunLimits,
    recording: Option<&mut record::Recording>,
) -> Result<(), Failure> {
    let end = Time::ZERO.after(scenario.stop.at);
    let mut out = io::BufWriter::new(io::stdout().lock());
    let ended = writeln!(out, "{}", identity(scenario))
        .and_then(|()| sim::run(simulation, end, limits, recording, out))
        .map_err(cannot_write_output)?;
    let wrong = ended.map_err(|it| Failure::ran(format!("{}: {it}", path.display())))?;
    judge(path, simulation, wrong)
}

/// Says whether a run ended as it should, or what was `wrong`.
fn judge(path: &Path, simulation: &Simulation, wrong: sim::Wrong) -> Result<(), Failure> {
    let (failed, excused) = wrong.judge(simulation);
    if !excused.is_empty() {
        let wrong = excused.join(", ");
        print(format_args!(
            "without faults, this would be wrong: {wrong}\n"
        ))?;
    }
    if failed.is_empty() {
        return Ok(());
    }
    let (path, wrong) = (path.display(), failed.join(", "));
    Err(Failure::ran(format!(
        "{path}: the run did not end as it should: {wrong}"
    )))
}

/// What is wrong with a file, one problem per line.
fn explain(path: &Path, problems: &[Problem]) -> String {
    problems_in(problems, &format!("{}:", path.display()), "\n")
}

/// Reads a text file, or says why not.
fn read(path: &Path) -> Result<String, String> {
    read_input(path).map_err(|failure| failure.message)
}

/// The same, for what a command runs or checks.
fn read_input(path: &Path) -> Result<String, Failure> {
    fs::read_to_string(path)
        .map_err(|error| Failure::of(error.kind(), format!("{}: {error}", path.display())))
}

/// Warns if other users of this machine can read a file that `holds` a secret.
fn warn_if_others_can_read(path: &Path, holds: &str) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if fs::metadata(path).is_ok_and(|data| data.permissions().mode() & 0o077 != 0) {
            warn(format_args!(
                "other users of this machine can read {0}, which holds {holds}. \
                 To solve it, run chmod 600 {0}",
                path.display()
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = (path, holds);
}

fn warn(text: fmt::Arguments<'_>) {
    say(format_args!("warning: {text}"));
}

/// Unlike `eprintln!`, this does not panic if nobody reads the errors.
fn say(text: fmt::Arguments<'_>) {
    #[expect(
        clippy::let_underscore_must_use,
        reason = "the work and the exit code matter more than a line that nobody can read"
    )]
    let _ = writeln!(io::stderr(), "{text}");
}

/// Unlike `println!`, this does not panic if nobody reads the output any more.
fn print(text: fmt::Arguments<'_>) -> Result<(), String> {
    let mut out = io::stdout().lock();
    out.write_fmt(text)
        .and_then(|()| out.flush())
        .map_err(cannot_write_output)
}

#[expect(clippy::needless_pass_by_value, reason = "fits `map_err`")]
fn cannot_write_output(error: io::Error) -> String {
    format!("cannot write output: {error}")
}

<<<<<<< HEAD
fn list_presets() -> Result<(), String> {
    let all = Preset::all();
    let all = all.map(|Preset { name, about, .. }| format!("{name:<20} {about}\n"));
    print(format_args!("{}", all.collect::<String>()))
}

fn print_preset(name: &str) -> Result<(), String> {
    let preset = Preset::find(name)?;
    print(format_args!("{}", preset.as_profile()))
}

fn validate(path: &Path) -> Result<(), String> {
    let (scenario, hints) = parse(path, &read(path)?)?;
=======
fn validate(path: &Path) -> Result<(), Failure> {
    let (scenario, hints) = parse(path, &read_input(path)?)?;
>>>>>>> origin/main
    let (file, identity) = (path.display(), identity(&scenario));
    // This is about a file that is valid, so nobody has to change anything.
    let hints = hints.iter().map(|hint| {
        let (line, column, message) = (hint.line, hint.column, &hint.message);
        format!("{file}:{line}:{column}: hint: {message}\n")
    });
    let hints: String = hints.collect();
    Ok(print(format_args!("{hints}{file}: valid\n{identity}\n"))?)
}

/// What identifies a run, together with the version.
fn identity(scenario: &Scenario) -> String {
    format!(
        "scenario sha256:{}\nseed {}",
        scenario.hash(),
        scenario.seed
    )
}

/// Reads a scenario and its text, or says what is wrong with it, one problem per
/// line. Also says so if it is beyond one of these limits, and gives those for a run of it.
fn load_within(path: &Path, limits: &RunLimits) -> Result<(String, Scenario, RunLimits), Failure> {
    let yaml = read_input(path)?;
    let limits = check(path, &yaml, limits)?;
    let (scenario, _) = parse(path, &yaml)?;
    Ok((yaml, scenario, limits))
}

/// Refuses the text of a scenario that is beyond these limits, or gives those for a run of it.
fn check(path: &Path, yaml: &str, limits: &RunLimits) -> Result<RunLimits, Failure> {
    let checked = limits.check(yaml);
    checked.map_err(|problem| Failure::wrong(format!("{}: {problem}", path.display())))
}

/// Also says what is probably not meant.
fn parse(path: &Path, yaml: &str) -> Result<(Scenario, Vec<Problem>), Failure> {
    Scenario::parse_with_hints(yaml).map_err(|problems| Failure::wrong(explain(path, &problems)))
}

/// Every problem, each with `start` before it and `between` it and the next one.
fn problems_in(problems: &[Problem], start: &str, between: &str) -> String {
    let problems = problems.iter().map(|problem| format!("{start}{problem}"));
    problems.collect::<Vec<_>>().join(between)
}
