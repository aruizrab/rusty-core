//! Checks that all ways to a core can do the same: whatever one of them does is a call of the
//! definition, and none lacks a call without a reason.
//!
//! A new way fails the tests here until it is in the list below.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "a test fails if anything goes wrong, also in its helpers"
)]

use std::fs;
use std::io::Write as _;
use std::path::Path;

use live::{Core, TOKEN};
use prost::Message;
use prost::bytes::{Buf as _, BufMut as _, Bytes};
use rusty_core_control::v1alpha1 as api;
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use tonic::client::Grpc;
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Request, Status};

mod live;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");
const DEFINITION: &str = "crates/portable/control/proto/rusty_core/control/v1alpha1/control.proto";
const SERVICE: &str = "rusty_core.control.v1alpha1.ControlService";

/// How somebody reaches a core.
struct Way {
    name: &'static str,
    /// The source files that know the definition or the engine that plays runs.
    files: &'static [&'static str],
    offers: Offers,
}

enum Offers {
    /// It gets the name of a call and passes it on, so it offers all of them. Its own code names
    /// none.
    WhatItIsAsked,
    /// It has a button, a command or code for each call.
    AllBut(&'static [(&'static str, &'static str)]),
}

const ONE_RUN: &str = "it has one run at a time, and shows where that is after each command";
const NO_CHANGES: &str = "to come with #931, because it prints only the names from the start";
const OWN_DIRECTORY: &str = "its commands `record` and `stop` do the same, but its user chooses the \
                             directory, which no caller of the API may";
const HAS_LABELS: &str = "it shows the same events and faults too, from StreamLabeledEvents";
const ONLY_SHOWS: &str = "the landing page only shows a run that has ended";

/// All ways. What a way leaves out has a reason here.
const WAYS: &[Way] = &[
    Way {
        name: "gRPC and REST",
        files: &[
            "crates/native/rusty-core/src/serve.rs",
            "crates/native/server/src/core.rs",
            "crates/native/server/src/grpc.rs",
            "crates/native/server/src/lib.rs",
            "crates/native/server/src/listen.rs",
            "crates/native/server/src/rest.rs",
        ],
        offers: Offers::WhatItIsAsked,
    },
    Way {
        name: "the command `call`",
        files: &[
            "crates/native/rusty-core/src/call.rs",
            "crates/native/server/src/client.rs",
        ],
        offers: Offers::WhatItIsAsked,
    },
    Way {
        name: "a core in the browser",
        files: &[
            "crates/portable/browser/src/lib.rs",
            // This runs a scenario or snapshot to its end for its dataset, and changes no live run.
            "crates/portable/browser-recorder/src/archive.rs",
            "crates/portable/browser-recorder/src/lib.rs",
            "crates/portable/browser-recorder/src/recording.rs",
            "crates/portable/browser/web/recorder.js",
            "crates/portable/browser/web/answers.js",
            "crates/portable/browser/web/core.js",
            "crates/portable/browser/web/worker.js",
        ],
        offers: Offers::WhatItIsAsked,
    },
    Way {
        name: "the commands `play`, `restore` and `fork`",
        files: &["crates/native/rusty-core/src/play.rs"],
        offers: Offers::AllBut(&[
            ("Hello", "the core is this program"),
            ("ListRuns", ONE_RUN),
            ("ListNodes", ONE_RUN),
            ("StreamEvents", "it prints them while they happen"),
            ("StreamLabeledEvents", "it prints them while they happen"),
            ("ChangeRun", NO_CHANGES),
            ("StartRecording", OWN_DIRECTORY),
            ("StopRecording", OWN_DIRECTORY),
        ]),
    },
    Way {
        name: "the console",
        files: &[
            "console/src/core/check.ts",
            "console/src/core/live.ts",
            "console/src/run/live.ts",
        ],
        offers: Offers::AllBut(&[
            ("ListRuns", "its core has one run until #61"),
            ("Step", "to come with #64"),
            ("ChangeRun", "to come with #65"),
            ("ForkRun", "to come with #66"),
            ("SaveRun", "to come with #64"),
            ("RestoreRun", "to come with #64"),
            ("StartRecording", "its core does not record itself"),
            ("StopRecording", "its core does not record itself"),
            ("ListNodes", "to come with #67"),
            ("StreamEvents", HAS_LABELS),
        ]),
    },
    Way {
        name: "the landing page",
        files: &["site/control.js", "site/main.js"],
        offers: Offers::AllBut(&[
            ("ListRuns", ONLY_SHOWS),
            ("Pause", ONLY_SHOWS),
            ("Step", ONLY_SHOWS),
            ("ChangeRun", ONLY_SHOWS),
            ("ForkRun", ONLY_SHOWS),
            ("SaveRun", ONLY_SHOWS),
            ("RestoreRun", ONLY_SHOWS),
            ("StartRecording", ONLY_SHOWS),
            ("StopRecording", ONLY_SHOWS),
            ("ListNodes", ONLY_SHOWS),
            ("StreamEvents", HAS_LABELS),
        ]),
    },
];

/// Files that are no way to a core, although they look like one. They name no call either.
const OTHERS: &[(&str, &str)] = &[
    (
        "console/src/core/client.ts",
        "it passes on what the console asks for",
    ),
    (
        "crates/native/rusty-core/src/describe.rs",
        "it only prints events",
    ),
    (
        "crates/native/rusty-core/src/help/mod.rs",
        "it only says what the commands do",
    ),
    (
        "crates/native/rusty-core/src/limits.rs",
        "it only says what a run may use",
    ),
    (
        "crates/native/rusty-core/src/main.rs",
        "it only starts the commands",
    ),
    (
        "crates/native/rusty-core/src/record/mod.rs",
        "it only writes what happens in a run",
    ),
    (
        "crates/native/rusty-core/src/record/shelf.rs",
        "it only writes what happens in runs",
    ),
    (
        "site/build/core.mjs",
        "it passes on what the build of the landing page asks for",
    ),
];

fn is_rust(file: &str) -> bool {
    Path::new(file).extension().is_some_and(|it| it == "rs")
}

fn read(file: &str) -> String {
    fs::read_to_string(Path::new(ROOT).join(file)).unwrap()
}

/// The names of all calls in the definition.
fn calls() -> BTreeSet<String> {
    let definition = read(DEFINITION);
    let lines = definition.lines();
    let names = lines.filter_map(|line| line.trim().strip_prefix("rpc ")?.split_once('('));
    let names: BTreeSet<_> = names.map(|(name, _)| name.to_owned()).collect();
    assert!(names.contains("Hello"), "{names:?}");
    names
}

/// Adds the files below a directory that can be programs, by their paths in the repository. Without
/// tests, documentation, what other programs make, and the scripts that only build and check this
/// repository.
fn add_sources(directory: &str, files: &mut Vec<String>) {
    for entry in fs::read_dir(Path::new(ROOT).join(directory)).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        let path = if directory.is_empty() {
            name.clone()
        } else {
            format!("{directory}/{name}")
        };
        if name.starts_with('.') {
            continue;
        }
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            let is_left_out = [
                "console/dist",
                "console/src/generated",
                "docs",
                "runs",
                "scripts",
            ]
            .contains(&&*path);
            if !is_left_out && !["node_modules", "target", "tests"].contains(&&*name) {
                add_sources(&path, files);
            }
        } else if kind.is_file() && !name.contains(".test.") {
            // What is no program, so that a new language needs no change here.
            let is_data = [
                "css", "jpg", "json", "jsonl", "lock", "md", "parquet", "png", "proto", "svg",
                "toml", "tsv", "txt", "webp", "woff2", "yaml", "yml",
            ];
            let extension = Path::new(&name).extension().and_then(|it| it.to_str());
            if !extension.is_some_and(|it| is_data.contains(&it)) {
                files.push(path);
            }
        }
    }
}

/// What a file does, without the lines that are only a comment, which can name calls that nobody
/// makes, and without its unit tests. Comments after code stay, because finding them needs to know
/// what is text: `"*/*"` starts none.
fn code_of(file: &str) -> String {
    let octets = fs::read(Path::new(ROOT).join(file)).unwrap();
    let text = String::from_utf8_lossy(&octets);
    let text = text.split("#[cfg(test)]\nmod tests").next().unwrap();
    let mut code = String::new();
    // In a shell script, `/*)` is a case.
    let has_blocks = Path::new(file).extension().is_some_and(|it| it != "sh");
    let mut is_comment = false;
    for line in text.lines() {
        let mut rest = line.trim_start();
        is_comment |= has_blocks && rest.starts_with("/*");
        if is_comment {
            let Some((_, after)) = rest.split_once("*/") else {
                continue;
            };
            is_comment = false;
            rest = after;
        }
        if !rest.starts_with("//") {
            code.push_str(rest);
            code.push('\n');
        }
    }
    code
}

fn is_of_word(letter: char) -> bool {
    letter.is_ascii_alphanumeric() || letter == '_'
}

fn word(text: &str) -> &str {
    let end = text.find(|letter| !is_of_word(letter));
    &text[..end.unwrap_or(text.len())]
}

/// What follows each place where one of these stands as a whole word.
fn after<'a>(text: &'a str, words: &[&str]) -> Vec<&'a str> {
    let places = words.iter().flat_map(|word| {
        text.match_indices(word).filter_map(|(at, _)| {
            let rest = &text[at + word.len()..];
            let is_word = !text[..at].ends_with(is_of_word) && !rest.starts_with(is_of_word);
            is_word.then_some(rest)
        })
    });
    places.collect()
}

/// What follows each place where a page makes a call, or keeps the function for it: `core.call`,
/// but not `call` alone.
fn page_calls(text: &str) -> Vec<&str> {
    after(text, &["call", "stream"])
        .into_iter()
        .filter(|rest| {
            let before = text[..text.len() - rest.len()].trim_end_matches(is_of_word);
            before.ends_with('.')
        })
        .collect()
}

/// The first argument, if this starts with arguments: after `<T>`, `::<T>` or `?.` too.
fn argument(text: &str) -> Option<&str> {
    let mut text = text.trim_start();
    text = text.strip_prefix("::").unwrap_or(text);
    text = text.strip_prefix("?.").unwrap_or(text).trim_start();
    if text.starts_with('<') {
        let mut depth = 0;
        let end = text.find(|letter| {
            depth += match letter {
                '<' => 1,
                '>' => -1,
                _ => 0,
            };
            depth == 0
        });
        text = text[end? + 1..].trim_start();
    }
    text.strip_prefix('(').map(str::trim_start)
}

/// A text in quotes at the start, if it looks like the name of a call.
fn quoted(text: &str) -> Option<&str> {
    let quote = text.chars().next().filter(|it| "\"'`".contains(*it))?;
    let name = word(&text[1..]);
    let is_name = name.starts_with(|first: char| first.is_ascii_uppercase());
    (is_name && text[1 + name.len()..].starts_with(quote)).then_some(name)
}

/// The names of calls in code such as `method.getRun`.
fn methods(text: &str) -> impl Iterator<Item = String> {
    after(text, &["method"]).into_iter().filter_map(|rest| {
        let (first, rest) = word(rest.strip_prefix('.')?).split_at_checked(1)?;
        Some(format!("{}{rest}", first.to_uppercase()))
    })
}

/// The calls that are arguments, as in `call("GetRun"` or `call(method.getRun`.
fn made_by(text: &str) -> BTreeSet<String> {
    let places = after(text, &["call", "stream", "go", "new"]);
    let names = places.into_iter().filter_map(|rest| {
        let argument = argument(rest)?;
        let method = argument.starts_with("method.").then(|| methods(argument));
        method.map_or_else(
            || quoted(argument).map(str::to_owned),
            |mut names| names.next(),
        )
    });
    names.collect()
}

/// The calls that a file names anywhere as a text or as `method.getRun`.
fn named_in(text: &str, calls: &BTreeSet<String>) -> BTreeSet<String> {
    let quotes = text.char_indices().filter(|(_, it)| "\"'`".contains(*it));
    let texts = quotes.filter_map(|(at, _)| quoted(&text[at..]));
    let all = texts.map(str::to_owned).chain(methods(text));
    all.filter(|name| calls.contains(name)).collect()
}

/// Whether a file of the program uses a command that reaches a core.
fn uses_a_command(text: &str) -> bool {
    let commands = ["call", "play", "serve"];
    let has_path = after(text, &commands)
        .iter()
        .any(|rest| rest.starts_with("::"));
    let mut imports = after(text, &["use"]).into_iter();
    has_path
        || imports.any(|rest| {
            let import = rest.split(';').next().unwrap_or_default();
            let is_ours = ["crate", "super"].contains(&word(import.trim_start()));
            is_ours && !after(import, &commands).is_empty()
        })
}

#[test]
fn whoever_reaches_a_core_is_in_the_list() {
    let mut files = Vec::new();
    add_sources("", &mut files);
    // The definition, whoever answers its calls or makes them, and the engine below it.
    let signs = [
        "rusty_core_control",
        "rusty_core_playback",
        "rusty_core_server",
        "rusty_core.control",
        "rusty_core/control",
        "ControlService",
        "control_pb",
        // The start of every path of REST.
        "v1alpha1",
    ];
    let calls = calls();
    let mut found = BTreeSet::new();
    for file in files {
        // They are what all ways share.
        let is_core = ["control", "playback"]
            .iter()
            .any(|name| file.starts_with(&format!("crates/portable/{name}/")));
        if is_core {
            continue;
        }
        let text = code_of(&file);
        let is_way = if is_rust(&file) {
            // Elsewhere, and in pages, words such as `Play` can mean anything.
            let is_program = file.starts_with("crates/native/rusty-core/");
            let can_call = is_program
                || [
                    "crates/native/server/",
                    "crates/portable/browser/",
                    "crates/portable/browser-recorder/",
                ]
                .iter()
                .any(|it| file.starts_with(it));
            can_call && !named_in(&text, &calls).is_empty() || is_program && uses_a_command(&text)
        } else {
            !page_calls(&text).is_empty()
        };
        if is_way || signs.iter().any(|sign| text.contains(sign)) {
            found.insert(file);
        }
    }
    let listed = WAYS.iter().flat_map(|way| way.files);
    let listed = listed.chain(OTHERS.iter().map(|(file, _)| file));
    for file in listed {
        assert!(
            found.remove(*file) || Path::new(ROOT).join(file).exists(),
            "{file} is in the list, but not there"
        );
    }
    assert!(
        found.is_empty(),
        "{found:?} can reach a core. Say in `WAYS` in crates/native/rusty-core/tests/ways.rs which \
         way that is, and which calls it leaves out"
    );
}

/// Whoever passes calls on can reach a core only by the name of a call, or its path in REST or gRPC.
/// So an action of its own would have to have one.
#[test]
fn whoever_passes_calls_on_names_none() {
    let calls = calls();
    let ways = WAYS.iter();
    let ways = ways.filter(|way| matches!(way.offers, Offers::WhatItIsAsked));
    let files = ways.flat_map(|way| way.files);
    for file in files.chain(OTHERS.iter().map(|(file, _)| file)) {
        let mut text = code_of(file);
        if *file == "crates/native/server/src/core.rs" {
            // This list only says which calls are answered first.
            let (before, rest) = text.split_once("const QUICK: ").unwrap();
            let (_, after) = rest.split_once("];").unwrap();
            text = format!("{before}{after}");
        }
        let named = named_in(&text, &calls);
        assert!(
            named.is_empty(),
            "{file} makes {named:?} itself, but should only pass on what it is asked. An action \
             that the others lack belongs into {DEFINITION}"
        );
        let mut paths = calls.iter().map(|call| format!("/{call}"));
        assert!(
            !text.contains("/runs")
                && !text.contains("v1alpha1/")
                && !paths.any(|path| text.contains(&path)),
            "{file} has the path of a call, but should only pass on what it is asked. An action \
             that the others lack belongs into {DEFINITION}"
        );
    }
}

/// The test above only holds while nothing else changes a run. So a new function for the ways needs
/// a look: what somebody can do to a run belongs into the definition.
#[test]
fn runs_change_only_through_calls() {
    let mut files = Vec::new();
    add_sources("crates/portable/control/src", &mut files);
    files.sort();
    let mut changes = Vec::new();
    for file in files {
        let code = code_of(&file);
        assert!(
            !code.contains(" for Control"),
            "{file}: the functions of a trait have no `pub`, so this test would not see them"
        );
        for (at, _) in code.match_indices("fn ") {
            let line = code[..at].lines().next_back().unwrap_or_default();
            let function = &code[at + "fn ".len()..];
            let head = function.split(['{', ';']).next().unwrap_or_default();
            // It can also stand below other words, such as `const`, but not `pub(crate)`.
            if line.starts_with("pub ") && head.contains("&mut ") {
                changes.push(word(function).to_owned());
            }
        }
    }
    // The first two take the name of a call, `next` reads a stream, `close` completes recordings when the
    // core ends, and the others let time pass for runs that play.
    let known = [
        "close",
        "call",
        "call_watched",
        "next",
        "advance",
        "advance_watched",
        "keep_up",
    ];
    assert_eq!(changes, known);
}

/// Fails if a page makes a call in a way that hides its name from these tests.
fn check_names_are_there(file: &str, text: &str) {
    for rest in page_calls(text) {
        let name = argument(rest).unwrap_or_default();
        assert!(
            quoted(name).is_some() || name.starts_with("method."),
            "{file} makes a call without its name: {}",
            rest.lines().next().unwrap_or_default()
        );
    }
    let paths = text.replace("control/v1alpha1/", "");
    assert!(
        !paths.contains("v1alpha1"),
        "{file} makes calls by their path, so nobody sees which"
    );
}

/// `play` can do nothing to a run without a call, because it only gets to look at it. So its
/// commands need no list here.
#[test]
fn no_way_lacks_a_call_or_has_its_own() {
    let calls = calls();
    for way in WAYS {
        let Offers::AllBut(left_out) = way.offers else {
            continue;
        };
        let mut made = BTreeSet::new();
        for file in way.files {
            let text = code_of(file);
            if !is_rust(file) {
                check_names_are_there(file, &text);
            }
            made.extend(made_by(&text));
        }
        let name = way.name;
        let own: Vec<_> = made.difference(&calls).collect();
        assert!(own.is_empty(), "{name}: {own:?} is not in {DEFINITION}");
        let reasons: BTreeMap<_, _> = left_out.iter().copied().collect();
        assert_eq!(reasons.len(), left_out.len(), "{name} has a call twice");
        let has_reasons = reasons.values().all(|reason| !reason.is_empty());
        assert!(has_reasons, "{name} leaves out a call without a reason");
        for call in &calls {
            let reason = reasons.get(&**call);
            assert!(
                made.contains(call) || reason.is_some(),
                "{name} has no `{call}`. Add it, or say in `WAYS` why not"
            );
            assert!(
                !made.contains(call) || reason.is_none(),
                "{name} has `{call}` now, so take it out of what it leaves out"
            );
        }
        for call in reasons.keys() {
            assert!(
                calls.contains(*call),
                "{name} leaves out `{call}`, which is no call"
            );
        }
    }
}

/// Makes a call with REST. Returns the status and the body.
fn rest(core: &Core, verb: &str, path: &str, body: &str) -> (u16, String) {
    let host = core.address.strip_prefix("http://").unwrap();
    let mut stream = std::net::TcpStream::connect(host).unwrap();
    let length = body.len();
    write!(
        stream,
        "{verb} /v1alpha1{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\
         Authorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\n\
         Content-Length: {length}\r\n\r\n{body}"
    )
    .unwrap();
    let answer = std::io::read_to_string(stream).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    (head[9..12].parse().unwrap(), body.to_owned())
}

async fn grpc(core: &Core) -> Grpc<Channel> {
    let endpoint = Endpoint::from_shared(core.address.clone()).unwrap();
    Grpc::new(endpoint.connect().await.unwrap())
}

/// Messages as octets.
struct Octets;

impl Codec for Octets {
    type Encode = Vec<u8>;
    type Decode = Bytes;
    type Encoder = Self;
    type Decoder = Self;

    fn encoder(&mut self) -> Self {
        Self
    }

    fn decoder(&mut self) -> Self {
        Self
    }
}

impl Encoder for Octets {
    type Item = Vec<u8>;
    type Error = Status;

    fn encode(&mut self, message: Vec<u8>, buffer: &mut EncodeBuf<'_>) -> Result<(), Status> {
        buffer.put_slice(&message);
        Ok(())
    }
}

impl Decoder for Octets {
    type Item = Bytes;
    type Error = Status;

    fn decode(&mut self, buffer: &mut DecodeBuf<'_>) -> Result<Option<Bytes>, Status> {
        Ok(Some(buffer.copy_to_bytes(buffer.remaining())))
    }
}

async fn ask(
    client: &mut Grpc<Channel>,
    method: &str,
    message: &impl Message,
) -> Result<Bytes, Status> {
    client.ready().await.unwrap();
    let path = format!("/{SERVICE}/{method}").parse().unwrap();
    let mut request = Request::new(message.encode_to_vec());
    let token = format!("Bearer {TOKEN}").parse().unwrap();
    request.metadata_mut().insert("authorization", token);
    if method.starts_with("Stream") {
        let answers = client.server_streaming(request, path, Octets).await?;
        let first = answers.into_inner().message().await?;
        return Ok(first.unwrap_or_default());
    }
    Ok(client.unary(request, path, Octets).await?.into_inner())
}

/// Those that pass on what they are asked, so their code has no list of calls to read.
#[tokio::test]
async fn whoever_passes_calls_on_knows_all() {
    let core = Core::start("ways-all");
    let mut client = grpc(&core).await;
    for call in calls() {
        let answer = ask(&mut client, &call, &()).await;
        let status = answer.map_or_else(|error| error.code(), |_| Code::Ok);
        assert_ne!(
            status,
            Code::Unimplemented,
            "the core does not answer `{call}`"
        );

        // This makes the call with REST. Only a mistake in what it is told is an error of `call`.
        let (_, help, _) = core.run(&["call", &call, "--help"], "");
        let mut args = vec!["call".to_owned(), call.clone()];
        let lines: Vec<_> = help.lines().collect();
        for pair in lines.windows(2) {
            let field = pair[0].trim().strip_suffix("=...");
            args.extend(
                field
                    .filter(|_| pair[1].contains(", needed"))
                    .map(|it| format!("{it}=x")),
            );
        }
        let args: Vec<_> = args.iter().map(|it| &**it).collect();
        let (_, _, errors) = core.run(&args, "");
        let is_refused = ["NOT_FOUND: there is no run", "INVALID_ARGUMENT: "]
            .iter()
            .any(|it| errors.starts_with(it));
        assert!(errors.is_empty() || is_refused, "{call}: {errors}");
    }
    assert_eq!(
        ask(&mut client, "Fly", &()).await.unwrap_err().code(),
        Code::Unimplemented
    );
    assert_eq!(rest(&core, "POST", "/fly", "").0, 404);
    assert!(
        core.run(&["call", "fly"], "")
            .2
            .contains("there is no call `fly`")
    );
}

/// Makes a run, goes on by 20 steps and saves it, in each way. A snapshot has a checksum of the
/// state of all nodes, and the number of the next event.
#[tokio::test]
async fn the_same_calls_lead_to_the_same_events() {
    let core = Core::start("ways-same");
    let ping = fs::canonicalize(Path::new(ROOT).join("scenarios/one-ping.yaml")).unwrap();
    let scenario = fs::read_to_string(&ping).unwrap();
    let ping = ping.to_str().unwrap();

    let mut client = grpc(&core).await;
    let request = api::CreateRunRequest {
        scenario: scenario.clone(),
        record: false,
        limits: None,
    };
    ask(&mut client, "CreateRun", &request).await.unwrap();
    let request = api::StepRequest {
        run: "run-1".to_owned(),
        to: Some(api::step_request::To::Steps(20)),
    };
    ask(&mut client, "Step", &request).await.unwrap();
    let request = api::SaveRunRequest {
        run: "run-1".to_owned(),
    };
    let saved = ask(&mut client, "SaveRun", &request).await.unwrap();
    let expected = api::SavedRun::decode(saved).unwrap().snapshot;
    assert!(expected.contains("\"steps\": 20,"), "{expected}");

    let body = serde_json::json!({ "scenario": scenario }).to_string();
    assert_eq!(rest(&core, "POST", "/runs", &body).0, 200);
    assert_eq!(
        rest(&core, "POST", "/runs/run-2:step", "{\"steps\": 20}").0,
        200
    );
    let (status, saved) = rest(&core, "GET", "/runs/run-2/snapshot", "");
    assert_eq!(status, 200, "{saved}");
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(saved["snapshot"], *expected, "REST and gRPC differ");

    let lines = format!("create-run scenario=@{ping}\nstep run=run-3 steps=20\n");
    let (_, _, errors) = core.run(&["call"], &lines);
    assert_eq!(errors, "");
    core.run(
        &["call", "save-run", "run=run-3", "--to", "called.json"],
        "",
    );
    let file = |name| fs::read_to_string(core.directory.join(name)).unwrap();
    assert_eq!(
        file("called.json"),
        expected,
        "the command `call` and gRPC differ"
    );

    core.run(&["play", ping], "step 20\nsave played.json\nquit\n");
    assert_eq!(file("played.json"), expected, "`play` and gRPC differ");

    // And whoever watches sees the same.
    let watch = |run: &str| {
        let run = format!("run={run}");
        let args = [
            "call",
            "--json",
            "stream-events",
            &run,
            "stop_at_newest=true",
        ];
        core.run(&args, "").1
    };
    let first = watch("run-1");
    assert!(first.contains("RegistrationRequest"), "{first}");
    assert_eq!(watch("run-2"), first);
    assert_eq!(watch("run-3"), first);
}
