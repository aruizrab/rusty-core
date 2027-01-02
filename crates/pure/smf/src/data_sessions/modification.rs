//! Changes an open session after the policy for it changed (TS 23.502 §4.3.3.2, TS 24.501
//! §6.3.2).

use alloc::{boxed::Box, vec::Vec};
use core::{mem, time::Duration};

use rusty_core_codec::{
    nas::sm::SmCause,
    ngap::{
        Cause, CauseRadioNetwork, ModifyResponseTransfer, NotifyTransfer, SetupFailureTransfer,
        SetupRequestTransfer, Transfer,
    },
    sbi::{
        Request, RequestId,
        namf::{self, N1N2MessageTransfer},
        npcf::{
            self, Counting, CreateSmPolicy, DeleteSmPolicy, Monitoring, SessionRule, SmPolicy,
            SmPolicyRef, UpdateNotify, Used,
        },
        nsmf::{SmContextRef, ToGnb, Updated},
    },
    session::SessionType,
};
use rusty_core_node::{Ctx, NodeId, Time};
use rusty_core_types::Qfi;
use serde::{Deserialize, Serialize};

use super::{Asker, DataSession, Stage};
use crate::{
    ChangeFailure, Event, NotSent, OwnFlow, Smf, Timer,
    flows::{AtUpf, Numbers, OtherFlows},
    policy::{Decision, Refusal, Terms},
    rules::{self, PlaneChange},
};

/// T3591 (TS 24.501 §10.3).
const PHONE_TIMEOUT: Duration = Duration::from_secs(16);
/// At this expiry the SMF gives up, instead of sending the command again (TS 24.501 §6.3.2.5
/// a).
const LAST_EXPIRY: u8 = 5;

/// What the PCF decided about a session. Without a PCF there is none, and a session stays as it
/// was set up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Policy {
    /// The name that the PCF gave it.
    pub(super) reference: SmPolicyRef,
    /// What the phone, the gNB and the UPF go by.
    terms: Terms,
    /// What they should go by.
    wanted: Terms,
    /// Whether the PCF wants nothing to pass.
    pub(super) is_stopped: bool,
    /// Whether the UPF lets packets pass, or will.
    pub(super) has_open_gates: bool,
    /// How the PCF wants the usage counted, if at all.
    pub(super) monitoring: Option<Monitoring>,
    /// Whether the phone or the gNB may know something else than `terms`, because a change was
    /// not finished.
    is_unsure: bool,
    /// The flows that the phone or the gNB may know, also from changes that were not finished.
    told: Numbers,
    /// The flows for which the gNB of the phone has no room. They are left out until the PCF decides anew,
    /// or a gNB sets the session up.
    #[serde(default)]
    refused: Numbers,
    /// The flows for which it has no more room than for what they had before (TS 38.413 §8.2.3.2), which they
    /// keep for as long.
    #[serde(default)]
    unchanged: Numbers,
    /// The flows whose guaranteed rate the gNB said that it cannot keep.
    #[serde(default)]
    not_kept: Numbers,
    pub(super) at_upf: AtUpf,
    /// The newest notice of the PCF that arrived.
    last_notice: Option<RequestId>,
    /// Only while the session is active.
    modification: Option<Modification>,
    /// How many commands the phone still answers although the SMF gave them up.
    outdated: u8,
}

/// What the PCF decided about a session that does not have its policy yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Notice {
    id: RequestId,
    policy: SmPolicyRef,
    decision: Decision,
    is_stopped: bool,
    counting: Option<Counting>,
}

/// A change that is under way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Modification {
    /// Whether the UPF has to answer first. Until then, neither the phone nor the gNB knows of it.
    waits_for_upf: bool,
    /// The first request to the AMF about it. What answers an earlier one says nothing about it, also
    /// if the AMF got that one late and passed it on only now.
    first: RequestId,
    /// What the session will be like.
    terms: Terms,
    /// Whether the phone still has to say that it is done.
    phone: bool,
    /// The same for the gNB.
    gnb: bool,
    expiries: u8,
    /// Why the gNB refused the last request, if it said that the phone goes to another one.
    #[serde(default)]
    refused: Option<Cause>,
}

impl Policy {
    fn new(reference: SmPolicyRef, terms: Terms) -> Self {
        Self {
            reference,
            told: terms.flows.numbers(),
            at_upf: AtUpf::both(&terms.flows),
            wanted: terms.clone(),
            terms,
            is_stopped: false,
            has_open_gates: true,
            monitoring: None,
            is_unsure: false,
            refused: Numbers::default(),
            unchanged: Numbers::default(),
            not_kept: Numbers::default(),
            last_notice: None,
            modification: None,
            outdated: 0,
        }
    }

    /// Whether the phone and the gNB are being told about a change.
    pub(super) const fn is_changing(&self) -> bool {
        self.modification.is_some()
    }

    /// What the SMF reports about the flows besides the ordinary one, without those that the gNB refused.
    pub(super) fn own_flows(&self) -> Vec<OwnFlow> {
        self.terms.flows.except(self.refused).report()
    }

    /// The flows of the session that are not among these.
    pub(super) fn missing(&self, flows: &[Qfi]) -> Numbers {
        let there = Numbers::of(flows.iter().copied());
        self.terms.flows.numbers().except(there)
    }

    /// What the session should be like where the phone is.
    fn target(&self) -> Terms {
        let mut terms = self.wanted.clone();
        if self.unchanged != Numbers::default() {
            terms.flows = terms.flows.keeping(self.unchanged, &self.terms.flows);
        }
        if self.refused != Numbers::default() {
            terms.flows = terms.flows.except(self.refused);
        }
        terms
    }

    /// Whatever goes on with the session now comes first. The change starts again after that.
    pub(super) fn abort(&mut self) {
        self.modification = None;
        self.outdated = 0;
    }

    /// The same if the phone stays where it is. So it still answers the command.
    pub(super) fn abort_at_same_gnb(&mut self) {
        let change = self.modification.take();
        // The phone did not get a command that the gNB refused because of a handover.
        let owes_nothing =
            change.is_none_or(|it| !it.phone || it.waits_for_upf || it.refused.is_some());
        self.outdated = self.outdated.saturating_add((!owes_nothing).into());
    }
}

impl Smf {
    /// Asks the PCF what a session may do, if there is one (TS 23.502 §4.3.2.2.1, step 7b).
    /// Returns whether an answer follows.
    pub(super) fn ask_for_policy(
        &mut self,
        id: SmContextRef,
        terms: &Terms,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let session = self.data_sessions.contexts.get(&id);
        let Some((pcf, session)) = self.config.pcf.zip(session) else {
            return false;
        };
        let operation = CreateSmPolicy {
            supi: session.supi,
            session: session.session,
            session_type: SessionType::Ipv4,
            slice: session.slice,
            dnn: session.dnn.clone(),
            plmn: session.plmn,
            subscribed: SessionRule {
                ambr: terms.ambr,
                default_qos: terms.qos,
            },
            notify: id,
            originated: ctx.now().since(Time::ZERO),
            recovery_time: self.recovery_time,
        };
        let request = |id| npcf::Message::CreateSmPolicy(Request { id, operation }).into();
        // The PCF can know the session although its answer is lost. So this goes on also if the session
        // ends meanwhile, and then the answer names what the PCF has to forget.
        let question = self.tell_until_answered(pcf, request, ctx);
        self.wait_for(id, pcf, question);
        true
    }

    pub(crate) fn receive_npcf(
        &mut self,
        from: NodeId,
        message: npcf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if self.config.pcf != Some(from) {
            return ctx.emit(|| Event::Ignored);
        }
        self.peers.learn(from, message.overload(), ctx.now());
        match message {
            npcf::Message::CreateSmPolicyResponse(response) => {
                self.was_answered(from, response.id, ctx);
                match (self.answer_to(from, response.id), response.result) {
                    (Some(id), result) => self.policy_answered(id, result, ctx),
                    // Nobody waits for it any more, so nobody would ever delete it. But the
                    // answer that a session goes by can arrive twice.
                    (None, Ok(policy)) if !self.goes_by(policy.reference) => {
                        self.delete_policy(policy.reference, Vec::new(), ctx);
                    }
                    (None, _) => {}
                }
            }
            npcf::Message::UpdateNotify(request) => {
                let result = self.policy_changed(&request, ctx);
                let context = request.operation.context;
                let response = npcf::Message::UpdateNotifyResponse(request.respond(result));
                ctx.send(from, response.into());
                self.apply_policy(context, ctx);
            }
            npcf::Message::UpdateSmPolicyResponse(response) => {
                self.report_answered(from, &response, ctx);
            }
            npcf::Message::DeleteSmPolicyResponse(response) => {
                self.was_answered(from, response.id, ctx);
            }
            npcf::Message::CreateSmPolicy(_)
            | npcf::Message::UpdateSmPolicy(_)
            | npcf::Message::UpdateNotifyResponse(_)
            | npcf::Message::DeleteSmPolicy(_)
            | npcf::Message::CreateAmPolicy(_)
            | npcf::Message::CreateAmPolicyResponse(_)
            | npcf::Message::UpdateAmPolicy(_)
            | npcf::Message::UpdateAmPolicyResponse(_)
            | npcf::Message::DeleteAmPolicy(_)
            | npcf::Message::DeleteAmPolicyResponse(_) => ctx.emit(|| Event::Ignored),
        }
    }

    /// Whether a session has this policy.
    fn goes_by(&self, reference: SmPolicyRef) -> bool {
        let mut sessions = self.data_sessions.contexts.values();
        sessions.any(|session| {
            let policy = session.policy.as_deref();
            policy.is_some_and(|policy| policy.reference == reference)
        })
    }

    /// The PCF says what a new session may do.
    fn policy_answered(
        &mut self,
        id: SmContextRef,
        result: Result<SmPolicy, npcf::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get_mut(&id);
        let Some(session) = session else {
            return;
        };
        let Stage::Authorizing {
            create,
            terms,
            newer,
        } = &mut session.stage
        else {
            return;
        };
        let (create, terms, newer) = (*create, terms.clone(), newer.take());
        let terms = match result {
            Ok(SmPolicy {
                reference,
                decision,
                is_stopped,
                monitoring: first,
                flows,
            }) => {
                let newer = newer.filter(|notice| notice.policy == reference);
                let last_notice = newer.as_ref().map(|notice| notice.id);
                let counting = newer.as_ref().and_then(|notice| notice.counting);
                let decision = Decision {
                    session: decision,
                    flows,
                };
                let (decision, is_stopped) = newer.map_or((decision, is_stopped), |notice| {
                    (notice.decision, notice.is_stopped)
                });
                let decided = terms.with(decision, &terms, Numbers::default());
                // Also if the SMF cannot do that, because then the PCF has to forget it.
                let mut policy = Policy::new(reference, decided.clone().unwrap_or(terms));
                policy.last_notice = last_notice;
                policy.monitoring = counting.map_or(first, |counting| {
                    let latest = first.into_iter().chain(counting.monitoring);
                    latest.max_by_key(|monitoring| monitoring.number)
                });
                policy.is_stopped = is_stopped;
                session.policy = Some(Box::new(policy));
                decided.ok_or_else(Refusal::unusable_policy)
            }
            Err(error) => Err(Refusal::by_pcf(error)),
        };
        self.go_on_with(id, create, terms, ctx);
    }

    /// The PCF decided anew. The SMF does that at once, or when the session allows it (TS 29.512
    /// §4.2.3.2, note). That can arrive before the answer to its question, on which it then waits, and
    /// after what the PCF decided later, which counts then.
    fn policy_changed(
        &mut self,
        notice: &Request<UpdateNotify>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), npcf::Error> {
        let (id, update) = (notice.id, &notice.operation);
        let SmPolicyRef { supi, session, .. } = update.policy;
        let decision = Decision {
            session: update.decision,
            flows: update.flows.clone(),
        };
        let known = self.data_sessions.contexts.get_mut(&update.context);
        let known = known.filter(|known| (known.supi, known.session) == (supi, session));
        let session = known.ok_or(npcf::Error::ResourceContextNotFound)?;
        if let Stage::Authorizing { terms, newer, .. } = &mut session.stage {
            if newer.as_ref().is_some_and(|newer| newer.id > id) {
                return Ok(());
            }
            let decided = terms.with(decision.clone(), terms, Numbers::default());
            decided.ok_or(npcf::Error::RulePermanentError)?;
            // It may say nothing about counting, although an earlier one did.
            let earlier = newer.as_ref().and_then(|newer| newer.counting);
            *newer = Some(Box::new(Notice {
                id,
                policy: update.policy,
                decision,
                is_stopped: update.is_stopped,
                counting: update.counting.or(earlier),
            }));
            return Ok(());
        }
        let policy = session.policy.as_deref_mut();
        let policy = policy.filter(|policy| policy.reference == update.policy);
        let policy = policy.ok_or(npcf::Error::ResourceContextNotFound)?;
        if policy.last_notice > Some(id) {
            return Ok(());
        }
        policy.last_notice = Some(id);
        let wanted = policy.wanted.with(decision, &policy.terms, policy.told);
        policy.wanted = wanted.ok_or(npcf::Error::RulePermanentError)?;
        policy.refused = Numbers::default();
        policy.unchanged = Numbers::default();
        policy.is_stopped = update.is_stopped;
        self.change_gates(update.context, ctx);
        if let Some(Counting { monitoring }) = update.counting {
            self.count_until(update.context, monitoring, ctx);
        }
        Ok(())
    }

    /// Makes the PCF forget a session (TS 23.502 §4.3.4.2, step 12).
    /// `used` is what the session used since the last report, if that was counted.
    pub(super) fn delete_policy(
        &mut self,
        policy: SmPolicyRef,
        used: Vec<Used>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(pcf) = self.config.pcf else {
            return;
        };
        let operation = DeleteSmPolicy { policy, used };
        let request = |id| npcf::Message::DeleteSmPolicy(Request { id, operation }).into();
        self.tell_until_answered(pcf, request, ctx);
    }

    /// Changes the session if the PCF wants something else than what it has, and if nothing else
    /// goes on with it.
    pub(super) fn apply_policy(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let Some((session, policy)) = self.active(id) else {
            return;
        };
        let target = policy.target();
        let is_done = target == policy.terms && !policy.is_unsure;
        if is_done || policy.modification.is_some() || session.handover.is_some() {
            return;
        }
        let has_other_flows = target.flows != policy.terms.flows;
        let plane = session.anchor();
        let mut modification = Modification {
            waits_for_upf: false,
            first: self.data_sessions.next_request(),
            terms: target,
            phone: true,
            gnb: true,
            expiries: 0,
            refused: None,
        };
        let flows = AtUpf::between(&policy.terms.flows, &modification.terms.flows);
        // The command of a change that a handover ended can still arrive.
        let flows = flows.keeping(&policy.at_upf, policy.told);
        if self.use_flows(id, flows, ctx).is_err() {
            return self.user_plane_failed(id, SmCause::NetworkFailure, ctx);
        }
        if has_other_flows && plane.is_some_and(|seid| self.is_changing_plane(seid)) {
            modification.waits_for_upf = true;
            let session = self.data_sessions.contexts.get_mut(&id);
            if let Some(policy) = session.and_then(|session| session.policy.as_deref_mut()) {
                // The PCF may decide anew before the phone hears of these, so no others get their numbers.
                policy.told = policy.told.and(modification.terms.flows.numbers());
                policy.modification = Some(modification);
            }
            return;
        }
        self.send_change(id, modification, ctx);
    }

    /// The UPF has done all that it was asked, so the phone and the gNB can hear of a change that waited for that.
    pub(super) fn upf_is_ready(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        // Only the one at the data network has to do something about flows.
        let anchor = self.active(id).and_then(|(session, _)| session.anchor());
        if anchor.is_some_and(|seid| self.is_changing_plane(seid)) {
            return;
        }
        let waiting = self.modification(id).filter(|it| it.waits_for_upf);
        if let Some(modification) = waiting.cloned() {
            let first = self.data_sessions.next_request();
            let modification = Modification {
                waits_for_upf: false,
                first,
                ..modification
            };
            self.send_change(id, modification, ctx);
        }
    }

    /// Has the UPF use these flows, unless it does already (TS 23.502 §4.3.3.2, steps 2a and 12a).
    fn use_flows(
        &mut self,
        id: SmContextRef,
        flows: AtUpf,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), NotSent> {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return Err(NotSent::UnknownSession);
        };
        let policy = session.policy.as_deref();
        if policy.is_none_or(|policy| policy.at_upf == flows) {
            return Ok(());
        }
        let seid = session.anchor().ok_or(NotSent::UnknownSession)?;
        let tunnel = session.tunnel_to_anchor();
        let Some(policy) = session.policy.as_deref_mut() else {
            return Ok(());
        };
        let plane = self.data_sessions.user_planes.get(&seid);
        let plane = plane.ok_or(NotSent::UnknownSession)?;
        let monitoring = self.data_sessions.counting.monitoring(seid);
        let change = OtherFlows {
            before: mem::replace(&mut policy.at_upf, flows.clone()),
            after: flows,
            address: plane.address.ok_or(NotSent::UnknownSession)?,
            dnn: plane.dnn.clone(),
            tunnel: tunnel.ok_or(NotSent::UnknownSession)?,
            ambr: policy.terms.ambr,
            monitoring,
            is_open: policy.has_open_gates,
        };
        self.change_plane(seid, PlaneChange::Flows(Box::new(change)), ctx)
    }

    fn active(&self, id: SmContextRef) -> Option<(&DataSession, &Policy)> {
        let session = self.data_sessions.contexts.get(&id)?;
        let policy = session.policy.as_deref()?;
        (session.stage == Stage::Active).then_some((session, policy))
    }

    /// Whether this is about the change that is under way, and not about one that ended.
    fn is_about_change(&self, id: SmContextRef, update: Asker) -> bool {
        let modification = self.modification(id);
        modification.is_some_and(|it| !it.waits_for_upf && update.after >= Some(it.first))
    }

    /// The change that is under way.
    fn modification(&self, id: SmContextRef) -> Option<&Modification> {
        self.active(id)?.1.modification.as_ref()
    }

    /// Steps 3b to 5: tells the phone and the gNB, unless they are done.
    fn send_change(
        &mut self,
        id: SmContextRef,
        modification: Modification,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let timer = ctx.set_timer(PHONE_TIMEOUT, Timer::DataSession(id));
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        if let Some(old) = session.timer.replace(timer) {
            ctx.cancel_timer(old);
        }
        let Some(policy) = session.policy.as_deref_mut() else {
            return;
        };
        policy.is_unsure = true;
        policy.told = policy.told.and(modification.terms.flows.numbers());
        let Modification {
            terms, phone, gnb, ..
        } = &modification;
        let command = phone.then(|| rules::modification_command(terms, policy.told));
        let gnb = gnb.then(|| rules::modify_request(terms, policy.told).encode().ok());
        policy.modification = Some(modification);
        let nas = command.map(|command| session.message(None, command));
        let operation = N1N2MessageTransfer {
            supi: session.supi,
            session: session.session,
            context: id,
            slice: session.slice,
            nas: nas.flatten(),
            gnb: gnb.flatten().map(ToGnb::Modify),
            // It gets the change when it comes back.
            skip_if_idle: true,
            notify: None,
            recovery_time: self.recovery_time,
        };
        let amf = session.amf;
        // If the AMF cannot pass it on, the timer has the SMF try again, or the AMF says that the
        // phone lost its connection.
        let request = |id| namf::Message::N1N2MessageTransfer(Request { id, operation }).into();
        self.tell(amf, request, ctx);
    }

    /// The gNB changed the session (TS 38.413 §8.2.3.2), and has passed the command on.
    pub(super) fn gnb_modified(
        &mut self,
        id: SmContextRef,
        update: Asker,
        transfer: &Transfer,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.answer_update(update, Ok(Updated::default()), ctx);
        if !self.is_about_change(id, update) {
            return;
        }
        let response = ModifyResponseTransfer::decode(&transfer.0).ok();
        match response {
            Some(response) if response.failed_flows.is_empty() => {
                self.changed_by(id, |modification| modification.gnb = false, ctx);
            }
            Some(response) if self.can_leave_out(id, &response.failed_flows) => {
                self.leave_out(id, &response.failed_flows, true, ctx);
            }
            // Without its ordinary flow, a session is of no use. The phone may follow the command nevertheless.
            _ => self.keep_terms(id, ChangeFailure::Gnb(None), true, ctx),
        }
    }

    /// The gNB let flows of a session go by itself (TS 38.413 §8.2.4.2, TS 23.502 §4.3.3.2, step 1e).
    pub(super) fn flows_let_go(
        &mut self,
        id: SmContextRef,
        update: Asker,
        transfer: &Transfer,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.answer_update(update, Ok(Updated::default()), ctx);
        let notice = NotifyTransfer::decode(&transfer.0).unwrap_or_default();
        if !notice.released.is_empty() {
            self.leave_out(id, &notice.released, false, ctx);
        }
        self.note_guarantees(id, &notice.kept, ctx);
    }

    /// Whether a gNB keeps guaranteed rates, if nobody has said so yet.
    fn note_guarantees(&mut self, id: SmContextRef, kept: &[(Qfi, bool)], ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        let Some(policy) = &mut session.policy else {
            return;
        };
        // The PCF does not hear of it (#1083), which is up to the SMF (TS 23.501 §5.7.2.4.1a).
        for (flow, is_kept) in kept.iter().copied() {
            let known = policy.wanted.flows.get(flow);
            if let Some(rule) = known.filter(|rule| rule.notifies) {
                let this = Numbers::of([flow]);
                policy.not_kept = policy.not_kept.except(this);
                if !is_kept {
                    policy.not_kept = policy.not_kept.and(this);
                }
                ctx.emit(|| Event::GuaranteeChanged {
                    supi: session.supi,
                    session: session.session,
                    name: rule.id.clone(),
                    flow,
                    is_kept,
                });
            }
        }
    }

    /// Whether the change goes on without these flows.
    fn can_leave_out(&self, id: SmContextRef, flows: &[(Qfi, Cause)]) -> bool {
        let own = self.modification(id).map(|it| it.terms.flows.numbers());
        own.is_some_and(|own| flows.iter().all(|(flow, _)| own.has(*flow)))
    }

    /// The gNB does not serve some flows. So their packets go in the ordinary one, which the UPF and the
    /// phone have to know (TS 23.502 §4.3.2.2.1, step 14). The PCF does not hear of it (#1083).
    /// If this answers a change, flows that the session had before stay as they were.
    fn leave_out(
        &mut self,
        id: SmContextRef,
        flows: &[(Qfi, Cause)],
        is_answer: bool,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get_mut(&id);
        let policy = session.and_then(|session| session.policy.as_deref_mut());
        let Some(policy) = policy else { return };
        let named = refused_flows(flows);
        let had = named.common(policy.terms.flows.numbers());
        // If it refuses even what they had, it does not have them. It can have followed a command since that it was
        // the only one to hear of.
        let asked = policy.modification.as_ref().map(|it| &it.terms.flows);
        let same = policy.terms.flows.for_gnb();
        let same = same.filter(|flow| asked.is_some_and(|it| it.for_gnb().any(|it| it == *flow)));
        let had = had
            .except(policy.unchanged)
            .except(Numbers::of(same.map(|flow| flow.id)));
        let unchanged = if is_answer { had } else { Numbers::default() };
        policy.unchanged = policy.unchanged.except(named).and(unchanged);
        policy.refused = policy.refused.and(named.except(unchanged));
        let is_under_way = policy.modification.as_ref();
        let is_under_way = is_under_way.is_some_and(|it| it.terms != policy.target());
        if is_under_way {
            // The phone may follow the command nevertheless.
            self.stop_passed_change(id, ctx);
            if let Some(session) = self.data_sessions.contexts.get(&id) {
                let (supi, session) = (session.supi, session.session);
                ctx.emit(|| Event::DataSessionNotChanged {
                    supi,
                    session,
                    reason: ChangeFailure::Gnb(flows.first().map(|(_, cause)| *cause)),
                });
            }
        }
        self.apply_policy(id, ctx);
    }

    /// A gNB has the session now, but not these flows. So the session changes as soon as it is active.
    /// It can keep the rates of the others, whatever another gNB said (TS 23.501 §5.7.2.4.1a).
    pub(super) fn gnb_took(&mut self, id: SmContextRef, refused: Numbers, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get_mut(&id);
        if let Some(policy) = session.and_then(|session| session.policy.as_deref_mut()) {
            policy.refused = refused;
            policy.unchanged = Numbers::default();
            let not_kept =
                core::mem::take(&mut policy.not_kept).common(policy.terms.flows.numbers());
            let kept: Vec<_> = not_kept
                .except(refused)
                .iter()
                .map(|flow| (flow, true))
                .collect();
            self.note_guarantees(id, &kept, ctx);
        }
    }

    /// The gNB did not, so the phone knows nothing of it (TS 24.501 §6.3.2.5 e and f).
    pub(super) fn gnb_not_modified(
        &mut self,
        id: SmContextRef,
        update: Asker,
        transfer: &Transfer,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.answer_update(update, Ok(Updated::default()), ctx);
        if !self.is_about_change(id, update) {
            return;
        }
        let failure = SetupFailureTransfer::decode(&transfer.0).ok();
        let cause = failure.map(|failure| failure.cause);
        let is_gone = cause == Some(Cause::RadioNetwork(CauseRadioNetwork::UnknownPduSessionId));
        let Some(modification) = self.modification(id) else {
            return;
        };
        // An earlier command may have reached the phone.
        let is_repeated = modification.expiries > 0;
        if is_gone {
            // The change starts again when the phone comes back. The AMF may have said already that
            // this gNB does not have the session any more.
            return self.stop_change(id, ctx);
        }
        if is_handover(cause) {
            // The change starts again at the new gNB, or once the phone stays. If the SMF does not hear
            // of either, for example because the AMF refused the handover at once, the timer has it try
            // again a limited number of times (TS 23.502 §4.9.1.2.1, §4.9.1.3.1).
            let session = self.data_sessions.contexts.get_mut(&id);
            let policy = session.and_then(|session| session.policy.as_deref_mut());
            if let Some(modification) = policy.and_then(|policy| policy.modification.as_mut()) {
                modification.refused = cause;
            }
            return;
        }
        self.keep_terms(id, ChangeFailure::Gnb(cause), is_repeated, ctx);
    }

    /// TS 24.501 §6.3.2.3.
    pub(super) fn phone_modified(
        &mut self,
        id: SmContextRef,
        update: Asker,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.answer_update(update, Ok(Updated::default()), ctx);
        self.changed_by(id, |modification| modification.phone = false, ctx);
    }

    /// The phone keeps the session as it was (TS 24.501 §6.3.2.4). The gNB may have changed it.
    pub(super) fn phone_not_modified(
        &mut self,
        id: SmContextRef,
        update: Asker,
        cause: SmCause,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.answer_update(update, Ok(Updated::default()), ctx);
        self.keep_terms(id, ChangeFailure::Phone(cause), true, ctx);
    }

    /// Whether the phone was told to change the session and can answer that with this.
    pub(super) fn is_changing(&self, id: SmContextRef, update: Asker) -> bool {
        self.is_about_change(id, update) && self.modification(id).is_some_and(|it| it.phone)
    }

    /// Whether the next answer of the phone is for a command that the SMF has given up.
    pub(super) fn awaits_outdated(&self, id: SmContextRef) -> bool {
        let session = self.data_sessions.contexts.get(&id);
        let policy = session.and_then(|session| session.policy.as_deref());
        policy.is_some_and(|policy| policy.outdated > 0)
    }

    /// The phone answered a command that the SMF has given up. That changes nothing.
    pub(super) fn phone_answered_outdated(
        &mut self,
        id: SmContextRef,
        update: Asker,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get_mut(&id);
        if let Some(policy) = session.and_then(|session| session.policy.as_deref_mut()) {
            policy.outdated = policy.outdated.saturating_sub(1);
        }
        self.answer_update(update, Ok(Updated::default()), ctx);
    }

    /// The SMF gives a command up that the gNB has passed on, so the phone still answers it.
    fn stop_passed_change(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        if self.modification(id).is_none() {
            return;
        }
        let session = self.data_sessions.contexts.get_mut(&id);
        let Some(session) = session else { return };
        if let Some(timer) = session.timer.take() {
            ctx.cancel_timer(timer);
        }
        if let Some(policy) = session.policy.as_deref_mut() {
            policy.abort_at_same_gnb();
        }
    }

    /// Goes on once both are done (steps 12 and 13).
    fn changed_by(
        &mut self,
        id: SmContextRef,
        note: impl FnOnce(&mut Modification),
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(mut modification) = self.modification(id).cloned() else {
            return;
        };
        note(&mut modification);
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        let Some(policy) = session.policy.as_deref_mut() else {
            return;
        };
        if modification.phone || modification.gnb {
            policy.modification = Some(modification);
            return;
        }
        let terms = modification.terms;
        let before = mem::replace(&mut policy.terms, terms.clone());
        policy.told = terms.flows.numbers();
        policy.not_kept = policy.not_kept.common(policy.told);
        policy.is_unsure = false;
        let for_gnb = session.for_gnb.as_ref();
        session.for_gnb = for_gnb.and_then(|for_gnb| with_terms(for_gnb, &terms));
        let (supi, number, plane) = (session.supi, session.session, session.anchor());
        self.stop_change(id, ctx);
        let flows = AtUpf::both(&terms.flows);
        let mut told = self.use_flows(id, flows, ctx);
        if before != terms {
            let planes = &self.data_sessions.user_planes;
            let plane = plane.filter(|_| !terms.flows.is_empty());
            let address = plane.and_then(|seid| planes.get(&seid)?.address);
            ctx.emit(|| Event::DataSessionChanged {
                supi,
                session: number,
                ambr: terms.ambr,
                five_qi: terms.qos.five_qi,
                priority: terms.qos.priority,
                address,
                flows: terms.flows.report(),
            });
        }
        if before.ambr != terms.ambr {
            let change = PlaneChange::Limits(terms.ambr, !terms.flows.is_empty());
            let plane = plane.ok_or(NotSent::UnknownSession);
            told = told.and(plane.and_then(|seid| self.change_plane(seid, change, ctx)));
        }
        if told.is_err() {
            return self.user_plane_failed(id, SmCause::NetworkFailure, ctx);
        }
        // The PCF may have decided something else since.
        self.apply_policy(id, ctx);
    }

    /// Ends the procedure, whatever became of it. If there is none, the timer is for something else.
    pub(super) fn stop_change(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        if self.modification(id).is_none() {
            return;
        }
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        if let Some(timer) = session.timer.take() {
            ctx.cancel_timer(timer);
        }
        if let Some(policy) = session.policy.as_deref_mut() {
            policy.modification = None;
        }
    }

    /// Gives a change up, unless the PCF wants another one since. If somebody may have followed
    /// it, both are told how the session was before.
    fn keep_terms(
        &mut self,
        id: SmContextRef,
        reason: ChangeFailure,
        is_unsure: bool,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(modification) = self.modification(id).cloned() else {
            return;
        };
        if matches!(reason, ChangeFailure::Gnb(None)) {
            self.stop_passed_change(id, ctx);
        } else {
            self.stop_change(id, ctx);
        }
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        let (supi, number) = (session.supi, session.session);
        let Some(policy) = session.policy.as_deref_mut() else {
            return;
        };
        ctx.emit(|| Event::DataSessionNotChanged {
            supi,
            session: number,
            reason,
        });
        if policy.target() == modification.terms {
            // If even what the session had before is refused, nothing helps.
            policy.is_unsure = is_unsure && modification.terms != policy.terms;
            policy.wanted = policy.terms.clone();
            // Otherwise, the phone may still use the others until it has confirmed.
            let flows = (!policy.is_unsure).then(|| AtUpf::both(&policy.terms.flows));
            if flows.is_some_and(|flows| self.use_flows(id, flows, ctx).is_err()) {
                return self.user_plane_failed(id, SmCause::NetworkFailure, ctx);
            }
        }
        self.apply_policy(id, ctx);
    }

    /// T3591 expired (TS 24.501 §6.3.2.5 a).
    pub(super) fn change_is_late(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let Some(mut modification) = self.modification(id).cloned() else {
            return;
        };
        modification.expiries += 1;
        let refused = modification.refused.take();
        // If an earlier command got no answer either, none comes any more.
        if let Some(session) = self.data_sessions.contexts.get_mut(&id)
            && let Some(policy) = session.policy.as_deref_mut()
        {
            policy.outdated = 0;
        }
        if modification.expiries < LAST_EXPIRY {
            return self.send_change(id, modification, ctx);
        }
        // The change starts again when the phone is back, or when the PCF decides anew.
        self.stop_change(id, ctx);
        if let Some(session) = self.data_sessions.contexts.get(&id) {
            let (supi, session) = (session.supi, session.session);
            ctx.emit(|| Event::DataSessionNotChanged {
                supi,
                session,
                reason: refused.map_or(ChangeFailure::Silence, |cause| {
                    ChangeFailure::Gnb(Some(cause))
                }),
            });
        }
    }
}

/// The numbers of the flows that a gNB does not serve.
pub(super) fn refused_flows(flows: &[(Qfi, Cause)]) -> Numbers {
    Numbers::of(flows.iter().map(|(flow, _)| *flow))
}

/// What a gNB needs to set the session up from now on.
fn with_terms(for_gnb: &Transfer, terms: &Terms) -> Option<Transfer> {
    let uplink = SetupRequestTransfer::decode(&for_gnb.0).ok()?.uplink;
    rules::setup_request(terms, uplink).encode().ok()
}

/// Whether a gNB says that the phone goes to another one.
pub(super) const fn is_handover(cause: Option<Cause>) -> bool {
    matches!(
        cause,
        Some(Cause::RadioNetwork(
            CauseRadioNetwork::NgIntraSystemHandoverTriggered
                | CauseRadioNetwork::XnHandoverTriggered
        ))
    )
}
