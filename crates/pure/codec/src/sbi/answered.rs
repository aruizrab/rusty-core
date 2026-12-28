use alloc::collections::{BTreeMap, VecDeque};
use core::time::Duration;

use rusty_core_node::{NodeId, Time};
use serde::{Deserialize, Serialize};

use super::RequestId;

/// How long a request is remembered, if there are not too many. Our choice: much longer than a
/// function repeats one.
const LIFETIME: Duration = Duration::from_mins(1);
/// So long it is remembered in any case, however many there are, because its sender may still repeat
/// it. An AMF does so for 8 seconds.
const REPEATED: Duration = Duration::from_secs(10);
/// How many requests are remembered for longer than that. Our choice.
const MAX_REQUESTS: usize = 16_384;

/// The latest requests to a function, with its answers, so that it carries out each one only
/// once.
///
/// A function repeats a request with the same number if no answer comes, and faults can copy or
/// delay one. TS 29.500 §5.2.8 lets the receiver recognize a copy by a key for this. Here that
/// is the sender with its number, which a sender does not use again after a restart either, see
/// [`RecoveryTime::first_number`](super::RecoveryTime::first_number).
///
/// Its size has no fixed limit, but grows only with what arrives in ten seconds.
///
/// `M` is the type of the answers. An operation that changes nothing, or that does no harm if it
/// is done again, does not need this.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnsweredRequests<M> {
    /// The answer to each one, or `None` until there is one.
    by_sender: BTreeMap<NodeId, BTreeMap<RequestId, Option<M>>>,
    /// When each one arrived, the oldest first.
    arrivals: VecDeque<(Time, NodeId, RequestId)>,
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

impl<M: Clone> AnsweredRequests<M> {
    /// Looks whether a request is a copy, and remembers it if not.
    pub fn receive(&mut self, from: NodeId, id: RequestId, now: Time) -> Arrival<M> {
        self.forget_old(now);
        let known = self.by_sender.get(&from).and_then(|known| known.get(&id));
        if let Some(answer) = known {
            return answer.clone().map_or(Arrival::Open, Arrival::Answered);
        }
        self.arrivals.push_back((now, from, id));
        self.by_sender.entry(from).or_default().insert(id, None);
        Arrival::New
    }

    /// Remembers the answer to a request, for its copies.
    pub fn answer(&mut self, to: NodeId, id: RequestId, answer: &M) {
        let of_sender = self.by_sender.get_mut(&to);
        if let Some(remembered) = of_sender.and_then(|known| known.get_mut(&id)) {
            *remembered = Some(answer.clone());
        }
    }

    fn forget_old(&mut self, now: Time) {
        while let Some((since, ..)) = self.arrivals.front() {
            let is_full = self.arrivals.len() >= MAX_REQUESTS;
            let lifetime = if is_full { REPEATED } else { LIFETIME };
            if now.since(*since) < lifetime {
                break;
            }
            self.forget_oldest();
        }
    }

    fn forget_oldest(&mut self) {
        let Some((_, from, id)) = self.arrivals.pop_front() else {
            return;
        };
        if let Some(of_sender) = self.by_sender.get_mut(&from) {
            of_sender.remove(&id);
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
        assert_eq!(requests.receive(AMF, ID, at(0)), Arrival::New);
        assert_eq!(requests.receive(AMF, ID, at(1)), Arrival::Open);
        requests.answer(AMF, ID, &"yes");
        let answered = Arrival::Answered("yes");
        assert_eq!(requests.receive(AMF, ID, at(59)), answered);
        assert_eq!(requests.receive(AMF, ID, at(59)), answered);
    }

    #[test]
    fn another_sender_or_number_is_not_a_copy() {
        let mut requests = AnsweredRequests::<()>::default();
        requests.receive(AMF, ID, at(0));
        assert_eq!(requests.receive(OTHER, ID, at(0)), Arrival::New);
        assert_eq!(requests.receive(AMF, RequestId(8), at(0)), Arrival::New);
    }

    #[test]
    fn a_request_is_forgotten_after_a_minute() {
        let mut requests = AnsweredRequests::<()>::default();
        requests.receive(AMF, ID, at(0));
        // A copy does not make it younger.
        assert_eq!(requests.receive(AMF, ID, at(59)), Arrival::Open);
        assert_eq!(requests.receive(AMF, ID, at(60)), Arrival::New);
        requests.forget_old(at(120));
        assert_eq!(requests, AnsweredRequests::default());
    }

    #[test]
    fn many_are_remembered_only_while_they_can_be_repeated() {
        let mut requests = AnsweredRequests::<()>::default();
        for id in (0..).map(RequestId).take(2 * MAX_REQUESTS) {
            assert_eq!(requests.receive(AMF, id, at(0)), Arrival::New);
        }
        let (first, last) = (RequestId(0), RequestId(2 * MAX_REQUESTS as u64 - 1));
        assert_eq!(requests.receive(AMF, first, at(9)), Arrival::Open);
        requests.receive(OTHER, ID, at(10));
        assert_eq!(requests.arrivals.len(), MAX_REQUESTS);
        assert_eq!(requests.receive(AMF, last, at(59)), Arrival::Open);
        assert_eq!(requests.receive(AMF, first, at(59)), Arrival::New);
    }
}
