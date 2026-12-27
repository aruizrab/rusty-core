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

/// What the threads of the network ask for.
enum Command {
    Call(String, Bytes, Answer<Result<Vec<u8>, Error>>),
    Subscribe(String, Bytes, Answer<Result<Subscription, Error>>),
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
    pub(crate) async fn call(&self, method: &str, request: Bytes) -> Result<Vec<u8>, Status> {
        let method = method.to_owned();
        let answer = self.ask(|answer| Command::Call(method, request, answer));
        answer.await?.map_err(status)
    }

    /// Starts a stream of answers.
    pub(crate) async fn stream(
        &self,
        method: &str,
        request: Bytes,
    ) -> Result<impl Stream<Item = Result<Vec<u8>, Status>> + Send + 'static, Status> {
        let permit = Arc::clone(&self.streams).try_acquire_owned().map_err(|_| {
            Status::resource_exhausted(format!("there are {STREAMS} streams, which is the limit"))
        })?;
        let method = method.to_owned();
        let stream = self.ask(|answer| Command::Subscribe(method, request, answer));
        let stream = stream.await?.map_err(status)?;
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
                Command::Call(method, request, answer) => {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "it fails if the client has gone, and the call counts anyway"
                    )]
                    let _ = answer.send(control.call(&method, &request));
                }
                Command::Subscribe(method, request, answer) => {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "it fails if the client has gone, who misses nothing"
                    )]
                    let _ = answer.send(control.subscribe(&method, &request));
                }
                Command::Next(next) => waiting.extend(next.check(&control)),
                Command::Stop => return,
            }
        }
    }
}

fn status(error: Error) -> Status {
    Status::new((error.code as i32).into(), error.message)
}
