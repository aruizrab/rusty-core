//! The core for the Web Worker of a page.
//!
//! It carries the octets of the control API between JavaScript and [`Control`], and records
//! datasets in memory. `web/worker.js` is the program of the worker around it, and `web/core.js`
//! is what a page uses. The worker reads the clock and says how much time has passed.
//! `docs/browser.md` describes all of it.

mod archive;
mod recording;

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_control::{Code, Control, Error, Limits, Next, Subscription};
use wasm_bindgen::prelude::wasm_bindgen;

pub use archive::tar_header;
pub use recording::{record_scenario, record_snapshot};

/// Inputs that nodes handle before the worker looks at its messages again. That takes some
/// milliseconds.
const SLICE: u32 = 1_000;

/// What callers of the API learn who want to record a run.
const NO_RECORDING: &str = "a core in the browser does not record its runs itself. SaveRun, and give \
                            that to Core.record, which makes the same dataset";

/// A core with its runs and the streams that the page reads.
#[wasm_bindgen]
#[derive(Default)]
pub struct Core {
    control: Control,
    streams: BTreeMap<u32, Subscription>,
}

/// Why a call failed.
#[wasm_bindgen]
#[derive(Debug)]
pub struct Failure {
    code: u8,
    message: String,
}

impl Failure {
    #[expect(
        clippy::needless_pass_by_value,
        reason = "`map_err` gives the error away"
    )]
    fn new(code: Code, error: impl ToString) -> Self {
        Self {
            code: code as u8,
            message: error.to_string(),
        }
    }
}

#[wasm_bindgen]
impl Failure {
    /// The number of a gRPC status.
    #[must_use]
    pub fn code(&self) -> u8 {
        self.code
    }

    /// What is wrong, for people.
    #[must_use]
    pub fn message(&self) -> String {
        self.message.clone()
    }
}

/// What a stream has at the moment.
#[wasm_bindgen]
#[derive(Debug)]
pub struct Reading {
    answer: Option<Vec<u8>>,
    has_ended: bool,
}

#[wasm_bindgen]
impl Reading {
    /// The octets of an answer, if there is one.
    pub fn answer(&mut self) -> Option<Vec<u8>> {
        self.answer.take()
    }

    /// Whether the stream is over.
    #[must_use]
    pub fn has_ended(&self) -> bool {
        self.has_ended
    }
}

#[wasm_bindgen]
impl Core {
    /// Without any run.
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self {
            control: Control::new(Limits::default()).without_recordings(NO_RECORDING.to_owned()),
            streams: BTreeMap::new(),
        }
    }

    /// Answers a call that is not a stream. `now` is the time as in [`Core::advance`]. Runs that
    /// play with a speed get there first, because the last look at them may be long ago.
    ///
    /// # Errors
    ///
    /// Those of the API.
    pub fn call(&mut self, method: &str, request: &[u8], now: f64) -> Result<Vec<u8>, Failure> {
        self.control.keep_up(since(now), SLICE);
        self.control.call(method, request).map_err(Failure::from)
    }

    /// Starts a stream, which gets this number.
    ///
    /// # Errors
    ///
    /// Those of the API.
    pub fn subscribe(&mut self, id: u32, method: &str, request: &[u8]) -> Result<(), Failure> {
        let stream = self.control.subscribe(method, request)?;
        self.streams.insert(id, stream);
        Ok(())
    }

    /// Reads the next answer of a stream. It is forgotten once it is over.
    ///
    /// # Errors
    ///
    /// Those of the API.
    pub fn next(&mut self, id: u32) -> Result<Reading, Failure> {
        let next = match self.streams.get_mut(&id) {
            Some(stream) => self.control.next(stream),
            None => Ok(Next::End),
        };
        if !matches!(next, Ok(Next::Answer(_) | Next::Wait)) {
            self.streams.remove(&id);
        }
        let (answer, has_ended) = match next? {
            Next::Answer(answer) => (Some(answer), false),
            Next::Wait => (None, false),
            Next::End => (None, true),
        };
        Ok(Reading { answer, has_ended })
    }

    /// Forgets a stream that nobody reads any more.
    pub fn cancel(&mut self, id: u32) {
        self.streams.remove(&id);
    }

    /// Lets the runs that play go on for some milliseconds of work. `now` is the time in
    /// milliseconds since any moment, always the same one.
    ///
    /// Returns after how many milliseconds there is more to do, or nothing if no run plays.
    pub fn advance(&mut self, now: f64) -> Option<f64> {
        let wait = self.control.advance(since(now), SLICE)?;
        Some(wait.as_secs_f64() * 1_000.0)
    }
}

/// The time that has passed, from milliseconds.
fn since(now: f64) -> Duration {
    Duration::try_from_secs_f64(now / 1_000.0).unwrap_or_default()
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::new(error.code, error.message)
    }
}
