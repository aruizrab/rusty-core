//! Checks that all ways to a core can do the same: whatever one of them does is a call of the
//! definition, and none lacks a call without a reason.
//!
//! A new way fails the tests here until it is in the list below.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "a test fails if anything goes wrong, also in its helpers"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use live::{Core, TOKEN};
use prost::Message;
use prost::bytes::{Buf as _, BufMut as _, Bytes};
use rusty_core_control::v1alpha1 as api;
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
    /// It gets the name of a call and passes it on, so it offers all of them.
    WhatItIsAsked,
    /// It has a button, a command or code for each call.
    AllBut(&'static [(&'static str, &'static str)]),
}

const ONE_RUN: &str = "it has one run at a time, and shows where that is after each command";
const NO_CHANGES: &str = "a dataset cannot say yet what was added to a run while it was running";
const ONLY_SHOWS: &str = "the landing page only shows a run that has ended";

/// All ways. What a way leaves out has a reason here.
const WAYS: &[Way] = &[
    Way {
        name: "gRPC and REST",
        files: &[
            "crates/native/rusty-core/src/serve.rs",
            "crates/native/server/src/core.rs",
            "crates/native/server/src/lib.rs",
            "crates/native/server/src/listen.rs",
            "crates/native/server/src/rest.rs",
        ],
        offers: Offers::WhatItIsAsked,
    },
    Way {
        name: "the command `call`",
        files: &["crates/native/rusty-core/src/call.rs"],
        offers: Offers::WhatItIsAsked,
    },
    Way {
        name: "a core in the browser",
        files: &[
            "crates/portable/browser/src/archive.rs",
            "crates/portable/browser/src/lib.rs",
            // This runs a scenario or snapshot to its end for its dataset, and changes no live run.
            "crates/portable/browser/src/recording.rs",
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
            ("ChangeRun", NO_CHANGES),
        ]),
    },
    Way {
        name: "the console",
        files: &["console/src/core/live.ts", "console/src/run/live.ts"],
        offers: Offers::AllBut(&[
            ("ListRuns", "its core has one run until #61"),
            ("DeleteRun", "its core has one run until #61"),
            ("Step", "to come with #64"),
            ("ChangeRun", "to come with #65"),
            ("ForkRun", "to come with #66"),
            ("SaveRun", "to come with #64"),
            ("RestoreRun", "to come with #64"),
            ("ListNodes", "to come with #67"),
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
            ("ListNodes", ONLY_SHOWS),
        ]),
    },
];

/// Files that are no way to a core, although they use the definition or the engine.
const OTHERS: &[(&str, &str)] = &[(
    "crates/native/rusty-core/src/describe.rs",
    "it only prints events",
)];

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

/// Adds the program files below a directory, without tests, documentation, what other programs
/// make, and the scripts that only build and check this repository.
fn add_sources(directory: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if path.is_dir() {
            let others = [
                "dist",
                "docs",
                "generated",
                "node_modules",
                "scripts",
                "target",
                "tests",
            ];
            if !name.starts_with('.') && !others.contains(&name) {
                add_sources(&path, files);
            }
        } else if [
            "cjs", "go", "html", "js", "jsx", "mjs", "py", "rs", "sh", "ts", "tsx",
        ]
        .iter()
        .any(|it| name.ends_with(&format!(".{it}")))
            && !name.contains(".test.")
        {
            files.push(path);
        }
    }
}

#[test]
fn whoever_reaches_a_core_is_in_the_list() {
    let mut files = Vec::new();
    add_sources(Path::new(ROOT), &mut files);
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
    let mut found = BTreeSet::new();
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        let file = file.strip_prefix(ROOT).unwrap().to_str().unwrap();
        // They are what all ways share.
        let is_core = ["control", "playback"]
            .iter()
            .any(|name| file.starts_with(&format!("crates/portable/{name}/")));
        // The pages also make calls without the definition.
        let is_page = !is_rust(file);
        let calls = is_page && !named(&text, &[".call(", ".stream("]).is_empty();
        if !is_core && (calls || signs.iter().any(|sign| text.contains(sign))) {
            found.insert(file.to_owned());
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

/// The text without comments, which can name calls that nobody makes.
fn without_comments(text: &str) -> String {
    let mut parts = text.split("/*");
    let mut code = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        code.push_str(part.split_once("*/").map_or("", |(_, code)| code));
    }
    let lines = code.lines().map(|line| {
        // Not the slashes of an address.
        let mut starts = line.match_indices("//");
        let start = starts.find(|(at, _)| !line[..*at].ends_with(':'));
        start.map_or(line, |(at, _)| &line[..at])
    });
    lines.collect::<Vec<_>>().join("\n")
}

fn word(text: &str) -> String {
    text.chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect()
}

/// The calls that are written as text for one of these functions, as in `call("GetRun"`.
fn named(text: &str, functions: &[&str]) -> BTreeSet<String> {
    let mut made = BTreeSet::new();
    for function in functions {
        for (at, _) in text.match_indices(function) {
            let Some(rest) = text[at + function.len()..].trim_start().strip_prefix('"') else {
                continue;
            };
            let name = word(rest);
            // `new` can also get another text.
            let is_name = name.starts_with(|first: char| first.is_ascii_uppercase());
            if is_name && rest[name.len()..].starts_with('"') {
                made.insert(name);
            }
        }
    }
    made
}

/// The calls that a file makes: `call("GetRun"` or `method.getRun`.
fn made_by(text: &str) -> BTreeSet<String> {
    let mut made = named(text, &["call(", "stream(", "go(", "new("]);
    for (at, before) in text.match_indices("method.") {
        let name = word(&text[at + before.len()..]);
        let (first, rest) = name.split_at(1);
        made.insert(format!("{}{rest}", first.to_uppercase()));
    }
    made
}

/// Fails if a page makes a call in a way that hides its name from these tests.
fn check_names_are_there(file: &str, text: &str) {
    for function in [".call(", ".stream("] {
        for (at, _) in text.match_indices(function) {
            let name = text[at + function.len()..].trim_start();
            assert!(
                name.starts_with('"') || name.starts_with("method."),
                "{file} makes a call without its name: {}",
                name.lines().next().unwrap_or_default()
            );
        }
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
            let text = without_comments(&read(file));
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
