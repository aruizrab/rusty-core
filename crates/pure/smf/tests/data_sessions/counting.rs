use rusty_core_codec::{
    nas::Timer,
    sbi::{
        OverloadControl, VALIDITY,
        nnsacf::{self, Change, Error, Refusal, UpdateSessions},
    },
};
use rusty_core_smf::NsacfChoice;

use super::*;

const NSACF: NodeId = NodeId::new(11, 0);

/// Slice 1 can be full, slice 2 cannot.
fn with_nsacf() -> Core {
    Core::with(smf::Config {
        nsacf: Some(NsacfChoice {
            nsacf: NSACF,
            slices: ["1".parse().unwrap()].into(),
        }),
        ..config()
    })
}

fn update(message: Message) -> Request<UpdateSessions> {
    let Message::Nnsacf(nnsacf::Message::UpdateSessions(request)) = message else {
        panic!("{message:?}");
    };
    let UpdateSessions {
        supi: phone,
        session,
        slice,
        ..
    } = request.operation;
    let expected = (supi(1), number(), "1".parse().unwrap());
    assert_eq!((phone, session, slice), expected);
    request
}

impl Core {
    /// Takes the only thing that the SMF sent, which says this to the NSACF.
    fn told(&mut self, change: Change) -> Request<UpdateSessions> {
        let (to, sent) = self.sent_one();
        assert_eq!(to, NSACF);
        let request = update(sent);
        assert_eq!(request.operation.change, change);
        request
    }

    fn answer_nsacf(
        &mut self,
        request: &Request<UpdateSessions>,
        result: Result<Option<Refusal>, Error>,
    ) {
        let answer = nnsacf::Message::UpdateSessionsResponse(request.respond(result));
        self.network.arrive_at_smf(NSACF, answer);
    }

    /// Whether the last thing that the SMF sent says that the session is gone, and nothing else does.
    fn assert_leaves(&mut self) {
        let sent = self.sent();
        let to_nsacf = sent.into_iter().filter(|(to, _)| *to == NSACF);
        let changes = to_nsacf.map(|(_, message)| update(message).operation.change);
        assert_eq!(changes.collect::<Vec<_>>(), [Change::Leave]);
    }
}

#[test]
fn a_session_counts_from_its_beginning_to_its_end() {
    let mut core = with_nsacf();
    core.create(1);
    let request = core.told(Change::Enter);
    core.answer_nsacf(&request, Ok(None));
    core.answer_question(Ok(subscription()));
    let sent = core.sent();
    assert!(sent.iter().all(|(to, _)| *to == AMF), "{sent:?}");
    let Message::Nsmf(nsmf::Message::CreateSmContextResponse(created)) = &sent[0].1 else {
        panic!("{sent:?}");
    };
    let context = created.result.as_ref().unwrap().context;
    let operation = ReleaseSmContext { context };
    let id = core.next();
    let release = nsmf::Message::ReleaseSmContext(Request { id, operation });
    core.network.arrive_at_smf(AMF, release);
    core.assert_leaves();

    // Otherwise the place would stay taken if that was lost.
    core.network.run(Duration::from_secs(2));
    let sent = core.sent().into_iter().filter(|(to, _)| *to == NSACF);
    let [again] = <[_; 1]>::try_from(sent.collect::<Vec<_>>()).unwrap();
    let again = update(again.1);
    assert_eq!(again.operation.change, Change::Leave);
    core.answer_nsacf(&again, Ok(None));
    core.network.run(Duration::from_secs(600));
    assert!(core.sent().iter().all(|(to, _)| *to != NSACF));
}

/// The phone learns how long it has to wait (TS 24.501 §6.4.1.4.2).
#[test]
fn a_session_is_refused_if_the_slice_is_full() {
    let mut core = with_nsacf();
    core.create(1);
    let request = core.told(Change::Enter);
    core.answer_nsacf(&request, Ok(Some(Refusal::TooManySessions)));
    let refusal = core.created().unwrap_err();
    assert_eq!(refusal.error, nsmf::Error::InsufficientSliceResources);
    let (transaction, body) = read(refusal.nas.as_ref());
    let Body::EstablishmentReject(reject) = body else {
        panic!("{body:?}");
    };
    let cause = SmCause::InsufficientSliceResources;
    assert_eq!((transaction, reject.cause), (OPENING, cause));
    assert!(matches!(reject.back_off, Some(Timer::Seconds(32..=62))));
    let refused = Event::DataSessionRefused {
        supi: supi(1),
        session: number(),
        cause,
    };
    // It never counted.
    assert_eq!(core.sent(), []);
    assert_eq!(core.reported(), [refused]);
    assert_eq!(core.network.smf.data_sessions().count(), 0);
}

#[test]
fn the_nsacf_is_only_asked_about_slices_with_a_limit() {
    let mut core = with_nsacf();
    core.create_from(AMF, 1, "2", "company", wants(SessionType::Ipv4));
    core.answer_question(Ok(subscription()));
    let sent = core.sent();
    assert!(sent.iter().all(|(to, _)| *to == AMF), "{sent:?}");

    // It may know less than the SMF.
    let mut core = with_nsacf();
    core.create(1);
    let request = core.told(Change::Enter);
    core.answer_nsacf(&request, Ok(Some(Refusal::UnknownSlice)));
    core.answer_question(Err(nudm::Error::UserNotFound));
    core.created().unwrap_err();
}

#[test]
fn a_session_begins_without_an_answer_of_the_nsacf() {
    let mut core = with_nsacf();
    core.create(1);
    let request = core.told(Change::Enter);
    core.network.run(3 * SECONDS);
    let missed = Event::DataSessionNotCounted {
        supi: supi(1),
        session: number(),
    };
    assert!(core.network.smf_events.contains(&missed));
    // It comes too late.
    core.answer_nsacf(&request, Ok(Some(Refusal::TooManySessions)));
    core.answer_question(Err(nudm::Error::UserNotFound));
    // It may count all the same.
    let sent = core.sent();
    let [(NSACF, message), (AMF, _)] = &sent[..] else {
        panic!("{sent:?}");
    };
    assert_eq!(update(message.clone()).operation.change, Change::Leave);
}

#[test]
fn a_session_that_ends_before_the_answer_does_not_count() {
    let mut core = with_nsacf();
    core.create(1);
    let first = core.told(Change::Enter);
    // The phone starts anew.
    core.create(1);
    let sent = core.sent();
    let changes = sent.iter().filter(|(to, _)| *to == NSACF);
    let changes = changes.map(|(_, message)| update(message.clone()).operation.change);
    let changes: Vec<_> = changes.collect();
    assert_eq!(changes, [Change::Leave, Change::Enter]);
    core.answer_nsacf(&first, Ok(None));
    assert_eq!(core.sent(), []);
}

/// Chance decides how long phones wait for a slice. That stays the same if the SMF could hold back for others, but has
/// no reason to.
#[test]
fn what_chance_decides_stays_the_same_while_nobody_has_too_much_to_do() {
    let waits = [None, Some(Duration::from_mins(10))].map(|back_off| {
        let mut core = Core::with(smf::Config {
            back_off,
            nsacf: Some(NsacfChoice {
                nsacf: NSACF,
                slices: ["1".parse().unwrap()].into(),
            }),
            ..config()
        });
        [(); 8].map(|()| {
            core.create_from(AMF, 1, "2", "company", wants(SessionType::Ipv4));
            core.answer_question(Ok(subscription()));
            assert_ne!(core.sent(), []);
            core.create(1);
            let sent = core.sent().into_iter().find(|(to, _)| *to == NSACF);
            let request = update(sent.unwrap().1);
            core.answer_nsacf(&request, Ok(Some(Refusal::TooManySessions)));
            let refusal = core.created().unwrap_err();
            let (_, Body::EstablishmentReject(reject)) = read(refusal.nas.as_ref()) else {
                panic!("{refusal:?}");
            };
            reject.back_off.unwrap()
        })
    });
    assert_eq!(waits[0], waits[1]);
}

/// TS 29.500 §6.4.3.5.2. It is only asked about some slices, so sessions in others go on.
#[test]
fn an_nsacf_with_too_much_to_do_gets_fewer_questions() {
    for (limited, is_held_back) in [("1", true), ("2", false)] {
        let mut core = Core::with(smf::Config {
            back_off: Some(Duration::from_mins(10)),
            nsacf: Some(NsacfChoice {
                nsacf: NSACF,
                slices: [limited.parse().unwrap()].into(),
            }),
            ..config()
        });
        let answer = nnsacf::Message::UpdateSessionsResponse(Response::to(RequestId(0), Ok(None)));
        let overload = OverloadControl {
            timestamp: core.network.now,
            reduction: 100,
            validity: VALIDITY,
        };
        core.network
            .arrive_at_smf(NSACF, answer.telling(Some(overload)));
        core.sent();
        core.create(1);
        if is_held_back {
            core.assert_told_to_wait();
        } else {
            assert_eq!(core.sent_one().0, UDM);
        }
    }
}
