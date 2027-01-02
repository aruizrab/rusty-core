//! Measures how fast many phones are simulated and how much memory they need.
//!
//! Every command prints one line of JSON. `docs/performance.md` explains the numbers. Each
//! measurement needs a process of its own, because the peak of the memory is that of the
//! process.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::num::NonZeroU32;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};
use std::{env, error};

use rusty_core_dataset::Recorder;
use rusty_core_node::{
    Ctx, EventKind, HideKeys, Input, Node, NodeId, Observer, RunEvent, Time, TimerId,
};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_sim::Sim;
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const USAGE: &str = "\
Usage: measure <command>

  phones <count>              Register phones and open a data session for each,
                              without looking at what happens
  phones <count> <directory>  The same, and record everything in a new directory
  moving <count>              The same as the first, with phones that walk around and
                              measure all cells five times per second
  moving <count> <directory>  The same, and record everything in a new directory
  traffic <count>             The same as the first, with phones that send and get
                              packets of two apps
  traffic <count> <directory> The same, and record everything but events.jsonl in a new
                              directory
  concealment <how> <count>   The first, with another way for phones to hide their
                              identity: none, profile_a or profile_b
  messages <count>            Count the messages and events of the same run
  scheduler <nodes>           Pass messages between nodes that do nothing else";

/// The scale target has this many gNBs.
const GNBS: u32 = 50;
/// The scale target has this much virtual time. Nobody waits for it: a run is as fast as
/// the machine can do it.
const SECONDS: u32 = 60;
/// How phones hide their permanent identity unless a scenario says otherwise.
const DEFAULT: &str = "profile_a";

type Result<T> = std::result::Result<T, Box<dyn error::Error>>;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        [what @ ("phones" | "moving" | "traffic"), count] => {
            count_from(count).and_then(|count| phones(count, DEFAULT, life(what), None))
        }
        [what @ ("phones" | "moving" | "traffic"), count, directory] => {
            count_from(count).and_then(|count| {
                let directory = Some(Path::new(directory));
                phones(count, DEFAULT, life(what), directory)
            })
        }
        ["concealment", how, count] => {
            count_from(count).and_then(|count| phones(count, how, Life::Quiet, None))
        }
        ["messages", count] => count_from(count).and_then(messages),
        ["scheduler", nodes] => count_from(nodes).and_then(scheduler),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn count_from(argument: &str) -> Result<NonZeroU32> {
    argument
        .parse()
        .map_err(|error| format!("{argument}: {error}").into())
}

/// What phones do once they have a data session.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Life {
    Quiet,
    Moving,
    Traffic,
}

fn life(what: &str) -> Life {
    match what {
        "moving" => Life::Moving,
        "traffic" => Life::Traffic,
        _ => Life::Quiet,
    }
}

/// The scenario of the scale target, with any number of phones.
///
/// They arrive at random times during almost the whole run, because the target is about a
/// steady rate and not about all phones at once.
///
/// If they move, the gNBs are 500 m apart in ten columns and five rows, and the phones walk
/// between them.
fn scenario(phones: NonZeroU32, concealment: &str, life: Life, capture: bool) -> String {
    let mut yaml = format!(
        "\
format: 2
seed: 1
network:
  plmn: 999-70
  slices: [\"1\"]
  security: {{concealment: {concealment}}}
gnbs:
"
    );
    let mut names = Vec::new();
    for number in 1..=GNBS {
        let place = if life == Life::Moving {
            let (column, row) = ((number - 1) % 10, (number - 1) / 10);
            format!(", position: {{x: {}, y: {}}}", column * 500, row * 500)
        } else {
            String::new()
        };
        writeln!(
            yaml,
            "  gnb-{number}: {{id: {number:06x}/24, tracking_area: \"000001\"{place}}}"
        )
        .expect("writing to a string cannot fail");
        names.push(format!("gnb-{number}"));
    }
    let (names, arrivals) = (names.join(", "), SECONDS - 3);
    let interfaces = if capture { "n1, n2, n3, n4" } else { "" };
    // In JSONL, traffic would mostly measure how packets become text, which is not the default.
    let tables = if life == Life::Traffic {
        "parquet"
    } else {
        "parquet, jsonl"
    };
    let (radio, more) = match life {
        Life::Quiet => ("", ""),
        Life::Moving => ("radio: {environment: urban_macro}\n", MOBILITY),
        Life::Traffic => ("", TRAFFIC),
    };
    write!(
        yaml,
        "\
{radio}phones: {{}}
groups:
  phones:
    count: {phones}
    first_supi: imsi-999700000000001
    gnbs: [{names}]
    open_session_after: 500ms
{more}timeline:
  arrive: {{at: 1s, who: phones, do: register, over: {arrivals}s}}
capture: {{interfaces: [{interfaces}], export_keys: {capture}, tables: [{tables}]}}
stop: {{at: {SECONDS}s}}
"
    )
    .expect("writing to a string cannot fail");
    yaml
}

/// People who walk around in the whole network.
const MOBILITY: &str = "    area: {from: {x: 0, y: 0}, to: {x: 4500, y: 2000}}
    mobility:
      model: random_waypoint
      speed: 5km/h
      pause: 10s
";

/// One app that asks for something every second on average, and one whose server begins. So nearly
/// all of the work is that of packets.
const TRAFFIC: &str = "    traffic:
      web:
        every: {each_time: {from: 0s, to: 2s}}
        uplink: {packets: 5, octets: 200}
        downlink: {packets: 20, octets: 1200}
      messages:
        every: {each_time: {from: 0s, to: 2s}}
        downlink: {packets: 2, octets: 200}
";

/// Time and memory of a run. What is not measured is the time to end the process.
fn phones(
    count: NonZeroU32,
    concealment: &str,
    life: Life,
    directory: Option<&Path>,
) -> Result<Value> {
    let yaml = scenario(count, concealment, life, directory.is_some());
    let started = Instant::now();
    let (scenario, mut simulation) = prepare(&yaml)?;
    let setup = started.elapsed();
    let memory_after_setup = memory("VmRSS")?;

    let started = Instant::now();
    if let Some(directory) = directory {
        record(&scenario, &yaml, &mut simulation, directory)?;
    } else {
        simulation.sim.run_until(end(), &mut ());
    }
    let run = started.elapsed();
    let memory_at_peak = memory("VmHWM")?;
    check(&simulation)?;

    let packets: u64 = (simulation.sim.nodes())
        .filter_map(|(_, node)| match node {
            AnyNode::Phone(phone) => Some(phone.traffic()),
            _ => None,
        })
        .map(|traffic| traffic.sent.packets + traffic.received.packets)
        .sum();
    let phones = f64::from(count.get());
    Ok(json!({
        "measured": if directory.is_some() { "phones, all recorded" } else { "phones" },
        "moving": life == Life::Moving,
        "traffic": life == Life::Traffic,
        "packets": packets,
        "phones": count,
        "gnbs": GNBS,
        "concealment": concealment,
        "setup_seconds": rounded(setup.as_secs_f64()),
        "run_seconds": rounded(run.as_secs_f64()),
        "microseconds_per_phone": rounded((setup + run).as_secs_f64() * 1e6 / phones),
        "mebibytes_after_setup": rounded(memory_after_setup / 1024.0),
        "mebibytes_at_peak": rounded(memory_at_peak / 1024.0),
        "kibibytes_per_phone": rounded(memory_at_peak / phones),
    }))
}

fn prepare(yaml: &str) -> Result<(Scenario, Simulation)> {
    let scenario = Scenario::parse(yaml).map_err(|problems| format!("{problems:?}"))?;
    let simulation = Simulation::new(&scenario).map_err(|error| error.to_string())?;
    Ok((scenario, simulation))
}

fn end() -> Time {
    Time::ZERO.after(Duration::from_secs(SECONDS.into()))
}

/// Writes the same files as the command `sim`, except for `host.json`.
fn record(
    scenario: &Scenario,
    yaml: &str,
    simulation: &mut Simulation,
    directory: &Path,
) -> io::Result<()> {
    if let Some(parent) = directory.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(directory)?;
    // As in `src/record.rs`.
    let create = |name: &str| {
        let file = File::create_new(directory.join(name))?;
        Ok(BufWriter::with_capacity(1 << 16, file))
    };
    let names = std::mem::take(&mut simulation.names);
    let addresses = std::mem::take(&mut simulation.addresses);
    let mut recorder = Recorder::new(scenario, yaml, names, addresses, create)?;
    simulation.sim.run_until(end(), &mut recorder);
    recorder.finish(Some(simulation))?;
    Ok(())
}

/// A run in which phones fail early would look fast.
fn check(simulation: &Simulation) -> Result<()> {
    let mut registered = BTreeSet::new();
    let mut sessions = BTreeSet::new();
    for (id, node) in simulation.sim.nodes() {
        if let AnyNode::Phone(phone) = node {
            if phone.is_registered() {
                registered.insert(id);
            }
            sessions.extend(phone.data_sessions().map(|(session, _)| (id, session)));
        }
    }
    let expected = simulation.expected();
    let (registered_at_end, sessions_at_end) = (&expected.registered, &expected.sessions);
    if registered == *registered_at_end && sessions == *sessions_at_end {
        return Ok(());
    }
    Err(format!(
        "{} of {} phones registered, and {} of {} data sessions are open",
        registered.len(),
        registered_at_end.len(),
        sessions.len(),
        sessions_at_end.len()
    )
    .into())
}

/// A value of this process in KiB, as Linux counts it.
fn memory(key: &str) -> Result<f64> {
    let status = fs::read_to_string("/proc/self/status")?;
    let line = status.lines().find_map(|line| line.strip_prefix(key));
    let value = line.and_then(|line| line.strip_prefix(':')?.trim().strip_suffix(" kB"));
    let value: u32 = value.ok_or_else(|| format!("there is no {key}"))?.parse()?;
    Ok(value.into())
}

fn rounded(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Counts what happens. This makes a run slower, so nothing is timed.
fn messages(count: NonZeroU32) -> Result<Value> {
    let (_, mut simulation) = prepare(&scenario(count, DEFAULT, Life::Quiet, false))?;
    let mut counts = Counts::default();
    simulation.sim.run_until(end(), &mut counts);
    check(&simulation)?;
    let phones = f64::from(count.get());
    let per_phone = |number: u32| rounded(f64::from(number) / phones);
    let total: u32 = counts.messages.values().sum();
    let between_functions: u32 = ["Namf", "Nausf", "Nnssf", "Npcf", "Nsmf", "Nudm"]
        .iter()
        .filter_map(|service| counts.messages.get(service))
        .sum();
    let messages: BTreeMap<_, _> = counts
        .messages
        .iter()
        .map(|(&kind, &number)| (kind, per_phone(number)))
        .collect();
    Ok(json!({
        "measured": "messages",
        "phones": count,
        "gnbs": GNBS,
        "messages_per_phone": per_phone(total),
        "messages_per_phone_without_calls_between_functions": per_phone(total - between_functions),
        "inputs_per_phone": per_phone(counts.inputs),
        "events_per_phone": per_phone(counts.events),
        "by_kind": messages,
    }))
}

#[derive(Default)]
struct Counts {
    /// The messages of each kind. Commands of the timeline are none.
    messages: BTreeMap<&'static str, u32>,
    /// Messages, starts and expired timers that reached a node.
    inputs: u32,
    events: u32,
}

impl Observer<AnyNode> for Counts {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.events += 1;
        match &event.kind {
            EventKind::Input(_) => self.inputs += 1,
            EventKind::Sent { message, .. } => {
                if let Some(kind) = kind(&message.without_keys()) {
                    *self.messages.entry(kind).or_default() += 1;
                }
            }
            EventKind::Lost(_)
            | EventKind::TimerSet { .. }
            | EventKind::TimerCancelled { .. }
            | EventKind::Reported(_)
            | EventKind::Fault { .. } => {}
        }
    }
}

const fn kind(message: &Message) -> Option<&'static str> {
    Some(match message {
        Message::N2(_) => "N2",
        Message::Namf(_) => "Namf",
        Message::Nausf(_) => "Nausf",
        Message::Neir(_) => "Neir",
        Message::Nnsacf(_) => "Nnsacf",
        Message::Nnssf(_) => "Nnssf",
        Message::Npcf(_) => "Npcf",
        Message::Nsmf(_) => "Nsmf",
        Message::Nudm(_) => "Nudm",
        Message::N4(_) => "N4",
        Message::N3(_) => "N3",
        Message::N9(_) => "N9",
        Message::N6(_) => "N6",
        Message::Xn(_) | Message::XnU(_) => "Xn",
        Message::Uplink(_) => "radio, uplink",
        Message::Downlink(_) => "radio, downlink",
        Message::N2Lost
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_)
        | Message::Command(_)
        | Message::Overloaded(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_) => {
            return None;
        }
    })
}

/// How many inputs per second the scheduler can deliver, with nodes that do almost nothing.
///
/// Each node asks the next one, which answers. The question has a time limit, which the
/// answer cancels, as in most procedures.
fn scheduler(nodes: NonZeroU32) -> Result<Value> {
    const INPUTS: u32 = 10_000_000;
    let mut sim = Sim::new(1);
    for number in 0..nodes.get() {
        let next = (number + 1) % nodes;
        let peer = Peer {
            next: NodeId::new(1, next),
            waiting: None,
        };
        // They do not all ask at the same instant.
        let start = Time::from_nanos(u64::from(number) * 1000);
        sim.insert(NodeId::new(1, number), peer, start)
            .map_err(|error| error.to_string())?;
    }
    let started = Instant::now();
    for _ in 0..INPUTS {
        sim.step(&mut ());
    }
    let seconds = started.elapsed().as_secs_f64();
    Ok(json!({
        "measured": "scheduler",
        "nodes": nodes,
        "inputs": INPUTS,
        "seconds": rounded(seconds),
        "inputs_per_second": (f64::from(INPUTS) / seconds).round(),
    }))
}

#[derive(Clone, Serialize, Deserialize)]
struct Peer {
    next: NodeId,
    waiting: Option<TimerId>,
}

#[derive(Clone, Serialize, Deserialize)]
enum Talk {
    /// As long as a short NAS message.
    Question(Vec<u8>),
    Answer,
}

impl HideKeys for Talk {
    fn without_keys(&self) -> Self {
        // Neither has a key.
        self.clone()
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Alarm {
    AskAgain,
    GiveUp,
}

impl Peer {
    fn ask(&mut self, ctx: &mut Ctx<'_, Self>) {
        ctx.send(self.next, Talk::Question(vec![0; 40]));
        self.waiting = Some(ctx.set_timer(Duration::from_secs(15), Alarm::GiveUp));
    }
}

impl Node for Peer {
    type Message = Talk;
    type Timer = Alarm;
    type Event = ();

    fn handle(&mut self, input: Input<Talk, Alarm>, ctx: &mut Ctx<'_, Self>) {
        match input {
            Input::Start | Input::Timer(Alarm::AskAgain) => self.ask(ctx),
            Input::Message {
                from,
                message: Talk::Question(_),
            } => ctx.send(from, Talk::Answer),
            Input::Message {
                message: Talk::Answer,
                ..
            } => {
                if let Some(timer) = self.waiting.take() {
                    ctx.cancel_timer(timer);
                }
                ctx.set_timer(Duration::from_secs(1), Alarm::AskAgain);
            }
            Input::Timer(Alarm::GiveUp) => self.waiting = None,
        }
    }
}
