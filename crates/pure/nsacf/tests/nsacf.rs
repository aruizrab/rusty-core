//! Scripted AMFs and SMFs ask the NSACF.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_codec::sbi::{
    RecoveryTime, Request, RequestId, Response,
    nnsacf::{self, Change, Error, Refusal, UpdatePhones, UpdateSessions},
};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_nsacf::{Config, Event, Limits, Member, Message, Nsacf, Timer};
use rusty_core_sim::Sim;
use rusty_core_types::{PduSessionId, Snssai, Supi};

const NSACF: NodeId = NodeId::new(11, 0);
const AMF: NodeId = NodeId::new(1, 0);
const OTHER_AMF: NodeId = NodeId::new(1, 1);
const SMF: NodeId = NodeId::new(5, 0);

#[derive(Default)]
struct Log {
    sent: Vec<nnsacf::Message>,
    reported: Vec<Event>,
}

impl Observer<Nsacf> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Sent { to, message } if to != NSACF => {
                let Message::Nnsacf(message) = message.with_keys().clone();
                self.sent.push(message);
            }
            EventKind::Reported(report) => self.reported.push(report.clone()),
            _ => {}
        }
    }
}

struct Network {
    sim: Sim<Nsacf>,
    next: u64,
}

impl Network {
    /// Slice 1 may have two phones and one session, slice 2 one phone, and slice 3 has no limit.
    fn new() -> Self {
        let limits = |phones, sessions| Limits { phones, sessions };
        let slices = [
            (slice(1), limits(Some(2), Some(1))),
            (slice(2), limits(Some(1), None)),
        ];
        let mut sim = Sim::new(1);
        let config = Config {
            slices: slices.to_vec(),
        };
        sim.insert(NSACF, Nsacf::new(config), Time::ZERO).unwrap();
        Self { sim, next: 0 }
    }

    fn send(&mut self, from: NodeId, message: nnsacf::Message) -> Log {
        let mut log = Log::default();
        self.sim
            .send(from, NSACF, Message::Nnsacf(message), &mut log);
        self.sim.run_until(Time::ZERO, &mut log);
        log
    }

    fn request(
        &mut self,
        number: u8,
        slices: &[(u8, Change)],
        started: u64,
    ) -> Request<UpdatePhones> {
        self.next += 1;
        let slices = slices.iter().map(|(sst, change)| (slice(*sst), *change));
        Request {
            id: RequestId(self.next),
            operation: UpdatePhones {
                supi: supi(number),
                slices: slices.collect(),
                recovery_time: RecoveryTime(Duration::from_secs(started)),
            },
        }
    }

    fn phone_of(
        &mut self,
        amf: NodeId,
        number: u8,
        slices: &[(u8, Change)],
        started: u64,
    ) -> Result<Vec<(Snssai, Refusal)>, Error> {
        let request = self.request(number, slices, started);
        let log = self.send(amf, nnsacf::Message::UpdatePhones(request));
        let [nnsacf::Message::UpdatePhonesResponse(response)] = &log.sent[..] else {
            panic!("{:?}", log.sent);
        };
        assert_eq!(response.id, RequestId(self.next));
        response.result.clone()
    }

    fn phone(&mut self, number: u8, slices: &[(u8, Change)]) -> Vec<(Snssai, Refusal)> {
        self.phone_of(AMF, number, slices, 0).unwrap()
    }

    fn session(&mut self, number: u8, session: u8, sst: u8, change: Change) -> Option<Refusal> {
        self.next += 1;
        let request = Request {
            id: RequestId(self.next),
            operation: UpdateSessions {
                supi: supi(number),
                session: PduSessionId::new(session).unwrap(),
                slice: slice(sst),
                change,
                recovery_time: RecoveryTime(Duration::ZERO),
            },
        };
        let log = self.send(SMF, nnsacf::Message::UpdateSessions(request));
        let [nnsacf::Message::UpdateSessionsResponse(response)] = &log.sent[..] else {
            panic!("{:?}", log.sent);
        };
        response.result.unwrap()
    }

    fn count(&self, sst: u8) -> (usize, usize) {
        self.sim.node(NSACF).unwrap().count(slice(sst))
    }
}

fn slice(sst: u8) -> Snssai {
    Snssai::new(sst, None)
}

fn supi(number: u8) -> Supi {
    format!("imsi-9997000000000{number:02}").parse().unwrap()
}

#[test]
fn a_full_slice_takes_nobody_until_somebody_leaves() {
    let mut network = Network::new();
    assert_eq!(network.phone(1, &[(1, Change::Enter)]), []);
    assert_eq!(network.phone(2, &[(1, Change::Enter)]), []);
    let full = [(slice(1), Refusal::TooManyPhones)];
    assert_eq!(network.phone(3, &[(1, Change::Enter)]), full);
    // It gets the other one all the same.
    let both = [(1, Change::Enter), (2, Change::Enter)];
    assert_eq!(network.phone(3, &both), full);
    assert_eq!((network.count(1), network.count(2)), ((2, 0), (1, 0)));
    // Who is there already needs no more room.
    assert_eq!(network.phone(1, &[(1, Change::Enter)]), []);
    assert_eq!(network.phone(1, &[(1, Change::Leave)]), []);
    assert_eq!(network.phone(1, &[(1, Change::Leave)]), []);
    assert_eq!(network.count(1), (1, 0));
    assert_eq!(network.phone(3, &[(1, Change::Enter)]), []);
    assert_eq!(network.count(1), (2, 0));
}

#[test]
fn sessions_count_for_themselves() {
    let mut network = Network::new();
    assert_eq!(network.session(1, 1, 1, Change::Enter), None);
    let full = Some(Refusal::TooManySessions);
    assert_eq!(network.session(1, 2, 1, Change::Enter), full);
    assert_eq!(network.session(2, 1, 1, Change::Enter), full);
    assert_eq!(network.count(1), (0, 1));
    // Without a limit, they are counted all the same.
    assert_eq!(network.session(2, 1, 2, Change::Enter), None);
    assert_eq!(network.count(2), (0, 1));
    assert_eq!(network.session(1, 1, 1, Change::Leave), None);
    assert_eq!(network.session(2, 1, 1, Change::Enter), None);
}

#[test]
fn a_slice_without_limits_is_unknown() {
    let mut network = Network::new();
    let unknown = [(slice(3), Refusal::UnknownSlice)];
    assert_eq!(network.phone(1, &[(3, Change::Enter)]), unknown);
    let answer = network.session(1, 1, 3, Change::Enter);
    assert_eq!(answer, Some(Refusal::UnknownSlice));
}

#[test]
fn a_late_copy_does_not_undo_what_came_after_it() {
    let mut network = Network::new();
    let enter = nnsacf::Message::UpdatePhones(network.request(1, &[(1, Change::Enter)], 0));
    let first = network.send(AMF, enter.clone());
    assert_eq!(network.phone(1, &[(1, Change::Leave)]), []);
    let copy = network.send(AMF, enter);
    assert_eq!(copy.sent, first.sent);
    assert_eq!(copy.reported, []);
    assert_eq!(network.count(1), (0, 0));
}

/// Messages can be so late that others overtake them.
#[test]
fn the_later_request_counts_whichever_arrives_first() {
    let mut network = Network::new();
    let enter = nnsacf::Message::UpdatePhones(network.request(1, &[(1, Change::Enter)], 0));
    let leave = nnsacf::Message::UpdatePhones(network.request(1, &[(1, Change::Leave)], 0));
    assert_eq!(network.send(AMF, leave).reported, []);
    assert_eq!(network.send(AMF, enter).reported, []);
    assert_eq!(network.count(1), (0, 0));

    let leave = nnsacf::Message::UpdatePhones(network.request(1, &[(1, Change::Leave)], 0));
    assert_eq!(network.phone(1, &[(1, Change::Enter)]), []);
    assert_eq!(network.send(AMF, leave).reported, []);
    assert_eq!(network.count(1), (1, 0));
    assert_eq!(network.phone(1, &[(1, Change::Leave)]), []);
    assert_eq!(network.count(1), (0, 0));
}

#[test]
fn what_a_restarted_amf_had_counts_no_more() {
    let mut network = Network::new();
    let enter = [(1, Change::Enter)];
    assert_eq!(network.phone(1, &enter), []);
    assert_eq!(network.phone_of(OTHER_AMF, 2, &enter, 0), Ok(vec![]));
    assert_eq!(network.phone_of(AMF, 3, &enter, 5), Ok(vec![]));
    assert_eq!(network.count(1), (2, 0));
    // The one before the restart is over.
    let late = network.phone_of(AMF, 1, &enter, 0);
    assert_eq!(late, Err(Error::SystemFailure));
}

#[test]
fn a_phone_that_went_to_another_amf_stays_when_the_first_lets_go() {
    let mut network = Network::new();
    assert_eq!(network.phone(1, &[(1, Change::Enter)]), []);
    let enter = network.phone_of(OTHER_AMF, 1, &[(1, Change::Enter)], 0);
    assert_eq!(enter, Ok(vec![]));
    assert_eq!(network.phone(1, &[(1, Change::Leave)]), []);
    assert_eq!(network.count(1), (1, 0));
}

#[test]
fn says_who_came_and_who_went() {
    let mut network = Network::new();
    let mut report = |number, change| {
        let request = network.request(number, &[(2, change)], 0);
        let log = network.send(AMF, nnsacf::Message::UpdatePhones(request));
        log.reported
    };
    let slice = slice(2);
    let member = |number| Member {
        supi: supi(number),
        session: None,
    };
    let (one, other) = (member(1), member(2));
    let admitted = Event::Admitted {
        slice,
        member: one,
        count: 1,
    };
    assert_eq!(report(1, Change::Enter), [admitted]);
    assert_eq!(report(1, Change::Enter), []);
    let full = Event::Full {
        slice,
        member: other,
        count: 1,
    };
    assert_eq!(report(2, Change::Enter), [full]);
    let left = Event::Left {
        slice,
        member: one,
        count: 0,
    };
    assert_eq!(report(1, Change::Leave), [left]);
}

#[test]
fn an_answer_is_dropped() {
    let response = Response {
        overload: None,
        id: RequestId(1),
        result: Ok(vec![]),
    };
    let answer = nnsacf::Message::UpdatePhonesResponse(response);
    let log = Network::new().send(AMF, answer);
    assert_eq!(log.sent, []);
    assert_eq!(log.reported, [Event::Ignored]);
}
