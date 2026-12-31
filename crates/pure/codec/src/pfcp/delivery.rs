//! Reliable delivery of messages (TS 29.244 §6.4).
//!
//! The SMF and the UPF both need this, and neither may depend on the other, so it is
//! here beside the messages. It keeps state but decides nothing: a function keeps one
//! [`Delivery`] and gives it every datagram and every [`Unanswered`] timer.
//!
//! - A request is sent again until it is answered, and given up after the last try. The
//!   function gets back the purpose that it named when it sent the request.
//! - The answer to a request is kept for a while. A copy of the request gets the same
//!   answer again and does not reach the function, so it has no second effect.

use alloc::{collections::VecDeque, vec::Vec};
use core::time::Duration;

use rusty_core_node::{Ctx, HideKeys, Node, NodeId, Time, TimerId};
use rusty_core_types::collections::{BTreeMap, btree_map::Entry};
use serde::{Deserialize, Serialize};

use super::{Body, DecodeError, EncodeError, Header, Message, Received, Seid, messages};

/// How long to wait for an answer before the request is sent again for the first time. This is T1,
/// which the specification leaves to us. It is short because a phone can be waiting: the AMF gives
/// up a handover after a second. Each further try waits twice as long as the one before, but not
/// longer than [`LONGEST_PAUSE`].
pub const ANSWER_TIMEOUT: Duration = Duration::from_millis(500);

/// How long to wait at most between two tries. Our choice.
pub const LONGEST_PAUSE: Duration = Duration::from_secs(3);

/// How often a request is sent again. This is N1, our choice too.
pub const RETRIES: u8 = 5;

/// How long a peer can be silent until it is given up. These are the pauses after all tries: 0.5, 1
/// and 2 seconds, and three times the longest.
pub const GIVE_UP_AFTER: Duration = Duration::from_millis(12_500);

/// How long to wait at most for an answer while the peer answers others. Then it is not gone but has much to do,
/// and will come to this one too. It is not asked again meanwhile, because that would only be more to do. TS 29.244
/// §6.4 leaves both times to us.
pub const BUSY_FOR: Duration = Duration::from_secs(60);

/// How long an answer is kept for copies of its request. A peer waits for at most the first two of these times for
/// an answer, so no copy that it still sent within the third comes later than this after the first.
pub const ANSWER_LIFETIME: Duration = BUSY_FOR
    .saturating_add(LONGEST_PAUSE)
    .saturating_add(GIVE_UP_AFTER);

/// How many octets of answers and their requests are kept for each peer. Our choice:
/// enough for more than 10,000 common session requests. If a peer sends more, copies of
/// its oldest requests count as new.
const MAX_ANSWERS_LEN: usize = 8 << 20;

/// The highest sequence number, which has 24 bits (TS 29.244 §7.2.2).
const MAX_SEQUENCE: u32 = 0xFF_FFFF;

/// The octets of a UDP datagram with one PFCP message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Datagram(pub Vec<u8>);

impl HideKeys for Datagram {
    /// PFCP carries no key.
    fn without_keys(&self) -> Self {
        self.clone()
    }
}

/// The request with this sequence number was not answered in time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unanswered(u32);

/// A state machine that sends and receives PFCP.
pub trait Endpoint: Node<Message: From<Datagram>, Timer: From<Unanswered>> {}

impl<N: Node<Message: From<Datagram>, Timer: From<Unanswered>>> Endpoint for N {}

/// Requests and answers under way between a function and all its peers. `P` says what a
/// request is for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery<P> {
    next_sequence: u32,
    /// Requests without an answer, by sequence number.
    requests: BTreeMap<u32, Request<P>>,
    /// The peers that have not answered all of these requests.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    busy: BTreeMap<NodeId, Busy>,
    /// Answers for copies of requests, by peer.
    answers: BTreeMap<NodeId, Answers>,
}

/// A peer that has requests to answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Busy {
    /// How many.
    with: usize,
    /// When it last answered another one.
    answered: Option<Time>,
}

/// The last answers to one peer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Answers {
    by_sequence: BTreeMap<u32, Answer>,
    /// When to forget which one, in order.
    order: VecDeque<(Time, u32)>,
    /// The length of all of them, with their requests.
    octets: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Request<P> {
    to: NodeId,
    message_type: u8,
    datagram: Datagram,
    purpose: P,
    since: Time,
    retries: u8,
    timer: TimerId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Answer {
    request: Datagram,
    response: Datagram,
    expires: Time,
}

/// What a datagram brought.
#[derive(Debug)]
pub enum Arrival<P> {
    /// A new request, to be answered with [`Delivery::answer`] or
    /// [`Delivery::answer_stranger`].
    Request(Received, ReplyTo),
    /// A new request that cannot be read. It may have to be answered, see
    /// [`DecodeError::answer`].
    BadRequest(DecodeError, ReplyTo),
    /// How a request ended.
    Response(P, Result<Body, Failure>),
    /// A copy of a request. It got the same answer again.
    Repeated,
    /// A response that nobody waits for, or not from this peer or not of this kind.
    Unasked(Received),
    /// Nothing that can be used, such as something without a readable header.
    Discarded,
}

/// Why a request has no usable answer. Nobody knows whether the peer did what it was
/// asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Failure {
    /// The peer did not answer any of the tries.
    Silence,
    /// The answer cannot be read.
    Unreadable(DecodeError),
    /// The peer speaks another version of the protocol.
    Version,
}

/// Where the answer to a request goes.
#[derive(Debug)]
pub struct ReplyTo {
    peer: NodeId,
    sequence: u32,
    priority: Option<u8>,
    request: Datagram,
}

impl ReplyTo {
    /// Who sent the request.
    #[must_use]
    pub const fn peer(&self) -> NodeId {
        self.peer
    }
}

impl<P> Default for Delivery<P> {
    fn default() -> Self {
        Self {
            next_sequence: 0,
            requests: BTreeMap::new(),
            busy: BTreeMap::new(),
            answers: BTreeMap::new(),
        }
    }
}

impl<P> Delivery<P> {
    /// Begins at a random sequence number. A function calls this when it starts, so that
    /// answers to requests from before a restart fit none of the new ones.
    pub fn start<N: Endpoint>(&mut self, ctx: &mut Ctx<'_, N>) {
        let [.., a, b, c] = ctx.random_u64().to_be_bytes();
        self.next_sequence = u32::from_be_bytes([0, a, b, c]);
    }

    /// Sends a request. `session` is the name that the peer gave to the session that it
    /// is about, or 0 to create one.
    ///
    /// # Errors
    ///
    /// If the request cannot be encoded. Then nothing is sent.
    pub fn request<N: Endpoint>(
        &mut self,
        to: NodeId,
        session: Option<Seid>,
        body: impl Into<Body>,
        purpose: P,
        ctx: &mut Ctx<'_, N>,
    ) -> Result<(), EncodeError> {
        let mut sequence = self.next_sequence;
        while self.requests.contains_key(&sequence) {
            sequence = after(sequence);
        }
        let header = Header {
            sequence,
            session,
            priority: None,
        };
        let body = body.into();
        let message_type = body.message_type();
        let datagram = Datagram(Message { header, body }.encode()?);
        self.next_sequence = after(sequence);
        ctx.send(to, datagram.clone().into());
        let request = Request {
            to,
            message_type,
            datagram,
            purpose,
            since: ctx.now(),
            retries: 0,
            timer: ctx.set_timer(ANSWER_TIMEOUT, Unanswered(sequence).into()),
        };
        self.requests.insert(sequence, request);
        self.busy.entry(to).or_default().with += 1;
        Ok(())
    }

    /// Sends a request again, or gives it up and returns who did not answer what. After the last try, it only waits
    /// as long as the peer answers others, see [`BUSY_FOR`].
    pub fn expired<N: Endpoint>(
        &mut self,
        timer: Unanswered,
        ctx: &mut Ctx<'_, N>,
    ) -> Option<(NodeId, P)> {
        let Unanswered(sequence) = timer;
        let request = self.requests.get_mut(&sequence)?;
        if request.retries < RETRIES {
            request.retries += 1;
            // The same octets, as TS 29.244 §6.4 asks for.
            ctx.send(request.to, request.datagram.clone().into());
            let pause = LONGEST_PAUSE.min(ANSWER_TIMEOUT * (1 << request.retries));
            request.timer = ctx.set_timer(pause, timer.into());
            return None;
        }
        let now = ctx.now();
        let last = self.busy.get(&request.to).and_then(|busy| busy.answered);
        let is_busy = last.is_some_and(|last| now.since(last) < LONGEST_PAUSE);
        if is_busy && now.since(request.since) < BUSY_FOR {
            request.timer = ctx.set_timer(LONGEST_PAUSE, timer.into());
            return None;
        }
        let request = self.requests.remove(&sequence)?;
        self.has_less(request.to, None);
        Some((request.to, request.purpose))
    }

    /// One request less waits for this peer, because of an answer at this time or without one.
    fn has_less(&mut self, peer: NodeId, answered: Option<Time>) {
        if let Entry::Occupied(mut entry) = self.busy.entry(peer) {
            let busy = entry.get_mut();
            busy.with = busy.with.saturating_sub(1);
            busy.answered = answered.or(busy.answered);
            if busy.with == 0 {
                entry.remove();
            }
        }
    }

    /// Whether a request with such a purpose has no answer yet.
    pub fn is_waiting(&self, is_meant: impl Fn(&P) -> bool) -> bool {
        self.requests
            .values()
            .any(|request| is_meant(&request.purpose))
    }

    /// Stops waiting for any answer of a peer. An answer that still comes is discarded.
    pub fn give_up<N: Endpoint>(&mut self, peer: NodeId, ctx: &mut Ctx<'_, N>) {
        self.busy.remove(&peer);
        self.requests.retain(|_, request| {
            let keep = request.to != peer;
            if !keep {
                ctx.cancel_timer(request.timer);
            }
            keep
        });
    }

    /// Takes a datagram apart. Copies of a request are answered here.
    pub fn receive<N: Endpoint>(
        &mut self,
        from: NodeId,
        datagram: Datagram,
        ctx: &mut Ctx<'_, N>,
    ) -> Arrival<P> {
        let decoded = Message::decode(&datagram.0);
        let (header, is_response) = match &decoded {
            Ok(received) => {
                let message = &received.message;
                (message.header, message.body.is_response())
            }
            Err(error) => match error.header() {
                Some(header) => (header, error.is_response()),
                None => return Arrival::Discarded,
            },
        };
        if is_response {
            return self.end(from, header.sequence, decoded, ctx);
        }
        // A peer that restarted can use a number again for something else, so a copy is
        // only what has the same octets.
        let answers = self.answers.get(&from);
        let answer = answers.and_then(|answers| answers.by_sequence.get(&header.sequence));
        if let Some(answer) = answer
            && answer.request == datagram
            && answer.expires > ctx.now()
        {
            ctx.send(from, answer.response.clone().into());
            return Arrival::Repeated;
        }
        let reply = ReplyTo {
            peer: from,
            sequence: header.sequence,
            priority: header.priority,
            request: datagram,
        };
        match decoded {
            Ok(received) => Arrival::Request(received, reply),
            Err(error) => Arrival::BadRequest(error, reply),
        }
    }

    /// Finds the request that a response belongs to: the one with its number, to this
    /// peer, that has such an answer.
    fn end<N: Endpoint>(
        &mut self,
        from: NodeId,
        sequence: u32,
        response: Result<Received, DecodeError>,
        ctx: &mut Ctx<'_, N>,
    ) -> Arrival<P> {
        let unasked = |response: Result<Received, DecodeError>| {
            response.map_or(Arrival::Discarded, Arrival::Unasked)
        };
        let Some(request) = self.requests.get(&sequence) else {
            // It may answer a copy of a request that it has answered already. That shows too that it works.
            if let Some(busy) = self.busy.get_mut(&from) {
                busy.answered = Some(ctx.now());
            }
            return unasked(response);
        };
        let expected = match &response {
            Ok(received) => {
                messages::answers(received.message.body.message_type(), request.message_type)
            }
            Err(error) => error.answers(request.message_type),
        };
        if request.to != from || !expected {
            return unasked(response);
        }
        let Some(request) = self.requests.remove(&sequence) else {
            return unasked(response);
        };
        // One that cannot be read ends the request too (TS 29.244 §7.6.1).
        ctx.cancel_timer(request.timer);
        self.has_less(from, Some(ctx.now()));
        let result = match response.map(|received| received.message.body) {
            Ok(Body::VersionNotSupportedResponse(_)) => Err(Failure::Version),
            Ok(body) => Ok(body),
            Err(error) => Err(Failure::Unreadable(error)),
        };
        Arrival::Response(request.purpose, result)
    }

    /// Answers a request, and keeps the answer for copies of it. `session` is the name
    /// that the peer gave to the session, or 0 if that is unknown.
    ///
    /// # Errors
    ///
    /// If the answer cannot be encoded. Then nothing is sent.
    pub fn answer<N: Endpoint>(
        &mut self,
        to: ReplyTo,
        session: Option<Seid>,
        body: impl Into<Body>,
        ctx: &mut Ctx<'_, N>,
    ) -> Result<(), EncodeError> {
        let body = body.into();
        // A heartbeat has no effect that a copy could repeat.
        let keep = !matches!(body, Body::HeartbeatResponse(_));
        let response = send_answer(&to, session, body, ctx)?;
        self.forget_old_answers(ctx.now());
        if keep {
            let expires = ctx.now().after(ANSWER_LIFETIME);
            let answers = self.answers.entry(to.peer).or_default();
            answers.keep(to.sequence, to.request, response, expires);
        }
        Ok(())
    }

    /// Answers a peer that the function has nothing to do with, and keeps nothing. So
    /// strangers cannot fill the memory. A copy of the request reaches the function
    /// again.
    ///
    /// # Errors
    ///
    /// If the answer cannot be encoded. Then nothing is sent.
    pub fn answer_stranger<N: Endpoint>(
        &mut self,
        to: &ReplyTo,
        session: Option<Seid>,
        body: impl Into<Body>,
        ctx: &mut Ctx<'_, N>,
    ) -> Result<(), EncodeError> {
        self.forget_old_answers(ctx.now());
        send_answer(to, session, body.into(), ctx).map(|_| ())
    }

    fn forget_old_answers(&mut self, now: Time) {
        self.answers.retain(|_, answers| {
            answers.forget_old(now);
            !answers.order.is_empty()
        });
    }
}

fn send_answer<N: Endpoint>(
    to: &ReplyTo,
    session: Option<Seid>,
    body: Body,
    ctx: &mut Ctx<'_, N>,
) -> Result<Datagram, EncodeError> {
    let header = Header {
        sequence: to.sequence,
        session,
        // The same as in the request (TS 29.244 §6.2.4.5.2).
        priority: to.priority.filter(|_| session.is_some()),
    };
    let response = Datagram(Message { header, body }.encode()?);
    ctx.send(to.peer, response.clone().into());
    Ok(response)
}

impl Answers {
    fn keep(&mut self, sequence: u32, request: Datagram, response: Datagram, expires: Time) {
        let answer = Answer {
            request,
            response,
            expires,
        };
        self.octets += answer.len();
        if let Some(old) = self.by_sequence.insert(sequence, answer) {
            self.octets -= old.len();
        }
        self.order.push_back((expires, sequence));
        while self.octets > MAX_ANSWERS_LEN {
            self.forget_first();
        }
    }

    fn forget_old(&mut self, now: Time) {
        while self.order.front().is_some_and(|&(at, _)| at <= now) {
            self.forget_first();
        }
    }

    fn forget_first(&mut self) {
        let Some((expires, sequence)) = self.order.pop_front() else {
            return;
        };
        // The number may have a newer answer by now.
        let answer = self.by_sequence.get(&sequence);
        if answer.is_some_and(|answer| answer.expires <= expires)
            && let Some(answer) = self.by_sequence.remove(&sequence)
        {
            self.octets -= answer.len();
        }
    }
}

impl Answer {
    fn len(&self) -> usize {
        self.request.0.len() + self.response.0.len()
    }
}

const fn after(sequence: u32) -> u32 {
    (sequence + 1) & MAX_SEQUENCE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peer_cannot_fill_the_memory_with_answers() {
        let mut answers = Answers::default();
        let datagram = || Datagram(alloc::vec![0; 1 << 19]);
        // The second half uses the numbers of the first again.
        for sequence in (0..20).chain(0..20) {
            let expires = Time::ZERO.after(ANSWER_LIFETIME);
            answers.keep(sequence, datagram(), datagram(), expires);
            assert!(answers.octets <= MAX_ANSWERS_LEN);
            assert!(answers.by_sequence.contains_key(&sequence));
            let len: usize = answers.by_sequence.values().map(Answer::len).sum();
            assert_eq!(answers.octets, len);
        }
        answers.forget_old(Time::ZERO.after(ANSWER_LIFETIME));
        assert_eq!(answers, Answers::default());
    }

    #[test]
    fn sequence_numbers_have_24_bits() {
        assert_eq!(after(0), 1);
        assert_eq!(after(MAX_SEQUENCE), 0);
    }
}
