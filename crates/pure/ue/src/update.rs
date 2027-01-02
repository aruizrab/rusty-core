//! Mobility and periodic registration update (TS 24.501 §5.5.1.3): a registered phone tells the
//! network at once what changed, or from time to time that it is still there, and stays registered.

use alloc::{boxed::Box, vec::Vec};
use core::{ops::ControlFlow, time::Duration};

use rusty_core_codec::{
    nas::{
        self, GmmCause, KeySet, Message as Nas, MobileIdentity, RegistrationAccept,
        RegistrationComplete, RegistrationKind, RegistrationReject, RegistrationRequest,
    },
    ngap::RrcEstablishmentCause,
};
use rusty_core_node::TimerId;
use rusty_core_types::Guti;
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, Event, Failure, Phone, Registered, SessionFailure, State, Timer, Uplink,
    barring::wait_for_core,
    registration::{ANSWER_TIMEOUT, LONG_PAUSE, MAX_ATTEMPTS, SHORT_PAUSE},
    release::RELEASE_TIMEOUT,
    session::CAPABILITY,
};

/// An update that the phone has to make.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Update {
    /// The phone asks as soon as nothing else goes on.
    Needed,
    /// The network wants to be asked, but only after it has ended the connection (§5.4.4.3).
    /// T3540 runs.
    AfterRelease(TimerId),
    /// The network has not answered yet.
    Asking {
        /// T3510. It stops while T3520 runs.
        answer_due: Option<TimerId>,
        /// The octets of the request, without protection.
        request: Vec<u8>,
        /// Whether something else changed after the request.
        again: bool,
    },
    /// T3511 or T3502 runs after an attempt that failed.
    Pausing(TimerId),
}

impl Update {
    pub(crate) fn stop(self, ctx: &mut Ctx<'_>) {
        if let Self::AfterRelease(timer)
        | Self::Pausing(timer)
        | Self::Asking {
            answer_due: Some(timer),
            ..
        } = self
        {
            ctx.cancel_timer(timer);
        }
    }
}

/// T3512 in seconds, or 0 if the phone does not have to say that it is still there (§5.3.7).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct UpdateEvery(u32);

impl Default for UpdateEvery {
    /// The value if the network never named one (§10.2).
    fn default() -> Self {
        Self(54 * 60)
    }
}

impl UpdateEvery {
    /// What the network said before still counts if it says nothing now (§5.5.1.3.4).
    pub(crate) fn accepted(&mut self, accept: &RegistrationAccept) {
        match accept.periodic_update_timer {
            // No value is that long.
            Some(nas::Timer::Seconds(seconds)) => {
                self.0 = u32::try_from(seconds).unwrap_or(u32::MAX);
            }
            Some(nas::Timer::Deactivated) => self.0 = 0,
            None => {}
        }
    }
}

impl Registered {
    /// Keeps T3512 in step with the connection. An update that waits makes it superfluous.
    pub(crate) fn time_periodic_update(&mut self, every: UpdateEvery, ctx: &mut Ctx<'_>) {
        let is_silent = !self.has_radio() && self.update.is_none();
        if is_silent && self.periodic.is_none() && every.0 > 0 {
            let after = Duration::from_secs(every.0.into());
            self.periodic = Some(ctx.set_timer(after, Timer::PeriodicUpdate));
        } else if !is_silent && let Some(timer) = self.periodic.take() {
            ctx.cancel_timer(timer);
        }
    }

    /// The network has to know which sessions the phone has. [`Phone::stay`] tells it.
    pub(crate) fn needs_update(&mut self) {
        self.only_periodic = false;
        match self.update.as_deref_mut() {
            Some(Update::Asking { again, .. }) => *again = true,
            // The next attempt says it.
            Some(Update::Needed | Update::AfterRelease(_) | Update::Pausing(_)) => {}
            None => self.update = Some(Box::new(Update::Needed)),
        }
    }

    /// The network wants an update in a new connection, and nothing else before that.
    pub(crate) fn needs_update_after_release(&mut self, ctx: &mut Ctx<'_>) {
        if self.is_updating() {
            // The network has not seen the request yet. The answer to it can be out of date.
            return self.needs_update();
        }
        self.only_periodic = false;
        let timer = ctx.set_timer(RELEASE_TIMEOUT, Timer::ReleaseForUpdate);
        if let Some(update) = (self.update).replace(Box::new(Update::AfterRelease(timer))) {
            update.stop(ctx);
        }
    }

    /// Whether the phone has to update its registration before it asks for a service.
    pub(crate) fn has_to_update_first(&self) -> bool {
        matches!(
            self.update.as_deref(),
            Some(Update::AfterRelease(_) | Update::Asking { .. })
        )
    }

    /// Whether the phone waits after an attempt that failed.
    pub(crate) fn is_pausing(&self) -> bool {
        matches!(self.update.as_deref(), Some(Update::Pausing(_)))
    }

    /// The phone does not wait any longer after an attempt that failed.
    pub(crate) fn end_pause(&mut self, ctx: &mut Ctx<'_>) {
        if self.is_pausing()
            && let Some(update) = self.update.replace(Box::new(Update::Needed))
        {
            update.stop(ctx);
        }
    }

    /// Whether the phone waits for the answer to an update.
    pub(crate) fn is_updating(&self) -> bool {
        matches!(self.update.as_deref(), Some(Update::Asking { .. }))
    }

    /// The octets of the request that the network has not answered.
    pub(crate) fn update_request(&self) -> Option<Vec<u8>> {
        match self.update.as_deref() {
            Some(Update::Asking { request, .. }) => Some(request.clone()),
            _ => None,
        }
    }

    /// The gNB had no room for the update, so the phone still has to make it.
    pub(crate) fn postpone_update(&mut self, ctx: &mut Ctx<'_>) {
        if self.is_updating()
            && let Some(update) = self.update.replace(Box::new(Update::Needed))
        {
            update.stop(ctx);
        }
    }

    /// Keeps T3510 in step with an authentication during the update: it stops while the phone
    /// waits for another challenge, and then starts again (§5.4.1.3.7).
    pub(crate) fn wait_for_update(&mut self, waits: bool, ctx: &mut Ctx<'_>) {
        if let Some(Update::Asking { answer_due, .. }) = self.update.as_deref_mut() {
            if waits {
                answer_due
                    .get_or_insert_with(|| ctx.set_timer(ANSWER_TIMEOUT, Timer::Registration));
            } else if let Some(timer) = answer_due.take() {
                ctx.cancel_timer(timer);
            }
        }
    }
}

impl Phone {
    /// T3512 expired. The phone tells the network that it is still there.
    pub(crate) fn is_still_there(
        &mut self,
        mut registered: Registered,
        ctx: &mut Ctx<'_>,
    ) -> State {
        registered.periodic = None;
        registered.needs_update();
        registered.only_periodic = true;
        self.stay(registered, ctx)
    }

    /// Sends the update that is needed, unless the phone waits for something else.
    pub(crate) fn update_if_needed(
        &mut self,
        mut registered: Registered,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let (is_needed, may_name_amf) = match registered.update.as_deref() {
            Some(Update::Needed) => (true, true),
            // Another AMF may have to answer, so the gNB must not learn who knows the phone
            // (TS 23.502 §4.2.4.2, step 4).
            Some(Update::AfterRelease(_)) => (!registered.connected, false),
            _ => (false, true),
        };
        if !is_needed
            || registered.is_asking()
            || registered.may_not_update()
            || !registered.connected && self.has_to_wait(ctx)
        {
            return State::Registered(registered);
        }
        // In another area than before, this is no periodic update, also if T3512 is why the phone
        // connects (§5.5.1.3.2).
        self.updates_first(&mut registered, ctx);
        let is_periodic = registered.only_periodic;
        let (Some(guti), Some(key_set)) = (
            registered.guti,
            registered.session.keys().map(|keys| keys.key_set),
        ) else {
            return self.registers_anew(registered, ctx);
        };
        let request = RegistrationRequest {
            kind: if is_periodic {
                RegistrationKind::PeriodicUpdate
            } else {
                RegistrationKind::MobilityUpdate
            },
            follow_on: false,
            key_set: KeySet::native(key_set),
            identity: MobileIdentity::Guti(guti),
            // A periodic update names none of these (§8.2.6.3 to §8.2.6.5).
            reads_extended_refusals: self.knows_full_slices && !is_periodic,
            security_capability: (!is_periodic).then_some(CAPABILITY),
            requested_slices: self.slices.requested().filter(|_| !is_periodic),
            sessions: Some(registered.sessions.numbers()),
            container: None,
        };
        let whole = (Nas::from(request.clone()).encode())
            .expect("a request for at most 8 slices and 15 sessions always fits");
        if registered.connected {
            self.tries_here();
            self.send(request, &mut registered.session, ctx);
        } else {
            let protected = (registered.session.keys())
                .and_then(|keys| keys.context.protect_initial(request).ok());
            let Some(octets) = protected else {
                return self.registers_anew(registered, ctx);
            };
            if let Some(keys) = registered.session.keys() {
                self.connects_with(&keys.context);
            }
            let connect = Uplink::Connect {
                cause: RrcEstablishmentCause::MoSignalling,
                s_tmsi: may_name_amf.then(|| guti.s_tmsi()),
                nas: octets.into(),
                attempt: None,
                can_use_two: self.can_use_two(),
            };
            self.send_signaling(connect, ctx);
        }
        let asking = Update::Asking {
            answer_due: Some(ctx.set_timer(ANSWER_TIMEOUT, Timer::Registration)),
            request: whole,
            again: false,
        };
        if let Some(waited) = registered.update.replace(Box::new(asking)) {
            waited.stop(ctx);
        }
        State::Registered(registered)
    }

    /// T3540 expired: the network did not end the connection, so the phone does (§5.3.1.3 e). It
    /// keeps a connection that has a user plane.
    pub(crate) fn stop_waiting_for_release(
        &mut self,
        registered: Registered,
        ctx: &mut Ctx<'_>,
    ) -> State {
        if !registered.connected || registered.sessions.have_user_plane() {
            return State::Registered(registered);
        }
        self.drop_connection(ctx);
        let registered = self.disconnected(registered, ctx);
        self.stay(registered, ctx)
    }

    /// The network accepted the update (§5.5.1.3.4).
    pub(crate) fn update_accepted(
        &mut self,
        registered: &mut Registered,
        accept: &RegistrationAccept,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(update) = registered.update.take() else {
            return;
        };
        let again = matches!(*update, Update::Asking { again: true, .. });
        update.stop(ctx);
        self.reset_attempts(ctx);
        registered.connected = true;
        registered.is_outdated = false;
        ctx.emit(|| Event::RegistrationUpdated);
        let can_ask = self.slices.accepted(accept, ctx);
        self.area_accepted(accept);
        self.update_every.accepted(accept);
        self.take_identity(registered, accept.guti, ctx);
        registered
            .sessions
            .keep_only(accept.sessions.as_ref(), &mut self.retries, ctx);
        // A refusal of an earlier service counts no more, nor do failed attempts (§5.6.1.1).
        if let Some(mut service) = registered.service.take() {
            service.stop(ctx);
            self.do_errands(registered, *service, ctx);
        }
        // For slices, that is case i of §5.5.1.3.2.
        if again || can_ask {
            registered.needs_update();
        }
    }

    /// Confirms a new temporary identity.
    pub(crate) fn take_identity(
        &mut self,
        registered: &mut Registered,
        guti: Option<Guti>,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(guti) = guti else {
            return;
        };
        self.send(RegistrationComplete, &mut registered.session, ctx);
        self.identity.forget_suci(ctx);
        if registered.guti.replace(guti) != Some(guti) {
            ctx.emit(|| Event::Registered { guti: Some(guti) });
        }
    }

    /// The network rejected the update (§5.5.1.3.5). It ends the connection.
    pub(crate) fn update_rejected(
        &mut self,
        mut registered: Registered,
        reject: &RegistrationReject,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let cause = reject.cause;
        // Otherwise anyone could take slices from the phone.
        if registered.session.is_protected() {
            self.slices.refused(&reject.refused_slices, ctx);
            // The phone asks for nothing else until the network accepts an update (5U2 NOT UPDATED).
            registered.is_outdated |= cause == GmmCause::NoNetworkSlicesAvailable;
        }
        // If the phone doubts the refusal, it tries again once T3247 expires (§5.3.20.2).
        if let Some(update) = registered.update.replace(Box::new(Update::Needed)) {
            update.stop(ctx);
        }
        let failure = Failure::Rejected(cause);
        ctx.emit(|| Event::RegistrationUpdateFailed(failure));
        if let Some(wait) = wait_for_core(cause, reject.wait) {
            let is_protected = registered.session.is_protected();
            self.reset_attempts(ctx);
            self.start_waiting_for_core(wait, is_protected, ctx);
            registered.is_outdated = true;
            return self.refused(registered, ctx);
        }
        // An answer to an update with cause 28 is an abnormal case. It says nothing about areas,
        // other than for a service.
        let mut registered = if cause == GmmCause::RestrictedServiceArea {
            registered
        } else {
            match self.not_served(registered, cause, ctx) {
                ControlFlow::Break(state) => {
                    if matches!(state, State::Registered(_)) {
                        self.reset_attempts(ctx);
                    } else {
                        // Never after cause 62, with which the phone stays registered.
                        self.slices.not_registered();
                    }
                    return state;
                }
                ControlFlow::Continue(registered) => registered,
            }
        };
        self.update_later(&mut registered, failure, ctx);
        self.refused(registered, ctx)
    }

    /// An update ended without an answer of the network, because the connection failed
    /// (§5.5.1.3.7).
    pub(crate) fn update_failed(
        &mut self,
        registered: &mut Registered,
        failure: Failure,
        ctx: &mut Ctx<'_>,
    ) {
        if registered.is_updating()
            && let Some(update) = registered.update.take()
        {
            update.stop(ctx);
            ctx.emit(|| Event::RegistrationUpdateFailed(failure));
            self.update_later(registered, failure, ctx);
        }
    }

    /// Counts a failed attempt (§5.5.1.3.7), and waits for the next one.
    fn update_later(&mut self, registered: &mut Registered, failure: Failure, ctx: &mut Ctx<'_>) {
        // The phone has no other slices to ask for, so it only tries again after a long time.
        // The clause leaves open when (§5.5.1.3.5).
        let has_no_slices = failure == Failure::Rejected(GmmCause::NoNetworkSlicesAvailable);
        self.attempts = if has_no_slices {
            0
        } else if failure.ends_attempts() {
            MAX_ATTEMPTS
        } else {
            self.attempts.saturating_add(1)
        };
        let (after, timer) = if has_no_slices || self.attempts >= MAX_ATTEMPTS {
            // The first is for a slice that is only full.
            let room = self.slices.time_until_room(ctx.now());
            let room = room.filter(|room| has_no_slices && *room < LONG_PAUSE);
            (room.unwrap_or(LONG_PAUSE), Timer::LongPause)
        } else {
            (SHORT_PAUSE, Timer::ShortPause)
        };
        ctx.emit(|| Event::WillRetry { after });
        registered.update = Some(Box::new(Update::Pausing(ctx.set_timer(after, timer))));
    }

    /// T3511 or T3502 expired.
    pub(crate) fn update_again(&mut self, mut registered: Registered, ctx: &mut Ctx<'_>) -> State {
        if matches!(registered.update.as_deref(), Some(Update::Pausing(_))) {
            registered.update = Some(Box::new(Update::Needed));
        }
        self.stay(registered, ctx)
    }

    /// T3510 expired, so the phone drops the connection (§5.5.1.3.7 c).
    pub(crate) fn update_not_answered(
        &mut self,
        mut registered: Registered,
        ctx: &mut Ctx<'_>,
    ) -> State {
        if !registered.is_updating() {
            return State::Registered(registered);
        }
        self.update_failed(&mut registered, Failure::NoAnswer, ctx);
        self.leave(registered, Failure::NoAnswer, ctx)
    }

    /// The session or the errands of the phone cannot go on without a new registration.
    pub(crate) fn fail_waiting(
        &mut self,
        registered: &mut Registered,
        cause: GmmCause,
        ctx: &mut Ctx<'_>,
    ) {
        if let Some(mut service) = registered.service.take() {
            service.stop(ctx);
            let reason = SessionFailure::ServiceRejected(cause);
            service.fail_errands(reason, &mut self.retries, ctx);
        }
    }
}
