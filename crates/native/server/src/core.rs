//! The thread that owns the runs, and how others reach it.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::Stream;
use futures_util::stream::try_unfold;
use rusty_core_control::{Control, Error, Next, Subscription};
use tokio::sync::{Semaphore, oneshot};
use tonic::Status;

use crate::budget::Held;

/// How long the runs go on before calls are answered. Then streams have as long.
const SLICE: Duration = Duration::from_millis(10);
/// How many events the nodes of a run may handle before somebody looks at the clock. That takes
/// well below a millisecond, but much longer in unusual scenarios.
const INPUTS: u32 = 100;
/// How many calls are answered before the runs go on.
const CALLS: usize = 64;
/// The calls that never take long. Of the others, one is answered in each turn, after these. With
/// thousands of phones, saving or copying a run takes some tenths of a second, so many of them at
/// once would hold up everybody.
const QUICK: [&str; 7] = [
    "Hello",
    "GetRun",
    "ListRuns",
    "DeleteRun",
    "Play",
    "Pause",
    "Step",
];
/// How many streams there can be. A client that needs more can share one with a wider filter.
const STREAMS: usize = 256;

type Answer<T> = oneshot::Sender<T>;

/// A message, which counts for as long as it waits here.
pub(crate) struct Request {
    pub(crate) message: Bytes,
    pub(crate) held: Arc<Held>,
}

/// What the threads of the network ask for.
enum Command {
    Call(String, Request, Answer<Result<Vec<u8>, Status>>),
    Subscribe(String, Request, Answer<Result<Subscription, Error>>),
    Next(Waiting),
    Stop,
}

impl Command {
    fn is_slow(&self) -> bool {
        matches!(self, Self::Call(method, ..) if !QUICK.contains(&&**method))
    }
}

/// Somebody who waits for the next answer of a stream.
struct Waiting {
    stream: Subscription,
    /// It gets the stream back, to ask again.
    answer: Answer<(Subscription, Result<Next, Error>)>,
}

impl Waiting {
    /// Answers if there is something to say, or else goes on waiting.
    fn check(mut self, control: &Control) -> Option<Self> {
        if self.answer.is_closed() {
            return None;
        }
        let next = control.next(&mut self.stream);
        if next == Ok(Next::Wait) {
            return Some(self);
        }
        #[expect(
            clippy::let_underscore_must_use,
            reason = "it fails if the client has gone, who misses nothing"
        )]
        let _ = self.answer.send((self.stream, next));
        None
    }

    /// Answers those that can go on, at least one, until the time is up. Returns how many got an
    /// answer, and whether somebody had no turn, who is the first then.
    fn check_all(
        all: &mut VecDeque<Self>,
        control: &Control,
        is_up: impl Fn() -> bool,
    ) -> (usize, bool) {
        let mut answered = 0;
        for left in (0..all.len()).rev() {
            let next = all.pop_front().and_then(|next| next.check(control));
            if next.is_none() {
                answered += 1;
            }
            all.extend(next);
            if left > 0 && is_up() {
                return (answered, true);
            }
        }
        (answered, false)
    }
}

/// How the threads of the network reach the one that owns the runs.
#[derive(Clone)]
pub(crate) struct Core {
    commands: Sender<Command>,
    streams: Arc<Semaphore>,
}

/// Makes both ends.
pub(crate) fn connect() -> (Core, Commands) {
    let (commands, received) = mpsc::channel();
    let streams = Arc::new(Semaphore::new(STREAMS));
    (Core { commands, streams }, Commands(received))
}

pub(crate) struct Commands(Receiver<Command>);

impl Core {
    /// Answers a call that is not a stream.
    pub(crate) async fn call(&self, method: &str, request: Request) -> Result<Vec<u8>, Status> {
        let method = method.to_owned();
        let answer = self.ask(|answer| Command::Call(method, request, answer));
        answer.await?
    }

    /// Starts a stream of answers.
    pub(crate) async fn stream(
        &self,
        method: &str,
        request: Request,
    ) -> Result<impl Stream<Item = Result<Vec<u8>, Status>> + Send + use<>, Status> {
        let permit = Arc::clone(&self.streams).try_acquire_owned().map_err(|_| {
            Status::resource_exhausted(format!("there are {STREAMS} streams, which is the limit"))
        })?;
        let (method, held) = (method.to_owned(), Arc::clone(&request.held));
        let stream = self.ask(|answer| Command::Subscribe(method, request, answer));
        let stream = stream.await?.map_err(status)?;
        // The request is gone, and streams have a limit of their own.
        held.release();
        let start = (self.clone(), stream, permit);
        Ok(try_unfold(start, |(core, stream, permit)| async move {
            let next = core.ask(|answer| Command::Next(Waiting { stream, answer }));
            let (stream, next) = next.await?;
            Ok(match next.map_err(status)? {
                Next::Answer(answer) => Some((answer, (core, stream, permit))),
                // The thread only answers once there is something else to say.
                Next::Wait | Next::End => None,
            })
        }))
    }

    /// Lets the thread end.
    pub(crate) fn stop(&self) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "it fails if the thread has ended, which is what this is for"
        )]
        let _ = self.commands.send(Command::Stop);
    }

    async fn ask<T>(&self, command: impl FnOnce(Answer<T>) -> Command) -> Result<T, Status> {
        let ends = || Status::unavailable("the core ends");
        let (answer, answered) = oneshot::channel();
        self.commands.send(command(answer)).map_err(|_| ends())?;
        answered.await.map_err(|_| ends())
    }
}

/// Answers and lets the runs go on, until it is told to stop. After that, whoever waits for an
/// answer or asks for one learns at once that there is none, because it keeps the receiver.
pub(crate) fn run(control: Control, commands: Commands) {
    run_with(control, commands, SLICE, SLICE);
}

/// The runs and the streams take turns, which are this long.
fn run_with(mut control: Control, commands: Commands, runs: Duration, streams: Duration) {
    take_turns(&mut control, commands, runs, streams);
    control.close();
}

fn take_turns(
    control: &mut Control,
    Commands(commands): Commands,
    runs: Duration,
    streams: Duration,
) {
    let start = Instant::now();
    let mut waiting: VecDeque<Waiting> = VecDeque::new();
    let mut slow = VecDeque::new();
    loop {
        let begin = start.elapsed();
        let mut pause = control.advance(begin, INPUTS);
        while pause == Some(Duration::ZERO) && start.elapsed().saturating_sub(begin) < runs {
            pause = control.advance(start.elapsed(), INPUTS);
        }

        let end = start.elapsed().saturating_add(streams);
        // Who got an answer in this turn and may soon ask for the next. A run at full speed waits
        // for them, or else it could make events faster than anybody gets a turn to read them.
        // Who does not ask costs the run one turn, not more.
        let mut expected = 0_usize;
        loop {
            let is_up = || start.elapsed() >= end;
            let (answered, is_left) = Waiting::check_all(&mut waiting, control, is_up);
            expected += answered;
            let left = end.saturating_sub(start.elapsed());
            let first = match pause_for_calls(pause, is_left || !slow.is_empty(), expected, left) {
                Some(Duration::ZERO) => commands.try_recv().ok(),
                Some(wait) => match commands.recv_timeout(wait) {
                    Ok(command) => Some(command),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match commands.recv() {
                    Ok(command) => Some(command),
                    Err(_) => return,
                },
            };
            // It may have come after a long wait.
            if first.is_some() {
                control.keep_up(start.elapsed(), INPUTS);
            }
            let before = waiting.len();
            for command in first.into_iter().chain(commands.try_iter()).take(CALLS) {
                if matches!(command, Command::Stop) {
                    return;
                }
                if command.is_slow() {
                    slow.push_back(command);
                } else {
                    handle(command, control, &mut waiting);
                }
            }
            if let Some(command) = slow.pop_front() {
                handle(command, control, &mut waiting);
            }
            let asked = waiting.len() - before;
            expected = expected.saturating_sub(asked);
            if pause != Some(Duration::ZERO) || is_up() || (expected == 0 && asked == 0) {
                break;
            }
        }
    }
}

/// How long to wait for the next call, without a limit if nothing else is to be done.
const fn pause_for_calls(
    pause: Option<Duration>,
    is_left: bool,
    expected: usize,
    left: Duration,
) -> Option<Duration> {
    match pause {
        _ if is_left => Some(Duration::ZERO),
        Some(Duration::ZERO) if expected > 0 => Some(left),
        pause => pause,
    }
}

fn handle(command: Command, control: &mut Control, waiting: &mut VecDeque<Waiting>) {
    match command {
        // Its client has gone, or does not wait any longer.
        Command::Call(_, _, answer) if answer.is_closed() => (),
        Command::Call(method, request, answer) => {
            let answered = call(control, &method, &request);
            // The client may count on what it held as soon as it has the answer.
            drop(request);
            #[expect(
                clippy::let_underscore_must_use,
                reason = "it fails if the client has gone, and the call counts anyway"
            )]
            let _ = answer.send(answered);
        }
        Command::Subscribe(method, request, answer) => {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "it fails if the client has gone, who misses nothing"
            )]
            let _ = answer.send(control.subscribe(&method, &request.message));
        }
        Command::Next(next) => waiting.push_back(next),
        Command::Stop => (),
    }
}

fn call(control: &mut Control, method: &str, request: &Request) -> Result<Vec<u8>, Status> {
    // One after the other, so only one answer can go beyond the limit.
    request.held.check()?;
    let answer = control.call(method, &request.message).map_err(status)?;
    request.held.add(answer.len());
    Ok(answer)
}

fn status(error: Error) -> Status {
    Status::new((error.code as i32).into(), error.message)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use futures_util::StreamExt;
    use prost::Message;
    use rusty_core_control::{Limits, v1alpha1};
    use tonic::Code;

    use super::*;
    use crate::budget::Budget;

    const LONG: Duration = Duration::from_secs(20);

    /// A run, as octets.
    fn create(held: Arc<Held>) -> Request {
        let scenario = include_str!("../../../../scenarios/one-gnb.yaml");
        let run = v1alpha1::CreateRunRequest {
            scenario: scenario.to_owned(),
            ..v1alpha1::CreateRunRequest::default()
        };
        let message = run.encode_to_vec().into();
        Request { message, held }
    }

    #[tokio::test]
    async fn it_does_nothing_for_clients_who_left_or_beyond_the_limit() {
        let connection = Arc::default();
        let (core, commands) = connect();
        let (small, large) = (Budget::new(1), Budget::new(1 << 20));
        let (answer, left) = oneshot::channel();
        drop(left);
        let request = create(large.start(&connection, 0).unwrap());
        let gone = Command::Call("CreateRun".to_owned(), request, answer);
        core.commands.send(gone).unwrap();
        let thread = std::thread::spawn(move || run(Control::new(Limits::default()), commands));

        let refused = core.call("CreateRun", create(small.start(&connection, 0).unwrap()));
        assert_eq!(refused.await.unwrap_err().code(), Code::ResourceExhausted);
        let held = large.start(&connection, 0).unwrap();
        let message = Bytes::new();
        let runs = core.call("ListRuns", Request { message, held });
        assert_eq!(runs.await.unwrap(), b"");

        // What it answers counts, too.
        let held = large.start(&connection, 0).unwrap();
        let answer = core.call("CreateRun", create(Arc::clone(&held)));
        let answer = answer.await.unwrap().len();
        assert_eq!(
            held.octets(),
            large.start(&connection, 0).unwrap().octets() + answer
        );
        core.stop();
        thread.join().unwrap();
    }

    type Answered = oneshot::Receiver<(Subscription, Result<Next, Error>)>;

    /// A run without events, and streams that wait for some or else end at once.
    fn streams<const N: usize>(end: [bool; N]) -> (Control, [(Waiting, Answered); N]) {
        let budget = Budget::new(1 << 20);
        let mut control = Control::new(Limits::default());
        let request = create(budget.start(&Arc::default(), 0).unwrap());
        call(&mut control, "CreateRun", &request).unwrap();
        let streams = end.map(|stop_at_newest| {
            let request = v1alpha1::StreamEventsRequest {
                run: "run-1".to_owned(),
                stop_at_newest,
                ..Default::default()
            };
            let request = request.encode_to_vec();
            let stream = control.subscribe("StreamEvents", &request).unwrap();
            let (answer, answered) = oneshot::channel();
            (Waiting { stream, answer }, answered)
        });
        (control, streams)
    }

    #[test]
    fn streams_take_turns() {
        let (control, streams) = streams([false, true, true]);
        let (waiting, mut answers): (Vec<_>, Vec<_>) = streams.into_iter().unzip();
        let mut waiting = VecDeque::from(waiting);
        let mut answered = || {
            let mut answers = answers.iter_mut();
            [(); 3].map(|()| answers.next().unwrap().try_recv().is_ok())
        };
        // There is time for two.
        let turns = Cell::new(0);
        let is_up = || turns.replace(turns.get() + 1) == 1;
        assert_eq!(Waiting::check_all(&mut waiting, &control, is_up), (1, true));
        assert_eq!(answered(), [false, true, false]);
        // The next turn begins where this one ended.
        turns.set(1);
        assert_eq!(Waiting::check_all(&mut waiting, &control, is_up), (1, true));
        assert_eq!(answered(), [false, false, true]);
        assert_eq!(
            Waiting::check_all(&mut waiting, &control, || false),
            (0, false)
        );
        assert_eq!(waiting.len(), 1);
        // Nobody is left if the time is up after the last, or the thread would never rest.
        assert_eq!(
            Waiting::check_all(&mut waiting, &control, || true),
            (0, false)
        );
        // Whoever has gone is forgotten, also while nothing happens in the run.
        drop(answers);
        Waiting::check_all(&mut waiting, &control, || false);
        assert!(waiting.is_empty());
    }

    #[tokio::test]
    async fn streams_without_a_turn_get_the_next() {
        let (control, streams) = streams([true, true, true]);
        let (core, commands) = connect();
        let answers = streams.map(|(waiting, answered)| {
            core.commands.send(Command::Next(waiting)).unwrap();
            answered
        });
        // There is only time for one in each turn, and nothing else happens.
        let thread = std::thread::spawn(move || {
            run_with(control, commands, Duration::ZERO, Duration::ZERO);
        });
        for answered in answers {
            let answered = tokio::time::timeout(LONG, answered).await;
            let (_, next) = answered.expect("it has its turn").unwrap();
            assert!(next.is_ok());
        }
        core.stop();
        thread.join().unwrap();
    }

    fn request(message: &impl Message) -> Request {
        let held = Budget::new(1 << 20).start(&Arc::default(), 0).unwrap();
        let message = message.encode_to_vec().into();
        Request { message, held }
    }

    /// A run at full speed that has more events than fit in two answers.
    fn playing() -> Control {
        let (run, mut control) = ("run-1".to_owned(), Control::new(Limits::default()));
        let scenario = include_str!("../../../../scenarios/two-groups.yaml").to_owned();
        let create = v1alpha1::CreateRunRequest {
            scenario,
            ..v1alpha1::CreateRunRequest::default()
        };
        call(&mut control, "CreateRun", &request(&create)).unwrap();
        let mut play = v1alpha1::PlayRequest::default();
        play.run.clone_from(&run);
        call(&mut control, "Play", &request(&play)).unwrap();
        let get = v1alpha1::GetRunRequest { run: run.clone() };
        let state = |control: &mut Control| call(control, "GetRun", &request(&get)).unwrap();
        while v1alpha1::Run::decode(&*state(&mut control)).unwrap().events < 4500 {
            assert_eq!(control.advance(Duration::ZERO, 1), Some(Duration::ZERO));
        }
        control
    }

    /// The same with a stream of its events that has got one answer. The run has one step in each
    /// turn, and streams have this long.
    async fn play(
        turn: Duration,
    ) -> (
        Core,
        std::thread::JoinHandle<()>,
        impl Stream<Item = Result<Vec<u8>, Status>>,
    ) {
        let (control, run) = (playing(), "run-1".to_owned());
        let (core, commands) = connect();
        let thread = std::thread::spawn(move || run_with(control, commands, Duration::ZERO, turn));
        let events = v1alpha1::StreamEventsRequest {
            run,
            ..Default::default()
        };
        let events = core.stream("StreamEvents", request(&events)).await;
        let mut events = Box::pin(events.unwrap());
        events.next().await.unwrap().unwrap();
        (core, thread, events)
    }

    async fn state(core: &Core) -> v1alpha1::Run {
        let run = "run-1".to_owned();
        let run = core.call("GetRun", request(&v1alpha1::GetRunRequest { run }));
        v1alpha1::Run::decode(&*run.await.unwrap()).unwrap()
    }

    /// Nothing happens in the run for a second, so only the calls themselves can move its time.
    #[tokio::test]
    async fn a_call_finds_a_run_with_a_speed_at_the_time_of_the_moment() {
        let mut control = Control::new(Limits::default());
        let scenario = include_str!("../../../../scenarios/one-ping.yaml").to_owned();
        let create = v1alpha1::CreateRunRequest {
            scenario,
            ..v1alpha1::CreateRunRequest::default()
        };
        call(&mut control, "CreateRun", &request(&create)).unwrap();
        let (core, commands) = connect();
        let thread = std::thread::spawn(move || super::run(control, commands));
        let run = || "run-1".to_owned();
        let play = |speed| {
            let play = v1alpha1::PlayRequest {
                run: run(),
                speed: Some(speed),
                until_ns: None,
            };
            core.call("Play", request(&play))
        };
        let wait = Duration::from_millis(200);

        let begin = Instant::now();
        play(1.0).await.unwrap();
        std::thread::sleep(wait);
        let first = state(&core).await.time_ns;
        std::thread::sleep(wait);
        play(2.0).await.unwrap();
        std::thread::sleep(wait);
        let pause = v1alpha1::PauseRequest { run: run() };
        let paused = core.call("Pause", request(&pause)).await.unwrap();
        let most = 2 * begin.elapsed().as_nanos();
        let paused = v1alpha1::Run::decode(&*paused).unwrap();

        // It starts a moment after the answer, and machines can be slow.
        let least = Duration::from_millis(150).as_nanos();
        assert!(u128::from(first) >= least, "{first}");
        let times = 4 * least..=most;
        assert!(times.contains(&paused.time_ns.into()), "{paused:?}");
        assert_eq!(state(&core).await, paused);
        core.stop();
        thread.join().unwrap();
    }

    #[tokio::test]
    async fn calls_and_runs_take_turns() {
        let control = playing();
        let (core, commands) = connect();
        // More than one turn answers, all there before the first.
        let answers = [(); 2 * CALLS].map(|()| {
            let (answer, answered) = oneshot::channel();
            let run = "run-1".to_owned();
            let request = request(&v1alpha1::GetRunRequest { run });
            let get = Command::Call("GetRun".to_owned(), request, answer);
            core.commands.send(get).unwrap();
            answered
        });
        let thread = std::thread::spawn(move || {
            run_with(control, commands, Duration::ZERO, Duration::ZERO);
        });
        let mut runs = Vec::new();
        for answered in answers {
            runs.push(v1alpha1::Run::decode(&*answered.await.unwrap().unwrap()).unwrap());
        }
        core.stop();
        thread.join().unwrap();
        // One step of the run comes before each turn, and not the rest of it.
        let (first, second) = runs.split_at(CALLS);
        assert!(first.iter().all(|run| *run == first[0]));
        assert!(second.iter().all(|run| *run == second[0]));
        assert!(first[0].events < second[0].events);
        assert_eq!(second[0].state(), v1alpha1::RunState::Playing);
    }

    #[test]
    fn the_thread_rests_unless_there_is_something_to_do() {
        let (none, soon) = (Duration::ZERO, Duration::from_secs(1));
        // All runs are paused, or the next event is not due yet.
        for pause in [None, Some(soon)] {
            assert_eq!(pause_for_calls(pause, false, 0, LONG), pause);
            assert_eq!(pause_for_calls(pause, false, 1, LONG), pause);
        }
        // A run at full speed only waits for readers.
        assert_eq!(pause_for_calls(Some(none), false, 0, LONG), Some(none));
        assert_eq!(pause_for_calls(Some(none), false, 1, LONG), Some(LONG));
        // A stream had no turn yet.
        assert_eq!(pause_for_calls(None, true, 1, LONG), Some(none));
    }

    #[tokio::test]
    async fn paused_runs_need_no_turn() {
        let mut control = Control::new(Limits::default());
        let held = Budget::new(1 << 20).start(&Arc::default(), 0).unwrap();
        call(&mut control, "CreateRun", &create(held)).unwrap();
        let (core, commands) = connect();
        let thread = std::thread::spawn(move || run_with(control, commands, LONG, LONG));
        let state = tokio::time::timeout(LONG / 2, state(&core)).await;
        assert_eq!(state.unwrap().state(), v1alpha1::RunState::Paused);
        core.stop();
        thread.join().unwrap();
    }

    #[tokio::test]
    async fn runs_use_all_of_their_turn() {
        let (control, (core, commands)) = (playing(), connect());
        let (answer, answered) = oneshot::channel();
        let run = "run-1".to_owned();
        let get = request(&v1alpha1::GetRunRequest { run });
        let get = Command::Call("GetRun".to_owned(), get, answer);
        core.commands.send(get).unwrap();
        let thread = std::thread::spawn(move || run_with(control, commands, LONG, Duration::ZERO));
        let run = answered.await.unwrap().unwrap();
        let run = v1alpha1::Run::decode(&*run).unwrap();
        assert_eq!(run.state(), v1alpha1::RunState::Ended);
        core.stop();
        thread.join().unwrap();
    }

    #[tokio::test]
    async fn a_run_at_full_speed_waits_for_who_reads_on() {
        let (core, thread, mut events) = play(LONG).await;
        let before = state(&core).await;
        assert_eq!(before.state(), v1alpha1::RunState::Playing);
        events.next().await.unwrap().unwrap();
        assert_eq!(state(&core).await, before);
        core.stop();
        thread.join().unwrap();
    }

    /// It waits no longer than until they have asked again.
    #[tokio::test]
    async fn a_run_at_full_speed_goes_on_with_its_readers() {
        let (core, thread, mut events) = play(LONG).await;
        let read = async { while events.next().await.transpose().unwrap().is_some() {} };
        let read = tokio::time::timeout(LONG / 2, read).await;
        read.expect("each turn is much shorter than it could be");
        assert_eq!(state(&core).await.state(), v1alpha1::RunState::Ended);
        core.stop();
        thread.join().unwrap();
    }

    #[tokio::test]
    async fn a_run_at_full_speed_waits_for_nobody_without_readers() {
        let (control, (core, commands)) = (playing(), connect());
        let thread = std::thread::spawn(move || run_with(control, commands, Duration::ZERO, LONG));
        let ends = async { while state(&core).await.state() != v1alpha1::RunState::Ended {} };
        let ends = tokio::time::timeout(LONG / 2, ends).await;
        ends.expect("nobody reads");
        core.stop();
        thread.join().unwrap();
    }

    /// Nothing else would wake it.
    #[tokio::test]
    async fn a_run_starts_also_if_somebody_waits_for_its_events_at_once() {
        let mut control = Control::new(Limits::default());
        let held = Budget::new(1 << 20).start(&Arc::default(), 0).unwrap();
        call(&mut control, "CreateRun", &create(held)).unwrap();
        let name = "run-1".to_owned();
        let events = v1alpha1::StreamEventsRequest {
            run: name.clone(),
            ..Default::default()
        };
        let stream = control.subscribe("StreamEvents", &events.encode_to_vec());
        let (core, commands) = connect();
        let (answer, _played) = oneshot::channel();
        let play = v1alpha1::PlayRequest {
            run: name,
            ..Default::default()
        };
        let play = Command::Call("Play".to_owned(), request(&play), answer);
        let (answer, answered) = oneshot::channel();
        let stream = stream.unwrap();
        // Both are there before its first turn.
        core.commands.send(play).unwrap();
        let next = Command::Next(Waiting { stream, answer });
        core.commands.send(next).unwrap();
        let thread = std::thread::spawn(move || run(control, commands));
        let answered = tokio::time::timeout(LONG, answered).await;
        let (_, next) = answered.expect("the run plays").unwrap();
        assert!(matches!(next, Ok(Next::Answer(_))));
        core.stop();
        thread.join().unwrap();
    }

    #[tokio::test]
    async fn a_run_at_full_speed_does_not_wait_for_who_stops_reading() {
        let (core, thread, events) = play(Duration::from_millis(1)).await;
        let ends = async { while state(&core).await.state() != v1alpha1::RunState::Ended {} };
        let ends = tokio::time::timeout(LONG, ends).await;
        ends.expect("the run goes on");
        drop(events);
        core.stop();
        thread.join().unwrap();
    }

    #[test]
    fn quick_calls_are_calls_of_the_definition() {
        let mut control = Control::new(Limits::default());
        for method in QUICK {
            let answer = call(&mut control, method, &request(&()));
            let code = answer.err().map(|error| error.code());
            assert_ne!(code, Some(tonic::Code::Unimplemented), "{method}");
        }
    }

    #[tokio::test]
    async fn quick_calls_do_not_wait_for_all_slow_ones() {
        let (core, commands) = connect();
        let ask = |method: &str, request| {
            let (answer, answered) = oneshot::channel();
            let call = Command::Call(method.to_owned(), request, answer);
            core.commands.send(call).unwrap();
            answered
        };
        let held = || request(&()).held;
        let created = [(); 2].map(|()| ask("CreateRun", create(held())));
        // The last does not fit in the first turn, which answers one slow call at its end.
        let lists = [(); CALLS - 1].map(|()| ask("ListRuns", request(&())));
        let thread = std::thread::spawn(move || run(Control::new(Limits::default()), commands));
        let mut runs = Vec::new();
        for answered in lists {
            let runs_then = answered.await.unwrap().unwrap();
            let runs_then = v1alpha1::ListRunsResponse::decode(&*runs_then).unwrap();
            runs.push(runs_then.runs.len());
        }
        let last = runs.pop();
        assert_eq!((runs, last), (vec![0; CALLS - 2], Some(1)));
        for answered in created {
            let answered = tokio::time::timeout(Duration::from_secs(20), answered).await;
            answered.expect("it has its turn").unwrap().unwrap();
        }
        core.stop();
        thread.join().unwrap();
    }

    #[tokio::test]
    async fn a_stream_gives_back_what_its_request_took() {
        let connection = Arc::default();
        let (core, commands) = connect();
        let thread = std::thread::spawn(move || run(Control::new(Limits::default()), commands));
        let budget = Budget::new(1 << 20);
        let run = core.call("CreateRun", create(budget.start(&connection, 0).unwrap()));
        run.await.unwrap();
        let request = v1alpha1::StreamEventsRequest {
            run: "run-1".to_owned(),
            ..Default::default()
        };
        let message = request.encode_to_vec().into();
        let held = budget.start(&connection, 1000).unwrap();
        let request = Request {
            message,
            held: Arc::clone(&held),
        };
        let stream = core.stream("StreamEvents", request).await;
        assert!(stream.is_ok());
        assert_eq!(held.octets(), 0);
        core.stop();
        thread.join().unwrap();
    }
}
