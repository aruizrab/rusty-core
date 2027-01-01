//! Calls the control API of a live core, on this machine or another.
//!
//! The calls and their fields come from the definition of the API, so nothing here knows any of
//! them.

use std::cell::Cell;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, IsTerminal as _, Read as _, Write as _};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use rusty_core_node::Time;
use rusty_core_server::Token;
use rusty_core_server::client::{Call, Client, Failure, Field, Shown, calls};
use serde_json::Value;

use crate::help::{ending, section, wrapped};
use crate::{cannot_write_output, print, read, warn_if_others_can_read};

/// Where `serve` listens without a configuration.
const DEFAULT: &str = "http://127.0.0.1:5117";

/// A line that comes sooner does not end a stream, because it can be there already when somebody
/// enters several at once.
const STREAM: Duration = Duration::from_secs(1);

const USAGE: &str = "\
Usage: rusty-core call [<option>...] [<call> [<field>=<value>...]]

Calls the control API of a live core. Without a call, it reads calls from
standard input, one on each line.

  --core <address>        Where the core is. By default http://127.0.0.1:5117
  --token <file>          The file with its token
  --certificates <file>   Those to trust, for a core with https
  --json                  Print answers as JSON, one on each line
  --to <file>             Write the answer into a new file. If all of it is one
                          text, such as a saved run, only that text

The first three can also be in RUSTY_CORE_ADDRESS, RUSTY_CORE_TOKEN_FILE and
RUSTY_CORE_CERTIFICATES. A value @<file> is the content of that file, and @- is
that of standard input. A value that starts with @ needs another one before it.
Repeat a field that takes a list.

  --help, -h              Print this, or after a call what it takes and answers

Output:
  standard output  The answer: a field on each line without the empty ones, and
                   of a stream an event on each line, then one with `cursor`.
                   With --json, one object on each line with all fields
  standard error   Why a call failed, and the prompt

With a terminal, `quit` or Ctrl+D ends the prompt. From a file or another
program, the first call that fails ends it. Start a core with
`rusty-core serve`, which prints its address and token.
";

/// What the list of all calls begins with.
const CALLS: &str = "\nCalls, each with its fields in `rusty-core call <call> --help`:\n";

/// Of every call.
const EXITS: &[(&str, &str)] = &[
    ("0", "The core did it"),
    (
        "1",
        "The call failed. Standard error says why, such as `NOT_FOUND: there is no run run-7`",
    ),
    (
        "2",
        "There is no such call, field or option, or a field is missing. Nothing was sent. In a line of standard \
         input, such a mistake gives 1",
    ),
];

/// What follows `rusty-core call` in an example. A test checks that each call has one.
const EXAMPLES: &[(&str, &str)] = &[
    ("hello", "hello"),
    ("create-run", "create-run scenario=@my.yaml record=true"),
    ("list-runs", "list-runs"),
    ("get-run", "get-run run=run-1"),
    ("delete-run", "delete-run run=run-1"),
    ("play", "play run=run-1 until_ns=3000000000"),
    ("pause", "pause run=run-1"),
    ("step", "step run=run-1 messages=5"),
    ("change-run", "change-run run=run-1 change=@change.yaml"),
    ("fork-run", "fork-run run=run-1"),
    ("save-run", "save-run run=run-1 --to saved.json"),
    (
        "restore-run",
        "restore-run snapshot=@saved.json record=true",
    ),
    ("start-recording", "start-recording run=run-1"),
    ("stop-recording", "stop-recording run=run-1"),
    (
        "list-nodes",
        "list-nodes run=run-1 kinds=NODE_KIND_GNB kinds=NODE_KIND_AMF",
    ),
    (
        "stream-events",
        "stream-events run=run-1 stop_at_newest=true filter.kinds=reported",
    ),
    (
        "stream-labeled-events",
        "stream-labeled-events run=run-1 stop_at_newest=true filter.kinds=fault",
    ),
];

/// What somebody wants, and how.
#[derive(Default)]
struct Options {
    core: Option<String>,
    token: Option<String>,
    certificates: Option<String>,
    is_json: bool,
}

/// One call as it is entered.
#[derive(Debug, Default, PartialEq)]
struct Entered {
    /// The call, and then its fields.
    words: Vec<String>,
    /// The file for the answer.
    to: Option<String>,
    is_help: bool,
}

/// Fields and their values, as they were entered.
type Fields = Vec<(String, String)>;

/// Why the program ends without doing all that it was told.
pub(crate) enum End {
    /// This is wrong with the arguments.
    Usage(String),
    /// This did not work.
    Failed(String),
}

impl From<String> for End {
    fn from(problem: String) -> Self {
        Self::Failed(problem)
    }
}

/// Does what these arguments say.
pub(crate) fn call(args: &[OsString]) -> Result<(), End> {
    let mut options = Options::default();
    let words = args.iter().map(|arg| arg.to_str().map(str::to_owned));
    let words: Option<Vec<_>> = words.collect();
    let words = words.ok_or_else(|| End::Usage("the arguments are not UTF-8".to_owned()))?;
    if asks_for_help(&words) {
        let help = help(named(&words)).map_err(End::Usage)?;
        return Ok(print(format_args!("{help}"))?);
    }
    let mut entered = Entered::parse(words, Some(&mut options)).map_err(End::Usage)?;
    // As at the prompt.
    if entered.words.first().is_some_and(|word| word == "help") {
        entered.words.remove(0);
        entered.is_help = true;
    }
    let calls = calls();
    if entered.is_help {
        let help = help(entered.words.first().map(|it| &**it)).map_err(End::Usage)?;
        return Ok(print(format_args!("{help}"))?);
    }
    // Whoever makes a mistake in it learns that before there is a connection.
    if !entered.words.is_empty() {
        entered.resolve(&calls).map_err(End::Usage)?;
    }
    let session = Session {
        client: options.client()?,
        is_json: options.is_json,
        calls,
    };
    if entered.words.is_empty() {
        if entered.to.is_some() {
            return Err(End::Usage("`--to` needs a call".to_owned()));
        }
        return Ok(session.prompt()?);
    }
    Ok(session.make(&entered, true, || false)?)
}

impl Options {
    fn client(&self) -> Result<Client, String> {
        let or_from = |option: &Option<String>, name| {
            let given = option.clone();
            given.or_else(|| std::env::var(name).ok().filter(|value| !value.is_empty()))
        };
        let core = or_from(&self.core, "RUSTY_CORE_ADDRESS");
        let core = core.unwrap_or_else(|| DEFAULT.to_owned());
        let token = or_from(&self.token, "RUSTY_CORE_TOKEN_FILE").ok_or(
            "every call needs the token of the core, so give the file that has it with \
             `--token <file>`",
        )?;
        let token = Path::new(&token);
        let text = read(token)?.trim_ascii().to_owned();
        let text = Token::new(text).map_err(|error| format!("{}: {error}", token.display()))?;
        warn_if_others_can_read(token, "the token");
        // Those in the environment are for the cores that have some.
        let certificates = if core.starts_with("https:") {
            or_from(&self.certificates, "RUSTY_CORE_CERTIFICATES")
        } else {
            self.certificates.clone()
        };
        let certificates = certificates
            .map(|file| read(Path::new(&file)))
            .transpose()?;
        let client = Client::new(&core, text, certificates.as_deref().map(str::as_bytes));
        client.map_err(|error| error.to_string())
    }
}

impl Entered {
    /// Sorts words into options, the call and its fields. A line of the prompt has no `options`.
    fn parse(words: Vec<String>, mut options: Option<&mut Options>) -> Result<Self, String> {
        let mut entered = Self::default();
        let mut words = words.into_iter();
        while let Some(word) = words.next() {
            let mut value = || {
                let value = words.next();
                value.ok_or_else(|| format!("`{word}` needs a value after it"))
            };
            match (&*word, options.as_deref_mut()) {
                ("--core", Some(options)) => once(&word, &mut options.core, value()?)?,
                ("--token", Some(options)) => once(&word, &mut options.token, value()?)?,
                ("--certificates", Some(options)) => {
                    once(&word, &mut options.certificates, value()?)?;
                }
                ("--json", Some(options)) => options.is_json = true,
                ("--to", _) => once(&word, &mut entered.to, value()?)?,
                (option, _) if option.starts_with("--") => {
                    return Err(format!("there is no option `{option}` here"));
                }
                _ => entered.words.push(word),
            }
        }
        Ok(entered)
    }

    /// The call, and its fields with the values as they were entered.
    fn resolve<'a>(&self, calls: &'a [Call]) -> Result<(&'a Call, Fields), String> {
        let (name, fields) = self.words.split_first().ok_or("there is no call")?;
        let call = find(calls, name)?;
        let known = call.fields();
        let fields = fields.iter().map(|word| {
            let field = word.split_once('=');
            let (name, value) = field.ok_or_else(|| {
                format!("`{word}` has to be a field and its value, such as `run=run-1`")
            })?;
            if !known.iter().any(|field| field.name == name) {
                let known = known.iter().map(|field| &*field.name);
                let known = known.collect::<Vec<_>>().join(", ");
                let call = shown(call);
                return Err(if known.is_empty() {
                    format!("`{call}` has no fields")
                } else {
                    format!("`{call}` has no field `{name}`, only {known}")
                });
            }
            Ok((name.to_owned(), value.to_owned()))
        });
        let fields: Fields = fields.collect::<Result<_, _>>()?;
        for field in known {
            let mut given = fields.iter().filter(|(name, _)| *name == field.name);
            let first = given.next();
            if field.is_needed && first.is_none_or(|(_, value)| value.is_empty()) {
                return Err(format!("`{}` has to be there", field.name));
            }
            if !field.is_list && given.next().is_some() {
                return Err(format!("`{}` is there twice", field.name));
            }
        }
        Ok((call, fields))
    }
}

/// Whether somebody wants help. Then nothing else counts, or a word such as `--to` before it could
/// make the call all the same.
fn asks_for_help(words: &[String]) -> bool {
    words.iter().any(|word| is_help(word))
}

fn is_help(word: &str) -> bool {
    word == "--help" || word == "-h"
}

/// The call in these words, as far as they make sense.
fn named(words: &[String]) -> Option<&str> {
    let mut words = words.iter().map(|word| &**word).peekable();
    while let Some(word) = words.next() {
        match word {
            "--core" | "--token" | "--certificates" | "--to" => {
                words.next_if(|value| !is_help(value));
            }
            "help" => {}
            _ if word.starts_with('-') => {}
            _ => return Some(word),
        }
    }
    None
}

/// Where the help is for what these arguments try.
pub(crate) fn place_of_help(args: &[OsString]) -> String {
    let words = args.iter().map(|arg| arg.to_string_lossy().into_owned());
    let words: Vec<_> = words.collect();
    let calls = calls();
    let call = named(&words).and_then(|name| find(&calls, name).ok());
    call.map_or_else(
        || "rusty-core call --help".to_owned(),
        |call| format!("rusty-core call {} --help", shown(call)),
    )
}

/// What to do about a failure that somebody can only solve with the options.
fn remedy(failure: &Failure) -> &'static str {
    match failure {
        Failure::Refused { status, .. } if status == "UNAUTHENTICATED" => {
            ". So `--token` has to name the file with the token of this core"
        }
        Failure::Connection(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
            ". `--core` says where it is, and `rusty-core serve` starts one"
        }
        _ => "",
    }
}

/// Keeps the value of an option that can be there only once.
fn once(option: &str, kept: &mut Option<String>, value: String) -> Result<(), String> {
    if kept.replace(value).is_some() {
        return Err(format!("`{option}` is there twice"));
    }
    Ok(())
}

/// What a value stands for, which can be the content of a file.
fn content(value: String, is_alone: bool) -> Result<String, String> {
    let Some(file) = value.strip_prefix('@') else {
        return Ok(value);
    };
    if file.starts_with('@') {
        return Ok(file.to_owned());
    }
    if file != "-" {
        return read(Path::new(file));
    }
    if !is_alone {
        return Err("standard input has the calls already, so `@-` cannot read it".to_owned());
    }
    let mut text = String::new();
    let read = io::stdin().read_to_string(&mut text);
    read.map_err(|error| format!("cannot read standard input: {error}"))?;
    Ok(text)
}

fn find<'a>(calls: &'a [Call], name: &str) -> Result<&'a Call, String> {
    let mut found = calls.iter();
    let found = found.find(|call| call.name() == name || shown(call) == name);
    found.ok_or_else(|| {
        let names = calls.iter().map(shown).collect::<Vec<_>>().join(", ");
        format!("there is no call `{name}`, only {names}")
    })
}

/// The name of a call as people enter it: `create-run` for `CreateRun`.
fn shown(call: &Call) -> String {
    let mut name = String::new();
    for letter in call.name().chars() {
        if letter.is_ascii_uppercase() && !name.is_empty() {
            name.push('-');
        }
        name.push(letter.to_ascii_lowercase());
    }
    name
}

/// What there is to know about one call, or about all.
pub(crate) fn help(name: Option<&str>) -> Result<String, String> {
    let calls = calls();
    let Some(name) = name else {
        let example = "rusty-core call --token token create-run scenario=@my.yaml";
        let see = [("rusty-core serve --help", "Starts a core")];
        let ending = ending(example, EXITS, &see, "control-api.md");
        return Ok(format!("{USAGE}{ending}{CALLS}{}", list(&calls)));
    };
    Ok(help_of(find(&calls, name)?))
}

fn help_of(call: &Call) -> String {
    let name = shown(call);
    let fields = call.fields().into_iter().map(|field| {
        format!(
            "\n  {}=...\n{}",
            field.name,
            about(&field, "can be repeated")
        )
    });
    let fields: String = fields.collect();
    let mut help = format!("{name}\n{}\n{fields}", wrapped(&call.comment(), 2));
    let answer = call.answer();
    help += if call.is_stream() {
        "\nAnswers, one after the other, with these fields. Without --json, a line for each\n\
         event, and one with the others:\n"
    } else if answer.is_empty() {
        "\nAnswer: empty\n"
    } else {
        "\nAnswer. Only --json has what is empty too, and 64-bit numbers as text:\n"
    };
    let answer = answer.into_iter().map(|field| {
        let list = if field.is_list { "[]" } else { "" };
        format!("\n  {}{list}\n{}", field.name, about(&field, "a list"))
    });
    help.extend(answer);
    let example = EXAMPLES.iter().find(|(call, _)| *call == name);
    if let Some((_, example)) = example {
        help = format!("{help}\nExample:\n  rusty-core call {example}\n");
    }
    help += &section("Exit codes", EXITS);
    help
}

/// What a field holds and what the definition says about it, below its name.
fn about(field: &Field, list: &str) -> String {
    let mut notes = field.takes.clone();
    if field.is_list {
        notes = format!("{notes}, {list}");
    }
    if field.is_needed {
        notes.push_str(", needed");
    }
    let mut lines = vec![wrapped(&notes, 6)];
    if !field.comment.is_empty() {
        lines.push(wrapped(&field.comment, 6));
    }
    let values = field.values.iter();
    lines.extend(values.map(|(name, comment)| wrapped(&format!("{name}: {comment}"), 8)));
    lines.join("\n") + "\n"
}

/// All calls, each with the first sentence about it.
fn list(calls: &[Call]) -> String {
    let lines = calls.iter().map(|call| {
        let comment = call.comment();
        let first = comment.split(". ").next().unwrap_or_default();
        let first = first.trim_end_matches('.');
        format!("  {}\n{}\n", shown(call), wrapped(first, 6))
    });
    lines.collect()
}

struct Session {
    client: Client,
    calls: Vec<Call>,
    is_json: bool,
}

impl Session {
    /// Makes one call, which `is_alone` if standard input has no others. A stream ends if `is_over`.
    fn make(
        &self,
        entered: &Entered,
        is_alone: bool,
        is_over: impl Fn() -> bool,
    ) -> Result<(), String> {
        let (call, fields) = entered.resolve(&self.calls)?;
        let fields = fields
            .into_iter()
            .map(|(name, value)| Ok((name, content(value, is_alone)?)));
        let fields = fields.collect::<Result<Vec<_>, String>>()?;
        let to = entered.to.as_ref().map(|path| {
            let file = File::create_new(path);
            file.map_err(|error| format!("cannot write {path}: {error}"))
        });
        let mut to = to.transpose()?;
        let mut problem = None;
        let done = self.client.call(call, &fields, is_over, |answer| {
            let written = match &mut to {
                Some(file) => {
                    let text = match only_text(&answer) {
                        Some(text) => text.to_owned(),
                        None => self.format(call, &answer),
                    };
                    file.write_all(text.as_bytes())
                        .map_err(|error| format!("cannot write the answer: {error}"))
                }
                None => self.print(call, &answer),
            };
            match written {
                Ok(()) => ControlFlow::Continue(()),
                Err(error) => {
                    problem = Some(error);
                    ControlFlow::Break(())
                }
            }
        });
        if done.is_err()
            && let Some(path) = &entered.to
            && to.is_some_and(|file| file.metadata().is_ok_and(|data| data.len() == 0))
        {
            // Nobody wants the empty file, and it would be in the way of the next attempt.
            drop(std::fs::remove_file(path));
        }
        done.map_err(|error| harmless(&error.to_string(), true) + remedy(&error))?;
        problem.map_or(Ok(()), Err)
    }

    fn print(&self, call: &Call, answer: &Value) -> Result<(), String> {
        let text = self.format(call, answer);
        // A script needs no words for that.
        if text.is_empty() && io::stdout().is_terminal() {
            return say("done, and the answer is empty");
        }
        print(format_args!("{text}"))
    }

    fn format(&self, call: &Call, answer: &Value) -> String {
        if self.is_json {
            // JSON has the same escapes, but needs them only for some of these letters.
            return harmless(&answer.to_string(), false) + "\n";
        }
        let Shown::Fields(fields) = call.show(answer) else {
            return String::new();
        };
        let lines = if call.is_stream() {
            rows(fields)
        } else {
            tree(&fields)
        };
        lines.into_iter().map(|line| line + "\n").collect()
    }

    /// Makes the calls that somebody enters, one on each line. With a terminal, a call that fails
    /// is not the end, and the next line ends a stream.
    fn prompt(&self) -> Result<(), String> {
        let is_terminal = io::stdin().is_terminal();
        let lines = lines();
        let mut next = None;
        let mut number = 0_u64;
        if is_terminal {
            say("Enter a call, `help`, or `quit`. While a stream runs, Enter ends it.")?;
        }
        loop {
            if is_terminal && next.is_none() {
                write_error("> ")?;
            }
            let Some(line) = next.take().or_else(|| lines.recv().ok()) else {
                return Ok(());
            };
            number += 1;
            let line = match line {
                // A mistake like any other.
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                    Err("this is not UTF-8".to_owned())
                }
                line => Ok(line.map_err(|error| format!("cannot read standard input: {error}"))?),
            };
            let words = line.and_then(|line| split(&line));
            let entered = words.and_then(|words| {
                if asks_for_help(&words) {
                    let words = named(&words).map(str::to_owned).into_iter().collect();
                    return Ok(Entered {
                        words,
                        is_help: true,
                        to: None,
                    });
                }
                Entered::parse(words, None)
            });
            let done = match entered {
                Ok(entered) => match entered.words.first().map(|word| &**word) {
                    None if !entered.is_help => Ok(()),
                    Some("quit") if entered.words.len() == 1 => return Ok(()),
                    Some("help") | None => self.help(entered.words.get(1)),
                    Some(_) if entered.is_help => self.help(entered.words.first()),
                    Some(_) => {
                        // Set once there is a line that ends a stream.
                        let waiting = Cell::new(None);
                        let since = Instant::now();
                        let is_cut = Cell::new(false);
                        let done = self.make(&entered, false, || {
                            is_cut.set(
                                is_terminal
                                    && since.elapsed() >= STREAM
                                    && is_there(&lines, &waiting),
                            );
                            is_cut.get()
                        });
                        next = waiting.take();
                        if is_cut.get() {
                            let part = entered.to.as_ref();
                            let part = part.map(|file| format!(", so {file} has only a part"));
                            let part = part.unwrap_or_default();
                            say(&format!(
                                "the stream ended here, because of the next line{part}"
                            ))?;
                        }
                        done
                    }
                },
                Err(error) => Err(error),
            };
            // An empty line has done all that it can.
            next = next.filter(|line| !line.as_ref().is_ok_and(|line| line.trim().is_empty()));
            if let Err(error) = done {
                // A script must not go on as if it had worked.
                if !is_terminal {
                    return Err(format!("line {number}: {error}"));
                }
                say(&error)?;
            }
        }
    }

    fn help(&self, name: Option<&String>) -> Result<(), String> {
        let help = match name {
            Some(name) => help(Some(name))?,
            None => format!(
                "<call> [<field>=<value>...] [--to <file>]\n{}\n  help [<call>]\n  quit\n",
                list(&self.calls)
            ),
        };
        say(help.trim_end())
    }
}

type Line = io::Result<String>;

/// Whether a line has come, which is kept.
fn is_there(lines: &Receiver<Line>, kept: &Cell<Option<Line>>) -> bool {
    let mut line = kept.take();
    let mut has_ended = false;
    if line.is_none() {
        match lines.try_recv() {
            Ok(new) => line = Some(new),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => has_ended = true,
        }
    }
    let is_there = line.is_some();
    kept.set(line);
    is_there || has_ended
}

/// The lines of standard input. They come from a thread, so that a stream can run meanwhile.
fn lines() -> Receiver<Line> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::spawn(move || {
        for line in io::stdin().lines() {
            // After a line that is not UTF-8, there can be more.
            let is_last = (line.as_ref()).is_err_and(|it| it.kind() != io::ErrorKind::InvalidData);
            if sender.send(line).is_err() || is_last {
                break;
            }
        }
    });
    receiver
}

/// The words of a line. What is between two `'` or two `"` belongs together, with its spaces.
fn split(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for letter in line.chars() {
        match quote {
            Some(end) if letter == end => quote = None,
            None if letter == '\'' || letter == '"' => {
                quote = Some(letter);
                word.get_or_insert_default();
            }
            None if letter.is_whitespace() => words.extend(word.take()),
            Some(_) | None => word.get_or_insert_default().push(letter),
        }
    }
    if let Some(quote) = quote {
        return Err(format!("a second {quote} is missing"));
    }
    words.extend(word);
    Ok(words)
}

/// The text of an answer that has nothing else.
fn only_text(answer: &Value) -> Option<&str> {
    let mut fields = answer.as_object()?.values();
    match (fields.next(), fields.next()) {
        (Some(Value::String(text)), None) => Some(text),
        _ => None,
    }
}

/// An answer with one field on each line.
fn tree(fields: &[(String, Shown)]) -> Vec<String> {
    let mut lines = Vec::new();
    for (name, value) in fields {
        match value {
            Shown::Fields(inner) => {
                lines.push(format!("{name}:"));
                lines.extend(tree(inner).iter().map(|line| format!("  {line}")));
            }
            Shown::List(entries) if entries.iter().any(|it| matches!(it, Shown::Fields(_))) => {
                lines.push(format!("{name}:"));
                for entry in entries {
                    let Shown::Fields(inner) = entry else {
                        continue;
                    };
                    // A dash shows where each begins.
                    let starts = std::iter::once("-").chain(std::iter::repeat(" "));
                    let inner = starts.zip(tree(inner));
                    lines.extend(inner.map(|(start, line)| format!("  {start} {line}")));
                }
            }
            _ => {
                let value = plain(value);
                let nanos = name.ends_with("_ns").then(|| value.parse().ok()).flatten();
                let seconds = nanos.map(|nanos| format!(" ({} s)", Time::from_nanos(nanos)));
                lines.push(format!("{name}: {value}{}", seconds.unwrap_or_default()));
            }
        }
    }
    lines
}

/// An answer of a stream: a line for each entry of its lists, and one for the rest.
fn rows(fields: Vec<(String, Shown)>) -> Vec<String> {
    let row = |fields: &[(String, Shown)]| {
        let fields = fields.iter();
        let fields = fields.map(|(name, value)| format!("{name}={}", plain(value)));
        fields.collect::<Vec<_>>().join(" ")
    };
    let mut lines = Vec::new();
    let mut rest = Vec::new();
    for (name, value) in fields {
        match value {
            Shown::List(entries) => lines.extend(entries.iter().map(|entry| match entry {
                Shown::Fields(fields) => row(fields),
                other => plain(other),
            })),
            other => rest.push((name, other)),
        }
    }
    lines.push(format!("-- {}", row(&rest)));
    lines
}

/// A text of a core in which nothing steers the terminal. Of all control characters, it can only
/// keep the ends of lines.
fn harmless(text: &str, has_lines: bool) -> String {
    let letters = text.chars().map(|letter| {
        if letter.is_control() && !(has_lines && letter == '\n') {
            format!("\\u{:04x}", u32::from(letter))
        } else {
            letter.to_string()
        }
    });
    letters.collect()
}

/// A value on one line.
fn plain(value: &Shown) -> String {
    match value {
        // What a core sends must not steer the terminal.
        Shown::Text(text) => {
            let letters = text.chars().map(|letter| {
                if letter.is_control() {
                    letter.escape_default().to_string()
                } else {
                    letter.to_string()
                }
            });
            letters.collect()
        }
        Shown::List(entries) => {
            let entries = entries.iter().map(plain);
            entries.collect::<Vec<_>>().join(", ")
        }
        Shown::Fields(fields) => {
            let fields = fields.iter();
            let fields = fields.map(|(name, value)| format!("{name}: {}", plain(value)));
            format!("{{{}}}", fields.collect::<Vec<_>>().join(", "))
        }
    }
}

/// Tells somebody at the prompt something that is no answer.
fn say(text: &str) -> Result<(), String> {
    write_error(&format!("{text}\n"))
}

fn write_error(text: &str) -> Result<(), String> {
    let mut out = io::stderr().lock();
    out.write_all(text.as_bytes())
        .and_then(|()| out.flush())
        .map_err(cannot_write_output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_call_has_an_example_that_it_understands() {
        let calls = calls();
        let names: Vec<_> = calls.iter().map(shown).collect();
        let examples: Vec<_> = EXAMPLES.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, examples);
        for (name, example) in EXAMPLES {
            let words = split(example).unwrap();
            let entered = Entered::parse(words, Some(&mut Options::default())).unwrap();
            let (call, _) = entered.resolve(&calls).unwrap();
            assert_eq!(shown(call), *name);
        }
    }

    #[test]
    fn nothing_from_a_core_steers_the_terminal() {
        let text = "\u{1b}]0;x\u{7}\n\u{7f}\u{9b}2Jäöü";
        let shown = "\\u001b]0;x\\u0007\n\\u007f\\u009b2Jäöü";
        assert_eq!(harmless(text, true), shown);
        assert_eq!(harmless(text, false), shown.replace('\n', "\\u000a"));
        // For JSON, it stays the same text.
        let json = harmless(&Value::from(text).to_string(), false);
        assert!(!json.contains(char::is_control), "{json}");
        assert_eq!(serde_json::from_str::<Value>(&json).unwrap(), text);
    }

    #[test]
    fn long_texts_get_lines_of_80_letters() {
        let words = format!("{} {}", "a".repeat(40), "b".repeat(37));
        assert_eq!(wrapped(&words, 2), format!("  {words}"));
        let words = format!("{} {}", "a".repeat(40), "b".repeat(38));
        let (first, second) = words.split_once(' ').unwrap();
        assert_eq!(wrapped(&words, 2), format!("  {first}\n  {second}"));
    }

    #[test]
    fn a_list_of_plain_values_is_one_line() {
        let text = |text: &str| Shown::Text(text.to_owned());
        let list = Shown::List(vec![text("a"), text("b")]);
        assert_eq!(tree(&[("names".to_owned(), list)]), ["names: a, b"]);
    }
}
