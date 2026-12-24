//! Reliable delivery of messages (TS 29.244 §6.4), and what shows that a peer lost its
//! state (TS 23.007 §19A).
//!
//! The SMF and the UPF both need this, and neither may depend on the other, so it is
//! here beside the messages. It keeps state but decides nothing: a function keeps one
//! [`Delivery`] and gives it every datagram and every [`Unanswered`] timer.
//!
//! - A request is sent again until it is answered, and given up after the last try. The
//!   function gets back the purpose that it named when it sent the request.
//! - The answer to a request is kept for a while. A copy of the request gets the same
//!   answer again and does not reach the function, so it has no second effect.

use alloc::{
    collections::{BTreeMap, VecDeque},
    vec::Vec,
};
use core::time::Duration;

use rusty_core_node::{Ctx, HideKeys, Node, NodeId, Time, TimerId};
use serde::{Deserialize, Serialize};

use super::{Body, DecodeError, EncodeError, Header, Message, Received, Seid, Timestamp, messages};

/// How long to wait for an answer before the request is sent again. This is T1, which
/// the specification leaves to us.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(3);

/// How often a request is sent again. This is N1, our choice too.
pub const RETRIES: u8 = 3;

/// How long an answer is kept for copies of its request. Our choice: twice as long as
/// we try to deliver a request, because a peer may be more patient and the network slow.
pub const ANSWER_LIFETIME: Duration =
    Duration::from_secs(2 * ANSWER_TIMEOUT.as_secs() * (RETRIES as u64 + 1));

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
    /// Answers for copies of requests, by peer and sequence number.
    answers: BTreeMap<NodeId, BTreeMap<u32, Answer>>,
    /// When to forget which answer, in order.
    expiry: VecDeque<(Time, NodeId, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Request<P> {
    to: NodeId,
    message_type: u8,
    datagram: Datagram,
    purpose: P,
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
    /// A new request, to be answered with [`Delivery::answer`].
    Request(Received, ReplyTo),
    /// A new request that cannot be read. It may have to be answered, see
    /// [`DecodeError::answer`].
    BadRequest(DecodeError, ReplyTo),
    /// How a request ended.
    Response(P, Result<Body, Failure>),
    /// A copy of a request. It got the same answer again.
    Repeated,
    /// Nothing that can be used: a response that nobody waits for, or something without
    /// a readable header.
    Discarded,
}

/// Why a request has no usable answer. Nobody knows whether the peer did what it was
/// asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

impl<P> Default for Delivery<P> {
    fn default() -> Self {
        Self {
            next_sequence: 0,
            requests: BTreeMap::new(),
            answers: BTreeMap::new(),
            expiry: VecDeque::new(),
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
            retries: 0,
            timer: ctx.set_timer(ANSWER_TIMEOUT, Unanswered(sequence).into()),
        };
        self.requests.insert(sequence, request);
        Ok(())
    }

    /// Sends a request again, or gives it up and returns who did not answer what.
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
            request.timer = ctx.set_timer(ANSWER_TIMEOUT, timer.into());
            return None;
        }
        let request = self.requests.remove(&sequence)?;
        Some((request.to, request.purpose))
    }

    /// Stops waiting for any answer of a peer. An answer that still comes is discarded.
    pub fn give_up<N: Endpoint>(&mut self, peer: NodeId, ctx: &mut Ctx<'_, N>) {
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
        let answer = answers.and_then(|answers| answers.get(&header.sequence));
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
        let Some(request) = self.requests.get(&sequence) else {
            return Arrival::Discarded;
        };
        let expected = match &response {
            Ok(received) => {
                messages::answers(received.message.body.message_type(), request.message_type)
            }
            Err(error) => error.answers(request.message_type),
        };
        if request.to != from || !expected {
            return Arrival::Discarded;
        }
        let Some(request) = self.requests.remove(&sequence) else {
            return Arrival::Discarded;
        };
        // One that cannot be read ends the request too (TS 29.244 §7.6.1).
        ctx.cancel_timer(request.timer);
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
        let header = Header {
            sequence: to.sequence,
            session,
            // The same as in the request (TS 29.244 §6.2.4.5.2).
            priority: to.priority.filter(|_| session.is_some()),
        };
        // A heartbeat has no effect that a copy could repeat.
        let keep = !matches!(body, Body::HeartbeatResponse(_));
        let response = Datagram(Message { header, body }.encode()?);
        ctx.send(to.peer, response.clone().into());
        self.forget_old_answers(ctx.now());
        if keep {
            let expires = ctx.now().after(ANSWER_LIFETIME);
            let kept = Answer {
                request: to.request,
                response,
                expires,
            };
            let answers = self.answers.entry(to.peer).or_default();
            answers.insert(to.sequence, kept);
            self.expiry.push_back((expires, to.peer, to.sequence));
        }
        Ok(())
    }

    fn forget_old_answers(&mut self, now: Time) {
        while let Some(&(expires, peer, sequence)) = self.expiry.front()
            && expires <= now
        {
            self.expiry.pop_front();
            let Some(answers) = self.answers.get_mut(&peer) else {
                continue;
            };
            // The number may have a newer answer by now.
            if answers.get(&sequence).is_some_and(|a| a.expires <= now) {
                answers.remove(&sequence);
            }
            if answers.is_empty() {
                self.answers.remove(&peer);
            }
        }
    }
}

const fn after(sequence: u32) -> u32 {
    (sequence + 1) & MAX_SEQUENCE
}

/// Tells from the heartbeats of a peer whether it restarted (TS 23.007 §19A).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recovery {
    started: Option<Timestamp>,
}

/// What a heartbeat says about the peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    /// It still has its state, as far as one can tell.
    Alive,
    /// It restarted since the last heartbeat, so it lost its state.
    Restarted,
    /// The heartbeat is from before a restart that is already known, and says nothing.
    Outdated,
}

impl Recovery {
    /// Compares when the peer says it started with what it said before.
    ///
    /// Only heartbeats count. The time in the messages that set up an association has to
    /// be ignored (TS 23.527 §4.2).
    pub fn heartbeat(&mut self, started: Timestamp) -> Sign {
        match self.started {
            Some(known) if known.is_after(started) => Sign::Outdated,
            known => {
                self.started = Some(started);
                if known.is_some_and(|known| started.is_after(known)) {
                    Sign::Restarted
                } else {
                    Sign::Alive
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_start_is_a_restart_and_an_earlier_one_is_old_news() {
        let mut recovery = Recovery::default();
        let steps = [
            (7, Sign::Alive),
            (7, Sign::Alive),
            (9, Sign::Restarted),
            (7, Sign::Outdated),
            (9, Sign::Alive),
        ];
        for (started, sign) in steps {
            assert_eq!(recovery.heartbeat(Timestamp(started)), sign);
        }
    }

    #[test]
    fn a_new_era_is_later() {
        let mut recovery = Recovery::default();
        assert_eq!(recovery.heartbeat(Timestamp(u32::MAX)), Sign::Alive);
        let restarted = Timestamp(u32::MAX).after(Duration::from_millis(1500));
        assert_eq!(restarted, Timestamp(0));
        assert_eq!(recovery.heartbeat(restarted), Sign::Restarted);
        assert_eq!(recovery.heartbeat(Timestamp(u32::MAX)), Sign::Outdated);
    }

    #[test]
    fn sequence_numbers_have_24_bits() {
        assert_eq!(after(0), 1);
        assert_eq!(after(MAX_SEQUENCE), 0);
    }
}
