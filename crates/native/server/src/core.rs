//! The thread that owns the runs, and how others reach it.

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

/// How long the runs may go on before calls are answered.
const SLICE: Duration = Duration::from_millis(10);
/// How many events the nodes of a run may handle before somebody looks at the clock. That takes
/// well below a millisecond, but much longer in unusual scenarios.
const INPUTS: u32 = 100;
/// How many calls are answered before the runs go on.
const CALLS: usize = 64;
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
    ) -> Result<impl Stream<Item = Result<Vec<u8>, Status>> + Send + 'static, Status> {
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

/// Answers and lets the runs go on, until it is told to stop.
pub(crate) fn run(mut control: Control, Commands(commands): &Commands) {
    let start = Instant::now();
    let mut waiting: Vec<Waiting> = Vec::new();
    loop {
        let begin = start.elapsed();
        let mut pause = control.advance(begin, INPUTS);
        while pause == Some(Duration::ZERO) && start.elapsed().saturating_sub(begin) < SLICE {
            pause = control.advance(start.elapsed(), INPUTS);
        }
        waiting = waiting
            .into_iter()
            .filter_map(|it| it.check(&control))
            .collect();
        let first = match pause {
            Some(Duration::ZERO) => commands.try_recv().ok(),
            Some(pause) => match commands.recv_timeout(pause) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            None => match commands.recv() {
                Ok(command) => Some(command),
                Err(_) => return,
            },
        };
        for command in first.into_iter().chain(commands.try_iter()).take(CALLS) {
            match command {
                // Its client has gone, or does not wait any longer.
                Command::Call(_, _, answer) if answer.is_closed() => (),
                Command::Call(method, request, answer) => {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "it fails if the client has gone, and the call counts anyway"
                    )]
                    let _ = answer.send(call(&mut control, &method, &request));
                }
                Command::Subscribe(method, request, answer) => {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "it fails if the client has gone, who misses nothing"
                    )]
                    let _ = answer.send(control.subscribe(&method, &request.message));
                }
                Command::Next(next) => waiting.extend(next.check(&control)),
                Command::Stop => return,
            }
        }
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
    use rusty_core_control::Limits;
    use tonic::Code;

    use super::*;
    use crate::budget::Budget;

    /// A run, as octets.
    fn create(held: Arc<Held>) -> Request {
        let scenario = include_str!("../../../../scenarios/one-gnb.yaml");
        let run = rusty_core_control::v1alpha1::CreateRunRequest {
            scenario: scenario.to_owned(),
        };
        let message = prost::Message::encode_to_vec(&run).into();
        Request { message, held }
    }

    #[tokio::test]
    async fn it_does_nothing_for_clients_who_left_or_beyond_the_limit() {
        let (core, commands) = connect();
        let (small, large) = (Budget::new(1), Budget::new(1 << 20));
        let (answer, left) = oneshot::channel();
        drop(left);
        let request = create(large.start(0).unwrap());
        let gone = Command::Call("CreateRun".to_owned(), request, answer);
        core.commands.send(gone).unwrap();
        let thread = std::thread::spawn(move || run(Control::new(Limits::default()), &commands));

        let refused = core.call("CreateRun", create(small.start(0).unwrap()));
        assert_eq!(refused.await.unwrap_err().code(), Code::ResourceExhausted);
        let held = large.start(0).unwrap();
        let message = Bytes::new();
        let runs = core.call("ListRuns", Request { message, held });
        assert_eq!(runs.await.unwrap(), b"");

        // What it answers counts, too.
        let held = large.start(0).unwrap();
        let answer = core.call("CreateRun", create(Arc::clone(&held)));
        let answer = answer.await.unwrap().len();
        assert_eq!(held.octets(), large.start(0).unwrap().octets() + answer);
        core.stop();
        thread.join().unwrap();
    }

    #[tokio::test]
    async fn a_stream_gives_back_what_its_request_took() {
        let (core, commands) = connect();
        let thread = std::thread::spawn(move || run(Control::new(Limits::default()), &commands));
        let budget = Budget::new(1 << 20);
        let run = core.call("CreateRun", create(budget.start(0).unwrap()));
        run.await.unwrap();
        let request = rusty_core_control::v1alpha1::StreamEventsRequest {
            run: "run-1".to_owned(),
            ..Default::default()
        };
        let message = prost::Message::encode_to_vec(&request).into();
        let held = budget.start(1000).unwrap();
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
