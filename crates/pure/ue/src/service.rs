//! Service request (TS 24.501 §5.6.1): how a registered phone without a connection gets one
//! when it has something to say about a data session, or to send in one.

use alloc::{boxed::Box, collections::BTreeSet, vec::Vec};
use core::{ops::ControlFlow, time::Duration};

use rusty_core_codec::{
    nas::{self, GmmCause, KeySet, ServiceAccept, ServiceReject, ServiceType},
    ngap::RrcEstablishmentCause,
};
use rusty_core_node::TimerId;
use rusty_core_types::{PduSessionId, STmsi};
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, Departure, Deregistered, Event, Failure, Known, Phone, Registered, SessionFailure, State,
    Timer, Uplink,
    barring::wait_for_core,
    data_session::Wanted,
    refusals::{forbids_area, is_about_area},
    retries::Retries,
};

/// How long T3517 runs (TS 24.501 §10.2).
const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);
/// How long T3525 runs, unless the network says otherwise, which it does not here
/// (TS 24.501 §10.2).
const PAUSE: Duration = Duration::from_mins(1);
/// After so many requests without an answer, the phone makes a [`PAUSE`] (TS 24.501
/// §5.6.1.7 a).
const MAX_ATTEMPTS: u8 = 5;

/// What a phone without a connection needs one for, and how it gets it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Service {
    /// The service request attempt counter.
    attempts: u8,
    limit: Limit,
    /// The request that the network has not answered yet.
    asking: Option<Asking>,
    errands: Vec<Errand>,
    /// The sessions in which the phone wants to send something, but for which it has not asked
    /// yet.
    uplink_data: BTreeSet<PduSessionId>,
    /// Whether the network called the phone, and has not answered it since.
    is_called: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Asking {
    /// T3517. It stops while T3520 runs.
    answer_due: Option<TimerId>,
    /// The sessions whose user plane it asked for.
    uplink_data: BTreeSet<PduSessionId>,
}

/// Whether the phone may ask for something of its own.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
enum Limit {
    /// It asks as soon as it has an errand.
    #[default]
    None,
    /// T3525 runs, and the phone may only answer when it is called.
    Pausing(TimerId),
    /// The network does not serve the phone where it is, for this cause. The phone may not
    /// ask until it registers again, or until T3247 expires if it doubts that.
    Barred { cause: GmmCause, is_doubted: bool },
    /// The contract of the phone leaves out the area where it is, as the network told it. The phone
    /// asks for nothing there, and does what it wants once it is in another area (§5.3.5.2).
    NotServed,
}

/// What the phone does once it has a connection.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Errand {
    Open(Wanted),
    Close(PduSessionId),
    /// It asks once more to open or close a session.
    Repeat(PduSessionId),
}

impl Errand {
    fn fail(self, reason: SessionFailure, retries: &mut Retries, ctx: &mut Ctx<'_>) {
        match self {
            Self::Open(wanted) => {
                let session = wanted.session;
                ctx.emit(|| Event::SessionNotOpened { session, reason });
                retries.failed(wanted, reason);
            }
            Self::Close(session) => ctx.emit(|| Event::SessionNotClosed { session, reason }),
            // T3580 or T3582 goes on, and with it the next attempt.
            Self::Repeat(_) => {}
        }
    }
}

impl Service {
    const fn is_asking(&self) -> bool {
        self.asking.is_some()
    }

    /// The request is over. What limits the phone stays.
    fn stop_asking(&mut self, ctx: &mut Ctx<'_>) {
        let asking = self.asking.take();
        if let Some(timer) = asking.and_then(|asking| asking.answer_due) {
            ctx.cancel_timer(timer);
        }
    }

    /// Goes back to where the phone may ask.
    pub(crate) fn stop(&mut self, ctx: &mut Ctx<'_>) {
        self.stop_asking(ctx);
        if let Limit::Pausing(timer) = core::mem::take(&mut self.limit) {
            ctx.cancel_timer(timer);
        }
    }

    /// Keeps something for another area.
    fn keep(&mut self, errand: Errand, ctx: &mut Ctx<'_>) {
        match &errand {
            Errand::Open(Wanted { session, .. }) | Errand::Close(session) => {
                let session = *session;
                ctx.emit(|| Event::SessionWaits { session });
            }
            Errand::Repeat(_) => {}
        }
        self.errands.push(errand);
    }

    /// Gives up what the phone wanted. What waits in the phone to be sent fails with it.
    pub(crate) fn fail_errands(
        &mut self,
        reason: SessionFailure,
        retries: &mut Retries,
        ctx: &mut Ctx<'_>,
    ) {
        self.uplink_data.clear();
        self.is_called = false;
        for errand in core::mem::take(&mut self.errands) {
            errand.fail(reason, retries, ctx);
        }
    }
}

impl Registered {
    /// Whether the phone waits for the answer to a service request. It has a radio
    /// connection then, but may not use it for anything else.
    pub(crate) const fn is_asking(&self) -> bool {
        match &self.service {
            Some(service) => service.is_asking(),
            None => false,
        }
    }

    /// Whether there is a radio connection, for whatever purpose.
    pub(crate) fn has_radio(&self) -> bool {
        self.connected || self.is_asking() || self.is_updating()
    }

    /// Whether the network serves the phone nowhere, so that it cannot tell it anything. After
    /// cause 28 it has to update its registration (§5.5.1.3.2 t), and answers when it is called.
    pub(crate) fn may_not_update(&self) -> bool {
        self.service.as_ref().is_some_and(|it| {
            matches!(it.limit, Limit::Barred { cause, .. } if cause != GmmCause::RestrictedServiceArea)
        })
    }

    /// Whether the network refused the phone only in its tracking area.
    pub(crate) fn is_barred_here(&self) -> bool {
        self.service.as_ref().is_some_and(
            |it| matches!(it.limit, Limit::Barred { cause, .. } if forbids_area(cause)),
        )
    }

    /// The phone is in another tracking area now.
    pub(crate) fn has_left_bar(&mut self) {
        if self.is_barred_here()
            && let Some(service) = &mut self.service
        {
            service.limit = Limit::None;
        }
    }

    /// Whether the phone is where its contract does not let it use a service.
    pub(crate) fn is_not_served_here(&self) -> bool {
        let service = self.service.as_ref();
        service.is_some_and(|it| matches!(it.limit, Limit::NotServed))
    }

    /// The phone is in another area, where it may be served or not. The network says so when it
    /// accepts the update.
    pub(crate) fn may_be_served(&mut self) {
        if self.is_not_served_here()
            && let Some(service) = &mut self.service
        {
            service.limit = Limit::None;
        }
    }

    /// Whether the phone can say something about its sessions right now. With a connection in a
    /// restricted area it may not (§5.3.5.2).
    pub(crate) fn may_use_connection(&self) -> bool {
        let service = self.service.as_ref();
        let is_limited = |limit: &Limit| matches!(limit, Limit::Barred { .. } | Limit::NotServed);
        self.connected && !service.is_some_and(|it| is_limited(&it.limit))
    }

    /// Whether T3525 runs.
    pub(crate) fn asks_for_nothing(&self) -> bool {
        let service = self.service.as_ref();
        service.is_some_and(|service| matches!(service.limit, Limit::Pausing(_)))
    }

    /// Whether the phone may ask for something of its own.
    pub(crate) fn may_ask(&self) -> bool {
        let service = self.service.as_ref();
        service.is_none_or(|service| matches!(service.limit, Limit::None))
    }

    /// Remembers what the phone needs a connection for. [`Phone::stay`] asks for one.
    pub(crate) fn needs_connection(
        &mut self,
        errand: Errand,
        retries: &mut Retries,
        ctx: &mut Ctx<'_>,
    ) {
        let service = self.service.get_or_insert_default();
        match service.limit {
            Limit::Pausing(_) => errand.fail(SessionFailure::Pausing, retries, ctx),
            Limit::Barred { cause, .. } => {
                errand.fail(SessionFailure::ServiceRejected(cause), retries, ctx);
            }
            Limit::NotServed => service.keep(errand, ctx),
            Limit::None => service.errands.push(errand),
        }
    }

    /// Asks for the user plane of an open session, if the phone may ask. [`Phone::stay`] does
    /// so.
    pub(crate) fn needs_user_plane(&mut self, session: PduSessionId) {
        if !self.waits_for_user_plane(session) {
            let service = self.service.get_or_insert_default();
            if matches!(service.limit, Limit::None) {
                service.uplink_data.insert(session);
            }
        }
    }

    /// Whether the network may still bring the user plane of a session back.
    pub(crate) fn waits_for_user_plane(&self, session: PduSessionId) -> bool {
        self.service.as_ref().is_some_and(|service| {
            let asking = service.asking.as_ref();
            asking.is_some_and(|it| it.uplink_data.contains(&session))
                || service.uplink_data.contains(&session)
        })
    }

    /// Whether the phone wants to open this session as soon as it has a connection.
    pub(crate) fn will_open(&self, session: PduSessionId) -> bool {
        let mut errands = self.service.iter().flat_map(|service| &service.errands);
        errands.any(|errand| matches!(errand, Errand::Open(it) if it.session == session))
    }

    /// The same for closing it.
    pub(crate) fn will_close(&self, session: PduSessionId) -> bool {
        let mut errands = self.service.iter().flat_map(|service| &service.errands);
        errands.any(|errand| matches!(errand, Errand::Close(it) if *it == session))
    }

    /// The same for asking once more to open or close it.
    pub(crate) fn will_repeat(&self, session: PduSessionId) -> bool {
        let mut errands = self.service.iter().flat_map(|service| &service.errands);
        errands.any(|errand| matches!(errand, Errand::Repeat(it) if *it == session))
    }

    /// The phone does not want any more to open or close a session for which it has not asked yet.
    pub(crate) fn withdraw(&mut self, session: PduSessionId) {
        if let Some(service) = &mut self.service {
            service.errands.retain(|errand| match errand {
                Errand::Open(Wanted { session: it, .. }) | Errand::Close(it) => *it != session,
                Errand::Repeat(_) => true,
            });
        }
    }

    /// The phone answers the call of the network in another way than with a service request.
    /// Returns whether there was one.
    pub(crate) fn answers_call(&mut self) -> bool {
        let service = self.service.as_mut();
        service.is_some_and(|it| core::mem::take(&mut it.is_called))
    }

    /// Keeps only those sessions to open for which this holds.
    pub(crate) fn retain_opening(&mut self, mut keep: impl FnMut(&mut Wanted) -> bool) {
        if let Some(service) = &mut self.service {
            service.errands.retain_mut(|errand| match errand {
                Errand::Open(wanted) => keep(wanted),
                Errand::Close(_) | Errand::Repeat(_) => true,
            });
        }
    }

    pub(crate) fn wants_service(&self) -> bool {
        let service = self.service.as_ref();
        service.is_some_and(|it| {
            // It wants nothing of its own while it may not ask, or cannot have it where it is.
            let wants_more = !it.errands.is_empty() || !it.uplink_data.is_empty();
            let may_ask = !matches!(it.limit, Limit::NotServed);
            !it.is_asking() && (it.is_called || wants_more && may_ask)
        })
    }

    /// The service request ended without success. The attempts still count.
    pub(crate) fn stop_asking(
        &mut self,
        reason: SessionFailure,
        retries: &mut Retries,
        ctx: &mut Ctx<'_>,
    ) {
        if let Some(service) = self.service.as_mut().filter(|it| it.is_asking()) {
            service.stop_asking(ctx);
            if matches!(service.limit, Limit::NotServed) {
                // It only answered a call.
                service.is_called = false;
                return;
            }
            service.fail_errands(reason, retries, ctx);
            if service.attempts == 0 && matches!(service.limit, Limit::None) {
                self.service = None;
            }
        }
    }

    /// The gNB had no room for a service request, so the phone still wants what it asked for. If it answered a
    /// call, the network calls again.
    pub(crate) fn postpone_service(&mut self, ctx: &mut Ctx<'_>) {
        let Some(service) = &mut self.service else {
            return;
        };
        let Some(asking) = service.asking.take() else {
            return;
        };
        if let Some(timer) = asking.answer_due {
            ctx.cancel_timer(timer);
        }
        service.is_called = false;
        service.uplink_data.extend(asking.uplink_data);
        let is_idle = service.errands.is_empty() && service.uplink_data.is_empty();
        if is_idle && service.attempts == 0 && matches!(service.limit, Limit::None) {
            self.service = None;
        }
    }

    /// The registration ends, and all that belongs to it. Returns what the phone can use for
    /// the next one.
    pub(crate) fn end(self, retries: &mut Retries, ctx: &mut Ctx<'_>) -> Known {
        if let Some(mut service) = self.service {
            service.stop(ctx);
            service.fail_errands(SessionFailure::RegistrationEnded, retries, ctx);
        }
        if let Some(update) = self.update {
            update.stop(ctx);
        }
        if let Some(timer) = self.periodic {
            ctx.cancel_timer(timer);
        }
        self.sessions.end(retries, ctx);
        Known {
            guti: self.guti,
            security: self.session.end(ctx),
        }
    }
}

impl Phone {
    /// The network looks for the phone (§5.6.2.2.1). The phone answers also while T3525 runs
    /// (§5.6.1.7 a) and in a restricted area (§5.3.5.2), but not where the network refused to serve
    /// it at all. Afterwards the same limits hold as before. If it is connecting already, it goes on with that (§5.6.2.2.3 b).
    pub(crate) fn called(
        &mut self,
        mut registered: Registered,
        identity: STmsi,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let is_meant = registered
            .guti
            .is_some_and(|guti| guti.s_tmsi() == identity);
        if !is_meant || registered.has_radio() && !self.rests_quietly() {
            return State::Registered(registered);
        }
        if self.is_resting() {
            registered = self.give_up_rest(registered, ctx);
        }
        ctx.emit(|| Event::Paged);
        // The core has time for this (§5.6.2.2.1).
        self.stop_waiting_for_core(ctx);
        let is_served = !registered.may_not_update();
        let service = registered.service.get_or_insert_default();
        service.is_called = is_served;
        self.stay(registered, ctx)
    }

    /// Asks for a connection or a user plane if the phone needs one and may ask (§5.6.1.1,
    /// cases a and c to e, and §5.6.1.2.1). Otherwise it updates its registration if it has to. It
    /// does one after the other. In another area than before, the update comes first, because the
    /// network does not expect the phone there (§5.6.1.1).
    pub(crate) fn connect_if_needed(
        &mut self,
        mut registered: Registered,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let wants_service = registered.wants_service()
            && !registered.has_to_update_first()
            && !self.updates_first(&mut registered, ctx);
        let is_called = registered.service.as_ref().is_some_and(|it| it.is_called);
        if wants_service && !registered.connected && !is_called && self.has_to_wait(ctx) {
            return State::Registered(registered);
        }
        let Some(service) = registered.service.as_mut().filter(|_| wants_service) else {
            return self.update_if_needed(registered, ctx);
        };
        let wanted = core::mem::take(&mut service.uplink_data);
        let (kind, cause) = if service.is_called {
            (
                ServiceType::MobileTerminated,
                RrcEstablishmentCause::MtAccess,
            )
        } else if wanted.is_empty() {
            (ServiceType::Signalling, RrcEstablishmentCause::MoSignalling)
        } else {
            (ServiceType::Data, RrcEstablishmentCause::MoData)
        };
        let uplink_data = (!wanted.is_empty()).then(|| wanted.clone());
        let asking = |ctx: &mut Ctx<'_>| {
            Some(Asking {
                answer_due: Some(ctx.set_timer(ANSWER_TIMEOUT, Timer::Service)),
                uplink_data: wanted,
            })
        };
        if registered.connected {
            service.asking = asking(ctx);
            return self.ask_while_connected(registered, kind, uplink_data, ctx);
        }
        let sessions = registered.sessions.numbers();
        let request = (registered.guti)
            .zip(registered.session.keys())
            .map(|(guti, keys)| {
                let request = nas::ServiceRequest {
                    key_set: KeySet::native(keys.key_set),
                    kind,
                    identity: guti.s_tmsi(),
                    uplink_data,
                    sessions: Some(sessions),
                    container: None,
                };
                (guti, keys.context.protect_initial(request))
            });
        let Some((guti, Ok(octets))) = request else {
            return self.registers_anew(registered, ctx);
        };
        if let Some(keys) = registered.session.keys() {
            self.connects_with(&keys.context);
        }
        let connect = Uplink::Connect {
            cause,
            s_tmsi: Some(guti.s_tmsi()),
            nas: octets.into(),
            attempt: None,
            can_use_two: self.can_use_two(),
        };
        self.send_signaling(connect, ctx);
        if let Some(service) = &mut registered.service {
            service.asking = asking(ctx);
        }
        State::Registered(registered)
    }

    /// Asks for user planes on the connection that there is. The request does not say which
    /// sessions the phone has, because one that is just being opened would seem to be missing.
    fn ask_while_connected(
        &mut self,
        mut registered: Registered,
        kind: ServiceType,
        uplink_data: Option<BTreeSet<PduSessionId>>,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let key_set = registered.session.keys().map(|keys| keys.key_set);
        if let (Some(guti), Some(key_set)) = (registered.guti, key_set) {
            let request = nas::ServiceRequest {
                key_set: KeySet::native(key_set),
                kind,
                identity: guti.s_tmsi(),
                uplink_data,
                sessions: None,
                container: None,
            };
            self.send(request, &mut registered.session, ctx);
        }
        State::Registered(registered)
    }

    /// Registers from the start, because every count is used up, so that the keys are of no use
    /// any more (§4.4.3.5). The network could not check a request, and would refuse it with
    /// cause 9.
    pub(crate) fn registers_anew(&mut self, registered: Registered, ctx: &mut Ctx<'_>) -> State {
        let guti = registered.guti;
        self.registers_instead(registered, ctx);
        self.slices.left();
        ctx.emit(|| Event::Deregistered(Departure::ToRegisterAgain));
        let security = None;
        self.register(Known { guti, security }, ctx)
    }

    /// The phone has to register from the start before it can open the sessions that it wants.
    /// All others are gone.
    fn registers_instead(&mut self, mut registered: Registered, ctx: &mut Ctx<'_>) -> Known {
        if let Some(service) = &mut registered.service {
            for errand in core::mem::take(&mut service.errands) {
                match errand {
                    Errand::Open(wanted) => self.open_later(wanted, true, ctx),
                    // It ends with the registration.
                    Errand::Close(_) | Errand::Repeat(_) => {}
                }
            }
        }
        registered.end(&mut self.retries, ctx)
    }

    /// The network serves the phone (§5.6.1.4.1).
    pub(crate) fn service_accepted(
        &mut self,
        registered: &mut Registered,
        accept: &ServiceAccept,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(mut service) = registered.service.take() else {
            return;
        };
        service.stop_asking(ctx);
        let limit = core::mem::take(&mut service.limit);
        let is_not_served = matches!(limit, Limit::NotServed);
        if let Limit::Pausing(timer) = limit {
            // It has what it paused for (§10.2).
            ctx.cancel_timer(timer);
        } else if matches!(limit, Limit::Barred { .. } | Limit::NotServed) {
            // It may still be where it was.
            registered.service = Some(Box::new(Service {
                limit,
                ..Service::default()
            }));
        }
        registered.connected = true;
        ctx.emit(|| Event::ServiceAccepted);
        registered
            .sessions
            .keep_only(accept.sessions.as_ref(), &mut self.retries, ctx);
        if let Some(limited) = registered.service.as_mut().filter(|_| is_not_served) {
            limited.errands = service.errands;
            return;
        }
        self.do_errands(registered, *service, ctx);
    }

    /// The network accepted a registration, or an update of it, and said where it serves the phone
    /// (§5.3.5.2). A refusal of an earlier service counts no more, nor do failed attempts
    /// (§5.6.1.1). So the phone does what it wants, or keeps it for another area.
    pub(crate) fn serves_or_not(
        &mut self,
        registered: &mut Registered,
        is_served: bool,
        ctx: &mut Ctx<'_>,
    ) {
        let was_served = !registered.is_not_served_here();
        let service = registered.service.take();
        let service = service.map(|mut service| {
            service.stop(ctx);
            service
        });
        if is_served {
            if let Some(service) = service {
                self.do_errands(registered, *service, ctx);
            }
            return;
        }
        let mut limited = Service {
            limit: Limit::NotServed,
            ..Service::default()
        };
        if was_served {
            ctx.emit(|| Event::NotServedHere);
        }
        for errand in service.into_iter().flat_map(|service| service.errands) {
            if was_served {
                limited.keep(errand, ctx);
            } else {
                limited.errands.push(errand);
            }
        }
        registered.service = Some(Box::new(limited));
    }

    /// Does what waited for a connection.
    pub(crate) fn do_errands(
        &mut self,
        registered: &mut Registered,
        service: Service,
        ctx: &mut Ctx<'_>,
    ) {
        for errand in service.errands {
            match errand {
                Errand::Open(wanted) => self.open_session(registered, wanted, ctx),
                Errand::Close(session) if registered.sessions.has(session) => {
                    self.close_session(registered, session, ctx);
                }
                // The network did not have it either.
                Errand::Close(_) => {}
                Errand::Repeat(session) => self.send_session_request(registered, session, ctx),
            }
        }
        // It wanted to send something else in the meantime.
        for session in service.uplink_data {
            if registered.sessions.lacks_user_plane(session) {
                registered.needs_user_plane(session);
            }
        }
    }

    /// The network does not serve the phone (§5.6.1.5). It ends the connection.
    ///
    /// A real phone also looks for another network. This one only looks for another tracking area,
    /// see [`Phone::check_area`].
    pub(crate) fn service_rejected(
        &mut self,
        mut registered: Registered,
        reject: ServiceReject,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let ServiceReject {
            cause,
            sessions,
            wait,
        } = reject;
        ctx.emit(|| Event::ServiceRejected(cause));
        if registered.session.is_protected() {
            registered
                .sessions
                .keep_only(sessions.as_ref(), &mut self.retries, ctx);
        }
        if let Some(wait) = wait_for_core(cause, wait) {
            // The phone asks again after this if it still wants something.
            let is_protected = registered.session.is_protected();
            self.start_waiting_for_core(wait, is_protected, ctx);
            if let Some(service) = &mut registered.service {
                service.attempts = 0;
            }
            registered.postpone_service(ctx);
            return self.refused(registered, ctx);
        }
        let mut registered = match self.not_served(registered, cause, ctx) {
            ControlFlow::Break(state) => return state,
            ControlFlow::Continue(registered) => registered,
        };
        // The phone stays registered and may ask again (§5.6.1.7 i). For 22 that is so
        // without T3346. The others that §5.6.1.5 treats, such as 31 or 78,
        // are for phones, cells or accesses of a kind that is not there.
        if let Some(service) = &mut registered.service {
            service.attempts = 0;
        }
        let reason = SessionFailure::ServiceRejected(cause);
        registered.stop_asking(reason, &mut self.retries, ctx);
        self.refused(registered, ctx)
    }

    /// Goes on after the network refused a service or an update of the registration, as far as
    /// the cause says the same for both (§5.5.1.3.5, §5.6.1.5). Otherwise the caller goes on.
    pub(crate) fn not_served(
        &mut self,
        mut registered: Registered,
        cause: GmmCause,
        ctx: &mut Ctx<'_>,
    ) -> ControlFlow<State, Registered> {
        let failure = Failure::Rejected(cause);
        let doubted = if registered.session.is_protected() {
            self.refusals.believe(failure);
            None
        } else {
            self.refusals.doubt(failure, ctx)
        };
        self.refused_here(cause, doubted.is_some(), ctx.now());
        ControlFlow::Break(match cause {
            GmmCause::UeIdentityCannotBeDerived | GmmCause::ImplicitlyDeregistered => {
                let known = self.registers_instead(registered, ctx);
                ctx.emit(|| Event::Deregistered(Departure::ToRegisterAgain));
                let keeps_identity = cause == GmmCause::ImplicitlyDeregistered;
                let known = if keeps_identity {
                    known
                } else {
                    Known::default()
                };
                self.register_on_release(known, ctx)
            }
            GmmCause::IllegalUe
            | GmmCause::IllegalMe
            | GmmCause::ServicesNotAllowed
            | GmmCause::PlmnNotAllowed
            | GmmCause::TrackingAreaNotAllowed
            | GmmCause::ServingNetworkNotAuthorized => {
                registered.end(&mut self.retries, ctx);
                self.reset_attempts(ctx);
                ctx.emit(|| Event::Deregistered(Departure::Removed(Some(cause))));
                if let Some(after) = doubted {
                    ctx.emit(|| Event::WillRetry { after });
                }
                self.expect_release(ctx);
                State::Deregistered(Deregistered {
                    register_after_refusal: doubted.is_some(),
                    register_elsewhere: is_about_area(cause),
                    ..Deregistered::default()
                })
            }
            // The phone stays registered, but may not use this cell, area or network.
            GmmCause::RoamingNotAllowed
            | GmmCause::NoSuitableCells
            | GmmCause::N1ModeNotAllowed
            | GmmCause::RestrictedServiceArea
            | GmmCause::NotAuthorizedForCag => {
                self.fail_waiting(&mut registered, cause, ctx);
                if cause == GmmCause::RestrictedServiceArea {
                    // It does so once the network has ended the connection.
                    registered.needs_update();
                }
                let is_doubted = doubted.is_some();
                registered.service = Some(Box::new(Service {
                    limit: Limit::Barred { cause, is_doubted },
                    ..Service::default()
                }));
                self.refused(registered, ctx)
            }
            _ => return ControlFlow::Continue(registered),
        })
    }

    /// T3517 expired (§5.6.1.7 a). The phone asks again at once, until it has asked too often.
    pub(crate) fn service_not_answered(
        &mut self,
        mut registered: Registered,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let Some(service) = registered.service.as_mut().filter(|it| it.is_asking()) else {
            return State::Registered(registered);
        };
        if registered.connected {
            // The connection stays. The phone gives up what it asked for, but not what it wanted
            // in the meantime.
            if let Some(service) = registered.service.take() {
                self.do_errands(&mut registered, *service, ctx);
            }
            return self.stay(registered, ctx);
        }
        let asked = service.asking.take().map(|asking| asking.uplink_data);
        // An answer to a page does not count. If the network still wants something, it calls again.
        if !core::mem::take(&mut service.is_called) {
            service.attempts = service.attempts.saturating_add(1);
        }
        if !matches!(service.limit, Limit::None) {
            // It only answered a call, and had not asked for anything.
        } else if service.attempts >= MAX_ATTEMPTS {
            service.fail_errands(SessionFailure::NoAnswer, &mut self.retries, ctx);
            service.limit = Limit::Pausing(ctx.set_timer(PAUSE, Timer::ServicePause));
        } else {
            service.uplink_data.extend(asked.into_iter().flatten());
        }
        self.leave(registered, Failure::NoAnswer, ctx)
    }
}

/// T3247 expired, so the phone gives a network another chance that may not have been the one
/// that refused it (§5.3.20.2).
pub(crate) fn doubt_is_over(registered: &mut Registered) {
    if let Some(service) = &mut registered.service
        && let Limit::Barred {
            is_doubted: true, ..
        } = service.limit
    {
        service.limit = Limit::None;
    }
}

/// T3525 expired. The phone may ask again, but its attempts still count.
pub(crate) fn pause_is_over(registered: &mut Registered) {
    if let Some(service) = &mut registered.service {
        service.limit = Limit::None;
    }
}

/// Keeps T3517 in step with an authentication during the request: it stops while the phone
/// waits for another challenge, and then starts again (§5.4.1.3.7).
pub(crate) fn wait_for_answer(registered: &mut Registered, waits: bool, ctx: &mut Ctx<'_>) {
    let Some(service) = &mut registered.service else {
        return;
    };
    if let Some(Asking { answer_due, .. }) = &mut service.asking {
        if waits {
            answer_due.get_or_insert_with(|| ctx.set_timer(ANSWER_TIMEOUT, Timer::Service));
        } else if let Some(timer) = answer_due.take() {
            ctx.cancel_timer(timer);
        }
    }
}
