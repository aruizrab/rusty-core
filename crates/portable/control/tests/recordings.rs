//! Records runs through the calls of the API, with recordings that only count.

#![expect(
    clippy::unwrap_used,
    reason = "a test may panic, also in its helper functions"
)]

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use prost::Message;
use rusty_core_control::v1alpha1::*;
use rusty_core_control::{
    Code, Control, Error, Limits, Recorded, RecordingLimits, Recordings, State,
};
use rusty_core_dataset::{History, News, ReachedLimit};
use rusty_core_node::RunEvent;
use rusty_core_playback::{Playback, Rest};
use rusty_core_setup::{Event as NodeEvent, Message as NodeMessage, Timer};

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const LATE: &str = "
phones: {late: {supi: imsi-999700000000901, gnb: gnb-1}}
timeline: {late-registers: {at: 0s, who: late, do: register}}
";

/// What a recording saw, and what it says.
#[derive(Default)]
struct Seen {
    /// The numbers of its events.
    events: Vec<u64>,
    /// How many events there had been when it learned something.
    learned: Vec<usize>,
    /// The next event of the run when it began.
    began: u64,
    /// The size at which its run wants it to end.
    most: Option<u64>,
    /// How it ended, and where the run was then.
    ended: Option<(Rest, u64)>,
    rests: u32,
    is_behind: bool,
    state: Option<State>,
    problem: Option<String>,
}

type Shared = Arc<Mutex<Seen>>;

/// Who makes them, and those that were made.
#[derive(Clone, Default)]
struct Owner {
    made: Arc<Mutex<Vec<Shared>>>,
    refuses: Arc<Mutex<bool>>,
}

impl Owner {
    fn recording(&self, number: usize) -> Shared {
        Arc::clone(&self.made.lock().unwrap()[number])
    }

    fn count(&self) -> usize {
        self.made.lock().unwrap().len()
    }
}

impl Recordings for Owner {
    fn limits(&self) -> RecordingLimits {
        RecordingLimits { each: 5, all: 50 }
    }

    fn start(
        &mut self,
        run: &Playback,
        _: &History,
        most: Option<u64>,
    ) -> Result<Box<dyn rusty_core_control::Recording>, Error> {
        if *self.refuses.lock().unwrap() {
            return Err(Error::new(Code::ResourceExhausted, "no room".to_owned()));
        }
        let seen = Shared::default();
        seen.lock().unwrap().began = run.moment().next_event.as_u64();
        seen.lock().unwrap().most = most;
        let mut made = self.made.lock().unwrap();
        made.push(Arc::clone(&seen));
        let name = format!("tape-{}", made.len());
        Ok(Box::new(Counting { name, seen }))
    }
}

struct Counting {
    name: String,
    seen: Shared,
}

impl Counting {
    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap()
    }
}

impl rusty_core_control::Recording for Counting {
    fn name(&self) -> &str {
        &self.name
    }

    fn event(&mut self, event: &RunEvent<'_, NodeMessage, Timer, NodeEvent>) {
        self.seen().events.push(event.id.as_u64());
    }

    fn learn(&mut self, _: News) {
        let mut seen = self.seen();
        let events = seen.events.len();
        seen.learned.push(events);
    }

    fn rest(&mut self) {
        self.seen().rests += 1;
    }

    fn is_behind(&self) -> bool {
        self.seen().is_behind
    }

    fn octets(&self) -> u64 {
        self.seen().events.len() as u64
    }

    fn state(&mut self) -> State {
        self.seen().state.unwrap_or(State::Open)
    }

    fn finish(self: Box<Self>, run: &Playback, rest: Rest) -> Result<Recorded, String> {
        let mut seen = self.seen();
        seen.ended = Some((rest, run.moment().next_event.as_u64()));
        match seen.problem.clone() {
            Some(problem) => Err(problem),
            None => Ok(Recorded {
                sha256: "0123".to_owned(),
                invalid: vec!["a reason".to_owned()],
                octets: 1000,
            }),
        }
    }
}

/// A core, and who records for it.
fn core() -> (Control, Owner) {
    let owner = Owner::default();
    let control = Control::new(Limits::default()).with_recordings(Box::new(owner.clone()));
    (control, owner)
}

fn call<A: Message + Default>(
    control: &mut Control,
    method: &str,
    request: &impl Message,
) -> Result<A, Error> {
    let answer = control.call(method, &request.encode_to_vec())?;
    Ok(A::decode(&*answer).expect("an answer that can be read"))
}

fn create(control: &mut Control, record: bool) -> Result<Run, Error> {
    let request = CreateRunRequest {
        scenario: PING.to_owned(),
        record,
        ..CreateRunRequest::default()
    };
    call(control, "CreateRun", &request)
}

/// Calls that only need the name of a run, which all of their messages have in the same place.
fn ask(control: &mut Control, method: &str, run: &str) -> Result<Run, Error> {
    let run = run.to_owned();
    call(control, method, &GetRunRequest { run })
}

fn start(control: &mut Control) -> Result<Run, Error> {
    ask(control, "StartRecording", "run-1")
}

fn stop(control: &mut Control) -> Recording {
    let run = ask(control, "StopRecording", "run-1").unwrap();
    run.recording.unwrap()
}

fn step(control: &mut Control, steps: u64) -> Run {
    let request = StepRequest {
        run: "run-1".to_owned(),
        to: Some(step_request::To::Steps(steps)),
    };
    call(control, "Step", &request).unwrap()
}

fn play(control: &mut Control) {
    ask(control, "Play", "run-1").unwrap();
}

fn advance(control: &mut Control) {
    while control.advance(Duration::ZERO, 10).is_some() {}
}

fn change(control: &mut Control) {
    let request = ChangeRunRequest {
        run: "run-1".to_owned(),
        change: LATE.to_owned(),
    };
    let changed: ChangeRunResponse = call(control, "ChangeRun", &request).unwrap();
    assert!(changed.run.is_some());
}

/// The events of a run, as a stream has them.
fn events(control: &Control, run: &str) -> Vec<u64> {
    let request = StreamEventsRequest {
        run: run.to_owned(),
        stop_at_newest: true,
        ..StreamEventsRequest::default()
    };
    let mut stream = control
        .subscribe("StreamLabeledEvents", &request.encode_to_vec())
        .unwrap();
    let mut events = Vec::new();
    while let rusty_core_control::Next::Answer(answer) = control.next(&mut stream).unwrap() {
        let answer = StreamEventsResponse::decode(&*answer).unwrap();
        events.extend(answer.events.into_iter().map(|event| event.id));
    }
    events
}

#[test]
fn a_run_is_recorded_from_its_start_to_its_end() {
    let (mut control, owner) = core();
    let run = create(&mut control, true).unwrap();
    let expected = Recording {
        name: "tape-1".to_owned(),
        state: RecordingState::Recording.into(),
        ..Recording::default()
    };
    assert_eq!(run.recording, Some(expected.clone()));
    step(&mut control, 5);
    change(&mut control);
    let seen = owner.recording(0);
    let learned = seen.lock().unwrap().learned.clone();
    // Everything that belongs to the change came before.
    assert_eq!(learned, [seen.lock().unwrap().events.len()]);
    play(&mut control);
    advance(&mut control);

    let run = ask(&mut control, "GetRun", "run-1").unwrap();
    assert_eq!(run.state(), RunState::Ended);
    let ended = Recording {
        state: RecordingState::Complete.into(),
        until_ns: Some(run.end_ns),
        octets: 1000,
        sha256: "0123".to_owned(),
        invalid: vec!["a reason".to_owned()],
        ..expected
    };
    assert_eq!(run.recording, Some(ended.clone()));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.events, events(&control, "run-1"));
    assert_eq!(seen.ended.unwrap().0, Rest::Never);
    assert!(seen.rests > 0);
    drop(seen);
    // Nothing is left to record, and nothing to stop.
    let refused = start(&mut control).unwrap_err();
    assert_eq!(refused.code, Code::FailedPrecondition);
    assert!(refused.message.contains("has ended"), "{refused}");
    assert_eq!(stop(&mut control), ended);
    assert_eq!(owner.count(), 1);
}

#[test]
fn a_part_of_a_run_can_be_recorded() {
    let (mut control, owner) = core();
    create(&mut control, false).unwrap();
    // There is nothing to stop yet.
    let run = ask(&mut control, "StopRecording", "run-1").unwrap();
    assert_eq!(run.recording, None);
    let before = step(&mut control, 20);
    let started = start(&mut control).unwrap().recording.unwrap();
    assert_eq!(started.since_ns, before.time_ns);
    let after = step(&mut control, 20);
    let going_on = after.recording.unwrap();
    assert_eq!(going_on.octets, after.events - before.events);
    let refused = start(&mut control).unwrap_err();
    assert_eq!(refused.code, Code::FailedPrecondition);
    assert!(refused.message.contains("tape-1"), "{refused}");

    let stopped = stop(&mut control);
    assert_eq!(stopped.state(), RecordingState::Complete);
    assert_eq!(stopped.until_ns, Some(after.time_ns));
    step(&mut control, 20);
    let seen = owner.recording(0);
    let seen = seen.lock().unwrap();
    let all = events(&control, "run-1");
    let (first, last) = (
        usize::try_from(before.events).unwrap(),
        usize::try_from(after.events).unwrap(),
    );
    assert_eq!(seen.events, all[first..last]);
    assert_eq!(seen.began, seen.events[0]);
    assert_eq!(seen.ended.unwrap().0, Rest::Unrecorded);

    // Another one of the same run is another recording.
    let again = start(&mut control).unwrap().recording.unwrap();
    assert_eq!(again.name, "tape-2");
    assert_eq!((again.until_ns, &*again.sha256), (None, ""));
}

#[test]
fn a_restored_run_is_recorded_with_its_past() {
    let (mut control, owner) = core();
    create(&mut control, false).unwrap();
    step(&mut control, 10);
    change(&mut control);
    step(&mut control, 30);
    let run = "run-1".to_owned();
    let saved: SavedRun = call(&mut control, "SaveRun", &SaveRunRequest { run }).unwrap();
    let restore = RestoreRunRequest {
        snapshot: saved.snapshot,
        record: true,
        ..RestoreRunRequest::default()
    };
    let run: Run = call(&mut control, "RestoreRun", &restore).unwrap();
    assert_eq!(run.state(), RunState::Restoring);
    // It is recorded already, and otherwise it would be too early.
    let refused = ask(&mut control, "StartRecording", "run-2").unwrap_err();
    assert!(refused.message.contains("tape-1"), "{refused}");
    advance(&mut control);
    let run = ask(&mut control, "GetRun", "run-2").unwrap();
    assert_eq!(run.state(), RunState::Paused);
    assert_eq!(run.recording.unwrap().state(), RecordingState::Recording);
    let seen = owner.recording(0);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.events, events(&control, "run-1"));
    assert_eq!(seen.learned.len(), 1);
}

#[test]
fn a_run_on_its_way_to_where_it_was_saved_cannot_be_joined() {
    let (mut control, owner) = core();
    create(&mut control, false).unwrap();
    step(&mut control, 30);
    let run = "run-1".to_owned();
    let saved: SavedRun = call(&mut control, "SaveRun", &SaveRunRequest { run }).unwrap();
    let restore = RestoreRunRequest {
        snapshot: saved.snapshot,
        ..RestoreRunRequest::default()
    };
    let _: Run = call(&mut control, "RestoreRun", &restore).unwrap();
    let refused = ask(&mut control, "StartRecording", "run-2").unwrap_err();
    assert_eq!(refused.code, Code::FailedPrecondition);
    assert_eq!(owner.count(), 0);
}

#[test]
fn a_fork_is_not_recorded() {
    let (mut control, owner) = core();
    create(&mut control, true).unwrap();
    step(&mut control, 10);
    let fork = ask(&mut control, "ForkRun", "run-1").unwrap();
    assert_eq!(fork.recording, None);
    let before = owner.recording(0).lock().unwrap().events.len();
    ask(&mut control, "Play", "run-2").unwrap();
    advance(&mut control);
    let seen = owner.recording(0);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.events.len(), before);
    assert_eq!(seen.ended, None);
}

#[test]
fn a_recording_is_complete_if_its_run_or_the_core_goes_away() {
    let (mut control, owner) = core();
    create(&mut control, true).unwrap();
    create(&mut control, true).unwrap();
    step(&mut control, 10);
    let run = "run-1".to_owned();
    let gone: DeleteRunResponse =
        call(&mut control, "DeleteRun", &DeleteRunRequest { run }).unwrap();
    assert_eq!(gone, DeleteRunResponse {});
    let ended = |number| owner.recording(number).lock().unwrap().ended;
    assert_eq!(ended(0).unwrap().0, Rest::Never);
    assert_eq!(ended(1), None);
    control.close();
    assert_eq!(ended(1).unwrap().0, Rest::Never);
}

#[test]
fn a_run_goes_on_after_its_recording_is_full_or_has_failed() {
    for (state, problem, expected) in [
        (State::Full, None, RecordingState::Full),
        (State::Failed, Some("a reason"), RecordingState::Failed),
    ] {
        let (mut control, owner) = core();
        create(&mut control, true).unwrap();
        step(&mut control, 10);
        {
            let seen = owner.recording(0);
            let mut seen = seen.lock().unwrap();
            seen.state = Some(state);
            seen.problem = problem.map(str::to_owned);
        }
        let run = step(&mut control, 1);
        let recording = run.recording.unwrap();
        assert_eq!(recording.state(), expected);
        assert_eq!(recording.problem, problem.unwrap_or_default());
        assert_eq!(recording.until_ns, Some(run.time_ns));
        assert_eq!(recording.sha256.is_empty(), problem.is_some());
        let seen = owner.recording(0);
        let recorded = seen.lock().unwrap().events.len();
        assert_eq!(seen.lock().unwrap().ended.unwrap().0, Rest::Unrecorded);
        play(&mut control);
        advance(&mut control);
        let run = ask(&mut control, "GetRun", "run-1").unwrap();
        assert_eq!(run.state(), RunState::Ended);
        // The end of the run changes nothing.
        assert_eq!(run.recording.unwrap(), recording);
        assert_eq!(seen.lock().unwrap().events.len(), recorded);
    }
}

#[test]
fn a_change_can_make_a_recording_full() {
    let (mut control, owner) = core();
    create(&mut control, true).unwrap();
    owner.recording(0).lock().unwrap().state = Some(State::Full);
    change(&mut control);
    let run = ask(&mut control, "GetRun", "run-1").unwrap();
    assert_eq!(run.recording.unwrap().state(), RecordingState::Full);
    let seen = owner.recording(0);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.learned, [seen.events.len()]);
}

/// Others get their answers meanwhile.
#[test]
fn a_run_waits_for_its_recording() {
    let (mut control, owner) = core();
    create(&mut control, true).unwrap();
    owner.recording(0).lock().unwrap().is_behind = true;
    // It does not ask for a turn while it is paused.
    assert_eq!(control.advance(Duration::ZERO, 10), None);
    play(&mut control);
    let wait = control.advance(Duration::ZERO, 10).unwrap();
    assert!(wait > Duration::ZERO && wait < Duration::from_millis(10));
    let run = ask(&mut control, "GetRun", "run-1").unwrap();
    assert_eq!((run.state(), run.steps), (RunState::Playing, 0));
    owner.recording(0).lock().unwrap().is_behind = false;
    advance(&mut control);
    let run = ask(&mut control, "GetRun", "run-1").unwrap();
    assert_eq!(run.state(), RunState::Ended);
}

#[test]
fn a_run_that_should_be_recorded_but_cannot_is_not_made() {
    let (mut control, owner) = core();
    *owner.refuses.lock().unwrap() = true;
    let refused = create(&mut control, true).unwrap_err();
    assert_eq!(refused.code, Code::ResourceExhausted);
    let runs: ListRunsResponse = call(&mut control, "ListRuns", &ListRunsRequest {}).unwrap();
    assert_eq!(runs.runs, []);
    create(&mut control, false).unwrap();
    let refused = start(&mut control).unwrap_err();
    assert_eq!(refused.message, "no room");
    let run = ask(&mut control, "GetRun", "run-1").unwrap();
    assert_eq!(run.recording, None);
}

#[test]
fn a_recording_learns_the_limits_of_its_run() {
    let (mut control, owner) = core();
    let create = |control: &mut Control, limits: RunLimits| {
        let request = CreateRunRequest {
            scenario: PING.to_owned(),
            record: true,
            limits: Some(limits),
        };
        call::<Run>(control, "CreateRun", &request)
    };
    let usual = create(&mut control, RunLimits::default()).unwrap();
    assert_eq!(usual.limits.unwrap().recording_octets, Some(5));
    let small = RunLimits {
        recording_octets: Some(3),
        events: Some(100),
        ..RunLimits::default()
    };
    let run = create(&mut control, small).unwrap();
    assert_eq!(run.limits.unwrap().recording_octets, Some(3));
    let most = [0, 1].map(|number| owner.recording(number).lock().unwrap().most);
    assert_eq!(most, [Some(5), Some(3)]);
    for octets in [0, 6] {
        let wrong = RunLimits {
            recording_octets: Some(octets),
            ..RunLimits::default()
        };
        let refused = create(&mut control, wrong).unwrap_err();
        assert_eq!(refused.code, Code::InvalidArgument);
    }
    assert_eq!(owner.count(), 2);

    // It ends together with a run that has reached a limit, and learns which one.
    ask(&mut control, "Play", "run-2").unwrap();
    advance(&mut control);
    let run = ask(&mut control, "GetRun", "run-2").unwrap();
    assert_eq!(run.state(), RunState::Failed);
    let recording = run.recording.unwrap();
    assert_eq!(recording.state(), RecordingState::Complete);
    let (rest, _) = owner.recording(1).lock().unwrap().ended.unwrap();
    assert_eq!(rest, Rest::Beyond(ReachedLimit::Events(100)));
}

#[test]
fn a_core_says_whether_it_records() {
    let hello = |control: &mut Control| -> HelloResponse {
        call(control, "Hello", &HelloRequest {}).unwrap()
    };
    let (mut control, _) = core();
    let answer = hello(&mut control);
    assert!(answer.capabilities().any(|it| it == Capability::Record));
    let limits = answer.limits.unwrap();
    assert_eq!(
        (limits.recording_octets, limits.all_recordings_octets),
        (5, 50)
    );

    let why_not = "this one has no disk";
    let other = Control::new(Limits::default()).without_recordings(why_not.to_owned());
    for (mut control, reason) in [
        (Control::new(Limits::default()), "did not say where"),
        (other, why_not),
    ] {
        let answer = hello(&mut control);
        assert!(!answer.capabilities().any(|it| it == Capability::Record));
        let limits = answer.limits.unwrap();
        assert_eq!(
            (limits.recording_octets, limits.all_recordings_octets),
            (0, 0)
        );
        let refused = create(&mut control, true).unwrap_err();
        assert_eq!(refused.code, Code::Unimplemented);
        assert!(refused.message.contains(reason), "{refused}");
        create(&mut control, false).unwrap();
        let refused = start(&mut control).unwrap_err();
        assert_eq!(refused.code, Code::Unimplemented);
    }
}
