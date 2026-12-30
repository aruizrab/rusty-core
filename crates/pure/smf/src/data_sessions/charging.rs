//! Asks the CHF how much a session may use, if the phone pays for it (TS 32.255 §5.2.2.2, TS 32.290
//! §5.3.2.3).
//!
//! The CHF grants a portion, the UPF lets no more than that pass, and says shortly before the end that
//! it is nearly used up. Then the SMF reports it and gets the next one. `usage.rs` counts, and passes on
//! what was counted: one report at a time, so that none is lost or counts twice.
//!
//! ```text
//! UPF             SMF             PCF             CHF
//!  │               │── may it? ───>│               │
//!  │               │<─ online ─────│               │
//!  │               │── Create ────────────────────>│
//!  │<─ rules ──────│<────────────── first portion ─│
//!  │── nearly used up ─>│── Update ───────────────>│
//!  │<─ rules ──────│<─────────────── next portion ─│
//!  │               │<─ Notify, if there is more ───│
//!  │<─ how much? ──│                               │
//!  │── so much ───>│── Update ────────────────────>│
//! ```

use alloc::boxed::Box;
use core::time::Duration;

use rusty_core_codec::{
    nas::sm::SmCause,
    sbi::{
        Request, RequestId,
        nchf::{self, ChargingRef, Create, Created, Granted, Notify, Release, Update, UsedUnits},
        npcf::Used,
        nsmf::SmContextRef,
    },
};
use rusty_core_node::{Ctx, NodeId, Time};
use serde::{Deserialize, Serialize};

use super::{Asker, DataSession, Stage, usage::Listener};
use crate::{
    ChargingFailure, Event, Message, Smf, Timer,
    policy::{Refusal, Terms},
    rules::Count,
};

/// How long the CHF may take. TS 32.255 §5.2.2.2.2 leaves it to the operator.
const CHF_TIMEOUT: Duration = Duration::from_secs(5);
/// Under this key, the UPF counts what is used of the portions.
const PORTIONS: u32 = 1;
/// The same without a limit. It has a key of its own, because a rule with a quota cannot lose it.
const UNLIMITED: u32 = 2;

/// What the CHF decided about a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Charging {
    /// The name that the CHF gave it.
    pub(super) reference: ChargingRef,
    granted: Granted,
    /// How often it granted something.
    grants: u32,
    /// Whether the CHF said that there is more.
    has_more: bool,
}

impl Charging {
    /// What the UPF should go by. The CHF does not know yet what is `waiting`, so that is part of what it
    /// granted.
    fn count(&self, waiting: u64) -> Count {
        let (key, threshold, quota) = match self.granted {
            Granted::Portion { octets, threshold } => {
                let quota = octets.saturating_sub(waiting);
                let until = quota.saturating_sub(threshold);
                (PORTIONS, Some(until), Some(quota))
            }
            Granted::Last { octets } => (PORTIONS, None, Some(octets.saturating_sub(waiting))),
            Granted::Suspended { report_every } => (UNLIMITED, Some(report_every), None),
        };
        Count {
            key,
            threshold,
            quota,
            grant: self.grants,
        }
    }
}

impl DataSession {
    /// Who wants to hear what the session uses, if somebody does.
    pub(super) fn listener(&self) -> Option<Listener> {
        if let Some(charging) = self.charging.as_deref() {
            return Some(Listener::Chf(charging.reference, self.session));
        }
        Some(Listener::Pcf(self.policy.as_deref()?.reference))
    }

    /// How the UPF should count, if at all. So many octets are `waiting` to be reported.
    pub(super) fn count(&self, waiting: u64) -> Option<Count> {
        if let Some(charging) = self.charging.as_deref() {
            return Some(charging.count(waiting));
        }
        let monitoring = self.policy.as_deref()?.monitoring?;
        Some(Count {
            key: monitoring.key,
            threshold: Some(monitoring.threshold),
            quota: None,
            grant: 0,
        })
    }

    /// Whether the CHF waits for a question, even if nothing was used. It gets one now.
    pub(super) fn has_to_ask(&mut self) -> bool {
        let charging = self.charging.as_deref_mut();
        charging.is_some_and(|charging| core::mem::take(&mut charging.has_more))
    }
}

/// What a request says that a session used.
pub(super) const fn told_to_chf(message: &nchf::Message) -> Option<(ChargingRef, UsedUnits)> {
    match message {
        nchf::Message::Update(Request { operation, .. }) => {
            Some((operation.charging, operation.used))
        }
        nchf::Message::Release(Request { operation, .. }) => {
            Some((operation.charging, operation.used))
        }
        _ => None,
    }
}

/// All together, whatever it was counted under.
fn units(used: &[Used]) -> UsedUnits {
    let units = used.iter().map(|used| UsedUnits {
        uplink: used.uplink,
        downlink: used.downlink,
    });
    units.fold(UsedUnits::default(), UsedUnits::plus)
}

impl Smf {
    /// Asks how much a new session may use. Without a CHF nobody could charge for it, so it is refused.
    pub(super) fn begin_charging(
        &mut self,
        id: SmContextRef,
        create: Asker,
        terms: Terms,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get(&id);
        let Some((chf, session)) = self.config.chf.zip(session) else {
            return self.refuse(id, Refusal::unusable_policy(), ctx);
        };
        let operation = Create {
            supi: session.supi,
            session: session.session,
            slice: session.slice,
            dnn: session.dnn.clone(),
            notify: id,
            originated: ctx.now().since(Time::ZERO),
            recovery_time: self.recovery_time,
        };
        let stage = Stage::Charging {
            create,
            terms,
            has_more: false,
        };
        self.enter(id, stage, Some(CHF_TIMEOUT), ctx);
        // As for the PCF, this goes on also if the session ends meanwhile, so that the CHF can forget it.
        let request = |id| nchf::Message::Create(Request { id, operation }).into();
        let question = self.tell_until_answered(chf, request, ctx);
        self.wait_for(id, chf, question);
    }

    pub(crate) fn receive_nchf(
        &mut self,
        from: NodeId,
        message: &nchf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if self.config.chf != Some(from) {
            return ctx.emit(|| Event::Ignored);
        }
        match message {
            nchf::Message::CreateResponse(response) => {
                self.was_answered(from, response.id, ctx);
                match (self.answer_to(from, response.id), response.result) {
                    (Some(id), result) => self.charging_began(id, result, ctx),
                    // Nobody waits for it any more, or it is a copy.
                    (None, Ok(created)) if !self.is_charged(created.reference) => {
                        self.stop_charging(created.reference, &[], ctx);
                    }
                    (None, _) => {}
                }
            }
            nchf::Message::UpdateResponse(response) => {
                self.was_answered(from, response.id, ctx);
                self.granted(response.id, response.result, ctx);
            }
            nchf::Message::ReleaseResponse(response) => {
                self.was_answered(from, response.id, ctx);
            }
            nchf::Message::Notify(request) => {
                let mut result = self.has_more(&request.operation);
                if result.is_err() && self.is_charged(request.operation.charging) {
                    // The session is over, and what it used until then is still to come. Otherwise the CHF would
                    // forget it.
                    result = Ok(());
                }
                let response = nchf::Message::NotifyResponse(request.respond(result));
                ctx.send(from, response.into());
                if result.is_ok() {
                    self.ask_anew(request.operation.context, ctx);
                }
            }
            nchf::Message::Create(_)
            | nchf::Message::Update(_)
            | nchf::Message::Release(_)
            | nchf::Message::NotifyResponse(_) => ctx.emit(|| Event::Ignored),
        }
    }

    /// Whether the CHF hears of the end of this in another way.
    fn is_charged(&self, reference: ChargingRef) -> bool {
        let mut sessions = self.data_sessions.contexts.values();
        let has_it = |session: &DataSession| {
            let charging = session.charging.as_deref();
            charging.is_some_and(|charging| charging.reference == reference)
        };
        let mut repeated = self.data_sessions.repeated.values();
        sessions.any(has_it)
            || self.counts_for(reference)
            || repeated.any(|request| {
                let message = request.message();
                matches!(message, Message::Nchf(nchf::Message::Release(it)) if it.operation.charging == reference)
            })
    }

    /// The CHF says how much a new session may use.
    fn charging_began(
        &mut self,
        id: SmContextRef,
        result: Result<Created, nchf::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        let Stage::Charging {
            create,
            terms,
            has_more,
        } = session.stage
        else {
            return;
        };
        let terms = match result {
            Ok(Created { reference, granted }) => {
                session.charging = Some(Box::new(Charging {
                    reference,
                    granted,
                    grants: 1,
                    has_more,
                }));
                Ok(terms)
            }
            Err(error) => {
                self.not_charged(id, ChargingFailure::Refused(error), ctx);
                Err(Refusal::by_chf(error))
            }
        };
        self.go_on_with(id, create, terms, ctx);
    }

    /// The CHF did not say in time how much a new session may use.
    pub(super) fn charging_is_late(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        self.not_charged(id, ChargingFailure::Silence, ctx);
        self.answer_is_late(id, ctx);
    }

    fn not_charged(&self, id: SmContextRef, reason: ChargingFailure, ctx: &mut Ctx<'_, Self>) {
        if let Some(session) = self.data_sessions.contexts.get(&id) {
            let (supi, session) = (session.supi, session.session);
            ctx.emit(|| Event::NotCharged {
                supi,
                session,
                reason,
            });
        }
    }

    /// Says what a session used, and asks for the next portion.
    pub(super) fn ask_for_more(
        &mut self,
        charging: ChargingRef,
        used: &[Used],
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<RequestId> {
        let used = units(used);
        let operation = Update { charging, used };
        let request = |id| nchf::Message::Update(Request { id, operation }).into();
        let id = self.tell_until_answered(self.config.chf?, request, ctx);
        // Nobody cancels it: if there is an answer by then, it does nothing.
        ctx.set_timer(CHF_TIMEOUT, Timer::ChargingIsLate(id));
        Some(id)
    }

    /// The CHF says how it goes on after a report.
    fn granted(
        &mut self,
        id: RequestId,
        result: Result<Granted, nchf::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some((_, context)) = self.reported(id) else {
            return;
        };
        match result {
            Ok(granted) => {
                let session = self.data_sessions.contexts.get_mut(&context);
                let charging = session.and_then(|session| session.charging.as_deref_mut());
                if let Some(charging) = charging {
                    charging.granted = granted;
                    charging.grants = charging.grants.wrapping_add(1);
                    self.change_counting(context, ctx);
                }
            }
            // The phone may open another session, which the CHF may accept.
            Err(error) => {
                let reason = ChargingFailure::Refused(error);
                self.end_uncharged(context, reason, SmCause::ReactivationRequested, ctx);
            }
        }
        self.report_is_over(id, ctx);
    }

    /// The CHF has not answered a report in time. The SMF goes on telling it what was used.
    pub(crate) fn report_is_late(&mut self, id: RequestId, ctx: &mut Ctx<'_, Self>) {
        if let Some((_, context)) = self.reported(id) {
            let reason = ChargingFailure::Silence;
            self.end_uncharged(context, reason, SmCause::NetworkFailure, ctx);
        }
    }

    /// Ends a session, unless it ends already.
    fn end_uncharged(
        &mut self,
        id: SmContextRef,
        reason: ChargingFailure,
        cause: SmCause,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get(&id);
        if session.is_none_or(|session| matches!(session.stage, Stage::Releasing(_))) {
            return;
        }
        self.not_charged(id, reason, ctx);
        self.end_session(id, cause, ctx);
    }

    /// The CHF has more for a session. It can say so before its first answer arrives.
    fn has_more(&mut self, notify: &Notify) -> Result<(), nchf::Error> {
        let session = self.data_sessions.contexts.get_mut(&notify.context);
        let session = session.filter(|session| session.supi == notify.charging.supi);
        let session = session.ok_or(nchf::Error::NotFound)?;
        if let Stage::Charging { has_more, .. } = &mut session.stage {
            *has_more = true;
            return Ok(());
        }
        let charging = session.charging.as_deref_mut();
        let charging = charging.filter(|charging| charging.reference == notify.charging);
        charging.ok_or(nchf::Error::NotFound)?.has_more = true;
        Ok(())
    }

    /// Asks the CHF again, with what was used until now (TS 32.290 §5.4.1). What the UPF says has the SMF
    /// do that. While the UPF still creates the session, it cannot be asked, and
    /// that follows once it has it.
    fn ask_anew(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        if let Some(seid) = self.counts_at(id) {
            self.count_now(seid, ctx);
        }
    }

    /// Tells the CHF that a session is gone, and what it used since the last report.
    pub(super) fn stop_charging(
        &mut self,
        charging: ChargingRef,
        used: &[Used],
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(chf) = self.config.chf else {
            return;
        };
        let used = units(used);
        let operation = Release { charging, used };
        let request = |id| nchf::Message::Release(Request { id, operation }).into();
        self.tell_until_answered(chf, request, ctx);
    }
}
