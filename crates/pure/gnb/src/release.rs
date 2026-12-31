//! How a connection ends (TS 38.413 §8.3.2 and §8.3.3).
//!
//! The specification does not say what to do if the AMF does not answer the request to let
//! a phone go. This gNB asks again, because either message may be lost, and then forgets the
//! phone. If the AMF has forgotten it already, it answers with an Error Indication (§10.6).

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::{
    ngap::{
        AmfUeNgapId, Cause, CauseRadioNetwork, ListedSession, RanUeNgapId, UeContextReleaseRequest,
    },
    xnap::CauseRadioNetwork as OnXnCause,
};
use rusty_core_node::{NodeId, Time};
use rusty_core_types::PduSessionId;

use crate::{
    Ctx, Downlink, Event, Gnb, Message, ReleaseReason, Timer,
    connections::{Connection, Lost},
};

/// How long the AMF may take to let a phone go. Our choice, the same as in our AMF.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
/// At this expiry the gNB forgets the phone, instead of asking again. Our choice.
const LAST_EXPIRY: u8 = 5;
/// After how long without a signal the gNB takes a phone for gone. Our choice, because
/// TS 38.331 §5.3.10.3 only says how the phone detects that its radio link failed.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(5);

impl Gnb {
    /// Ends the connection of a phone that is gone, and asks the AMF to end it too
    /// (§8.3.2.2). Returns whether there was one.
    pub(crate) fn lose(&mut self, phone: NodeId, reason: ReleaseReason, ctx: &mut Ctx<'_>) -> bool {
        let Some(connection) = self.connections.of_phone(phone) else {
            return false;
        };
        let ran_ue_id = connection.ran_id;
        let commands = self.end_rest(connection, true, ctx);
        let on_xn = self.handovers.end(ran_ue_id, ctx);
        if let Some(on_xn) = on_xn {
            let cause = match reason {
                ReleaseReason::HandoverExpired => OnXnCause::TxnRelocOverallExpiry,
                _ => OnXnCause::RadioConnectionWithUeLost,
            };
            on_xn.cancel(cause, ctx);
        }
        self.tell_old_gnb(ran_ue_id, reason, ctx);
        self.forget_paths(ran_ue_id, false, ctx);
        self.end_second(ran_ue_id, OnXnCause::RadioConnectionWithUeLost, ctx);
        self.handovers.forget(ran_ue_id, ctx);
        self.seconds.refusals.forget(ran_ue_id);
        let sessions = self.remove_sessions(ran_ue_id, false, ctx);
        if let Some(amf_ue_id) = connection.amf_id {
            // The numbers stay in use until the AMF answers (§10.6).
            let cause = Cause::RadioNetwork(match reason {
                // TS 38.423 §8.2.7.4.
                ReleaseReason::HandoverExpired if on_xn.is_some() => {
                    CauseRadioNetwork::TxnRelocOverallExpiry
                }
                ReleaseReason::HandoverExpired => CauseRadioNetwork::TngRelocOverallExpiry,
                ReleaseReason::NotReached => CauseRadioNetwork::UeInRrcInactiveStateNotReachable,
                _ => CauseRadioNetwork::RadioConnectionWithUeLost,
            });
            self.request_release(amf_ue_id, ran_ue_id, &sessions, cause, ctx);
            let lost = Lost {
                timer: ctx.set_timer(RELEASE_TIMEOUT, Timer::Release(ran_ue_id)),
                expired: 0,
                sessions,
            };
            self.connections.lose_phone(phone, lost);
        } else {
            // There is no way to name the phone to the AMF. It finds out when it sends
            // something.
            self.connections.remove(ran_ue_id);
        }
        report_release(phone, ran_ue_id, reason, ctx);
        for command in commands {
            self.obey(command, ctx);
        }
        true
    }

    /// The signal of a phone is gone. The gNB waits, because it can come back.
    pub(crate) fn hears_nothing(&self, phone: NodeId, ctx: &mut Ctx<'_>) {
        // Otherwise it is not here yet, or the core let it go already.
        let connection = self.connections.of_phone(phone);
        // Nor does it hear a phone that rests before that comes back.
        if let Some(connection) = connection.filter(|it| !self.rests.has(it.ran_id)) {
            // The first of several timers ends the connection, and the others find none.
            ctx.set_timer(SILENCE_TIMEOUT, Timer::Silence(connection.ran_id));
        }
    }

    /// A phone that connected again meanwhile has another number.
    pub(crate) fn silence_expired(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let connection = self.connections.of_ran_id(id);
        if let Some(phone) = connection.and_then(|connection| connection.phone) {
            self.lose(phone, ReleaseReason::PhoneSilent, ctx);
        }
    }

    pub(crate) fn request_release(
        &self,
        amf_ue_id: AmfUeNgapId,
        ran_ue_id: RanUeNgapId,
        sessions: &[PduSessionId],
        cause: Cause,
        ctx: &mut Ctx<'_>,
    ) {
        let request = UeContextReleaseRequest {
            amf_ue_id,
            ran_ue_id,
            sessions: listed(sessions),
            cause: Some(cause),
        };
        self.send_n2(request, ctx);
    }

    /// The AMF did not answer the request to let a phone go.
    pub(crate) fn release_expired(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let is_from_xn = self.handovers.is_from_xn(id);
        self.rests.forget(id);
        if self.handovers.stop_expecting(id) {
            if is_from_xn {
                self.forget_unknown(id, ctx);
                ctx.emit(|| Event::PhoneNotArrived { ran_ue_id: id });
                return;
            }
            // From now on, it is like a phone that is gone.
            self.handovers.forget(id, ctx);
            self.seconds.refusals.forget(id);
            let sessions = self.remove_sessions(id, false, ctx);
            if let Some((_, lost)) = self.connections.lost(id) {
                lost.sessions = sessions;
            }
            ctx.emit(|| Event::PhoneNotArrived { ran_ue_id: id });
        }
        // The timer of a phone that the AMF let go was cancelled.
        let Some((amf_ue_id, lost)) = self.connections.lost(id) else {
            return;
        };
        lost.expired += 1;
        if lost.expired < LAST_EXPIRY {
            lost.timer = ctx.set_timer(RELEASE_TIMEOUT, Timer::Release(id));
            let sessions = lost.sessions.clone();
            let cause = Cause::RadioNetwork(CauseRadioNetwork::RadioConnectionWithUeLost);
            self.request_release(amf_ue_id, id, &sessions, cause, ctx);
        } else {
            self.connections.remove(id);
            ctx.emit(|| Event::ReleaseNotAnswered { ran_ue_id: id });
        }
    }

    /// Notes that a phone sends or gets something, if the gNB lets quiet phones go.
    pub(crate) fn use_connection(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        if self.config.inactivity_timer.is_none() && self.config.rest_after.is_none() {
            return;
        }
        if self.guests.is_over(id) {
            return;
        }
        if self.connections.last_used(id).is_none() {
            if let Some(limit) = self.quiet_after(id) {
                ctx.set_timer(limit, Timer::Inactivity(id));
            }
            // The first gNB of a guest decides, so there is nothing to look at here.
            if let Some(limit) = self.config.rest_after.filter(|_| !self.guests.has(id)) {
                ctx.set_timer(limit, Timer::Rest(id));
            }
            self.guest_wakes_up(id, ctx);
        }
        self.connections.use_now(id, ctx.now());
    }

    /// After what time without a use [`Self::inactivity_expired`] looks at a phone. The first gNB of a guest
    /// also needs to know that the guest could rest.
    fn quiet_after(&self, id: RanUeNgapId) -> Option<Duration> {
        let limits = [self.config.inactivity_timer, self.config.rest_after];
        if self.guests.has(id) {
            limits.into_iter().flatten().min()
        } else {
            self.config.inactivity_timer
        }
    }

    /// When something for or from a phone was last under way here. What the gNB sent can still wait in the
    /// cell, or have done so for long.
    pub(crate) fn last_used(&self, id: RanUeNgapId, ctx: &Ctx<'_>) -> Option<Time> {
        let last_used = self.connections.last_used(id)?;
        let connection = self.connections.of_ran_id(id);
        let phone = connection.and_then(|connection| connection.phone);
        let phone = phone.or_else(|| self.guests.phone_of(id));
        let underway = phone.and_then(|phone| ctx.last_underway(phone));
        Some(underway.map_or(last_used, |time| time.max(last_used)))
    }

    /// A phone may have been quiet for long enough to let it go. Only the AMF can do that, so
    /// the gNB asks for it (§8.3.2.2), and asks again if it does not happen.
    ///
    /// The timer is not stopped when the phone sends something, because that would take more
    /// time than to look here when that was.
    pub(crate) fn inactivity_expired(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let Some(limit) = self.quiet_after(id) else {
            return;
        };
        // The phone may be gone already.
        let Some(last_used) = self.last_used(id, ctx) else {
            return;
        };
        let rest = last_used.after(limit).since(ctx.now());
        if !rest.is_zero() {
            ctx.set_timer(rest, Timer::Inactivity(id));
            return;
        }
        if self.guests.has(id) {
            self.connections.note_quiet(id);
            self.guest_is_quiet(id, ctx);
            return;
        }
        ctx.set_timer(limit, Timer::Inactivity(id));
        if !self.wakes_to_let_go(id, ctx) {
            self.let_quiet_phone_go(id, ctx);
        }
    }

    /// The second gNB of a phone says now that the phone is quiet. It does not say since when. If it waits as
    /// long as this gNB would for a guest, the phone used it until then.
    pub(crate) fn note_use_at_second(&mut self, id: RanUeNgapId, now: Time) {
        let limits = [self.config.inactivity_timer, self.config.rest_after];
        let (Some(waited), Some(last_used)) = (
            limits.into_iter().flatten().min(),
            self.connections.last_used(id),
        ) else {
            return;
        };
        let at_second = Time::ZERO.after(now.since(Time::ZERO).saturating_sub(waited));
        self.connections.use_now(id, last_used.max(at_second));
    }

    /// The second gNB of a phone has said whether it hears of it. If neither does, the phone can go.
    pub(crate) fn second_has_reported(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let limit = self.config.inactivity_timer;
        let quiet_from = (self.last_used(id, ctx))
            .zip(limit)
            .map(|(last, limit)| last.after(limit));
        if quiet_from.is_some_and(|time| time <= ctx.now()) {
            self.let_quiet_phone_go(id, ctx);
        }
    }

    pub(crate) fn let_quiet_phone_go(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        if self.handovers.has_left(id) || self.handovers.is_from_xn(id) {
            // It belongs to another gNB, or the AMF does not know yet that it is here.
            return;
        }
        if self.seconds.is_used(id) {
            return;
        }
        let connection = self.connections.of_ran_id(id);
        // Before its first answer, the AMF has no number for the phone.
        if let Some(amf_ue_id) = connection.and_then(|connection| connection.amf_id) {
            let sessions: Vec<_> = self.sessions.of(id).map(|(id, _)| id).collect();
            let cause = Cause::RadioNetwork(CauseRadioNetwork::UserInactivity);
            self.request_release(amf_ue_id, id, &sessions, cause, ctx);
        }
    }

    /// Ends a connection with its data sessions, and tells the phone, if it is still there.
    /// Returns the sessions, also those of a phone that was lost before.
    pub(crate) fn release(
        &mut self,
        id: RanUeNgapId,
        reason: ReleaseReason,
        ctx: &mut Ctx<'_>,
    ) -> Vec<PduSessionId> {
        // A phone that is at its new gNB does not listen here any more. For any other reason, it
        // may still be here, because it did not get the command to go.
        let success = Cause::RadioNetwork(CauseRadioNetwork::SuccessfulHandover);
        let has_rested = self.rests.has(id);
        let connection = self.connections.of_ran_id(id);
        let commands = connection.map(|connection| self.end_rest(connection, false, ctx));
        let has_moved = reason == ReleaseReason::HandedOver
            || (self.handovers.has_left(id) && reason == ReleaseReason::Command(Some(success)));
        self.forget_paths(id, has_moved, ctx);
        self.end_second(id, OnXnCause::NormalRelease, ctx);
        let is_expected = self.handovers.stop_expecting(id);
        self.tell_old_gnb(id, reason, ctx);
        self.handovers.forget(id, ctx);
        self.seconds.refusals.forget(id);
        let mut sessions = self.remove_sessions(id, has_moved, ctx);
        let Some((Connection { phone, .. }, lost)) = self.connections.remove(id) else {
            return sessions;
        };
        if let Some(lost) = lost {
            ctx.cancel_timer(lost.timer);
            if !is_expected {
                sessions = lost.sessions;
            }
        }
        if let Some(phone) = phone {
            report_release(phone, id, reason, ctx);
            // One that rests hears only calls. It finds out when it comes back (TS 38.300 §9.2.2.4.1).
            if !has_moved && !has_rested {
                ctx.send(phone, Message::Downlink(Downlink::Release));
            }
        }
        for command in commands.into_iter().flatten() {
            self.obey(command, ctx);
        }
        sessions
    }
}

/// The list of sessions in a message, which may not be empty.
pub(crate) fn listed(sessions: &[PduSessionId]) -> Option<Vec<ListedSession>> {
    (!sessions.is_empty()).then(|| sessions.iter().copied().map(ListedSession).collect())
}

fn report_release(phone: NodeId, ran_ue_id: RanUeNgapId, reason: ReleaseReason, ctx: &mut Ctx<'_>) {
    ctx.emit(|| Event::PhoneReleased {
        phone,
        ran_ue_id,
        reason,
    });
}
