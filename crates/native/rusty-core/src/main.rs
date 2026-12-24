//! Command-line entry point.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use rusty_core_scenario::{Scenario, json_schema};

const USAGE: &str = "\
Usage:
  rusty-core validate <file>  Check a scenario without running it
  rusty-core schema           Print the JSON Schema of scenario files
  rusty-core --version        Print the version";

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let words: Vec<_> = args.iter().map(|arg| arg.to_str()).collect();
    match words[..] {
        [Some("validate"), _] => return validate(Path::new(&args[1])),
        [Some("schema")] => print!("{}", json_schema()),
        [Some("--version")] => println!("rusty-core {}", env!("CARGO_PKG_VERSION")),
        [Some("--help")] => println!("{USAGE}"),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

fn validate(path: &Path) -> ExitCode {
    let file = path.display();
    let yaml = match fs::read_to_string(path) {
        Ok(yaml) => yaml,
        Err(error) => {
            eprintln!("{file}: {error}");
            return ExitCode::FAILURE;
        }
    };
    match Scenario::parse(&yaml) {
        Ok(scenario) => {
            println!("{file}: valid");
            println!("scenario sha256:{}", scenario.hash());
            println!("seed {}", scenario.seed);
            ExitCode::SUCCESS
        }
        Err(problems) => {
            for problem in problems {
                eprintln!("{file}:{problem}");
            }
            ExitCode::FAILURE
        }
    }
}
