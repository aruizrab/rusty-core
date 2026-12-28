//! The control API of a live core, without a network.
//!
//! [`Control`] holds runs and answers calls about them. Calls and answers are the octets of the
//! messages in `proto/`, so whoever carries them, a server or the worker of a browser, does not
//! have to know them. ADR 18 has the reasons.
//!
//! It has no clock and no thread. Whoever owns it calls [`Control::advance`] again and again, and
//! answers calls in between.

mod error;
mod events;
mod nodes;
mod recording;
mod run;
mod words;

/// The messages of the API, made from its definition in `proto/`.
#[expect(
    clippy::pedantic,
    missing_docs,
    reason = "generated code, whose documentation is in the definition"
)]
pub mod v1alpha1 {
    include!(concat!(env!("OUT_DIR"), "/rusty_core.control.v1alpha1.rs"));
}

/// The definition of the API as a `google.protobuf.FileDescriptorSet`, for programs that learn
/// from it which calls and messages there are.
pub const DEFINITION: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/definition.binpb"));

use std::collections::BTreeMap;
use std::time::Duration;

use prost::Message;
use rusty_core_dataset::{History, VERSION};
use rusty_core_node::Observer;
use rusty_core_playback::Playback;
use rusty_core_setup::AnyNode;

pub use error::{Code, Error};
use events::{Filter, MAX_SEEN, Shows};
pub use recording::{Recorded, Recording, RecordingLimits, Recordings, State};
use run::Run;
use v1alpha1 as api;

/// What a core refuses to go beyond.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Runs at the same time.
    pub runs: u32,
    /// Phones in one run.
    pub phones: u32,
    /// gNBs in one run. Each can have a connection to every other one.
    pub gnbs: u32,
    /// Faults in one run. Each looks at every message, or keeps a copy of the node that it restarts.
    pub faults: u32,
    /// What the steps of one run tell its phones, one by one. Few lines can mean very many.
    pub phone_steps: u32,
    /// Points on the way of a phone. Each phone keeps all of its way.
    pub points: u32,
    /// Entries in the lists of gNBs of groups and for Xn, and in all lists of UPFs, where a list that
    /// is left out counts with all gNBs or servers. To find out which gNBs are neighbors takes as long
    /// as gNBs times entries.
    pub listed_gnbs: u32,
    /// How often a phone turns in a whole run, roughly. If nobody has asked for long where it is,
    /// it makes up for all of its turns in one step.
    pub turns: u32,
    /// Messages and timers of one run that wait for their time.
    pub waiting: u32,
    /// The length of a scenario file, with everything that is added to its run.
    pub scenario_octets: usize,
    /// The memory for the events of one run, roughly. It can be up to twice as much. With 0, they
    /// are only counted, which is quicker.
    pub event_octets: usize,
    /// How often something can be added to one run.
    pub changes: u32,
}

impl Limits {
    /// For somebody who has a core for themselves, and could run any scenario anyway. Nobody can
    /// read events from it.
    pub const NONE: Self = Self {
        runs: u32::MAX,
        phones: u32::MAX,
        gnbs: u32::MAX,
        faults: u32::MAX,
        phone_steps: u32::MAX,
        points: u32::MAX,
        listed_gnbs: u32::MAX,
        turns: u32::MAX,
        waiting: u32::MAX,
        scenario_octets: usize::MAX,
        event_octets: 0,
        changes: u32::MAX,
    };
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            runs: 8,
            phones: 10_000,
            gnbs: 200,
            faults: 50,
            phone_steps: 200_000,
            points: 1000,
            listed_gnbs: 5000,
            turns: 10_000,
            waiting: 200_000,
            scenario_octets: 1 << 20,
            event_octets: 64 << 20,
            changes: 1000,
        }
    }
}

/// The calls that have one answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unary {
    Hello,
    CreateRun,
    ListRuns,
    GetRun,
    DeleteRun,
    Play,
    Pause,
    Step,
    ChangeRun,
    ForkRun,
    SaveRun,
    RestoreRun,
    StartRecording,
    StopRecording,
    ListNodes,
}

impl Unary {
    fn named(method: &str) -> Option<Self> {
        Some(match method {
            "Hello" => Self::Hello,
            "CreateRun" => Self::CreateRun,
            "ListRuns" => Self::ListRuns,
            "GetRun" => Self::GetRun,
            "DeleteRun" => Self::DeleteRun,
            "Play" => Self::Play,
            "Pause" => Self::Pause,
            "Step" => Self::Step,
            "ChangeRun" => Self::ChangeRun,
            "ForkRun" => Self::ForkRun,
            "SaveRun" => Self::SaveRun,
            "RestoreRun" => Self::RestoreRun,
            "StartRecording" => Self::StartRecording,
            "StopRecording" => Self::StopRecording,
            "ListNodes" => Self::ListNodes,
            _ => return None,
        })
    }
}

/// How many steps a run may make while somebody waits for the answer to a call. Usually, they take
/// well below a millisecond.
const STEPS: u32 = 100;

/// The calls with a stream of answers, and which events each of them shows.
const STREAMS: [(&str, Shows); 2] = [
    ("StreamEvents", Shows::Apparent),
    ("StreamLabeledEvents", Shows::Everything),
];

/// All runs of a core, and the API to them.
#[derive(Default)]
pub struct Control {
    limits: Limits,
    /// By the number in their names, which is never used again.
    runs: BTreeMap<u64, Run>,
    last_run: u64,
    /// Who records them, if anybody does.
    recordings: Option<Box<dyn Recordings>>,
    /// Why nobody does, if there is a better reason than that nobody was named.
    why_not: Option<String>,
}

/// A stream of answers that somebody reads.
#[derive(Clone, Debug)]
pub struct Subscription {
    run: String,
    filter: Filter,
    /// How many events of the run it is past.
    cursor: u64,
    /// The cursor of its last answer.
    told: u64,
    stop_at_newest: bool,
}

/// What a stream has at the moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// An answer. There can be another one right away.
    Answer(Vec<u8>),
    /// Nothing until the run goes on.
    Wait,
    /// It is over.
    End,
}

/// What a stream shows, if the call has one.
fn shows(method: &str) -> Option<Shows> {
    let mut streams = STREAMS.into_iter();
    streams.find_map(|(name, shows)| (name == method).then_some(shows))
}

impl Control {
    /// Without any run.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// Lets callers record runs.
    #[must_use]
    pub fn with_recordings(mut self, recordings: Box<dyn Recordings>) -> Self {
        self.recordings = Some(recordings);
        self
    }

    /// Tells callers who want to record how else that is possible.
    #[must_use]
    pub fn without_recordings(mut self, why_not: String) -> Self {
        self.why_not = Some(why_not);
        self
    }

    /// Completes all recordings. Whoever owns the core calls it before that ends.
    pub fn close(&mut self) {
        for run in self.runs.values_mut() {
            run.close();
        }
    }

    /// Answers a call that is not a stream. `method` is its name in the definition.
    ///
    /// # Errors
    ///
    /// If the call is wrong or cannot be done. Then it has changed nothing.
    pub fn call(&mut self, method: &str, request: &[u8]) -> Result<Vec<u8>, Error> {
        self.call_watched(method, request, &mut ())
    }

    /// Does the same, and shows `observer` what happens in the run meanwhile.
    ///
    /// # Errors
    ///
    /// Those of [`Control::call`].
    pub fn call_watched(
        &mut self,
        method: &str,
        request: &[u8],
        observer: &mut impl Observer<AnyNode>,
    ) -> Result<Vec<u8>, Error> {
        let method = Unary::named(method).ok_or_else(|| unknown_method(method))?;
        match method {
            Unary::Hello => {
                let _: api::HelloRequest = decode(request)?;
                Ok(self.hello().encode_to_vec())
            }
            Unary::CreateRun => {
                let api::CreateRunRequest { scenario, record } = decode(request)?;
                self.add(record, |control| Run::new(&scenario, &control.limits))
            }
            Unary::RestoreRun => {
                let api::RestoreRunRequest { snapshot, record } = decode(request)?;
                self.add(record, |control| Run::restore(&snapshot, &control.limits))
            }
            Unary::ForkRun => {
                let api::ForkRunRequest { run } = decode(request)?;
                self.add(false, |control| control.run(&run)?.fork(&run))
            }
            Unary::SaveRun => {
                let api::SaveRunRequest { run } = decode(request)?;
                let snapshot = self.run(&run)?.save()?;
                Ok(api::SavedRun { snapshot }.encode_to_vec())
            }
            Unary::Step => {
                let request: api::StepRequest = decode(request)?;
                let run = self.run_mut(&request.run)?;
                run.step(request.to)?;
                // Usually, it is there at once. Steps need no clock.
                run.advance(Duration::ZERO, STEPS, observer);
                Ok(run.describe(request.run).encode_to_vec())
            }
            Unary::ChangeRun => {
                let api::ChangeRunRequest { run: name, change } = decode(request)?;
                let limits = self.limits;
                let run = self.run_mut(&name)?;
                let event = run.change(&change, &limits, observer)?.as_u64();
                let run = Some(run.describe(name));
                Ok(api::ChangeRunResponse { run, event }.encode_to_vec())
            }
            Unary::ListRuns => {
                let _: api::ListRunsRequest = decode(request)?;
                let runs = self.runs.iter();
                let runs = runs.map(|(&number, run)| run.describe(name(number)));
                let runs = runs.collect();
                Ok(api::ListRunsResponse { runs }.encode_to_vec())
            }
            Unary::GetRun => {
                let api::GetRunRequest { run } = decode(request)?;
                let described = self.run(&run)?.describe(run);
                Ok(described.encode_to_vec())
            }
            Unary::DeleteRun => {
                let api::DeleteRunRequest { run } = decode(request)?;
                let number = number(&run).filter(|number| self.runs.contains_key(number));
                let number = number.ok_or_else(|| no_such_run(&run))?;
                if let Some(mut run) = self.runs.remove(&number) {
                    run.close();
                }
                Ok(api::DeleteRunResponse {}.encode_to_vec())
            }
            Unary::Play => {
                let request: api::PlayRequest = decode(request)?;
                let run = self.run_mut(&request.run)?;
                run.play(request.speed, request.until_ns)?;
                Ok(run.describe(request.run).encode_to_vec())
            }
            Unary::Pause => {
                let request: api::PauseRequest = decode(request)?;
                let run = self.run_mut(&request.run)?;
                run.pause()?;
                Ok(run.describe(request.run).encode_to_vec())
            }
            Unary::StartRecording => {
                let api::StartRecordingRequest { run: name } = decode(request)?;
                let run = find(&mut self.runs, &name)?;
                run.start_recording(
                    recordings(&mut self.recordings, self.why_not.as_ref())?.as_mut(),
                )?;
                Ok(run.describe(name).encode_to_vec())
            }
            Unary::StopRecording => {
                let api::StopRecordingRequest { run: name } = decode(request)?;
                let run = self.run_mut(&name)?;
                run.stop_recording();
                Ok(run.describe(name).encode_to_vec())
            }
            Unary::ListNodes => {
                let request: api::ListNodesRequest = decode(request)?;
                let run = self.run(&request.run)?;
                Ok(nodes::list(run.simulation(), request)?.encode_to_vec())
            }
        }
    }

    /// Whether [`Control::subscribe`] is for this method, and not [`Control::call`].
    #[must_use]
    pub fn is_stream(method: &str) -> bool {
        shows(method).is_some()
    }

    /// Starts a stream of answers, which [`Control::next`] reads.
    ///
    /// # Errors
    ///
    /// If the call is wrong.
    pub fn subscribe(&self, method: &str, request: &[u8]) -> Result<Subscription, Error> {
        let shows = shows(method).ok_or_else(|| unknown_method(method))?;
        let request: api::StreamEventsRequest = decode(request)?;
        let newest = self.run(&request.run)?.events().count();
        if request.after > newest {
            let after = request.after;
            let message = format!("there is no cursor {after} yet, the newest is {newest}");
            return Err(Error::new(Code::OutOfRange, message));
        }
        Ok(Subscription {
            filter: Filter::new(shows, request.filter.unwrap_or_default())?,
            run: request.run,
            cursor: request.after,
            told: request.after,
            stop_at_newest: request.stop_at_newest,
        })
    }

    /// The next answer of a stream. It is kept nowhere, so read only when somebody takes it. If
    /// that takes too long, the stream says how many events it missed.
    ///
    /// # Errors
    ///
    /// If the run is gone. The stream is over then.
    pub fn next(&self, stream: &mut Subscription) -> Result<Next, Error> {
        let run = self.run(&stream.run)?;
        let events = run.events();
        let is_last = stream.stop_at_newest || run.has_ended();
        if let Some(answer) = events.read(stream.cursor, &stream.filter)? {
            stream.cursor = answer.cursor;
            // An answer without events only tells how far the stream is, so few are enough.
            let is_empty = answer.events.is_empty() && answer.dropped == 0;
            if !is_empty || stream.cursor - stream.told >= MAX_SEEN as u64 {
                stream.told = stream.cursor;
                return Ok(Next::Answer(answer.encode_to_vec()));
            }
        }
        if !is_last {
            return Ok(Next::Wait);
        }
        if stream.told == stream.cursor {
            return Ok(Next::End);
        }
        // The newest events do not fit, and nobody will hear of later ones.
        stream.told = stream.cursor;
        let answer = api::StreamEventsResponse {
            cursor: stream.cursor,
            ..api::StreamEventsResponse::default()
        };
        Ok(Next::Answer(answer.encode_to_vec()))
    }

    /// Lets every run that plays go on, by at most `inputs` (but at least one) events that its nodes handle or
    /// intervals that it measures, so that calls do not have to wait long. It is less if they
    /// lead to many other events. `now` is the time that has passed since any moment, always the
    /// same one.
    ///
    /// Returns how long nothing has to be done if no call comes, or nothing if no run plays.
    pub fn advance(&mut self, now: Duration, inputs: u32) -> Option<Duration> {
        self.advance_watched(now, inputs, &mut ())
    }

    /// Does the same, and shows `observer` what happens in all runs.
    pub fn advance_watched(
        &mut self,
        now: Duration,
        inputs: u32,
        observer: &mut impl Observer<AnyNode>,
    ) -> Option<Duration> {
        let runs = self.runs.values_mut();
        let pauses = runs.filter_map(|run| run.advance(now, inputs, observer));
        pauses.min()
    }

    /// Does the same, but only for runs that play with a speed. Whoever waited as long as
    /// [`Control::advance`] said, or less, calls this before a call is answered. Otherwise, the
    /// call finds these runs where they were before the wait, and one that it pauses loses that time.
    pub fn keep_up(&mut self, now: Duration, inputs: u32) {
        for run in self.runs.values_mut().filter(|run| run.has_speed()) {
            run.advance(now, inputs, &mut ());
        }
    }

    /// What there is to know about a run beyond the answers of the API, for a program that has
    /// its core in itself.
    #[must_use]
    pub fn playback(&self, run: &str) -> Option<&Playback> {
        self.run(run).ok().map(Run::playback)
    }

    /// What such a program has to know to [record](rusty_core_dataset::Recorder::join) a run from now
    /// on.
    #[must_use]
    pub fn history(&self, run: &str) -> Option<&History> {
        self.run(run).ok().map(|run| run.events().history())
    }

    fn hello(&self) -> api::HelloResponse {
        let mut capabilities = vec![
            api::Capability::CreateRuns,
            api::Capability::Play,
            api::Capability::Fork,
            api::Capability::Save,
            api::Capability::Change,
        ];
        let recorded = self.recordings.as_ref().map(|it| it.limits());
        if recorded.is_some() {
            capabilities.push(api::Capability::Record);
        }
        let recorded = recorded.unwrap_or_default();
        let Limits {
            runs,
            phones,
            gnbs,
            faults,
            phone_steps,
            points,
            listed_gnbs,
            turns,
            waiting,
            scenario_octets,
            event_octets,
            changes,
        } = self.limits;
        api::HelloResponse {
            version: VERSION.to_owned(),
            mode: api::Mode::Sim.into(),
            role: api::Role::Owner.into(),
            capabilities: capabilities.into_iter().map(Into::into).collect(),
            limits: Some(api::Limits {
                runs,
                phones,
                gnbs,
                faults,
                phone_steps,
                points,
                listed_gnbs,
                turns,
                waiting,
                scenario_octets: scenario_octets as u64,
                event_octets: event_octets as u64,
                changes,
                recording_octets: recorded.each,
                all_recordings_octets: recorded.all,
            }),
        }
    }

    /// Adds a run if there is room for one, records it if somebody wants that, and describes it.
    fn add(
        &mut self,
        record: bool,
        make: impl FnOnce(&Self) -> Result<Run, Error>,
    ) -> Result<Vec<u8>, Error> {
        if self.runs.len() >= self.limits.runs as usize {
            let message = format!(
                "there are {} runs already, which is the limit. Delete one first",
                self.runs.len()
            );
            return Err(Error::new(Code::ResourceExhausted, message));
        }
        let mut run = make(self)?;
        if record {
            run.record(recordings(&mut self.recordings, self.why_not.as_ref())?.as_mut())?;
        }
        self.last_run += 1;
        let described = run.describe(name(self.last_run));
        self.runs.insert(self.last_run, run);
        Ok(described.encode_to_vec())
    }

    fn run(&self, name: &str) -> Result<&Run, Error> {
        let run = number(name).and_then(|number| self.runs.get(&number));
        run.ok_or_else(|| no_such_run(name))
    }

    fn run_mut(&mut self, name: &str) -> Result<&mut Run, Error> {
        find(&mut self.runs, name)
    }
}

fn find<'a>(runs: &'a mut BTreeMap<u64, Run>, name: &str) -> Result<&'a mut Run, Error> {
    let run = number(name).and_then(|number| runs.get_mut(&number));
    run.ok_or_else(|| no_such_run(name))
}

/// Who records, if anybody does.
fn recordings<'a>(
    recordings: &'a mut Option<Box<dyn Recordings>>,
    why_not: Option<&String>,
) -> Result<&'a mut Box<dyn Recordings>, Error> {
    recordings.as_mut().ok_or_else(|| {
        let message = why_not.cloned().unwrap_or_else(|| {
            "this core does not record, because whoever started it did not say where".to_owned()
        });
        Error::new(Code::Unimplemented, message)
    })
}

/// What the start of the name of a run is, before its number.
const RUN: &str = "run-";

fn name(number: u64) -> String {
    format!("{RUN}{number}")
}

fn number(run: &str) -> Option<u64> {
    let number = run.strip_prefix(RUN)?.parse().ok()?;
    // Only one way to write it.
    (name(number) == run).then_some(number)
}

fn decode<M: Message + Default>(request: &[u8]) -> Result<M, Error> {
    M::decode(request).map_err(|error| Error::invalid(format!("cannot read the request: {error}")))
}

fn unknown_method(method: &str) -> Error {
    let message = if Control::is_stream(method) {
        format!("{method} answers with a stream, so it needs another kind of call")
    } else if Unary::named(method).is_some() {
        format!("{method} has one answer and no stream, so it needs another kind of call")
    } else {
        format!("there is no method {method:?}")
    };
    Error::new(Code::Unimplemented, message)
}

fn no_such_run(run: &str) -> Error {
    Error::new(Code::NotFound, format!("there is no run {run:?}"))
}
