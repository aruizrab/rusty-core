//! The test plays the CHF.

use rusty_core_codec::sbi::{
    nchf::{self, ChargingRef, Create, Created, Granted, Notify, Release, Update, UsedUnits},
    npcf::{SmPolicy, SmPolicyRef},
};
use rusty_core_smf::ChargingFailure;

use super::{
    policy::{PCF, rule},
    *,
};

const CHF: NodeId = NodeId::new(11, 0);

fn charging() -> ChargingRef {
    ChargingRef {
        supi: supi(1),
        number: 3,
    }
}

const fn portion(octets: u64, threshold: u64) -> Granted {
    Granted::Portion { octets, threshold }
}

const fn units(uplink: u64, downlink: u64) -> UsedUnits {
    UsedUnits { uplink, downlink }
}

fn not_charged(reason: ChargingFailure) -> Event {
    Event::NotCharged {
        supi: supi(1),
        session: number(),
        reason,
    }
}

/// What the SMF told the CHF.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Told {
    Update(Request<Update>),
    Release(Release),
}

impl Core {
    /// The PCF says that the phone pays, and the SMF asks the CHF.
    fn begun() -> (Self, Request<Create>) {
        let mut core = Self::with(smf::Config {
            pcf: Some(PCF),
            chf: Some(CHF),
            ..config()
        });
        let request = core.begin(1);
        (core, request)
    }

    fn begin(&mut self, phone: u32) -> Request<Create> {
        self.wait_for_policy(phone);
        let (to, sent) = self.sent_one();
        let Message::Nchf(nchf::Message::Create(request)) = sent else {
            panic!("{sent:?}");
        };
        assert_eq!(to, CHF);
        let Create {
            supi,
            session,
            slice,
            dnn,
            ..
        } = &request.operation;
        assert_eq!((*supi, *session), (super::supi(phone), number()));
        assert_eq!((slice.to_string(), dnn.as_str()), ("1".into(), "internet"));
        request
    }

    fn wait_for_policy(&mut self, phone: u32) {
        self.create(phone);
        self.answer_question(Ok(subscription()));
        let (_, sent) = self.sent_one();
        let Message::Npcf(npcf::Message::CreateSmPolicy(request)) = sent else {
            panic!("{sent:?}");
        };
        let policy = SmPolicy {
            reference: SmPolicyRef {
                supi: supi(phone),
                session: number(),
                number: 5,
            },
            decision: rule(100, 9),
            is_stopped: false,
            monitoring: None,
            is_online: true,
        };
        let answer = npcf::Message::CreateSmPolicyResponse(request.respond(Ok(policy)));
        self.network.arrive_at_smf(PCF, answer);
    }

    fn grant(&mut self, request: &Request<Create>, granted: Granted) {
        let created = Created {
            reference: charging(),
            granted,
        };
        let answer = nchf::Message::CreateResponse(request.respond(Ok(created)));
        self.network.arrive_at_smf(CHF, answer);
    }

    /// The phone has a session, and may use this first.
    fn paying(granted: Granted) -> (Self, SmContextRef) {
        let (mut core, request) = Self::begun();
        core.grant(&request, granted);
        let context = core.finish_opening();
        core.told();
        (core, context)
    }

    /// What the CHF heard. The UDM and the AMF may have heard something too.
    fn told(&mut self) -> Vec<Told> {
        let sent = self.sent().into_iter();
        let told = sent.filter_map(|(to, sent)| {
            let Message::Nchf(sent) = sent else {
                return None;
            };
            assert_eq!(to, CHF);
            match sent {
                nchf::Message::Update(request) => Some(Told::Update(request)),
                nchf::Message::Release(request) => Some(Told::Release(request.operation)),
                nchf::Message::NotifyResponse(response) => {
                    assert_eq!(response.result, Ok(()));
                    None
                }
                other => panic!("{other:?}"),
            }
        });
        told.collect()
    }

    /// The SMF reports this and nothing else.
    #[track_caller]
    fn asks_with(&mut self, used: UsedUnits) -> Request<Update> {
        let told = self.told();
        let [Told::Update(request)] = &told[..] else {
            panic!("{told:?}");
        };
        let charging = charging();
        assert_eq!(request.operation, Update { charging, used });
        request.clone()
    }

    fn answer_with(&mut self, request: &Request<Update>, result: Result<Granted, nchf::Error>) {
        let answer = nchf::Message::UpdateResponse(request.respond(result));
        self.network.arrive_at_smf(CHF, answer);
        self.network.run(Duration::ZERO);
    }

    fn has_more(&mut self, context: SmContextRef) {
        let id = self.next();
        let operation = Notify {
            charging: charging(),
            context,
        };
        let notify = nchf::Message::Notify(Request { id, operation });
        self.network.arrive_at_smf(CHF, notify);
    }

    /// Whether a packet of so many octets passes.
    fn passes(&mut self, length: usize) -> bool {
        self.network.settle();
        self.uplink(length);
        let (_, events) = self.network.settle();
        let is_stopped = |event: &upf::Event| matches!(event, upf::Event::AboveQuota { .. });
        !events.iter().any(is_stopped)
    }

    #[track_caller]
    fn ends_with(&mut self, used: UsedUnits) {
        let charging = charging();
        assert_eq!(self.told(), [Told::Release(Release { charging, used })]);
    }
}

/// The SMF asks shortly before the end of a portion, and the session never has to wait.
#[test]
fn a_session_gets_one_portion_after_another() {
    let (mut core, _) = Core::paying(portion(1000, 200));
    assert!(core.passes(700));
    assert_eq!(core.told(), []);
    core.downlink(100, None);
    let request = core.asks_with(units(700, 100));
    // What it uses before the answer is part of the next portion.
    assert!(core.passes(100));
    core.answer_with(&request, Ok(portion(1000, 200)));
    assert!(core.passes(650));
    assert_eq!(core.told(), []);
    assert!(core.passes(50));
    let request = core.asks_with(units(800, 0));
    // The same portion again counts from the start.
    core.answer_with(&request, Ok(portion(1000, 200)));
    assert!(core.passes(799));
    assert_eq!(core.told(), []);
    assert!(core.passes(28));
    core.asks_with(units(827, 0));
}

/// Nothing passes after the end of a portion until there is another one.
#[test]
fn nobody_uses_more_than_was_granted() {
    let (mut core, _) = Core::paying(portion(1000, 200));
    assert!(core.passes(800));
    let first = core.asks_with(units(800, 0));
    assert!(core.passes(200));
    assert!(!core.passes(50));
    // The rest waits, and is a part of what the CHF grants now.
    assert_eq!(core.told(), []);
    core.answer_with(&first, Ok(portion(500, 100)));
    let second = core.asks_with(units(200, 0));
    assert!(core.passes(200));
    let _ = core.told();
    assert!(core.passes(100));
    assert!(!core.passes(50));
    core.answer_with(&second, Ok(Granted::Last { octets: 100 }));
    assert!(!core.passes(50));
}

/// The session stays when nothing is left, and goes on when the CHF says that there is more.
#[test]
fn it_goes_on_when_there_is_more() {
    let (mut core, context) = Core::paying(Granted::Last { octets: 100 });
    assert!(core.passes(100));
    let request = core.asks_with(units(100, 0));
    core.answer_with(&request, Ok(Granted::Last { octets: 0 }));
    assert!(!core.passes(50));
    core.network.run(SECONDS * 100);
    assert_eq!((core.told(), core.reported()), (vec![], vec![]));

    core.has_more(context);
    let request = core.asks_with(units(0, 0));
    core.answer_with(&request, Ok(portion(1000, 200)));
    assert!(core.passes(50));
    assert_eq!(core.told(), []);
    core.release(context);
    core.ends_with(units(50, 0));
}

/// It reports what was used before that, so that it is clear what is from before.
#[test]
fn the_smf_says_what_was_used_when_it_asks_again() {
    let (mut core, context) = Core::paying(portion(1000, 200));
    assert!(core.passes(300));
    core.has_more(context);
    let request = core.asks_with(units(300, 0));
    // Another notice before the answer leads to another question after it.
    core.has_more(context);
    assert_eq!(core.told(), []);
    core.answer_with(&request, Ok(portion(500, 100)));
    let request = core.asks_with(units(0, 0));
    core.answer_with(&request, Ok(portion(500, 100)));
    assert_eq!(core.told(), []);
    assert!(core.passes(399));
    assert_eq!(core.told(), []);
}

/// The CHF can want to hear what was used, but let all pass.
#[test]
fn without_a_limit_the_chf_still_hears_what_was_used() {
    let (mut core, _) = Core::paying(portion(1000, 200));
    assert!(core.passes(800));
    let request = core.asks_with(units(800, 0));
    core.answer_with(&request, Ok(Granted::Suspended { report_every: 1000 }));
    for used in [1000, 1200] {
        assert!(core.passes(used));
        let request = core.asks_with(units(used as u64, 0));
        assert!(core.passes(1400));
        core.answer_with(&request, Ok(Granted::Suspended { report_every: 1000 }));
        let request = core.asks_with(units(1400, 0));
        core.answer_with(&request, Ok(Granted::Suspended { report_every: 1000 }));
    }
    // And back.
    assert!(core.passes(1000));
    let request = core.asks_with(units(1000, 0));
    core.answer_with(&request, Ok(Granted::Last { octets: 100 }));
    assert!(core.passes(100));
    assert!(!core.passes(50));
    core.asks_with(units(100, 0));
}

/// A phone without money gets a session, in which nothing passes.
#[test]
fn a_session_can_begin_with_nothing() {
    let (mut core, context) = Core::paying(Granted::Last { octets: 0 });
    assert!(!core.passes(50));
    core.has_more(context);
    let request = core.asks_with(units(0, 0));
    core.answer_with(&request, Ok(portion(1000, 200)));
    assert!(core.passes(50));
}

/// The CHF has more before the SMF has its first answer, or before the UPF has the session.
#[test]
fn a_notice_can_come_early() {
    for is_first in [true, false] {
        let (mut core, create) = Core::begun();
        let context = create.operation.notify;
        if is_first {
            core.has_more(context);
        }
        core.grant(&create, Granted::Last { octets: 0 });
        if !is_first {
            core.has_more(context);
        }
        let request = core.opens_and_asks().unwrap();
        core.answer_with(&request, Ok(portion(1000, 200)));
        core.gnb_says(context, gnb_is_ready()).0.unwrap();
        assert!(core.passes(50));
        assert_eq!(core.told(), []);
        core.release(context);
        core.ends_with(units(50, 0));
    }
}

/// What was used until the end comes with it, once the CHF has answered what came before.
#[test]
fn the_end_says_what_was_used_at_last() {
    let (mut core, context) = Core::paying(portion(1000, 200));
    assert!(core.passes(800));
    let request = core.asks_with(units(800, 0));
    core.downlink(100, None);
    core.release(context);
    assert_eq!(core.told(), []);
    core.answer_with(&request, Ok(portion(1000, 200)));
    core.ends_with(units(0, 100));
    core.assert_nothing_is_left_of_charging();
}

impl Core {
    /// The SMF has something for the phone and the gNB, and may ask the CHF again although nothing was
    /// used.
    fn opens_and_asks(&mut self) -> Option<Request<Update>> {
        let mut asked = None;
        let mut offers = 0;
        for (_, sent) in self.sent() {
            match sent {
                Message::Nchf(nchf::Message::Update(request)) => {
                    assert_eq!(request.operation.used, units(0, 0));
                    assert_eq!(asked.replace(request), None);
                }
                Message::Namf(namf::Message::N1N2MessageTransfer(transfer)) => {
                    offers += 1;
                    self.answer_transfer(&transfer, Ok(Transferred::Initiated));
                }
                Message::Nchf(nchf::Message::NotifyResponse(_)) | Message::Nsmf(_) => {}
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(offers, 1);
        asked
    }

    fn assert_nothing_is_left_of_charging(&mut self) {
        self.network.run(SECONDS * 600);
        assert_eq!(self.told(), []);
        assert_eq!(self.kept(), 0);
        assert_eq!(self.network.sessions_of_upf(), []);
    }

    /// The SMF refuses the session of the first phone.
    #[track_caller]
    fn refuses(&mut self, error: nsmf::Error, cause: SmCause, reason: ChargingFailure) {
        let answers = self.sent().into_iter().filter_map(|(_, sent)| match sent {
            Message::Nsmf(nsmf::Message::CreateSmContextResponse(response)) => {
                Some(response.result.unwrap_err())
            }
            _ => None,
        });
        let answers: Vec<_> = answers.collect();
        let [refusal] = &answers[..] else {
            panic!("{answers:?}");
        };
        assert_eq!(refusal.error, error);
        assert_eq!(read(refusal.nas.as_ref()), reject(cause));
        let refused = Event::DataSessionRefused {
            supi: supi(1),
            session: number(),
            cause,
        };
        assert_eq!(self.reported(), [not_charged(reason), refused]);
    }
}

/// TS 32.255 §5.2.2.2.2: without an answer there is no session. If the CHF answers late, it hears that
/// nobody uses it.
#[test]
fn a_silent_chf_means_no_session() {
    let (mut core, request) = Core::begun();
    core.network.run(Duration::from_millis(4999));
    assert_eq!(core.reported(), []);
    core.network.run(Duration::from_millis(1));
    core.refuses(
        nsmf::Error::PeerNotResponding,
        SmCause::NetworkFailure,
        ChargingFailure::Silence,
    );
    core.grant(&request, portion(1000, 200));
    core.ends_with(units(0, 0));
    core.assert_nothing_is_left_of_charging();
}

#[test]
fn the_chf_can_refuse() {
    let errors = [
        (
            nchf::Error::UserUnknown,
            nsmf::Error::SubscriptionDenied,
            SmCause::UserAuthenticationOrAuthorizationFailed,
        ),
        (
            nchf::Error::ChargingFailed,
            nsmf::Error::SystemFailure,
            SmCause::NetworkFailure,
        ),
    ];
    for (error, answer, cause) in errors {
        let (mut core, request) = Core::begun();
        let response = nchf::Message::CreateResponse(request.respond(Err(error)));
        core.network.arrive_at_smf(CHF, response);
        core.refuses(answer, cause, ChargingFailure::Refused(error));
        core.assert_nothing_is_left_of_charging();
    }
}

/// Nobody could charge for the phone.
#[test]
fn without_a_chf_a_phone_that_pays_gets_no_session() {
    let mut core = Core::with(smf::Config {
        pcf: Some(PCF),
        ..config()
    });
    core.wait_for_policy(1);
    let sent = core.sent();
    let refusals = sent.iter().filter(|(_, sent)| {
        matches!(sent, Message::Nsmf(nsmf::Message::CreateSmContextResponse(response)) if response.result.is_err())
    });
    assert_eq!(refusals.count(), 1, "{sent:?}");
}

/// A session that works ends if the CHF is silent for five seconds. The CHF still hears of everything once
/// it is back.
#[test]
fn a_silent_chf_ends_a_session() {
    let (mut core, _) = Core::paying(portion(1000, 200));
    assert!(core.passes(800));
    let request = core.asks_with(units(800, 0));
    assert!(core.passes(100));
    core.network.run(Duration::from_millis(4999));
    assert_eq!(core.told(), [Told::Update(request.clone())]);
    assert_eq!(core.reported(), []);
    core.network.run(Duration::from_millis(1));
    let sent = core.sent();
    let released = sent.into_iter().find_map(|(_, sent)| match sent {
        Message::Namf(namf::Message::N1N2MessageTransfer(transfer)) => transfer.operation.nas,
        _ => None,
    });
    let (_, body) = read(released.as_ref());
    let Body::ReleaseCommand(command) = body else {
        panic!("{body:?}");
    };
    assert_eq!(command.cause, SmCause::NetworkFailure);
    assert_eq!(core.reported(), [not_charged(ChargingFailure::Silence)]);

    // The phone and the gNB do not answer, so the session is over after a while.
    core.network.run(SECONDS * 100);
    let copies = core.told();
    assert!(copies.iter().all(|it| *it == Told::Update(request.clone())));
    core.answer_with(&request, Ok(portion(1000, 200)));
    core.ends_with(units(100, 0));
    core.assert_nothing_is_left_of_charging();
}

/// The answer to a report arrived in time, so nothing happens after five seconds.
#[test]
fn a_chf_that_answers_in_time_ends_nothing() {
    let (mut core, _) = Core::paying(portion(1000, 200));
    assert!(core.passes(800));
    let request = core.asks_with(units(800, 0));
    core.network.run(SECONDS * 4);
    core.sent();
    core.answer_with(&request, Ok(portion(1000, 200)));
    core.network.run(SECONDS * 100);
    assert_eq!((core.told(), core.reported()), (vec![], vec![]));
    assert!(core.passes(500));
}

/// The CHF does not know the session any more, so the phone may open another one.
#[test]
fn a_chf_that_forgot_a_session_ends_it() {
    let (mut core, _) = Core::paying(portion(1000, 200));
    assert!(core.passes(800));
    let request = core.asks_with(units(800, 0));
    core.answer_with(&request, Err(nchf::Error::NotFound));
    let transfer = core.sent().into_iter().find_map(|(_, sent)| match sent {
        Message::Namf(namf::Message::N1N2MessageTransfer(transfer)) => transfer.operation.nas,
        _ => None,
    });
    let (_, body) = read(transfer.as_ref());
    let Body::ReleaseCommand(command) = body else {
        panic!("{body:?}");
    };
    assert_eq!(command.cause, SmCause::ReactivationRequested);
    let reason = ChargingFailure::Refused(nchf::Error::NotFound);
    assert_eq!(core.reported(), [not_charged(reason)]);
}

/// A copy of an answer changes nothing, however late it comes.
#[test]
fn copies_of_answers_count_once() {
    let (mut core, create) = Core::begun();
    core.grant(&create, portion(1000, 200));
    core.grant(&create, Granted::Last { octets: 0 });
    let context = core.finish_opening();
    assert!(core.passes(800));
    let request = core.asks_with(units(800, 0));
    core.answer_with(&request, Ok(portion(1000, 200)));
    core.answer_with(&request, Ok(Granted::Last { octets: 0 }));
    assert!(core.passes(800));
    let request = core.asks_with(units(800, 0));
    core.confirms_nothing = true;
    core.release(context);
    core.told();
    core.grant(&create, portion(1000, 200));
    assert_eq!(core.told(), []);
    core.answer_with(&request, Ok(portion(1000, 200)));
    core.ends_with(units(0, 0));
    core.grant(&create, portion(1000, 200));
    assert_eq!(core.told(), []);
}

/// Only the CHF can grant something, and only for what it knows.
#[test]
fn others_grant_nothing() {
    let (mut core, context) = Core::paying(Granted::Last { octets: 0 });
    let notify = |charging, context| {
        let operation = Notify { charging, context };
        nchf::Message::Notify(Request {
            id: RequestId(77),
            operation,
        })
    };
    core.network.arrive_at_smf(PCF, notify(charging(), context));
    assert_eq!(core.sent(), []);
    let other = ChargingRef {
        number: 4,
        ..charging()
    };
    let unknown = SmContextRef(context.0 + 1000);
    for (charging, context) in [(other, context), (other, unknown)] {
        core.network.arrive_at_smf(CHF, notify(charging, context));
        let (_, sent) = core.sent_one();
        let Message::Nchf(nchf::Message::NotifyResponse(response)) = sent else {
            panic!("{sent:?}");
        };
        assert_eq!(response.result, Err(nchf::Error::NotFound));
    }
}

/// The session is over already, but the CHF has not heard of the end, because it did not answer before that, or
/// the message was lost. It must not forget the session, or nobody would pay for the rest.
#[test]
fn the_chf_waits_for_the_end_of_a_session() {
    let (mut core, context) = Core::paying(portion(1000, 200));
    core.confirms_nothing = true;
    assert!(core.passes(800));
    let request = core.asks_with(units(800, 0));
    core.downlink(100, None);
    core.release(context);
    assert_eq!(core.told(), []);
    core.has_more(context);
    assert_eq!(core.told(), []);
    core.answer_with(&request, Ok(portion(1000, 200)));
    core.ends_with(units(0, 100));
    core.has_more(context);
    assert_eq!(core.told(), []);
}

/// The CHF names the phone that a session belongs to, also before the SMF knows its name for the session.
#[test]
fn a_notice_has_to_name_the_phone() {
    let (mut core, create) = Core::begun();
    let charging = ChargingRef {
        supi: supi(2),
        ..charging()
    };
    let context = create.operation.notify;
    let operation = Notify { charging, context };
    let id = RequestId(77);
    let notify = nchf::Message::Notify(Request { id, operation });
    core.network.arrive_at_smf(CHF, notify);
    let (_, sent) = core.sent_one();
    let Message::Nchf(nchf::Message::NotifyResponse(response)) = sent else {
        panic!("{sent:?}");
    };
    assert_eq!(response.result, Err(nchf::Error::NotFound));
    core.grant(&create, Granted::Last { octets: 0 });
    assert_eq!(core.opens_and_asks(), None);
}

/// A session can end before the CHF has answered, and before a UPF has it. Then too the CHF hears that
/// nobody uses it.
#[test]
fn a_session_can_end_before_it_begins() {
    let (mut core, request) = Core::begun();
    core.command(SmCause::RegularDeactivation);
    let is_refused = |(_, sent): &(_, Message)| matches!(sent, Message::Nsmf(nsmf::Message::CreateSmContextResponse(response)) if response.result.is_err());
    assert!(core.sent().iter().any(is_refused));
    core.grant(&request, portion(1000, 200));
    core.ends_with(units(0, 0));
    core.assert_nothing_is_left_of_charging();

    let (mut core, request) = Core::begun();
    core.network.restart_upf(SECONDS);
    core.grant(&request, portion(1000, 200));
    let context = core.created().unwrap();
    core.release(context);
    core.ends_with(units(0, 0));
    core.assert_nothing_is_left_of_charging();
}

/// The CHF is silent while the session ends anyway. That is no reason to end it.
#[test]
fn a_silent_chf_does_not_end_a_session_twice() {
    let (mut core, _) = Core::paying(portion(1000, 200));
    assert!(core.passes(800));
    core.asks_with(units(800, 0));
    core.command(SmCause::RegularDeactivation);
    core.network.run(SECONDS * 6);
    assert_eq!(core.reported(), []);
}

/// The UPF had restarted, so the session waits for it. The grant holds then, because nobody used it before,
/// and what the CHF says meanwhile is not lost.
#[test]
fn a_session_that_had_to_wait_for_the_upf_has_its_portion() {
    for is_told in [false, true] {
        let (mut core, request) = Core::begun();
        core.network.restart_upf(SECONDS);
        core.grant(&request, portion(1000, 200));
        let context = core.created().unwrap();
        if is_told {
            core.has_more(context);
            assert_eq!(core.told(), []);
        }
        core.network.run(SECONDS * 5);
        let asked = core.opens_and_asks();
        assert_eq!(asked.is_some(), is_told);
        if let Some(request) = asked {
            core.answer_with(&request, Ok(portion(1000, 200)));
        }
        core.gnb_says(context, gnb_is_ready()).0.unwrap();
        // The first try had the first address.
        core.downlink_to(SECOND, 799, None);
        assert_eq!(core.told(), []);
        core.downlink_to(SECOND, 28, None);
        core.asks_with(units(0, 827));
    }
}

/// An idle phone has the same portion when it comes back.
#[test]
fn a_portion_stays_while_the_phone_sleeps() {
    let (mut core, context) = Core::paying(portion(1000, 200));
    assert!(core.passes(300));
    core.suspend(context);
    core.updated().0.unwrap();
    core.has_more(context);
    let request = core.asks_with(units(300, 0));
    core.answer_with(&request, Ok(Granted::Last { octets: 100 }));
    core.activate(context);
    core.updated().0.unwrap();
    core.gnb_says(context, gnb_is_ready()).0.unwrap();
    assert!(core.passes(100));
    assert!(!core.passes(50));
    core.asks_with(units(100, 0));
}

/// After some minutes the SMF gives up, and says what is missing in the bill.
#[test]
fn a_bill_that_the_chf_never_hears_of_is_reported() {
    let lost = |uplink| Event::ChargeLost {
        charging: charging(),
        used: units(uplink, 0),
    };
    let (mut core, _) = Core::paying(portion(1000, 200));
    assert!(core.passes(800));
    core.asks_with(units(800, 0));
    // First the report, then the end of the session, which waited for that.
    core.network.run(SECONDS * 1200);
    let mut events = core.reported();
    events.retain(|event| matches!(event, Event::ChargeLost { .. }));
    assert_eq!(events, [lost(800), lost(0)]);
}
