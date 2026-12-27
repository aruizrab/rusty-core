use alloc::collections::{BTreeMap, VecDeque};
use core::time::Duration;

use rusty_core_node::{NodeId, Time};
use serde::{Deserialize, Serialize};

use super::RequestId;

/// How long a request is remembered. Our choice: much longer than a function repeats one.
const LIFETIME: Duration = Duration::from_mins(1);
/// How many requests are remembered. Our choice: those of the last ten seconds if 800 phones
/// register in each.
const MAX_REQUESTS: usize = 16_384;

/// The latest requests to a function, with its answers, so that it carries out each one only
/// once.
///
/// A function repeats a request with the same number if no answer comes, and faults can copy or
/// delay one. TS 29.500 §5.2.8 lets the receiver recognize a copy by a key for this. Here that
/// is the sender with its number. The content has to be the same too, because a sender that
/// restarts can use its numbers again.
///
/// `M` is the type of the requests and answers. An operation that changes nothing, or that does
/// no harm if it is done again, does not need this.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnsweredRequests<M> {
    by_sender: BTreeMap<NodeId, BTreeMap<RequestId, Remembered<M>>>,
    /// When each one arrived, the oldest first.
    arrivals: VecDeque<(Time, NodeId, RequestId)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Remembered<M> {
    since: Time,
    request: M,
    /// `None` until there is one.
    answer: Option<M>,
}

/// What a request is to the function that receives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arrival<M> {
    /// It has to be carried out.
    New,
    /// It is a copy of one that has no answer yet, which will do for both.
    Open,
    /// It is a copy of one with this answer, which may have been lost.
    Answered(M),
}

impl<M> Default for AnsweredRequests<M> {
    fn default() -> Self {
        Self {
            by_sender: BTreeMap::new(),
            arrivals: VecDeque::new(),
        }
    }
}

impl<M: Clone + PartialEq> AnsweredRequests<M> {
    /// Looks whether a request is a copy, and remembers it if not.
    pub fn receive(&mut self, from: NodeId, id: RequestId, request: &M, now: Time) -> Arrival<M> {
        self.forget_old(now);
        let known = self.by_sender.get(&from).and_then(|known| known.get(&id));
        if let Some(known) = known.filter(|known| known.request == *request) {
            return (known.answer.clone()).map_or(Arrival::Open, Arrival::Answered);
        }
        if self.arrivals.len() >= MAX_REQUESTS {
            self.forget_oldest();
        }
        self.arrivals.push_back((now, from, id));
        let remembered = Remembered {
            since: now,
            request: request.clone(),
            answer: None,
        };
        let of_sender = self.by_sender.entry(from).or_default();
        of_sender.insert(id, remembered);
        Arrival::New
    }

    /// Remembers the answer to a request, for its copies.
    pub fn answer(&mut self, to: NodeId, id: RequestId, answer: &M) {
        let of_sender = self.by_sender.get_mut(&to);
        if let Some(remembered) = of_sender.and_then(|known| known.get_mut(&id)) {
            remembered.answer = Some(answer.clone());
        }
    }

    fn forget_old(&mut self, now: Time) {
        while (self.arrivals.front()).is_some_and(|(since, ..)| now.since(*since) >= LIFETIME) {
            self.forget_oldest();
        }
    }

    fn forget_oldest(&mut self) {
        let Some((since, from, id)) = self.arrivals.pop_front() else {
            return;
        };
        if let Some(of_sender) = self.by_sender.get_mut(&from) {
            // Another one can have the same number since then.
            if of_sender.get(&id).is_some_and(|it| it.since == since) {
                of_sender.remove(&id);
            }
            if of_sender.is_empty() {
                self.by_sender.remove(&from);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AMF: NodeId = NodeId::new(1, 0);
    const OTHER: NodeId = NodeId::new(1, 1);
    const ID: RequestId = RequestId(7);

    fn at(seconds: u64) -> Time {
        Time::ZERO.after(Duration::from_secs(seconds))
    }

    #[test]
    fn a_copy_gets_the_same_answer() {
        let mut requests = AnsweredRequests::default();
        assert_eq!(requests.receive(AMF, ID, &"ask", at(0)), Arrival::New);
        assert_eq!(requests.receive(AMF, ID, &"ask", at(1)), Arrival::Open);
        requests.answer(AMF, ID, &"yes");
        let answered = Arrival::Answered("yes");
        assert_eq!(requests.receive(AMF, ID, &"ask", at(59)), answered);
        assert_eq!(requests.receive(AMF, ID, &"ask", at(59)), answered);
    }

    #[test]
    fn another_sender_number_or_content_is_not_a_copy() {
        let mut requests = AnsweredRequests::default();
        requests.receive(AMF, ID, &"ask", at(0));
        requests.answer(AMF, ID, &"yes");
        assert_eq!(requests.receive(OTHER, ID, &"ask", at(0)), Arrival::New);
        let next = RequestId(8);
        assert_eq!(requests.receive(AMF, next, &"ask", at(0)), Arrival::New);
        assert_eq!(requests.receive(AMF, ID, &"new", at(0)), Arrival::New);
        assert_eq!(requests.receive(AMF, ID, &"new", at(0)), Arrival::Open);
    }

    #[test]
    fn a_request_is_forgotten_after_a_minute() {
        let mut requests = AnsweredRequests::default();
        requests.receive(AMF, ID, &"ask", at(0));
        // The number again, whose time starts anew.
        requests.receive(AMF, ID, &"new", at(30));
        assert_eq!(requests.receive(AMF, ID, &"new", at(89)), Arrival::Open);
        assert_eq!(requests.receive(AMF, ID, &"new", at(90)), Arrival::New);
        requests.forget_old(at(150));
        assert_eq!(requests, AnsweredRequests::default());
    }

    #[test]
    fn the_oldest_is_forgotten_if_there_are_too_many() {
        let mut requests = AnsweredRequests::default();
        let numbers = || (0..).map(RequestId).take(MAX_REQUESTS);
        for id in numbers() {
            requests.receive(AMF, id, &"ask", at(0));
        }
        let first = RequestId(0);
        assert_eq!(requests.receive(AMF, first, &"ask", at(0)), Arrival::Open);
        requests.receive(OTHER, ID, &"ask", at(0));
        assert_eq!(requests.arrivals.len(), MAX_REQUESTS);
        assert_eq!(requests.receive(AMF, first, &"ask", at(0)), Arrival::New);
    }
}
