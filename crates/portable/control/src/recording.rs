//! Datasets of runs. Whoever owns a core writes them, because it has no files itself.

use rusty_core_dataset::{History, News};
use rusty_core_node::{Observer, RunEvent, Time};
use rusty_core_playback::{Playback, Rest};
use rusty_core_setup::{AnyNode, Event, Message, Timer};

use crate::{Error, v1alpha1 as api};

/// Makes recordings, where and how only it knows. No caller of the API can choose that.
pub trait Recordings: Send {
    /// What it refuses to go beyond.
    fn limits(&self) -> RecordingLimits;

    /// Starts to record a run as it is now. The recording ends once it has `most` octets, or less if there
    /// is a stricter limit. One that says nothing here has only that one.
    ///
    /// # Errors
    ///
    /// If that is not possible. The caller learns why, so this should not tell what only the owner
    /// may know, such as a path.
    fn start(
        &mut self,
        run: &Playback,
        history: &History,
        most: Option<u64>,
    ) -> Result<Box<dyn Recording>, Error>;
}

/// What recordings may take, in octets. Each can be a little more.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordingLimits {
    /// One of them.
    pub each: u64,
    /// All that there are.
    pub all: u64,
}

/// A recording that goes on.
///
/// It gets everything that happens on the thread of the runs, so it should leave the work to
/// another one.
pub trait Recording: Send {
    /// What callers know it by.
    fn name(&self) -> &str;

    /// Takes what happens.
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>);

    /// Takes what was added to the run, before that goes on.
    fn learn(&mut self, news: News);

    /// Nothing more happens for a moment.
    fn rest(&mut self);

    /// Whether the run should wait, because this has not written what came before.
    fn is_behind(&self) -> bool;

    /// How large it is.
    fn octets(&self) -> u64;

    /// Whether it has to end.
    fn state(&mut self) -> State;

    /// Completes it where the run is now.
    ///
    /// # Errors
    ///
    /// Why it is not complete, for callers.
    fn finish(self: Box<Self>, run: &Playback, rest: Rest) -> Result<Recorded, String>;
}

/// How a recording is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// It can go on.
    Open,
    /// It has reached a limit.
    Full,
    /// Something went wrong, which [`Recording::finish`] tells.
    Failed,
}

/// A complete recording.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recorded {
    /// The hash of its manifest.
    pub sha256: String,
    /// Why it is not valid, without what its scenario does, which not everybody may know.
    pub invalid: Vec<String>,
    /// How large it is.
    pub octets: u64,
}

/// The recording of a run, or the last one, if there was any.
#[derive(Default)]
pub(crate) struct Tape {
    /// What does not change by itself.
    described: Option<api::Recording>,
    recording: Option<Box<dyn Recording>>,
}

impl Tape {
    pub(crate) fn new(recording: Box<dyn Recording>, now: Time) -> Self {
        let described = api::Recording {
            name: recording.name().to_owned(),
            state: api::RecordingState::Recording.into(),
            since_ns: now.as_nanos(),
            ..api::Recording::default()
        };
        Self {
            described: Some(described),
            recording: Some(recording),
        }
    }

    pub(crate) fn describe(&self) -> Option<api::Recording> {
        let mut described = self.described.clone()?;
        if let Some(recording) = &self.recording {
            described.octets = recording.octets();
        }
        Some(described)
    }

    /// The name of the recording that goes on.
    pub(crate) fn name(&self) -> Option<&str> {
        self.recording.as_ref().map(|recording| recording.name())
    }

    pub(crate) fn is_behind(&self) -> bool {
        (self.recording.as_ref()).is_some_and(|recording| recording.is_behind())
    }

    pub(crate) fn learn(&mut self, news: News) {
        if let Some(recording) = &mut self.recording {
            recording.learn(news);
        }
    }

    /// Ends the recording if it cannot go on. Otherwise, it can catch up.
    pub(crate) fn check(&mut self, run: &Playback) {
        let Some(recording) = &mut self.recording else {
            return;
        };
        match recording.state() {
            State::Open => recording.rest(),
            State::Full => self.end(run, Rest::Unrecorded, api::RecordingState::Full),
            State::Failed => self.finish(run, Rest::Unrecorded),
        }
    }

    /// Ends the recording, if it goes on.
    pub(crate) fn finish(&mut self, run: &Playback, rest: Rest) {
        self.end(run, rest, api::RecordingState::Complete);
    }

    fn end(&mut self, run: &Playback, rest: Rest, state: api::RecordingState) {
        let (Some(recording), Some(described)) = (self.recording.take(), &mut self.described)
        else {
            return;
        };
        described.until_ns = Some(run.place().time.as_nanos());
        described.octets = recording.octets();
        match recording.finish(run, rest) {
            Ok(recorded) => {
                described.state = state.into();
                described.octets = recorded.octets;
                described.sha256 = recorded.sha256;
                described.invalid = recorded.invalid;
            }
            Err(problem) => {
                described.state = api::RecordingState::Failed.into();
                described.problem = problem;
            }
        }
    }
}

impl Observer<AnyNode> for Tape {
    fn wants_events(&self) -> bool {
        self.recording.is_some()
    }

    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let Some(recording) = &mut self.recording {
            recording.event(event);
        }
    }
}
