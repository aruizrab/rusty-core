use rusty_core_codec::{
    nas::sm::{FlowChange, ModificationCommand, ModificationCommandReject, ModificationComplete},
    ngap::{ModifyRequestTransfer, ModifyResponseTransfer, SetupFailureTransfer},
    sbi::{
        RecoveryTime,
        npcf::{
            self, CreateSmPolicy, DeleteSmPolicy, SessionRule, SmPolicy, SmPolicyRef, UpdateNotify,
        },
    },
};
use rusty_core_node::Time;
use rusty_core_smf::ChangeFailure;

use super::*;

pub(crate) const PCF: NodeId = NodeId::new(7, 0);

/// T3591 (TS 24.501 §10.3).
const PHONE_TIMEOUT: Duration = Duration::from_secs(16);

pub(crate) fn with_pcf() -> Core {
    with_pcf_and(None)
}

fn with_pcf_and(inactivity_timer: Option<Duration>) -> Core {
    Core::with(smf::Config {
        pcf: Some(PCF),
        inactivity_timer,
        ..config()
    })
}

pub(crate) fn rule(megabits: u64, five_qi: u8) -> SessionRule {
    SessionRule {
        ambr: ambr(megabits),
        default_qos: qos(five_qi),
    }
}

/// The name that the PCF gives the only session.
pub(super) fn reference() -> SmPolicyRef {
    SmPolicyRef {
        supi: supi(1),
        session: number(),
        number: 5,
    }
}

fn changed(megabits: u64, five_qi: u8) -> Event {
    Event::DataSessionChanged {
        priority: None,
        supi: supi(1),
        session: number(),
        ambr: ambr(megabits),
        five_qi: qos(five_qi).five_qi,
        address: None,
        flows: vec![],
    }
}

fn not_changed(reason: ChangeFailure) -> Event {
    Event::DataSessionNotChanged {
        supi: supi(1),
        session: number(),
        reason,
    }
}

fn refused(error: nsmf::Error, cause: SmCause) -> (nsmf::Error, (Option<Transaction>, Body)) {
    (error, reject(cause))
}

pub(crate) fn gnb_changed() -> FromGnb {
    let response = ModifyResponseTransfer {
        flows: vec![Qfi::new(1).unwrap()],
        failed_flows: vec![],
    };
    FromGnb::Modified(response.encode().unwrap())
}

pub(super) fn gnb_did_not(cause: CauseRadioNetwork) -> FromGnb {
    let failure = SetupFailureTransfer {
        cause: Cause::RadioNetwork(cause),
        diagnostics: None,
    };
    FromGnb::NotModified(failure.encode().unwrap())
}

/// The session as the UPF limits it, in megabits towards the phone.
fn limit(core: &Core) -> u64 {
    let limits = core.rules().qers[&QerId(1)].maximum.unwrap();
    assert_eq!(limits.uplink * 2, limits.downlink);
    limits.downlink / 1000
}

/// What a message for the phone and the gNB changes the session to.
#[track_caller]
pub(crate) fn offers(sent: Message) -> (Option<SessionRule>, Option<SessionRule>) {
    let transfer = transfer_in(sent).operation;
    assert!(transfer.skip_if_idle);
    let rule = |ambr: Option<Ambr>, five_qi: FiveQi| SessionRule {
        ambr: ambr.unwrap(),
        default_qos: qos(five_qi.get()),
    };
    let phone = transfer.nas.map(|nas| {
        let (transaction, body) = read(Some(&nas));
        assert_eq!(transaction, None);
        let Body::ModificationCommand(ModificationCommand {
            cause,
            ambr,
            rules,
            flows,
        }) = body
        else {
            panic!("{body:?}");
        };
        assert_eq!((cause, rules), (None, vec![]));
        let [FlowChange::Modify(flow)] = &flows[..] else {
            panic!("{flows:?}");
        };
        assert_eq!(flow.flow, Qfi::new(1).unwrap());
        rule(ambr, flow.five_qi)
    });
    let gnb = transfer.gnb.map(|gnb| {
        let ToGnb::Modify(transfer) = gnb else {
            panic!("{gnb:?}");
        };
        let transfer = ModifyRequestTransfer::decode(&transfer.0).unwrap();
        let ModifyRequestTransfer {
            ambr,
            flows,
            released,
        } = transfer;
        assert_eq!(released, []);
        assert_eq!((flows.len(), flows[0].id), (1, Qfi::new(1).unwrap()));
        assert_eq!(flows[0].arp, qos(9).arp);
        rule(ambr, flows[0].five_qi)
    });
    (phone, gnb)
}

/// Both are told the same.
pub(crate) fn both(rule: SessionRule) -> (Option<SessionRule>, Option<SessionRule>) {
    (Some(rule), Some(rule))
}

impl Core {
    /// A phone wants a session, and the SMF asks the PCF about it.
    pub(super) fn asked(&mut self) -> Request<CreateSmPolicy> {
        self.create(1);
        self.answer_question(Ok(subscription()));
        let (to, sent) = self.sent_one();
        assert_eq!(to, PCF);
        let Message::Npcf(npcf::Message::CreateSmPolicy(request)) = sent else {
            panic!("{sent:?}");
        };
        request
    }

    fn decide(
        &mut self,
        request: &Request<CreateSmPolicy>,
        result: Result<SessionRule, npcf::Error>,
    ) {
        let result = result.map(|decision| SmPolicy {
            reference: reference(),
            decision,
            is_stopped: false,
            monitoring: None,
            flows: vec![],
        });
        let answer = npcf::Message::CreateSmPolicyResponse(request.respond(result));
        self.network.arrive_at_smf(PCF, answer);
    }

    /// A session that works, with 100 megabits and 5QI 9.
    fn opened_by_policy() -> (Self, SmContextRef) {
        Self::opened_by_policy_with(None)
    }

    /// The same, and it rests when nothing comes for this long.
    pub(crate) fn opened_by_policy_with(timer: Option<Duration>) -> (Self, SmContextRef) {
        let mut core = with_pcf_and(timer);
        let request = core.asked();
        core.decide(&request, Ok(rule(100, 9)));
        let mut sent = core.sent().into_iter().map(|(_, message)| message);
        let Some(Message::Nsmf(nsmf::Message::CreateSmContextResponse(created))) = sent.next()
        else {
            panic!("not created");
        };
        let context = created.result.unwrap().context;
        core.answer_transfer(
            &transfer_in(sent.next().unwrap()),
            Ok(Transferred::Initiated),
        );
        let (_, sent) = core.gnb_says(context, gnb_is_ready());
        core.registered(&sent);
        core.reported();
        (core, context)
    }

    /// The PCF decides anew. Returns the answer, and what the SMF sent after it.
    pub(super) fn notify(
        &mut self,
        update: UpdateNotify,
    ) -> (Result<(), npcf::Error>, Vec<Message>) {
        let id = self.next();
        self.notify_as(id, update)
    }

    fn notify_as(
        &mut self,
        id: RequestId,
        update: UpdateNotify,
    ) -> (Result<(), npcf::Error>, Vec<Message>) {
        let request = npcf::Message::UpdateNotify(Request {
            id,
            operation: update,
        });
        self.network.arrive_at_smf(PCF, request);
        let mut sent = self.sent().into_iter();
        let Some((PCF, Message::Npcf(npcf::Message::UpdateNotifyResponse(answer)))) = sent.next()
        else {
            panic!("no answer");
        };
        assert_eq!(answer.id, id);
        (answer.result, sent.map(|(_, message)| message).collect())
    }

    /// It wants this, which the SMF can do.
    pub(crate) fn want(&mut self, context: SmContextRef, decision: SessionRule) -> Vec<Message> {
        let policy = reference();
        let (answer, sent) = self.notify(UpdateNotify {
            policy,
            context,
            decision,
            is_stopped: false,
            counting: None,
            flows: vec![],
        });
        assert_eq!(answer, Ok(()));
        sent
    }

    /// The only thing that the SMF sent changes the session.
    #[track_caller]
    fn assert_offers(&mut self, rule: SessionRule) {
        let (_, sent) = self.sent_one();
        assert_eq!(offers(sent), both(rule));
    }

    pub(super) fn phone_changed(&mut self, context: SmContextRef) -> Vec<Message> {
        let (answer, sent) = self.phone_says(context, None, ModificationComplete);
        assert_eq!(answer, DONE);
        sent
    }

    pub(crate) fn gnb_answers(&mut self, context: SmContextRef, what: FromGnb) -> Vec<Message> {
        let (answer, sent) = self.gnb_says(context, what);
        assert_eq!(answer, DONE);
        sent
    }

    /// The phone and the gNB follow the change that they were told.
    pub(super) fn both_change(&mut self, context: SmContextRef) -> Vec<Message> {
        assert_eq!(self.gnb_answers(context, gnb_changed()), []);
        self.phone_changed(context)
    }
}

/// Whether this makes the PCF forget the session.
fn deletes(message: &Message) -> bool {
    let policy = reference();
    matches!(message, Message::Npcf(npcf::Message::DeleteSmPolicy(request))
        if request.operation == DeleteSmPolicy { policy, used: vec![] })
}

/// TS 23.502 §4.3.2.2.1, step 7b.
#[test]
fn the_pcf_decides_what_a_new_session_may_do() {
    let mut core = with_pcf();
    let request = core.asked();
    let CreateSmPolicy {
        supi: of,
        session,
        session_type,
        slice,
        dnn,
        plmn,
        subscribed,
        notify,
        originated,
        recovery_time,
    } = &request.operation;
    assert_eq!((*of, *session), (supi(1), number()));
    assert_eq!(*session_type, SessionType::Ipv4);
    assert_eq!(*slice, "1".parse().unwrap());
    assert_eq!(*dnn, "internet".parse().unwrap());
    assert_eq!(*plmn, "999-70".parse().unwrap());
    assert_eq!(*subscribed, rule(100, 9));
    assert_eq!(*originated, core.network.now.since(Time::ZERO));
    assert_eq!(*recovery_time, RecoveryTime::ZERO);

    core.decide(&request, Ok(rule(20, 8)));
    let mut sent = core.sent().into_iter().map(|(_, message)| message);
    let Some(Message::Nsmf(nsmf::Message::CreateSmContextResponse(created))) = sent.next() else {
        panic!("not created");
    };
    assert_eq!(created.result.unwrap().context, *notify);
    let transfer = transfer_in(sent.next().unwrap()).operation;
    let (_, Body::EstablishmentAccept(accept)) = read(transfer.nas.as_ref()) else {
        panic!("{:?}", transfer.nas);
    };
    assert_eq!(
        (accept.ambr, accept.flows[0].five_qi),
        (ambr(20), qos(8).five_qi)
    );
    let Some(ToGnb::SetUp(setup)) = &transfer.gnb else {
        panic!("{:?}", transfer.gnb);
    };
    let setup = SetupRequestTransfer::decode(&setup.0).unwrap();
    assert_eq!(setup.ambr, Some(ambr(20)));
    assert_eq!(setup.flows[0].five_qi, qos(8).five_qi);
    assert_eq!(limit(&core), 20);
}

#[test]
fn the_pcf_can_refuse_a_session() {
    let denied = refused(
        nsmf::Error::SubscriptionDenied,
        SmCause::UserAuthenticationOrAuthorizationFailed,
    );
    let failure = refused(nsmf::Error::SystemFailure, SmCause::NetworkFailure);
    let unclear = refused(
        nsmf::Error::SystemFailure,
        SmCause::RequestRejectedUnspecified,
    );
    for (decision, expected, is_known) in [
        (Err(npcf::Error::UserUnknown), &denied, false),
        (Err(npcf::Error::PolicyContextDenied), &denied, false),
        (Err(npcf::Error::ErrorInitialParameters), &unclear, false),
        (Err(npcf::Error::PolicyAssociationNotFound), &failure, false),
        // This SMF has no guaranteed rates, and the PCF has to forget the session.
        (Ok(rule(100, 1)), &failure, true),
    ] {
        let mut core = with_pcf();
        let request = core.asked();
        core.decide(&request, decision);
        let sent: Vec<_> = core
            .sent()
            .into_iter()
            .map(|(_, message)| message)
            .collect();
        let (deletions, others): (Vec<_>, Vec<_>) = sent.into_iter().partition(deletes);
        assert_eq!(deletions.len(), usize::from(is_known), "{decision:?}");
        let [Message::Nsmf(nsmf::Message::CreateSmContextResponse(response))] = &others[..] else {
            panic!("{others:?}");
        };
        let refusal = response.result.clone().unwrap_err();
        assert_eq!((refusal.error, read(refusal.nas.as_ref())), *expected);
        assert_eq!(core.network.sessions_of_upf(), []);
    }
}

/// The phone has an answer before it asks again. What the PCF says then is out of date, but it has to
/// say it, because otherwise nobody would know what it has to forget.
#[test]
fn a_silent_pcf_does_not_keep_the_phone_waiting() {
    for decision in [Ok(rule(100, 9)), Err(npcf::Error::UserUnknown)] {
        let mut core = with_pcf();
        let request = core.asked();
        core.network.run(SECONDS * 9);
        // The question or its answer may be lost.
        let again = npcf::Message::CreateSmPolicy(request.clone()).into();
        assert_eq!(core.sent(), [(PCF, again)]);
        core.network.run(SECONDS);
        let refusal = core.created().unwrap_err();
        assert_eq!(refusal.error, nsmf::Error::PeerNotResponding);
        assert_eq!(read(refusal.nas.as_ref()), reject(SmCause::NetworkFailure));
        core.decide(&request, decision);
        let sent = core.sent();
        assert_eq!(sent.len(), usize::from(decision.is_ok()));
        assert!(
            sent.iter()
                .all(|(to, message)| *to == PCF && deletes(message))
        );
        core.network.run(SECONDS * 600);
        assert_eq!(core.sent(), []);
    }
}

/// The UDM and the PCF have 10 seconds together.
#[test]
fn the_udm_and_the_pcf_share_the_time() {
    let mut core = with_pcf();
    core.create(1);
    core.network.run(SECONDS * 6);
    core.answer_question(Ok(subscription()));
    core.sent_one();
    core.network.run(SECONDS * 3);
    core.sent_one();
    core.network.run(SECONDS);
    assert_eq!(
        core.created().unwrap_err().error,
        nsmf::Error::PeerNotResponding
    );
}

/// The PCF decides twice, and the first decision, which is its answer, arrives last.
#[test]
fn a_change_can_overtake_the_answer() {
    let mut core = with_pcf();
    let request = core.asked();
    let context = request.operation.notify;
    assert_eq!(core.want(context, rule(20, 8)), []);
    let unusable = UpdateNotify {
        policy: reference(),
        context,
        decision: rule(20, 1),
        is_stopped: false,
        counting: None,
        flows: vec![],
    };
    let refused = Err(npcf::Error::RulePermanentError);
    assert_eq!(core.notify(unusable), (refused, vec![]));
    core.decide(&request, Ok(rule(50, 9)));
    core.sent();
    assert_eq!(limit(&core), 20);
}

/// What it said about another policy does not count.
#[test]
fn a_change_of_another_policy_does_not_overtake_the_answer() {
    let mut core = with_pcf();
    let request = core.asked();
    let other = UpdateNotify {
        policy: SmPolicyRef {
            number: 6,
            ..reference()
        },
        context: request.operation.notify,
        decision: rule(20, 8),
        is_stopped: false,
        counting: None,
        flows: vec![],
    };
    assert_eq!(core.notify(other.clone()), (Ok(()), vec![]));
    let mut other_session = other;
    other_session.policy.session = PduSessionId::new(6).unwrap();
    let unknown = Err(npcf::Error::ResourceContextNotFound);
    assert_eq!(core.notify(other_session), (unknown, vec![]));
    core.decide(&request, Ok(rule(50, 9)));
    core.sent();
    assert_eq!(limit(&core), 50);
}

/// The PCF decided this before what the SMF has already heard.
#[test]
fn a_late_notice_does_not_bring_an_old_policy_back() {
    let update = |context, megabits| UpdateNotify {
        policy: reference(),
        context,
        decision: rule(megabits, 9),
        is_stopped: false,
        counting: None,
        flows: vec![],
    };
    // While the session waits for its policy, and afterwards.
    let mut core = with_pcf();
    let request = core.asked();
    let context = request.operation.notify;
    let notify = |core: &mut Core, id, megabits| {
        let (answer, sent) = core.notify_as(RequestId(id), update(context, megabits));
        assert_eq!(answer, Ok(()));
        sent.len()
    };
    assert_eq!(notify(&mut core, 902, 20), 0);
    assert_eq!(notify(&mut core, 901, 30), 0);
    core.decide(&request, Ok(rule(50, 9)));
    let transfer = transfer_in(core.sent().remove(1).1);
    assert_eq!(limit(&core), 20);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    core.gnb_says(context, gnb_is_ready()).0.unwrap();
    assert_eq!(notify(&mut core, 900, 30), 0);
    assert_eq!(notify(&mut core, 904, 40), 1);
    assert_eq!(notify(&mut core, 903, 30), 0);
    core.both_change(context);
    assert_eq!(limit(&core), 40);
}

/// The session ends before the PCF has decided.
#[test]
fn nobody_waits_for_the_pcf_after_the_end() {
    let mut core = with_pcf();
    let request = core.asked();
    core.command(SmCause::RegularDeactivation);
    let refusal = core.created().unwrap_err();
    assert_eq!(
        read(refusal.nas.as_ref()),
        reject(SmCause::RequestRejectedUnspecified)
    );
    core.decide(&request, Ok(rule(100, 9)));
    assert!(deletes(&core.sent_one().1));

    // No gNB has it yet, and then a new session replaces it.
    let mut core = with_pcf();
    let context = core.asked().operation.notify;
    core.suspend(context);
    assert_eq!(core.updated(), (DONE, vec![]));
    core.create(1);
    let sent = core.sent();
    let refused = sent.iter().any(|(_, message)| {
        matches!(message, Message::Nsmf(nsmf::Message::CreateSmContextResponse(response))
            if response.result.as_ref().is_err_and(|error| error.error == nsmf::Error::SystemFailure))
    });
    assert!(refused, "{sent:?}");
}

#[test]
fn an_answer_that_arrives_twice_ends_nothing() {
    let mut core = with_pcf();
    let request = core.asked();
    core.decide(&request, Ok(rule(100, 9)));
    assert_eq!(core.sent().len(), 2);
    core.decide(&request, Ok(rule(100, 9)));
    assert_eq!(core.sent(), []);
}

/// TS 23.502 §4.3.3.2. The gNB and the phone can answer in any order.
#[test]
fn an_open_session_follows_the_policy() {
    for gnb_is_first in [true, false] {
        let (mut core, context) = Core::opened_by_policy();
        let sent = core.want(context, rule(20, 8));
        assert_eq!(sent.len(), 1);
        assert_eq!(offers(sent[0].clone()), both(rule(20, 8)));
        assert_eq!(limit(&core), 100);

        if gnb_is_first {
            core.gnb_answers(context, gnb_changed());
        } else {
            core.phone_changed(context);
        }
        assert_eq!(core.reported(), []);
        assert_eq!(limit(&core), 100);
        if gnb_is_first {
            core.phone_changed(context);
        } else {
            core.gnb_answers(context, gnb_changed());
        }
        assert_eq!(core.reported(), [changed(20, 8)]);
        assert_eq!(limit(&core), 20);

        // Nobody is asked again, and packets still get through.
        core.network.run(SECONDS * 300);
        assert_eq!((core.sent(), core.reported()), (vec![], vec![]));
        assert_tunnel(&core, GNB);
        assert_eq!(core.want(context, rule(20, 8)), []);
    }
}

/// Another decision during a change comes after it.
#[test]
fn one_change_comes_after_the_other() {
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    assert_eq!(core.want(context, rule(30, 9)), []);
    assert_eq!(core.want(context, rule(40, 9)), []);
    let sent = core.both_change(context);
    assert_eq!(sent.len(), 1);
    assert_eq!(offers(sent[0].clone()), both(rule(40, 9)));
    assert_eq!(limit(&core), 20);
    assert_eq!(core.both_change(context), []);
    assert_eq!(core.reported(), [changed(20, 9), changed(40, 9)]);
    assert_eq!(limit(&core), 40);
}

/// TS 24.501 §6.3.2.5 a.
#[test]
fn a_change_is_asked_for_five_times() {
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    core.network.run(PHONE_TIMEOUT);
    core.assert_offers(rule(20, 9));
    // Who has done it is not asked again.
    core.gnb_answers(context, gnb_changed());
    for _ in 0..3 {
        core.network.run(PHONE_TIMEOUT);
        let (_, sent) = core.sent_one();
        assert_eq!(offers(sent), (Some(rule(20, 9)), None));
    }
    assert_eq!(core.reported(), []);
    core.network.run(PHONE_TIMEOUT);
    assert_eq!(core.reported(), [not_changed(ChangeFailure::Silence)]);
    core.network.run(SECONDS * 300);
    assert_eq!((core.sent(), core.reported()), (vec![], vec![]));
    assert_eq!(limit(&core), 100);

    // It starts again when the phone is back.
    core.suspend(context);
    core.updated().0.unwrap();
    core.activate(context);
    core.updated().0.unwrap();
    let sent = core.gnb_answers(context, gnb_is_ready());
    assert_eq!(sent.len(), 1);
    assert_eq!(offers(sent[0].clone()), both(rule(20, 9)));
    core.both_change(context);
    assert_eq!(core.reported(), [changed(20, 9)]);
}

/// A gNB that is not told to change anything any more does not count.
#[test]
fn a_gnb_that_stays_silent_is_asked_again() {
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    core.phone_changed(context);
    core.network.run(PHONE_TIMEOUT);
    let (_, sent) = core.sent_one();
    assert_eq!(offers(sent), (None, Some(rule(20, 9))));
    core.gnb_answers(context, gnb_changed());
    assert_eq!(core.reported(), [changed(20, 9)]);
}

/// TS 24.501 §6.3.2.5 f: the phone was not told either.
#[test]
fn a_session_stays_as_it_was_if_the_gnb_refuses() {
    let cause = CauseRadioNetwork::RadioResourcesNotAvailable;
    let failure = not_changed(ChangeFailure::Gnb(Some(Cause::RadioNetwork(cause))));
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    assert_eq!(core.gnb_answers(context, gnb_did_not(cause)), []);
    assert_eq!(core.reported(), core::slice::from_ref(&failure));
    core.network.run(SECONDS * 300);
    assert_eq!((core.sent(), limit(&core)), (vec![], 100));
    // This answers nothing.
    assert_eq!(core.gnb_answers(context, gnb_did_not(cause)), []);
    assert_eq!(core.gnb_answers(context, gnb_changed()), []);
    assert_eq!(core.reported(), []);

    // An earlier message may have reached the phone, so both hear how the session stays.
    core.want(context, rule(20, 9));
    core.network.run(PHONE_TIMEOUT);
    core.sent_one();
    let sent = core.gnb_answers(context, gnb_did_not(cause));
    assert_eq!(offers(sent[0].clone()), both(rule(100, 9)));
    assert_eq!(core.both_change(context), []);
    assert_eq!(core.reported(), [failure]);
}

/// The gNB changed the session, but not all of it, or what it said makes no sense.
#[test]
fn a_half_change_is_undone() {
    let half = ModifyResponseTransfer {
        flows: vec![],
        failed_flows: vec![(Qfi::new(1).unwrap(), gnb_cause())],
    };
    for transfer in [half.encode().unwrap(), Transfer(vec![0xff])] {
        let (mut core, context) = Core::opened_by_policy();
        core.want(context, rule(20, 9));
        let sent = core.gnb_answers(context, FromGnb::Modified(transfer));
        assert_eq!(offers(sent[0].clone()), both(rule(100, 9)));
        assert_eq!(core.reported(), [not_changed(ChangeFailure::Gnb(None))]);
        assert_eq!(core.both_change(context), []);
        assert_eq!((core.reported(), limit(&core)), (vec![], 100));
    }
}

fn gnb_cause() -> Cause {
    Cause::RadioNetwork(CauseRadioNetwork::Unspecified)
}

/// TS 24.501 §6.3.2.4 and §6.5.3. The gNB may have changed the session, so it is told how it
/// was.
#[test]
fn a_session_stays_as_it_was_if_the_phone_refuses() {
    let cause = SmCause::SyntacticalQosError;
    let reject = Body::from(ModificationCommandReject { cause });
    let status = SmCause::MessageTypeNotImplemented;
    for (said, cause) in [(reject, cause), (Status { cause: status }.into(), status)] {
        let (mut core, context) = Core::opened_by_policy();
        core.want(context, rule(20, 8));
        core.gnb_answers(context, gnb_changed());
        let (answer, sent) = core.phone_says(context, None, said.clone());
        assert_eq!(answer, DONE);
        assert_eq!(sent.len(), 1);
        assert_eq!(offers(sent[0].clone()), both(rule(100, 9)));
        assert_eq!(core.reported(), [not_changed(ChangeFailure::Phone(cause))]);

        // It does not accept that either, and then there is nothing left to try.
        let (answer, sent) = core.phone_says(context, None, said);
        assert_eq!((answer, sent), (DONE, vec![]));
        assert_eq!(core.reported(), [not_changed(ChangeFailure::Phone(cause))]);
        core.network.run(SECONDS * 300);
        assert_eq!((core.sent(), limit(&core)), (vec![], 100));
    }
}

/// The PCF wants something else by then.
#[test]
fn a_refused_change_makes_room_for_the_next() {
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    core.want(context, rule(30, 9));
    let cause = SmCause::InsufficientResources;
    let (_, sent) = core.phone_says(context, None, ModificationCommandReject { cause });
    assert_eq!(offers(sent[0].clone()), both(rule(30, 9)));
}

/// TS 24.501 §7.3.1 a.
#[test]
fn a_phone_that_was_not_told_to_change_cannot_answer() {
    let (mut core, context) = Core::opened_by_policy();
    let cause = SmCause::InsufficientResources;
    let answers = [
        Body::from(ModificationComplete),
        ModificationCommandReject { cause }.into(),
    ];
    let mismatch = |core: &mut Core, transaction, body: &Body| {
        let (answer, sent) = core.phone_says(context, transaction, body.clone());
        assert_eq!(sent, []);
        let nas = answer.unwrap().nas;
        let cause = SmCause::PtiMismatch;
        assert_eq!(read(nas.as_ref()), (transaction, Status { cause }.into()));
    };
    for body in &answers {
        mismatch(&mut core, None, body);
    }
    core.want(context, rule(20, 9));
    for body in &answers {
        mismatch(&mut core, CLOSING, body);
    }
    // This is about something else.
    let status = Status { cause };
    assert_eq!(core.phone_says(context, None, status), (DONE, vec![]));
    assert_eq!(core.reported(), []);
    core.phone_changed(context);
    let cause = SmCause::PtiMismatch;
    assert_eq!(
        core.phone_says(context, None, Status { cause }),
        (DONE, vec![])
    );
    mismatch(&mut core, None, &answers[0]);
    core.gnb_answers(context, gnb_changed());
    assert_eq!(core.reported(), [changed(20, 9)]);
}

/// The phone gets the change when it uses the session again, and then the new gNB has it from
/// the start.
#[test]
fn a_change_waits_until_the_session_is_in_use() {
    let (mut core, context) = Core::opened_by_policy();
    core.suspend(context);
    core.updated().0.unwrap();
    assert_eq!(core.want(context, rule(20, 8)), []);
    let set_up_with = |core: &mut Core| {
        core.activate(context);
        let gnb = core.updated().0.unwrap().gnb;
        let Some(ToGnb::SetUp(setup)) = &gnb else {
            panic!("{gnb:?}");
        };
        let setup = SetupRequestTransfer::decode(&setup.0).unwrap();
        SessionRule {
            ambr: setup.ambr.unwrap(),
            default_qos: qos(setup.flows[0].five_qi.get()),
        }
    };
    assert_eq!(set_up_with(&mut core), rule(100, 9));
    let sent = core.gnb_answers(context, gnb_is_ready());
    assert_eq!(offers(sent[0].clone()), both(rule(20, 8)));
    assert_eq!(core.both_change(context), []);
    assert_eq!(core.reported(), [changed(20, 8)]);

    core.suspend(context);
    core.updated().0.unwrap();
    assert_eq!(set_up_with(&mut core), rule(20, 8));
    assert_eq!(core.gnb_answers(context, gnb_is_ready()), []);
    assert_eq!(limit(&core), 20);
}

/// The connection ends while the phone changes the session. Nobody knows how far it got.
#[test]
fn an_interrupted_change_starts_again() {
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    core.phone_changed(context);
    core.suspend(context);
    core.updated().0.unwrap();
    // By now, the PCF wants what the session had.
    assert_eq!(core.want(context, rule(100, 9)), []);
    core.network.run(SECONDS * 300);
    assert_eq!((core.sent(), core.reported()), (vec![], vec![]));
    core.activate(context);
    core.updated().0.unwrap();
    let sent = core.gnb_answers(context, gnb_is_ready());
    assert_eq!(offers(sent[0].clone()), both(rule(100, 9)));
    assert_eq!(core.both_change(context), []);
    // It is as before.
    assert_eq!((core.reported(), limit(&core)), (vec![], 100));
}

/// The UPF learns of the new limit and of the end of the connection at the same moment.
#[test]
fn a_change_and_the_end_of_the_connection_do_not_collide() {
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    core.gnb_answers(context, gnb_changed());
    let complete = message(None, ModificationComplete);
    core.update_from(AMF, context, Some(complete), None);
    core.suspend(context);
    assert_eq!(core.all_updated(), [DONE, DONE]);
    assert_suspended(&core);
    assert_eq!((core.reported(), limit(&core)), (vec![changed(20, 9)], 20));
}

/// TS 23.502 §4.9.1.3 and TS 38.413 §8.2.3.4.
#[test]
fn a_change_waits_for_the_end_of_a_handover() {
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    // The gNB has decided to move the phone.
    let moving = CauseRadioNetwork::NgIntraSystemHandoverTriggered;
    assert_eq!(core.gnb_answers(context, gnb_did_not(moving)), []);
    let prepare = |core: &mut Core| {
        core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
            .unwrap();
        core.hand_over(context, HandoverState::Prepared, Some(takes_over(1)))
            .unwrap();
    };
    prepare(&mut core);
    core.network.run(SECONDS * 100);
    assert_eq!((core.sent(), core.reported()), (vec![], vec![]));
    let end = |core: &mut Core, to| {
        let operation = UpdateSmContext {
            context,
            nas: None,
            gnb: None,
            user_plane: None,
            handover: Some(to),
            location: None,
            release: None,
            after: None,
        };
        core.send_update(AMF, operation);
        let (answer, sent) = core.updated();
        assert_eq!(answer, DONE);
        assert_eq!(sent.len(), 1);
        offers(sent[0].clone())
    };
    // The phone stays after all.
    assert_eq!(end(&mut core, HandoverState::Cancelled), both(rule(20, 9)));
    // It moves without a word about the change.
    prepare(&mut core);
    assert_eq!(end(&mut core, HandoverState::Completed), both(rule(20, 9)));
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
    assert_eq!(core.both_change(context), []);
    assert_eq!((core.reported(), limit(&core)), (vec![changed(20, 9)], 20));
}

/// The AMF can refuse a handover at once, and then the SMF never hears of it (TS 23.502 §4.9.1.3.1).
#[test]
fn a_change_does_not_wait_for_a_handover_for_ever() {
    let moving = CauseRadioNetwork::NgIntraSystemHandoverTriggered;
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    for _ in 0..4 {
        assert_eq!(core.gnb_answers(context, gnb_did_not(moving)), []);
        core.network.run(PHONE_TIMEOUT);
        core.assert_offers(rule(20, 9));
    }
    assert_eq!(core.gnb_answers(context, gnb_did_not(moving)), []);
    core.network.run(SECONDS * 300);
    assert_eq!(core.sent(), []);
    let cause = Cause::RadioNetwork(moving);
    let refused = ChangeFailure::Gnb(Some(cause));
    assert_eq!(core.reported(), [not_changed(refused)]);

    // What counts in the end is whether it answered the last request.
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    core.gnb_answers(context, gnb_did_not(moving));
    core.network.run(SECONDS * 300);
    core.sent();
    assert_eq!(core.reported(), [not_changed(ChangeFailure::Silence)]);

    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    core.gnb_answers(context, gnb_did_not(moving));
    core.network.run(PHONE_TIMEOUT);
    core.assert_offers(rule(20, 9));
    assert_eq!(core.both_change(context), []);
    assert_eq!(core.reported(), [changed(20, 9)]);
}

/// The policy changes while the new gNB is asked, which then does not take the session, or says
/// something about it that the SMF cannot use.
#[test]
fn a_change_starts_when_a_handover_fails() {
    let answers = [
        FromGnb::HandoverRefused(ngap::Transfer(vec![])),
        FromGnb::HandoverAccepted(ngap::Transfer(vec![])),
        // The session does not have this flow.
        takes_over(2),
    ];
    for answer in answers {
        let (mut core, context) = Core::opened_by_policy();
        core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
            .unwrap();
        assert_eq!(core.want(context, rule(20, 9)), []);
        core.send_update(
            AMF,
            UpdateSmContext {
                context,
                nas: None,
                gnb: Some(answer.clone()),
                user_plane: None,
                handover: Some(HandoverState::Prepared),
                location: None,
                release: None,
                after: None,
            },
        );
        let (result, sent) = core.updated();
        assert!(result.is_err(), "{answer:?}");
        assert_eq!(sent.len(), 1, "{answer:?}");
        assert_eq!(offers(sent[0].clone()), both(rule(20, 9)));
        assert_eq!(core.both_change(context), []);
        assert_eq!(limit(&core), 20);
    }
}

/// The same between two gNBs that are connected (TS 23.502 §4.9.1.2).
#[test]
fn a_change_starts_again_at_the_new_gnb() {
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    let (answer, sent) = core.gnb_says(context, has_moved(1));
    assert!(matches!(answer.unwrap().gnb, Some(ToGnb::PathSwitched(_))));
    assert_eq!(sent.len(), 1);
    assert_eq!(offers(sent[0].clone()), both(rule(20, 9)));
    core.both_change(context);
    assert_eq!(core.reported(), [changed(20, 9)]);
}

/// TS 29.512 §4.2.3.2 and §5.7.3.
#[test]
fn the_smf_says_what_it_cannot_do() {
    let (mut core, context) = Core::opened_by_policy();
    let good = UpdateNotify {
        policy: reference(),
        context,
        decision: rule(20, 9),
        is_stopped: false,
        counting: None,
        flows: vec![],
    };
    let guaranteed = UpdateNotify {
        decision: rule(20, 1),
        ..good.clone()
    };
    let mut other_policy = good.clone();
    other_policy.policy.number += 1;
    let mut other_context = good.clone();
    other_context.context.0 += 1;
    for (update, error) in [
        (guaranteed, npcf::Error::RulePermanentError),
        (other_policy, npcf::Error::ResourceContextNotFound),
        (other_context, npcf::Error::ResourceContextNotFound),
    ] {
        assert_eq!(core.notify(update), (Err(error), vec![]));
    }
    // Only the PCF decides.
    let request = npcf::Message::UpdateNotify(Request {
        id: RequestId(1),
        operation: good,
    });
    core.network.arrive_at_smf(UDM, request);
    assert_eq!(core.sent(), []);
}

/// TS 23.502 §4.3.4.2, step 12. Also in the middle of a change.
#[test]
fn the_pcf_learns_of_the_end() {
    for is_changing in [false, true] {
        let (mut core, context) = Core::opened_by_policy();
        if is_changing {
            core.want(context, rule(20, 9));
        }
        core.release(context);
        let sent = core.sent();
        assert_eq!(
            sent.iter().filter(|(_, message)| deletes(message)).count(),
            1
        );
        core.network.run(SECONDS * 300);
        assert_eq!(
            (core.sent(), core.network.sessions_of_upf()),
            (vec![], vec![])
        );
    }
}

/// The phone releases the session instead of changing it.
#[test]
fn a_release_ends_a_change() {
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    let (answer, sent) = core.phone_says(context, CLOSING, ReleaseRequest { cause: None });
    let answer = answer.unwrap();
    assert!(matches!(answer.gnb, Some(ToGnb::Release(_))));
    assert_eq!(sent, []);
    core.gnb_answers(context, gnb_changed());
    let (answer, sent) = core.phone_says(context, CLOSING, ReleaseComplete { cause: None });
    assert_eq!((answer, sent), (DONE, vec![]));
    let sent = core.gnb_answers(context, gnb_released());
    assert_eq!(sent.iter().filter(|message| deletes(message)).count(), 1);
    assert_eq!(core.reported(), [released(1)]);
}

/// The phone moved while the session changed, and the change began again at the new gNB. Then the
/// old gNB or the phone answers the first command, which must neither stop nor finish it.
#[test]
fn a_late_answer_is_not_about_the_next_change() {
    let moving = CauseRadioNetwork::XnHandoverTriggered;
    let reject = || {
        let cause = SmCause::RequestRejectedUnspecified;
        message(None, ModificationCommandReject { cause })
    };
    for (nas, gnb) in [
        (None, Some(gnb_did_not(moving))),
        (None, Some(gnb_did_not(CauseRadioNetwork::Unspecified))),
        (None, Some(gnb_changed())),
        (Some(message(None, ModificationComplete)), None),
        (Some(reject()), None),
    ] {
        let (mut core, context) = Core::opened_by_policy();
        let sent = core.want(context, rule(20, 9));
        assert_eq!(sent.len(), 1);
        let first = core.passed_on;
        let (answer, mut sent) = core.gnb_says(context, has_moved(1));
        answer.unwrap();
        assert_eq!(offers(sent.remove(0)), both(rule(20, 9)));
        assert_eq!(sent, []);
        let second = core.passed_on;
        for answered in [first, None] {
            core.passed_on = answered;
            core.update_from(AMF, context, nas.clone(), gnb.clone());
            assert_eq!(core.updated().1, []);
            assert_eq!(core.reported(), []);
        }
        core.passed_on = second;
        assert_eq!(core.gnb_answers(context, gnb_changed()), []);
        assert_eq!(core.reported(), []);
        assert_eq!(limit(&core), 100);
        assert_eq!(core.phone_changed(context), []);
        assert_eq!(core.reported(), [changed(20, 9)]);
        assert_eq!(limit(&core), 20);
    }
}

/// The phone lost its connection, and the word of that is slower than the answer of its gNB.
#[test]
fn a_gnb_without_the_session_does_not_refuse_the_change() {
    let (mut core, context) = Core::opened_by_policy();
    core.want(context, rule(20, 9));
    let unknown = gnb_did_not(CauseRadioNetwork::UnknownPduSessionId);
    assert_eq!(core.gnb_answers(context, unknown), []);
    assert_eq!(core.reported(), []);
    core.suspend(context);
    core.updated().0.unwrap();
    core.activate(context);
    core.updated().0.unwrap();
    let (answer, mut sent) = core.gnb_says(context, gnb_is_ready());
    assert_eq!(answer, DONE);
    assert_eq!(offers(sent.remove(0)), both(rule(20, 9)));
}
