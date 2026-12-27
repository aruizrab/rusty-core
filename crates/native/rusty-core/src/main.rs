//! Command-line entry point.

use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::path::Path;
use std::process::ExitCode;

use rusty_core_dataset::Recorder;
use rusty_core_node::{Observer, Time};
use rusty_core_scenario::{Scenario, json_schema};
use rusty_core_setup::{AnyNode, Simulation};

mod describe;
mod play;
mod record;
#[cfg(all(feature = "run", target_os = "linux"))]
mod run;
mod sim;

use record::Recording;

#[cfg(all(feature = "run", target_os = "linux"))]
macro_rules! usage_of_run {
    () => {
        "  rusty-core run <configuration> <keys> [<directory>]
                                       Run a core for radios outside until it is
                                       interrupted, and record it in a new directory
"
    };
}
#[cfg(not(all(feature = "run", target_os = "linux")))]
macro_rules! usage_of_run {
    () => {
        ""
    };
}

const USAGE: &str = concat!(
    "\
Usage:
  rusty-core sim <file> [<directory>]  Run a scenario on virtual time, and record
                                       it in a new directory
",
    usage_of_run!(),
    "  rusty-core play <file> [<directory>] Run a scenario step by step or in real time,
                                       with commands from standard input
  rusty-core restore <snapshot> [<directory>]
                                       Go on from where `save` in `play` saved a run
  rusty-core fork <snapshot> [<directory>]
                                       The same, as a new run that names the saved one
",
    "  rusty-core validate <file>           Check a scenario without running it
  rusty-core schema                    Print the JSON Schema of scenario files
  rusty-core --version                 Print the version"
);

#[cfg(not(all(feature = "run", target_os = "linux")))]
const NO_RUN: &str = "\
this program cannot run a core for radios outside. That is not complete enough to be released, \
see https://github.com/aruizrab/rusty-core/blob/main/docs/run.md";

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let words: Vec<_> = args.iter().map(|arg| arg.to_str()).collect();
    #[cfg(all(feature = "run", target_os = "linux"))]
    if words.first() != Some(&Some("run")) {
        end_on_signals();
    }
    let result = match words[..] {
        [Some("sim"), _] => simulate(Path::new(&args[1]), None),
        [Some("sim"), _, _] => simulate(Path::new(&args[1]), Some(Path::new(&args[2]))),
        [Some("play"), _] => play::play(Path::new(&args[1]), None),
        [Some("play"), _, _] => play::play(Path::new(&args[1]), Some(Path::new(&args[2]))),
        [Some("restore"), _] => play::restore(Path::new(&args[1]), None, false),
        [Some("restore"), _, _] => {
            play::restore(Path::new(&args[1]), Some(Path::new(&args[2])), false)
        }
        [Some("fork"), _] => play::restore(Path::new(&args[1]), None, true),
        [Some("fork"), _, _] => play::restore(Path::new(&args[1]), Some(Path::new(&args[2])), true),
        #[cfg(all(feature = "run", target_os = "linux"))]
        [Some("run"), _, _] => run::run(Path::new(&args[1]), Path::new(&args[2]), None),
        #[cfg(all(feature = "run", target_os = "linux"))]
        [Some("run"), _, _, _] => {
            let directory = Some(Path::new(&args[3]));
            run::run(Path::new(&args[1]), Path::new(&args[2]), directory)
        }
        #[cfg(not(all(feature = "run", target_os = "linux")))]
        [Some("run"), ..] => Err(NO_RUN.to_owned()),
        [Some("validate"), _] => validate(Path::new(&args[1])),
        [Some("schema")] => print(format_args!("{}", json_schema())),
        [Some("--version")] => print(format_args!("rusty-core {}\n", rusty_core_dataset::VERSION)),
        [Some("--help")] => print(format_args!("{USAGE}\n")),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

/// Linux ignores a signal to the first process of a container if the process does not say what to
/// do. So this does what happens elsewhere, and exits with the status that shells give for it.
#[cfg(all(feature = "run", target_os = "linux"))]
fn end_on_signals() {
    if std::process::id() != 1 {
        return;
    }
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        let always = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let result = signal_hook::flag::register_conditional_shutdown(signal, 128 + signal, always);
        if let Err(error) = result {
            eprintln!("warning: Ctrl+C will not end this: {error}");
        }
    }
}

/// Runs a scenario, and records it if there is a directory.
fn simulate(path: &Path, directory: Option<&Path>) -> Result<(), String> {
    let (yaml, scenario) = load(path)?;
    let new = Simulation::new(&scenario);
    let mut simulation = new.map_err(|error| format!("{}: {error}", path.display()))?;
    let Some(directory) = directory else {
        note_nothing_is_recorded(&scenario);
        return print_run(path, &scenario, &mut simulation, ());
    };

    let cannot_record = |error| format!("cannot record in {}: {error}", directory.display());
    let (names, addresses) = (simulation.names.clone(), simulation.addresses.clone());
    let new = |create| Recorder::new(&scenario, &yaml, &names, &addresses, create);
    let mut recording = Recording::start(directory, new).map_err(cannot_record)?;
    let result = print_run(path, &scenario, &mut simulation, recording.observer());
    // A run that did not end as it should is worth keeping too.
    let checksum = recording.finish().map_err(cannot_record)?;
    let place = directory.display();
    let printed = print(format_args!("recorded in {place}, sha256:{checksum}\n"));
    result.and(printed)
}

/// Reminds somebody whose scenario says what to record that nothing is.
fn note_nothing_is_recorded(scenario: &Scenario) {
    let capture = &scenario.capture;
    if capture.export_keys || capture.decrypted_n1 || !capture.interfaces.is_empty() {
        let note = "note: nothing is recorded, because no directory was given";
        #[expect(
            clippy::let_underscore_must_use,
            reason = "the run matters more than the note, so it goes on if nobody can read it"
        )]
        let _ = writeln!(io::stderr(), "{note}");
    }
}

/// Runs a scenario and prints what happens. Fails if it does not end as it should.
fn print_run(
    path: &Path,
    scenario: &Scenario,
    simulation: &mut Simulation,
    observer: impl Observer<AnyNode>,
) -> Result<(), String> {
    let end = Time::ZERO.after(scenario.stop.at);
    let mut out = io::BufWriter::new(io::stdout().lock());
    let failed = writeln!(out, "{}", identity(scenario))
        .and_then(|()| sim::run(simulation, end, out, observer))
        .map_err(cannot_write_output)?;
    judge(path, scenario, &failed)
}

/// Says whether a run ended as it should. `failed` lists what was not as it should be.
fn judge(path: &Path, scenario: &Scenario, failed: &[String]) -> Result<(), String> {
    if failed.is_empty() {
        Ok(())
    } else if !scenario.faults.is_empty() {
        // Nobody can say what should happen then. That it ends is all that is certain.
        let failed = failed.join(", ");
        print(format_args!(
            "without faults, this would be wrong: {failed}\n"
        ))
    } else {
        Err(format!(
            "{}: the run did not end as it should: {}",
            path.display(),
            failed.join(", ")
        ))
    }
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

fn validate(path: &Path) -> Result<(), String> {
    let (_, scenario) = load(path)?;
    let (file, identity) = (path.display(), identity(&scenario));
    print(format_args!("{file}: valid\n{identity}\n"))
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
/// line.
fn load(path: &Path) -> Result<(String, Scenario), String> {
    let file = path.display();
    let yaml = fs::read_to_string(path).map_err(|error| format!("{file}: {error}"))?;
    let scenario = Scenario::parse(&yaml).map_err(|problems| {
        let lines: Vec<_> = problems.iter().map(|p| format!("{file}:{p}")).collect();
        lines.join("\n")
    })?;
    Ok((yaml, scenario))
}
