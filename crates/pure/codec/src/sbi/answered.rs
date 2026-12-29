use alloc::{collections::VecDeque, vec::Vec};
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
/// How many requests of a sender are remembered for longer than that. Our choice.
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
/// `A` is what is remembered of an answer. An operation that changes nothing, or that does no harm if it
/// is done again, does not need this.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnsweredRequests<A> {
    /// The senders are few, so a list is quick enough, and less code than a map.
    ///
    /// The requests are in the order of their numbers. That is nearly the order in which they
    /// arrived, because a sender counts up.
    by_sender: Vec<(NodeId, VecDeque<Remembered<A>>)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Remembered<A> {
    id: RequestId,
    arrived: Time,
    /// `None` until there is one.
    answer: Option<A>,
}

/// What a request is to the function that receives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arrival<A> {
    /// It has to be carried out.
    New,
    /// It is a copy of one that has no answer yet, which will do for both.
    Open,
    /// It is a copy of one with this answer, which may have been lost.
    Answered(A),
}

impl<A> Default for AnsweredRequests<A> {
    fn default() -> Self {
        Self {
            by_sender: Vec::new(),
        }
    }
}

impl<A: Clone> AnsweredRequests<A> {
    /// Looks whether a request is a copy, and remembers it if not.
    pub fn receive(&mut self, from: NodeId, id: RequestId, now: Time) -> Arrival<A> {
        let known = self
            .by_sender
            .iter()
            .position(|(sender, _)| *sender == from);
        let sender = known.unwrap_or_else(|| {
            self.by_sender.push((from, VecDeque::new()));
            self.by_sender.len() - 1
        });
        let Some((_, requests)) = self.by_sender.get_mut(sender) else {
            return Arrival::New;
        };
        while let Some(oldest) = requests.front() {
            let is_full = requests.len() >= MAX_REQUESTS;
            let lifetime = if is_full { REPEATED } else { LIFETIME };
            if now.since(oldest.arrived) < lifetime {
                break;
            }
            requests.pop_front();
        }
        match requests.binary_search_by_key(&id, |it| it.id) {
            Ok(known) => {
                let answer = requests.get(known).and_then(|it| it.answer.clone());
                answer.map_or(Arrival::Open, Arrival::Answered)
            }
            Err(place) => {
                let request = Remembered {
                    id,
                    arrived: now,
                    answer: None,
                };
                requests.insert(place, request);
                Arrival::New
            }
        }
    }

    /// The latest request of a sender that arrived, whatever arrived after it.
    #[must_use]
    pub fn newest(&self, from: NodeId) -> Option<RequestId> {
        let (_, requests) = self.by_sender.iter().find(|(sender, _)| *sender == from)?;
        requests.back().map(|it| it.id)
    }

    /// Remembers the answer to a request, for its copies.
    pub fn answer(&mut self, to: NodeId, id: RequestId, answer: A) {
        let sender = self.by_sender.iter_mut().find(|(sender, _)| *sender == to);
        if let Some((_, requests)) = sender
            && let Ok(known) = requests.binary_search_by_key(&id, |it| it.id)
            && let Some(request) = requests.get_mut(known)
        {
            request.answer = Some(answer);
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
        requests.answer(AMF, ID, "yes");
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
    }

    #[test]
    fn many_are_remembered_only_while_they_can_be_repeated() {
        let mut requests = AnsweredRequests::<()>::default();
        for id in (0..).map(RequestId).take(2 * MAX_REQUESTS) {
            assert_eq!(requests.receive(AMF, id, at(0)), Arrival::New);
        }
        let (first, last) = (RequestId(0), RequestId(2 * MAX_REQUESTS as u64 - 1));
        assert_eq!(requests.receive(AMF, first, at(9)), Arrival::Open);
        assert_eq!(requests.receive(AMF, last, at(10)), Arrival::Open);
        assert_eq!(requests.by_sender[0].1.len(), MAX_REQUESTS - 1);
        assert_eq!(requests.receive(AMF, last, at(59)), Arrival::Open);
        assert_eq!(requests.receive(AMF, first, at(59)), Arrival::New);
    }

    #[test]
    fn one_that_arrives_after_a_later_one_is_remembered_too() {
        let mut requests = AnsweredRequests::default();
        requests.receive(AMF, RequestId(8), at(0));
        assert_eq!(requests.receive(AMF, ID, at(5)), Arrival::New);
        assert_eq!(requests.newest(AMF), Some(RequestId(8)));
        assert_eq!(requests.newest(NodeId::new(77, 0)), None);
        requests.answer(AMF, ID, "late");
        requests.answer(AMF, RequestId(8), "early");
        let late = Arrival::Answered("late");
        assert_eq!(requests.receive(AMF, ID, at(64)), late);
        let early = Arrival::Answered("early");
        assert_eq!(requests.receive(AMF, RequestId(8), at(64)), early);
        assert_eq!(requests.receive(AMF, ID, at(65)), Arrival::New);
    }
}
