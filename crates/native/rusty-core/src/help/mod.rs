//! What `--help` says, about the whole program and about each command.
//!
//! `docs/command-line.md` has the same texts, and a test compares them.

use std::ffi::OsString;
use std::fmt::Write as _;

use crate::call;

mod commands;

pub(crate) use commands::PLAYING;
use commands::{COMMANDS, Command, Entry, HELP, LIMITS};

/// What people can read on GitHub about a command.
const DOCS: &str = "https://github.com/aruizrab/rusty-core/blob/main/docs/";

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
                                       Make a call of the control API of a live core
  rusty-core validate <file>           Check a scenario without running it
  rusty-core presets [<name>]          List the profiles of phones and the limits that a
                                       scenario can use by name, or print one of them
  rusty-core schema                    Print the JSON Schema of scenario files
  rusty-core --version                 Print the version
  rusty-core <command> --help          Explain a command, with its options and their
                                       defaults, an example and its exit codes"
);

/// The help that these arguments ask for, if they do. The error says why there is none.
pub(crate) fn asked(args: &[OsString]) -> Option<Result<String, String>> {
    let is_help = |arg: &OsString| arg == "--help" || arg == "-h";
    let (first, others) = args.split_first()?;
    if first == "help" || is_help(first) {
        let mut others = others
            .iter()
            .filter(|arg| !is_help(arg) && *arg != "--version");
        let Some(name) = others.next() else {
            return Some(Ok(format!("{USAGE}\n")));
        };
        let others: Vec<_> = others.collect();
        let about_all = |problem| format!("{problem}\nSee `rusty-core --help`.");
        return Some(match (name.to_str(), &others[..]) {
            (Some("call"), []) => call::help(None),
            (Some("call"), [call]) => call::help(Some(&call.to_string_lossy()))
                .map_err(|problem| format!("{problem}\nSee `rusty-core call --help`.")),
            (_, []) => find(name)
                .map(Command::help)
                .ok_or_else(|| about_all(unknown(name))),
            _ => Err(about_all("help is about one command at a time".to_owned())),
        });
    }
    if first == "--version" && others.iter().any(is_help) {
        return Some(Ok(format!("{USAGE}\n")));
    }
    // Before anything looks at the others, so that somebody who asks never starts a run.
    let command = find(first).filter(|_| others.iter().any(is_help))?;
    Some(Ok(command.help()))
}

/// What to write instead of these arguments: about their command if there is one, or else about all.
pub(crate) fn usage(args: &[OsString]) -> String {
    if args.first().is_some_and(|first| first == "--version") {
        return format!("--version takes nothing else\n{USAGE}");
    }
    let Some(command) = args.first().and_then(find) else {
        let problem = args.first().map(|name| unknown(name) + "\n");
        return problem.unwrap_or_default() + USAGE;
    };
    let name = command.name;
    format!("{}\nSee `rusty-core {name} --help`.", command.usage())
}

fn unknown(name: &OsString) -> String {
    let names = COMMANDS.iter().map(|command| command.name);
    let names = names.chain(["call"]).collect::<Vec<_>>().join(", ");
    format!("there is no command `{}`, only {names}", name.display())
}

fn find(name: &OsString) -> Option<&'static Command> {
    COMMANDS.iter().find(|command| name == command.name)
}

impl Command {
    fn usage(&self) -> String {
        let usage = format!("Usage: rusty-core {} {}", self.name, self.takes);
        usage.trim_end().to_owned()
    }

    /// Its own and those that several commands have.
    fn options(&self) -> Vec<Entry> {
        let limits = if self.has_limits { LIMITS } else { &[] };
        [self.options, limits, &[HELP]].concat()
    }

    fn help(&self) -> String {
        let mut text = format!("{}\n\n{}\n", self.usage(), wrapped(self.about, 0));
        text += &section("Arguments", self.arguments);
        text += &section("Options", &self.options());
        text += &section("Commands on standard input, one on each line", self.input);
        text += &section("Output", self.output);
        for (title, file) in self.files {
            let lines = file.lines().map(|line| format!("  {line}\n"));
            text = format!("{text}\n{title}:\n{}", lines.collect::<String>());
        }
        text += &ending(self.example, self.exits, self.see, self.page);
        text
    }
}

/// What the help of each command ends with.
pub(crate) fn ending(example: &str, exits: &[Entry], see: &[Entry], page: &str) -> String {
    let mut text = format!("\nExample:\n  {example}\n");
    text += &section("Exit codes", exits);
    text += &section("More", see);
    if see.is_empty() {
        text += "\nMore:\n";
    }
    text + &format!("  {DOCS}{page}\n")
}

/// Entries below each other, with what they mean in a column of its own, or below if there is no
/// room for one.
pub(crate) fn section(title: &str, entries: &[Entry]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let mut text = format!("\n{title}:\n");
    let longest = entries.iter().map(|(name, _)| name.len()).max();
    let column = longest.unwrap_or_default() + 4;
    for (name, about) in entries {
        let about = wrapped(about, column);
        // A string takes any text.
        let _ok = writeln!(text, "  {name:<0$}{1}", column - 2, about.trim_start());
    }
    text
}

/// A text in lines of at most 80 characters, each after so many spaces.
pub(crate) fn wrapped(text: &str, indent: usize) -> String {
    let (mut lines, mut line) = (Vec::new(), String::new());
    for word in text.split_whitespace() {
        if !line.is_empty() && indent + line.len() + 1 + word.len() > 80 {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    lines.push(line);
    let lines = lines
        .iter()
        .map(|line| format!("{:indent$}{line}", "").trim_end().to_owned());
    lines.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use rusty_core_scenario::{Configuration, KeyFile, Scenario, ServerConfiguration};

    use super::*;

    #[test]
    fn the_files_to_start_from_are_valid() {
        let (_, hints) = Scenario::parse_with_hints(commands::SCENARIO).unwrap();
        assert!(hints.is_empty(), "{hints:?}");
        ServerConfiguration::parse(commands::SERVER).unwrap();
        let configuration = Configuration::parse(commands::CONFIGURATION).unwrap();
        KeyFile::parse(commands::KEYS, &configuration).unwrap();
    }

    /// What the program says about itself has to be true, so this reads in its code which options
    /// it takes.
    #[test]
    fn the_help_has_each_option_and_no_other() {
        let limits = include_str!("../limits.rs");
        for (name, code) in [
            ("sim", include_str!("../main.rs")),
            ("batch", include_str!("../batch/mod.rs")),
        ] {
            let mut taken = options_in(code);
            taken.extend(options_in(limits));
            // These are about the program and not a command.
            taken.retain(|option| option != "--version");
            taken.push("--help".to_owned());
            taken.sort();
            taken.dedup();
            let command = find(&name.into()).unwrap();
            let mut told: Vec<_> = command.options().iter().map(|it| option(it.0)).collect();
            told.sort_unstable();
            assert_eq!(told, taken, "{name}");
        }
        let taken = options_in(include_str!("../call.rs"));
        let help = call::help(None).unwrap();
        for option in taken {
            assert!(help.contains(&format!("\n  {option}")), "{option}");
        }
    }

    /// The commands of the overview are those that have help, with the same arguments and options.
    #[test]
    fn the_overview_fits_the_help_of_each_command() {
        let all: Vec<_> = USAGE.split("\n  rusty-core ").skip(1).collect();
        for command in COMMANDS {
            let found = all
                .iter()
                .find(|it| it.split(' ').next() == Some(command.name));
            // Elsewhere, the program has no `run`.
            if command.name == "run" && cfg!(not(target_os = "linux")) {
                continue;
            }
            let (usage, _) = found
                .unwrap()
                .split_once(&" ".repeat(36))
                .unwrap_or((found.unwrap(), ""));
            for (name, _) in command.options {
                assert!(usage.contains(name), "{}: {name}", command.name);
            }
            for (name, _) in command.arguments {
                assert!(usage.contains(name), "{}: {name}", command.name);
                assert!(command.takes.contains(name), "{}: {name}", command.name);
            }
            let shown = usage.matches("--").count();
            assert_eq!(shown, command.options.len(), "{usage}");
        }
        let names = all.iter().filter_map(|it| it.split(' ').next());
        for name in names.filter(|it| !matches!(*it, "call" | "--version" | "<command>")) {
            assert!(find(&name.into()).is_some(), "{name}");
        }
    }

    #[test]
    fn help_fits_into_80_columns() {
        for command in COMMANDS {
            let help = command.help();
            // Nobody can break a link.
            let fits = |line: &str| line.len() <= 80 || line.contains(DOCS);
            assert!(help.lines().all(fits), "{help}");
            assert!(help.lines().all(|line| line.trim_end() == line), "{help}");
        }
    }

    /// All that is an option by itself in a code, such as `"--seed"`.
    fn options_in(code: &str) -> Vec<String> {
        let (code, _) = code.split_once("#[cfg(test)]").unwrap_or((code, ""));
        let parts = code.split('"').filter(|part| {
            part.strip_prefix("--").is_some_and(|name| {
                !name.is_empty() && name.chars().all(|it| it.is_ascii_lowercase() || it == '-')
            })
        });
        parts.map(str::to_owned).collect()
    }

    /// The option alone, without its value or its short form.
    fn option(shown: &str) -> &str {
        shown.split([' ', ',']).next().unwrap_or_default()
    }
}
