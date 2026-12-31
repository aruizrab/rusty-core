//! What a phone may do in total: how much all its data sessions may use together (UE-AMBR, TS
//! 23.501 §5.7.2.6). The subscription says it, or the PCF, if there is one (TS 29.507).
//!
//! No message to the phone depends on it, and the gNB needs it with the first data session. So the
//! phone is accepted without waiting for the PCF. Until it answers, the subscription counts, which
//! also holds if it never does.

use alloc::collections::BTreeMap;

use rusty_core_codec::{
    ngap::{
        AmfUeNgapId, UeContextModificationFailure, UeContextModificationRequest,
        UeContextModificationResponse,
    },
    sbi::{
        self, RequestId,
        npcf::{
            self, AmError, AmPolicy, AmPolicyRef, CreateAmPolicy, DeleteAmPolicy, UpdateAmPolicy,
        },
    },
    session::{Ambr, SliceRates},
};
use rusty_core_node::{Ctx, NodeId, Time};
use rusty_core_types::{Snssai, Supi};
use serde::{Deserialize, Serialize};

use crate::{Amf, Event, Message, n2::send_ngap, phones::ToldLimit};

/// What the AMF knows about it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Policies {
    /// The limits in the subscriptions, if there is no PCF. That needs much less memory for each
    /// phone.
    subscribed: BTreeMap<Supi, Ambr>,
    /// Every registered phone, if there is one.
    by_supi: BTreeMap<Supi, Policy>,
    questions: BTreeMap<RequestId, Supi>,
    /// The most of each phone in some slices, for those whose subscription has that (UE-Slice-MBR, TS 23.501
    /// §5.15.13).
    #[serde(default)]
    slice_rates: BTreeMap<Supi, SliceRates>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Policy {
    /// What counts now, unless a notice arrived before the answer to the question.
    limit: Option<Ambr>,
    /// The last question to the PCF, if that has no answer yet.
    question: Option<RequestId>,
    /// How the PCF names the phone.
    reference: Option<AmPolicyRef>,
    /// The newest notice of the PCF that arrived, also if it overtook the answer to the question.
    last_notice: Option<Notice>,
}

/// What the PCF decided later about a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Notice {
    id: RequestId,
    policy: AmPolicyRef,
    ue_ambr: Option<Ambr>,
}

impl Policy {
    /// What counts now. The answer to the question may be lost, so a notice does not wait for it.
    /// If that is about an older policy, the answer puts it right.
    fn limit(&self) -> Option<Ambr> {
        let notice = self.last_notice.filter(|_| self.reference.is_none());
        notice.and_then(|notice| notice.ue_ambr).or(self.limit)
    }

    /// How the PCF names the phone, as far as the AMF has heard of it.
    fn name(&self) -> Option<AmPolicyRef> {
        let notice = self.last_notice.map(|notice| notice.policy);
        self.reference.or(notice)
    }

    /// The PCF decided anew. That can arrive before the answer to the question, and after what the
    /// PCF decided later, which counts then.
    fn change(&mut self, notice: Notice) -> Result<(), AmError> {
        let is_known = match self.reference {
            Some(reference) => reference == notice.policy,
            None => self.question.is_some(),
        };
        if !is_known {
            return Err(AmError::ResourceContextNotFound);
        }
        if self.last_notice.is_none_or(|last| last.id <= notice.id) {
            self.last_notice = Some(notice);
            if self.reference.is_some() {
                self.limit = notice.ue_ambr.or(self.limit);
            }
        }
        Ok(())
    }

    /// The PCF answers the question.
    fn decide(&mut self, answer: AmPolicy) {
        self.reference = Some(answer.reference);
        let newer = self.last_notice;
        let newer = newer.filter(|notice| notice.policy == answer.reference);
        self.last_notice = newer;
        let newer = newer.and_then(|notice| notice.ue_ambr);
        self.limit = newer.or(answer.ue_ambr).or(self.limit);
    }
}

impl Policies {
    fn limit(&self, supi: Supi) -> Option<Ambr> {
        match self.by_supi.get(&supi) {
            Some(policy) => policy.limit(),
            None => self.subscribed.get(&supi).copied(),
        }
    }
}

impl Amf {
    /// The UDM said what the subscription allows. What the PCF decided earlier still counts.
    pub(crate) fn keep_subscribed_limits(
        &mut self,
        id: AmfUeNgapId,
        limit: Option<Ambr>,
        slice_rates: Option<SliceRates>,
    ) {
        let Some(supi) = self.phones.supi(id) else {
            return;
        };
        match slice_rates {
            Some(rates) => self.policies.slice_rates.insert(supi, rates),
            None => self.policies.slice_rates.remove(&supi),
        };
        if self.config.pcf.is_none() {
            match limit {
                Some(limit) => self.policies.subscribed.insert(supi, limit),
                None => self.policies.subscribed.remove(&supi),
            };
            return;
        }
        let policy = self.policies.by_supi.entry(supi).or_default();
        if policy.reference.is_none() {
            policy.limit = limit;
        }
    }

    /// Asks the PCF what a phone may do that gets these slices, unless it said that already
    /// (TS 23.502 §4.2.2.2.2, step 16, and §4.16.1.2).
    pub(crate) fn ask_policy(
        &mut self,
        id: AmfUeNgapId,
        allowed_slices: &[Snssai],
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (Some(pcf), Some(supi)) = (self.config.pcf, self.phones.supi(id)) else {
            return;
        };
        let policy = self.policies.by_supi.entry(supi).or_default();
        if policy.reference.is_some() {
            return;
        }
        let question = self.phones.new_question();
        // An earlier one may be lost.
        if let Some(old) = policy.question.replace(question) {
            self.policies.questions.remove(&old);
        }
        self.policies.questions.insert(question, supi);
        let operation = CreateAmPolicy {
            supi,
            plmn: self.config.guami.plmn,
            guami: self.config.guami,
            allowed_slices: allowed_slices.to_vec(),
            ue_ambr: policy.limit,
            originated: ctx.now().since(Time::ZERO),
            recovery_time: self.recovery_time,
        };
        let request = sbi::Request {
            id: question,
            operation,
        };
        let request = npcf::Message::CreateAmPolicy(request);
        ctx.send(pcf, Message::Npcf(request));
    }

    pub(crate) fn receive_npcf(
        &mut self,
        pcf: NodeId,
        message: npcf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match message {
            npcf::Message::CreateAmPolicyResponse(response) => {
                self.policy_answered(response.id, response.result, ctx);
            }
            npcf::Message::UpdateAmPolicy(request) => {
                let UpdateAmPolicy { policy, ue_ambr } = request.operation;
                let known = self.policies.by_supi.get_mut(&policy.supi);
                let known = known.ok_or(AmError::ResourceContextNotFound);
                let result = known.and_then(|known| {
                    known.change(Notice {
                        id: request.id,
                        policy,
                        ue_ambr,
                    })
                });
                let answer = npcf::Message::UpdateAmPolicyResponse(request.respond(result));
                ctx.send(pcf, Message::Npcf(answer));
                if let Some(id) = self.phones.id_of(policy.supi) {
                    self.update_limit(id, ctx);
                }
            }
            // The phone is gone, whatever the PCF says.
            npcf::Message::DeleteAmPolicyResponse(_) => {}
            npcf::Message::CreateSmPolicy(_)
            | npcf::Message::CreateSmPolicyResponse(_)
            | npcf::Message::UpdateSmPolicy(_)
            | npcf::Message::UpdateSmPolicyResponse(_)
            | npcf::Message::UpdateNotify(_)
            | npcf::Message::UpdateNotifyResponse(_)
            | npcf::Message::DeleteSmPolicy(_)
            | npcf::Message::DeleteSmPolicyResponse(_)
            | npcf::Message::CreateAmPolicy(_)
            | npcf::Message::UpdateAmPolicyResponse(_)
            | npcf::Message::DeleteAmPolicy(_) => ctx.emit(|| Event::Ignored),
        }
    }

    fn policy_answered(
        &mut self,
        question: RequestId,
        result: Result<AmPolicy, AmError>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(supi) = self.policies.questions.remove(&question) else {
            // Nobody else would ever delete it. A phone that is there gets the answer to its last
            // question, or has it.
            if let Ok(answer) = result
                && !self.policies.by_supi.contains_key(&answer.reference.supi)
            {
                self.delete_policy(answer.reference, ctx);
            }
            return;
        };
        let Some(policy) = self.policies.by_supi.get_mut(&supi) else {
            return;
        };
        policy.question = None;
        match result {
            Ok(answer) => {
                policy.decide(answer);
                if let Some(id) = self.phones.id_of(supi) {
                    self.update_limit(id, ctx);
                }
            }
            Err(error) => {
                policy.last_notice = None;
                ctx.emit(|| Event::NoPolicy { supi, error });
            }
        }
    }

    /// Forgets a phone that is not registered any more, and so does the PCF (TS 23.502
    /// §4.16.3.2).
    pub(crate) fn end_policy(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        self.policies.subscribed.remove(&supi);
        self.policies.slice_rates.remove(&supi);
        let Some(policy) = self.policies.by_supi.remove(&supi) else {
            return;
        };
        if let Some(question) = policy.question {
            self.policies.questions.remove(&question);
        }
        if let Some(reference) = policy.name() {
            self.delete_policy(reference, ctx);
        }
    }

    fn delete_policy(&mut self, policy: AmPolicyRef, ctx: &mut Ctx<'_, Self>) {
        let Some(pcf) = self.config.pcf else {
            return;
        };
        let request = sbi::Request {
            id: self.phones.new_question(),
            operation: DeleteAmPolicy { policy },
        };
        let request = npcf::Message::DeleteAmPolicy(request);
        ctx.send(pcf, Message::Npcf(request));
    }

    /// The most that all sessions of a phone may use together.
    pub(crate) fn limit_of(&self, id: AmfUeNgapId) -> Option<Ambr> {
        self.policies.limit(self.phones.supi(id)?)
    }

    /// The most that a phone with these slices may use in each, for its gNB. That may include slices which it
    /// may only use later, because its gNB would not hear of them then.
    pub(crate) fn slice_rates_of(&self, id: AmfUeNgapId, allowed: &[Snssai]) -> Option<SliceRates> {
        let rates = self.policies.slice_rates.get(&self.phones.supi(id)?)?;
        rates.for_gnb(allowed)
    }

    /// The limit for a gNB that sets a session up, unless it has it already (TS 38.413
    /// §8.2.1.2).
    pub(crate) fn limit_for_session(&mut self, id: AmfUeNgapId) -> Option<Ambr> {
        let limit = self.limit_of(id)?;
        let told = self.phones.told_limit(id)?;
        told.set_up(limit).then_some(limit)
    }

    /// Tells the gNB of a connected phone if it has another limit (TS 38.413 §8.3.4). A gNB that
    /// has none gets it with the first session. If the phone moves, this happens again after that.
    pub(crate) fn update_limit(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let (Some(limit), Some(connection)) = (self.limit_of(id), self.phones.connection(id))
        else {
            return;
        };
        let is_moving = self.phones.handover(id).is_some() || self.phones.path_switch(id).is_some();
        if self.phones.is_released(id) || is_moving {
            return;
        }
        let Some(told) = self.phones.told_limit(id) else {
            return;
        };
        if told.is_none() || !told.change(limit) {
            return;
        }
        let request = UeContextModificationRequest {
            amf_ue_id: id,
            ran_ue_id: connection.ran_id,
            ue_ambr: Some(limit),
            assistance: None,
            reports: None,
        };
        send_ngap(connection.gnb, &request.into(), ctx);
    }

    /// The gNB goes by the new limit (TS 38.413 §8.3.4.2).
    pub(crate) fn limit_changed(
        &mut self,
        gnb: NodeId,
        response: &UeContextModificationResponse,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let phone = response.amf_ue_id;
        if self.identify(gnb, phone, response.ran_ue_id, ctx) {
            let told = self.phones.told_limit(phone);
            if told.is_some_and(ToldLimit::confirm) {
                ctx.emit(|| Event::LimitChanged(phone));
            }
        }
    }

    /// It keeps the one before, until there is another one or the phone has a new connection
    /// (TS 38.413 §8.3.4.3).
    pub(crate) fn limit_not_changed(
        &mut self,
        gnb: NodeId,
        failure: &UeContextModificationFailure,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (phone, cause) = (failure.amf_ue_id, failure.cause);
        if self.identify(gnb, phone, failure.ran_ue_id, ctx)
            && (self.phones.told_limit(phone)).is_some_and(|told| told.is_new())
        {
            ctx.emit(|| Event::LimitNotChanged { phone, cause });
        }
    }
}
