use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use js_sys::{Function, Uint8Array};
use rusty_core_control::Code;
use rusty_core_dataset::Recorder;
use rusty_core_node::Time;
use rusty_core_playback::{Playback, Restoring, Snapshot, Until};
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;

use crate::Failure;

/// Steps between two moments at which files leave the memory of wasm.
const SLICE: u64 = 1_000;

/// A part of a file leaves once it has this many octets, so that there are not too many parts.
const PART: usize = 1 << 20;

/// Records the whole run of a scenario. Returns the checksum of the dataset, as `rusty-core sim`
/// prints it.
///
/// `take` is called with the name of a file and its next octets, and has to keep them. So the
/// memory of wasm, which is 4 GiB at most, does not limit how large a dataset gets.
///
/// This takes as long as the run needs and lets nobody in, so call it in a worker of its own.
///
/// # Errors
///
/// A [`Failure`] if the scenario is wrong. Otherwise what `take` throws.
#[wasm_bindgen(js_name = recordScenario)]
pub fn record_scenario(yaml: &str, take: &Function) -> Result<String, JsValue> {
    let playback = Playback::new(yaml).map_err(wrong)?;
    record(&playback.clone(), take, |recorder, files| {
        let mut playback = playback;
        while !playback.has_ended() {
            playback.advance(Until::Time(Time::MAX), SLICE, recorder);
            files.hand_over(PART)?;
        }
        Ok(playback)
    })
}

/// Records a run from its start up to the place of a snapshot, like [`record_scenario`].
///
/// # Errors
///
/// A [`Failure`] if the snapshot is wrong, or has changes. Otherwise what `take` throws.
#[wasm_bindgen(js_name = recordSnapshot)]
pub fn record_snapshot(json: &str, take: &Function) -> Result<String, JsValue> {
    let snapshot = Snapshot::from_json(json.as_bytes()).map_err(wrong)?;
    // A recorder learns at the start which nodes there are, and a dataset has one scenario.
    if !snapshot.actions().is_empty() {
        let problem =
            "something was added to this run while it was running, so it cannot be recorded";
        return Err(wrong(problem));
    }
    let started = Restoring::start(snapshot);
    let (mut playback, restoring) = started.map_err(wrong)?;
    record(&playback.clone(), take, |recorder, files| {
        while !restoring
            .advance(&mut playback, SLICE, recorder)
            .map_err(wrong)?
        {
            files.hand_over(PART)?;
        }
        files.hand_over(PART)?;
        Ok(playback)
    })
}

type Create = Box<dyn FnMut(&str) -> io::Result<Shared>>;
type Memory = Recorder<Shared, Create>;

/// `start` is the run before anything happened, and `play` returns it at the end.
fn record(
    start: &Playback,
    take: &Function,
    play: impl FnOnce(&mut Memory, &Files<'_>) -> Result<Playback, JsValue>,
) -> Result<String, JsValue> {
    let simulation = start.simulation();
    let files = Files {
        contents: Arc::default(),
        take,
    };
    let contents = Arc::clone(&files.contents);
    let create: Create = Box::new(move |name| {
        let file = Shared::default();
        let mut contents = contents.lock().unwrap_or_else(PoisonError::into_inner);
        contents.insert(name.to_owned(), file.clone());
        Ok(file)
    });
    let mut recorder: Memory = Recorder::new(
        start.scenario(),
        start.yaml(),
        simulation.names.clone(),
        simulation.addresses.clone(),
        create,
    )
    .map_err(internal)?;
    let played = play(&mut recorder, &files)?;
    if let Some(parent) = played.parent() {
        recorder.forked_from(parent.clone());
    }
    if !played.has_ended() {
        recorder.stopped_at(played.moment());
    }
    let dataset = recorder
        .finish(Some(played.simulation()))
        .map_err(internal)?;
    files.hand_over(0)?;
    Ok(dataset.checksum)
}

fn wrong(error: impl ToString) -> JsValue {
    JsValue::from(Failure::new(Code::InvalidArgument, error))
}

fn internal(error: impl ToString) -> JsValue {
    JsValue::from(Failure::new(Code::Internal, error))
}

/// What was written to a file and not handed over yet. A recorder may move to another thread, so
/// this has to be able to do so too, although a browser has only one.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl io::Write for Shared {
    fn write(&mut self, octets: &[u8]) -> io::Result<usize> {
        let mut content = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        content.extend_from_slice(octets);
        Ok(octets.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Files<'a> {
    contents: Arc<Mutex<BTreeMap<String, Shared>>>,
    take: &'a Function,
}

impl Files<'_> {
    /// Hands over what files have, if it is at least this much.
    fn hand_over(&self, least: usize) -> Result<(), JsValue> {
        let contents = self.contents.lock().unwrap_or_else(PoisonError::into_inner);
        for (name, Shared(content)) in &*contents {
            let mut content = content.lock().unwrap_or_else(PoisonError::into_inner);
            if content.len() >= least {
                let octets = Uint8Array::from(&content[..]);
                self.take
                    .call2(&JsValue::NULL, &JsValue::from(name), &octets)?;
                content.clear();
            }
        }
        Ok(())
    }
}
