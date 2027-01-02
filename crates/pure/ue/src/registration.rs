//! Initial registration (TS 24.501 §5.5.1.2), and what the phone does when it fails.

use alloc::vec::Vec;
use core::{num::NonZeroU16, time::Duration};

use rusty_core_codec::{
    nas::{
        GmmCause, KeySet, Message as Nas, RegistrationAccept, RegistrationComplete,
        RegistrationKind, RegistrationRequest,
    },
    ngap::RrcEstablishmentCause,
};
use rusty_core_node::TimerId;
use rusty_core_types::Guti;
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, Deregistered, Event, Failure, Known, Occasion, Phone, Registered, State, Timer, Uplink,
    barring::wait_for_core,
    data_session::DataSessions,
    refusals::is_about_area,
    session::{CAPABILITY, Outcome, Session},
};

/// How long T3510 runs (TS 24.501 §10.2).
pub(crate) const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);
/// T3511, the time until the next attempt (TS 24.501 §10.2).
pub(crate) const SHORT_PAUSE: Duration = Duration::from_secs(10);
/// T3502, the time after the last attempt until the phone starts from the beginning
/// (TS 24.501 §10.2). The network could change it, but the simulated one does not.
pub(crate) const LONG_PAUSE: Duration = Duration::from_mins(12);
/// After so many attempts, the phone makes a [`LONG_PAUSE`] (TS 24.501 §5.5.1.2.7).
pub(crate) const MAX_ATTEMPTS: u8 = 5;

/// A registration that is under way.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Registration {
    /// T3510. It stops while T3520 runs.
    answer_due: Option<TimerId>,
    /// The octets of the whole request, without protection.
    request: Vec<u8>,
    /// The temporary identity from the last registration.
    guti: Option<Guti>,
    session: Session,
}

impl Registration {
    pub(crate) const fn guti(&self) -> Option<Guti> {
        self.guti
    }

    fn stop_waiting(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(timer) = self.answer_due.take() {
            ctx.cancel_timer(timer);
        }
    }

    pub(crate) fn forget_answer(&mut self, ctx: &mut Ctx<'_>) {
        self.session.forget_answer(ctx);
    }

    /// Ends the registration, and returns what the phone can use for the next one.
    pub(crate) fn end(self, ctx: &mut Ctx<'_>) -> Known {
        let (guti, session) = self.into_session(ctx);
        Known {
            guti,
            security: session.end(ctx),
        }
    }

    /// Ends the registration, but not what else goes on on its connection.
    pub(crate) fn into_session(mut self, ctx: &mut Ctx<'_>) -> (Option<Guti>, Session) {
        self.stop_waiting(ctx);
        (self.guti, self.session)
    }
}

/// What a phone does after a registration that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Consequence {
    /// It forgets everything and does not try again, unless it doubts the refusal.
    StartOver,
    /// It keeps what it has, but does not try again, with the same exception.
    Stop,
    /// It tries again soon.
    TryAgain,
    /// It does not try again soon, as if it had tried too often.
    Pause,
    /// The same, but it keeps what it has.
    WaitForSlice,
}

impl Failure {
    /// Whether a phone that updates its registration makes a [`LONG_PAUSE`] at once.
    pub(crate) fn ends_attempts(self) -> bool {
        matches!(self.consequence(), Consequence::Pause | Consequence::Stop)
    }

    /// TS 24.501 §5.5.1.2.5 and §5.5.1.2.7.
    ///
    /// A real phone also looks for another network. This one only looks for another tracking area,
    /// see [`Phone::check_area`].
    const fn consequence(self) -> Consequence {
        match self {
            Self::AuthenticationRejected
            | Self::Rejected(
                GmmCause::IllegalUe
                | GmmCause::IllegalMe
                | GmmCause::ServicesNotAllowed
                | GmmCause::PlmnNotAllowed
                | GmmCause::TrackingAreaNotAllowed
                | GmmCause::RoamingNotAllowed
                | GmmCause::NoSuitableCells
                | GmmCause::N1ModeNotAllowed
                | GmmCause::ServingNetworkNotAuthorized,
            ) => Consequence::StartOver,
            // The first is about this cell (§5.4.1.3.7), the second about its slices.
            Self::NetworkNotGenuine | Self::Rejected(GmmCause::NoNetworkSlicesAvailable) => {
                Consequence::Stop
            }
            Self::Rejected(
                GmmCause::SemanticallyIncorrectMessage
                | GmmCause::InvalidMandatoryInformation
                | GmmCause::MessageTypeNotImplemented
                | GmmCause::InformationElementNotImplemented
                | GmmCause::ProtocolErrorUnspecified,
            ) => Consequence::Pause,
            Self::NoAnswer | Self::NoConnection | Self::ConnectionLost | Self::Rejected(_) => {
                Consequence::TryAgain
            }
        }
    }
}

impl Phone {
    /// Starts a registration, or waits until the gNB may have room for the phone and the core time.
    pub(crate) fn register(&mut self, known: Known, ctx: &mut Ctx<'_>) -> State {
        if self.has_to_wait(ctx) {
            return State::Deregistered(Deregistered {
                known,
                register_on: Some(Occasion::MayConnect),
                ..Deregistered::default()
            });
        }
        State::Registering(self.request_registration(known, ctx))
    }

    /// T3511 or T3502 expired.
    pub(crate) fn register_after_pause(
        &mut self,
        known: Known,
        timer: Timer,
        ctx: &mut Ctx<'_>,
    ) -> State {
        if timer == Timer::LongPause {
            self.reset_attempts(ctx);
            // A slice that was away may be back.
            self.slices.left();
        }
        self.register(known, ctx)
    }

    /// Asks the network for a registration. A phone that was registered before gives the temporary
    /// identity from then, and protects the request with its keys (TS 24.501 §4.4.6
    /// and §5.5.1.2.2).
    fn request_registration(&mut self, known: Known, ctx: &mut Ctx<'_>) -> Registration {
        let Known { guti, mut security } = known;
        if guti.is_none() {
            // The network finds the keys by the temporary identity.
            security = None;
        }
        let request = RegistrationRequest {
            kind: RegistrationKind::Initial,
            follow_on: false,
            key_set: (security.as_ref()).and_then(|keys| KeySet::native(keys.key_set)),
            identity: self.identity(guti, ctx),
            security_capability: Some(CAPABILITY),
            requested_slices: self.slices.requested(),
            reads_extended_refusals: self.knows_full_slices,
            sessions: None,
            container: None,
        };
        let whole = Nas::from(request.clone())
            .encode()
            .expect("a request for at most 8 slices always fits");
        let first = if let Some(security) = &mut security {
            let Ok(protected) = security.context.protect_initial(request) else {
                // Every count is used up, so the keys are of no use any more (§4.4.3.5).
                let security = None;
                return self.request_registration(Known { guti, security }, ctx);
            };
            self.connects_with(&security.context);
            protected
        } else {
            // The rest follows in the Security Mode Complete (§4.4.6).
            Nas::from(request.cleartext())
                .encode()
                .expect("a part of what fits")
        };
        let connect = Uplink::Connect {
            cause: RrcEstablishmentCause::MoSignalling,
            s_tmsi: guti.map(Guti::s_tmsi),
            nas: first.into(),
            attempt: None,
            can_use_two: self.can_use_two(),
        };
        self.send_signaling(connect, ctx);
        Registration {
            answer_due: Some(ctx.set_timer(ANSWER_TIMEOUT, Timer::Registration)),
            request: whole,
            guti,
            session: Session::new(security),
        }
    }

    /// Handles what the core sends during a registration.
    pub(crate) fn continue_registration(
        &mut self,
        mut registration: Registration,
        octets: &[u8],
        ctx: &mut Ctx<'_>,
    ) -> State {
        let Registration {
            session, request, ..
        } = &mut registration;
        let outcome = self.receive(session, Some(request), false, octets, ctx);
        let state = match outcome {
            Outcome::Done => State::Registering(registration),
            Outcome::Answered => {
                registration
                    .answer_due
                    .get_or_insert_with(|| ctx.set_timer(ANSWER_TIMEOUT, Timer::Registration));
                State::Registering(registration)
            }
            Outcome::Refused => {
                registration.stop_waiting(ctx);
                State::Registering(registration)
            }
            Outcome::NotGenuine => self.give_up(registration, Failure::NetworkNotGenuine, ctx),
            Outcome::Other(message) => self.handle_message(registration, message, ctx),
        };
        match state {
            State::Registering(registration) if registration.session.is_used_up() => {
                self.give_up(registration, Failure::ConnectionLost, ctx)
            }
            State::Registered(registered) if registered.session.is_used_up() => {
                self.leave(registered, Failure::ConnectionLost, ctx)
            }
            other => other,
        }
    }

    /// Handles a message that the phone may trust as far as that is possible.
    fn handle_message(
        &mut self,
        mut registration: Registration,
        message: Nas,
        ctx: &mut Ctx<'_>,
    ) -> State {
        match message {
            Nas::AuthenticationReject(_) => {
                self.fail(registration, Failure::AuthenticationRejected, ctx)
            }
            Nas::RegistrationReject(reject) => {
                // Otherwise anyone could take slices from the phone.
                if registration.session.is_protected() {
                    self.slices.refused(&reject.refused_slices, ctx);
                }
                if let Some(wait) = wait_for_core(reject.cause, reject.wait) {
                    return self.registers_later(registration, wait, ctx);
                }
                self.fail(registration, Failure::Rejected(reject.cause), ctx)
            }
            // Without protection, an accept does not get here.
            Nas::RegistrationAccept(accept) if registration.session.is_protected() => {
                registration.stop_waiting(ctx);
                self.accepted(&accept, registration, ctx)
            }
            // The registration goes on, and shows the network that the phone is there
            // (§5.5.1.2.7 g).
            Nas::NetworkDeregistrationRequest(_) => {
                let from = self.gnb;
                ctx.emit(|| Event::Unexpected { from });
                State::Registering(registration)
            }
            other => {
                let Registration { guti, session, .. } = &mut registration;
                self.handle_any_time(&other, *guti, session, ctx);
                State::Registering(registration)
            }
        }
    }

    /// TS 24.501 §5.5.1.2.4.
    fn accepted(
        &mut self,
        accept: &RegistrationAccept,
        registration: Registration,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let Registration {
            guti: old_guti,
            mut session,
            ..
        } = registration;
        self.reset_attempts(ctx);
        self.refusals.accepted();
        let can_ask = self.slices.accepted(accept, ctx);
        self.area_accepted(accept);
        self.update_every.accepted(accept);
        session.settle(ctx);
        let guti = accept.guti;
        if guti.is_some() {
            self.send(RegistrationComplete, &mut session, ctx);
        }
        ctx.emit(|| Event::Registered { guti });
        let mut registered = Registered {
            // Without a new one, the old one stays valid.
            guti: guti.or(old_guti),
            session,
            sessions: DataSessions::default(),
            connected: true,
            service: None,
            update: None,
            only_periodic: false,
            is_outdated: false,
            periodic: None,
        };
        if can_ask {
            registered.needs_update();
        }
        self.update_if_needed(registered, ctx)
    }

    /// The core has too much to do, which is no failure of the phone (§5.5.1.2.5). It ends the connection.
    fn registers_later(
        &mut self,
        registration: Registration,
        wait: NonZeroU16,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let is_protected = registration.session.is_protected();
        let known = registration.end(ctx);
        let failure = Failure::Rejected(GmmCause::Congestion);
        ctx.emit(|| Event::RegistrationFailed(failure));
        self.slices.not_registered();
        self.reset_attempts(ctx);
        self.start_waiting_for_core(wait, is_protected, ctx);
        self.expect_release(ctx);
        State::Deregistered(Deregistered {
            known,
            register_on: Some(Occasion::MayConnect),
            ..Deregistered::default()
        })
    }

    /// Ends a registration and the connection with it.
    pub(crate) fn give_up(
        &mut self,
        registration: Registration,
        failure: Failure,
        ctx: &mut Ctx<'_>,
    ) -> State {
        self.drop_connection(ctx);
        self.fail(registration, failure, ctx)
    }

    /// Ends a registration whose connection has ended, or will be ended by the network.
    pub(crate) fn fail(
        &mut self,
        registration: Registration,
        failure: Failure,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let doubted = if registration.session.is_protected() {
            self.refusals.believe(failure);
            None
        } else {
            self.refusals.doubt(failure, ctx)
        };
        let known = registration.end(ctx);
        ctx.emit(|| Event::RegistrationFailed(failure));
        if let Failure::Rejected(cause) = failure {
            self.refused_here(cause, doubted.is_some(), ctx.now());
        }
        if matches!(failure, Failure::Rejected(cause) if cause != GmmCause::NoNetworkSlicesAvailable)
        {
            self.slices.not_registered();
        }
        let mut consequence = failure.consequence();
        if consequence == Consequence::TryAgain {
            self.attempts += 1;
            if self.attempts >= MAX_ATTEMPTS {
                consequence = Consequence::Pause;
            }
        }
        if consequence == Consequence::StartOver {
            self.reset_attempts(ctx);
        }
        let stops = matches!(consequence, Consequence::StartOver | Consequence::Stop);
        let register_after_refusal = stops && doubted.is_some();
        if let Some(after) = doubted.filter(|_| stops) {
            ctx.emit(|| Event::WillRetry { after });
        }
        // The clause lets it try again once a slice may have room (§5.5.1.2.5, cause 62).
        let has_no_slice =
            failure == Failure::Rejected(GmmCause::NoNetworkSlicesAvailable) && doubted.is_none();
        let room = (self.slices.time_until_room(ctx.now())).filter(|_| has_no_slice);
        // One that is away can come back at any time. §5.2.2.3.3 a and e leave open when to ask.
        if has_no_slice && room.is_none() && self.slices.are_away() {
            consequence = Consequence::WaitForSlice;
        }
        if let Some(after) = room {
            ctx.emit(|| Event::WillRetry { after });
        }
        let mut pause = |after, timer| {
            ctx.emit(|| Event::WillRetry { after });
            Some(ctx.set_timer(after, timer))
        };
        let (known, retry) = match consequence {
            Consequence::StartOver => (Known::default(), None),
            Consequence::Stop => (known, None),
            Consequence::WaitForSlice => (known, pause(LONG_PAUSE, Timer::LongPause)),
            Consequence::TryAgain => (known, pause(SHORT_PAUSE, Timer::ShortPause)),
            Consequence::Pause => (Known::default(), pause(LONG_PAUSE, Timer::LongPause)),
        };
        // Otherwise the connection has ended.
        if matches!(
            failure,
            Failure::Rejected(_) | Failure::AuthenticationRejected
        ) {
            self.expect_release(ctx);
        }
        State::Deregistered(Deregistered {
            known,
            retry,
            register_after_refusal,
            register_on: room.map(|_| Occasion::Slice),
            register_elsewhere: matches!(failure, Failure::Rejected(cause) if is_about_area(cause)),
            vanished: None,
        })
    }
}
