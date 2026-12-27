//! What all calls together may take of the memory.

use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use hyper::body::Incoming;
use tonic::Status;

/// Roughly what a call takes besides its headers, its request and its answer.
pub(crate) const CALL: usize = 16 << 10;
/// How much of an answer a connection takes at once.
const PIECE: usize = 16 << 10;

/// The octets that calls hold, and how many they may.
#[derive(Debug)]
pub(crate) struct Budget {
    held: AtomicUsize,
    limit: usize,
}

impl Budget {
    pub(crate) fn new(limit: usize) -> Arc<Self> {
        let held = AtomicUsize::new(0);
        Arc::new(Self { held, limit })
    }

    /// Starts a call whose headers have this many octets.
    ///
    /// The only call of a connection can use a quarter more than others. So who does not read
    /// many answers on a few connections does not keep others from pausing a run.
    pub(crate) fn start(
        self: &Arc<Self>,
        connection: &Arc<Connection>,
        headers: usize,
    ) -> Result<Arc<Held>, Status> {
        let is_only = connection.calls.load(Ordering::Relaxed) == 0;
        let held = Held {
            budget: Arc::clone(self),
            connection: Arc::clone(connection),
            octets: AtomicUsize::new(0),
            limit: self.limit + if is_only { self.limit / 4 } else { 0 },
        };
        held.check()?;
        held.add(CALL + headers);
        Ok(Arc::new(held))
    }
}

/// What one call holds. Its budget gets it back at the end.
#[derive(Debug)]
pub(crate) struct Held {
    budget: Arc<Budget>,
    connection: Arc<Connection>,
    octets: AtomicUsize,
    /// What all calls may hold when this one needs more.
    limit: usize,
}

impl Held {
    /// Fails if nothing more fits. What is added after that can go beyond the limit, but only
    /// once.
    pub(crate) fn check(&self) -> Result<(), Status> {
        if self.budget.held.load(Ordering::Relaxed) < self.limit {
            return Ok(());
        }
        Err(Status::resource_exhausted(format!(
            "all calls together hold {} octets, which is the limit. Try again later",
            self.limit
        )))
    }

    pub(crate) fn add(&self, octets: usize) {
        if self.octets.fetch_add(octets, Ordering::Relaxed) == 0 {
            self.connection.calls.fetch_add(1, Ordering::Relaxed);
        }
        self.budget.held.fetch_add(octets, Ordering::Relaxed);
    }

    pub(crate) fn octets(&self) -> usize {
        self.octets.load(Ordering::Relaxed)
    }

    /// Gives back all that it holds.
    pub(crate) fn release(&self) {
        let octets = self.octets.swap(0, Ordering::Relaxed);
        self.budget.held.fetch_sub(octets, Ordering::Relaxed);
        if octets > 0 {
            self.connection.calls.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.release();
    }
}

/// The body of a request, which counts while it arrives.
pub(crate) struct Counted {
    pub(crate) body: Incoming,
    pub(crate) held: Arc<Held>,
}

impl Body for Counted {
    type Data = Bytes;
    type Error = Status;

    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Status>>> {
        let Self { body, held } = self.get_mut();
        let frame = ready!(Pin::new(body).poll_frame(context));
        Poll::Ready(frame.map(|frame| {
            let frame = frame.map_err(|_| Status::invalid_argument("the request broke off"))?;
            held.check()?;
            held.add(frame.data_ref().map_or(0, Bytes::len));
            Ok(frame)
        }))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// The body of an answer, which counts until the client has it.
pub(crate) struct Kept {
    body: tonic::body::Body,
    /// What is left of a piece of the body.
    rest: Bytes,
    held: Arc<Held>,
}

/// A piece of an answer. Over HTTP/2, the connection may take many of them long before it can send
/// them, so each counts until it is gone and not only until the connection has it.
struct Piece {
    octets: Bytes,
    #[expect(dead_code, reason = "it counts for as long as it is here")]
    held: Arc<Held>,
}

impl AsRef<[u8]> for Piece {
    fn as_ref(&self) -> &[u8] {
        &self.octets
    }
}

impl Kept {
    pub(crate) const fn new(body: tonic::body::Body, held: Arc<Held>) -> Self {
        let rest = Bytes::new();
        Self { body, rest, held }
    }
}

impl Body for Kept {
    type Data = Bytes;
    type Error = Status;

    /// In small pieces. Otherwise, the connection would take all of it at once, and keep it for a
    /// client that does not read.
    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Status>>> {
        let Self { body, rest, held } = self.get_mut();
        if rest.is_empty() {
            match ready!(Pin::new(body).poll_frame(context)) {
                Some(Ok(frame)) => match frame.into_data() {
                    Ok(data) => *rest = data,
                    Err(frame) => return Poll::Ready(Some(Ok(frame))),
                },
                end => return Poll::Ready(end),
            }
        }
        let piece = Piece {
            octets: rest.split_to(rest.len().min(PIECE)),
            held: Arc::clone(held),
        };
        Poll::Ready(Some(Ok(Frame::data(Bytes::from_owner(piece)))))
    }

    fn is_end_stream(&self) -> bool {
        self.rest.is_empty() && self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        let left = self.body.size_hint().exact();
        left.map_or_else(SizeHint::default, |left| {
            SizeHint::with_exact(left + self.rest.len() as u64)
        })
    }
}

/// The calls on one connection.
#[derive(Debug, Default)]
pub(crate) struct Connection {
    /// How many hold something.
    calls: AtomicUsize,
    /// The answers that the client has not read yet.
    unread: Mutex<Vec<(Instant, Weak<Held>)>>,
}

impl Connection {
    /// Notes that an answer begins. Streams hold nothing, so they can take as long as they want.
    pub(crate) fn answered(&self, held: &Arc<Held>) {
        if held.octets() > 0 {
            let mut answers = self.unread.lock().unwrap_or_else(PoisonError::into_inner);
            answers.push((Instant::now(), Arc::downgrade(held)));
        }
    }

    /// Whether an answer has waited for longer than this.
    pub(crate) fn has_waited(&self, limit: Duration) -> bool {
        let mut answers = self.unread.lock().unwrap_or_else(PoisonError::into_inner);
        answers.retain(|(_, held)| held.strong_count() > 0);
        answers.iter().any(|(since, _)| since.elapsed() > limit)
    }
}

#[cfg(test)]
mod tests {
    use http_body_util::{BodyExt as _, Full};
    use tonic::Code;

    use super::*;

    #[tokio::test]
    async fn an_answer_counts_until_the_client_has_it() {
        let budget = Budget::new(2 * PIECE + 2 * CALL);
        let connection = Arc::default();
        let other = budget.start(&connection, 0).unwrap();
        let held = budget.start(&connection, 0).unwrap();
        held.add(2 * PIECE);
        let body = tonic::body::Body::new(Full::new(Bytes::from(vec![7; 2 * PIECE])));
        let mut body = Kept::new(body, held);
        assert_eq!(body.size_hint().exact(), Some(2 * PIECE as u64));
        let mut pieces = Vec::new();
        for left in [PIECE, 0] {
            let refused = budget.start(&connection, 0).unwrap_err();
            assert_eq!(refused.code(), Code::ResourceExhausted);
            let piece = body.frame().await.unwrap().unwrap().into_data().unwrap();
            assert_eq!(piece, vec![7; PIECE]);
            assert_eq!(body.size_hint().exact(), Some(left as u64));
            pieces.push(piece);
        }
        assert!(body.is_end_stream());
        drop(body);
        // The connection has it all, but nothing is on its way yet.
        budget.start(&connection, 0).unwrap_err();
        drop(pieces);
        // Headers are a part of it.
        assert_eq!(budget.start(&connection, 5).unwrap().octets(), CALL + 5);
        drop(other);
    }

    #[test]
    fn a_connection_without_other_calls_has_more_room() {
        let budget = Budget::new(4 * CALL);
        let [busy, idle, late] = [(); 3].map(|()| Arc::default());
        let calls = [(); 4].map(|()| budget.start(&busy, 0).unwrap());
        assert!(budget.start(&busy, 0).is_err());
        let only = budget.start(&idle, 0).unwrap();
        assert!(budget.start(&late, 0).is_err());
        drop(only);
        // A stream does not count.
        let stream = budget.start(&idle, 0).unwrap();
        stream.release();
        assert!(budget.start(&idle, 0).is_ok());
        drop(calls);
        assert!(budget.start(&busy, 0).is_ok());
    }

    #[test]
    fn only_what_holds_memory_has_to_be_read_in_time() {
        let budget = Budget::new(1 << 20);
        let connection = Arc::default();
        let [read, stream, slow] = [(); 3].map(|()| budget.start(&connection, 0).unwrap());
        stream.release();
        connection.answered(&read);
        connection.answered(&stream);
        drop(read);
        std::thread::sleep(Duration::from_millis(2));
        assert!(!connection.has_waited(Duration::ZERO));
        connection.answered(&slow);
        std::thread::sleep(Duration::from_millis(2));
        assert!(!connection.has_waited(Duration::from_mins(1)));
        assert!(connection.has_waited(Duration::ZERO));
    }
}
