//! Command-line entry point.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write as _};
use std::path::Path;
use std::process::ExitCode;

use rusty_core_node::Time;
use rusty_core_scenario::{Scenario, json_schema};
use rusty_core_setup::Simulation;

mod describe;
mod sim;

const USAGE: &str = "\
Usage:
  rusty-core sim <file>       Run a scenario on virtual time
  rusty-core validate <file>  Check a scenario without running it
  rusty-core schema           Print the JSON Schema of scenario files
  rusty-core --version        Print the version";

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let words: Vec<_> = args.iter().map(|arg| arg.to_str()).collect();
    let result = match words[..] {
        [Some("sim"), _] => simulate(Path::new(&args[1])),
        [Some("validate"), _] => validate(Path::new(&args[1])),
        [Some("schema")] => {
            print!("{}", json_schema());
            Ok(())
        }
        [Some("--version")] => {
            println!("rusty-core {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        [Some("--help")] => {
            println!("{USAGE}");
            Ok(())
        }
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

fn simulate(path: &Path) -> Result<(), String> {
    let file = path.display();
    let scenario = load(path)?;
    let simulation = Simulation::new(&scenario).map_err(|error| format!("{file}: {error}"))?;

    let end = Time::ZERO.after(scenario.stop.at);
    let mut out = io::BufWriter::new(io::stdout().lock());
    let failed = writeln!(out, "{}", identity(&scenario))
        .and_then(|()| sim::run(simulation, end, out))
        .map_err(|error| format!("cannot write output: {error}"))?;
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{file}: not connected to the core at the end: {}",
            failed.join(", ")
        ))
    }
}

fn validate(path: &Path) -> Result<(), String> {
    let scenario = load(path)?;
    println!("{}: valid", path.display());
    println!("{}", identity(&scenario));
    Ok(())
}

/// What identifies a run, together with the version.
fn identity(scenario: &Scenario) -> String {
    format!(
        "scenario sha256:{}\nseed {}",
        scenario.hash(),
        scenario.seed
    )
}

/// Reads a scenario, or says what is wrong with it, one problem per line.
fn load(path: &Path) -> Result<Scenario, String> {
    let file = path.display();
    let yaml = fs::read_to_string(path).map_err(|error| format!("{file}: {error}"))?;
    Scenario::parse(&yaml).map_err(|problems| {
        let lines: Vec<_> = problems.iter().map(|p| format!("{file}:{p}")).collect();
        lines.join("\n")
    })
}
