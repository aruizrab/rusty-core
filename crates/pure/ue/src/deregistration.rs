//! How a phone leaves the network, because it wants to or has to (TS 24.501 §5.5.2).

use core::{num::NonZeroU16, time::Duration};

use rusty_core_codec::{
    nas::{
        AccessType, DeregistrationRequest, GmmCause, KeySet, Message as Nas,
        NetworkDeregistrationAccept, NetworkDeregistrationRequest,
    },
    ngap::RrcEstablishmentCause,
};
use rusty_core_node::TimerId;
use rusty_core_types::Guti;
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, Departure, Deregistered, Event, Failure, Known, Occasion, Phone, Registered, State, Timer,
    Uplink,
    barring::wait_for_core,
    refusals::forbids_area,
    registration::LONG_PAUSE,
    session::{Outcome, Security, Session},
};

/// How long T3521 runs (TS 24.501 §10.2).
const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);
/// At this expiry of T3521 the phone gives up, instead of asking again
/// (TS 24.501 §5.5.2.2.6 c).
const LAST_EXPIRY: u8 = 5;
/// How long a phone that is switched off has to get its request out (TS 24.501 §5.5.2.2.1).
/// It uses all of this time, unless the network ends the connection first.
const POWER_OFF: Duration = Duration::from_secs(5);

/// A phone that has asked the network to let it go, and waits for the answer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Leaving {
    guti: Option<Guti>,
    session: Session,
    /// T3521. It stops while T3520 runs.
    answer_due: Option<TimerId>,
    /// How often T3521 expired.
    expired: u8,
}

impl Leaving {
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

    /// Ends the procedure, and returns what the phone can use for the next registration.
    pub(crate) fn end(mut self, ctx: &mut Ctx<'_>) -> Known {
        self.stop_waiting(ctx);
        Known {
            guti: self.guti,
            security: self.session.end(ctx),
        }
    }
}

impl Phone {
    /// Leaves the network because the phone is told to (§5.5.2.2.1).
    pub(crate) fn leave_network(
        &mut self,
        state: State,
        switch_off: bool,
        ctx: &mut Ctx<'_>,
    ) -> State {
        if switch_off {
            self.forget_until_switched_on(ctx);
        }
        let known = match state {
            State::Deregistered(mut deregistered) => {
                deregistered.stop_waiting(ctx);
                // As if it left now. Otherwise it would depend on the last registration what it asks for next.
                self.slices.left();
                ctx.emit(|| Event::NothingToLeave);
                return State::Deregistered(deregistered);
            }
            // The registration ends without a word (§5.5.1.2.7 f).
            State::Registering(registration) => {
                self.slices.left();
                let (guti, session) = registration.into_session(ctx);
                if session.is_protected() {
                    return self.ask_to_leave(guti, session, switch_off, ctx);
                }
                // The network may still wait for a proof who this is. If the phone was
                // registered before, it can give one on a new connection.
                self.drop_connection(ctx);
                Known {
                    guti,
                    security: session.end(ctx),
                }
            }
            State::Registered(mut registered) => {
                if registered.connected {
                    let session = core::mem::take(&mut registered.session);
                    let guti = registered.end(&mut self.retries, ctx).guti;
                    return self.ask_to_leave(guti, session, switch_off, ctx);
                }
                // The network may not have read the service request.
                if registered.has_radio() {
                    self.drop_connection(ctx);
                }
                registered.end(&mut self.retries, ctx)
            }
            State::Leaving(mut leaving) if switch_off => {
                leaving.stop_waiting(ctx);
                let Leaving { guti, session, .. } = leaving;
                if session.is_protected() {
                    return self.ask_to_leave(guti, session, switch_off, ctx);
                }
                self.drop_connection(ctx);
                Known {
                    guti,
                    security: session.end(ctx),
                }
            }
            State::Leaving(_) => return state,
        };
        self.connect_to_leave(known, switch_off, ctx)
    }

    /// Forgets what counts only until the phone is switched off.
    pub(crate) fn forget_until_switched_on(&mut self, ctx: &mut Ctx<'_>) {
        self.waits.switched_off();
        self.refusals.switched_off(ctx);
        self.slices.switched_off(ctx);
        self.stop_waiting_for_room(ctx);
        self.forget_refused_areas();
    }

    fn request_to_leave(
        &mut self,
        guti: Option<Guti>,
        key_set: Option<u8>,
        switch_off: bool,
        ctx: &mut Ctx<'_>,
    ) -> DeregistrationRequest {
        DeregistrationRequest {
            switch_off,
            access: AccessType::ThreeGpp,
            key_set: key_set.and_then(KeySet::native),
            identity: self.identity(guti, ctx),
        }
    }

    /// Asks on a connection on which messages are protected.
    fn ask_to_leave(
        &mut self,
        guti: Option<Guti>,
        mut session: Session,
        switch_off: bool,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let request = self.request_to_leave(guti, session.key_set(), switch_off, ctx);
        self.send(request, &mut session, ctx);
        if session.is_used_up() && !switch_off {
            self.drop_connection(ctx);
        }
        self.wait_for_accept(guti, session, switch_off, ctx)
    }

    /// Asks with the first message of a new connection.
    ///
    /// Without its keys, the phone could not prove who it is, and the network would have to
    /// authenticate it only to let it go. So this phone just counts itself as gone. It also does if its gNB has
    /// no room for it at the moment (§5.5.2.2.6 b).
    pub(crate) fn connect_to_leave(
        &mut self,
        known: Known,
        switch_off: bool,
        ctx: &mut Ctx<'_>,
    ) -> State {
        match self.connect_with_request(known, switch_off, ctx) {
            Ok((guti, security)) => {
                self.wait_for_accept(guti, Session::new(Some(security)), switch_off, ctx)
            }
            Err(known) => gone(known, departure(switch_off), ctx),
        }
    }

    /// Returns what the phone is known by on the new connection. If there is none, it returns what is left
    /// for the next registration.
    fn connect_with_request(
        &mut self,
        known: Known,
        switch_off: bool,
        ctx: &mut Ctx<'_>,
    ) -> Result<(Option<Guti>, Security), Known> {
        let Known {
            guti,
            security: Some(mut security),
        } = known
        else {
            return Err(known);
        };
        if self.has_to_wait_for_room(ctx) {
            let security = Some(security);
            return Err(Known { guti, security });
        }
        let request = self.request_to_leave(guti, Some(security.key_set), switch_off, ctx);
        let octets = match security.context.protect_initial(request) {
            // The network finds the keys by the temporary identity.
            Ok(octets) if guti.is_some() => octets,
            _ => {
                let security = None;
                return Err(Known { guti, security });
            }
        };
        let connect = Uplink::Connect {
            cause: RrcEstablishmentCause::MoSignalling,
            s_tmsi: guti.map(Guti::s_tmsi),
            nas: octets.into(),
            attempt: None,
            can_use_two: self.can_use_two(),
        };
        self.send_signaling(connect, ctx);
        Ok((guti, security))
    }

    /// A phone that is switched off could not get its request out, because it rested and its gNB does not
    /// take it back. It has some time left to try again on a new connection.
    pub(crate) fn say_goodbye_again(
        &mut self,
        deregistered: Deregistered,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let known = match self.connect_with_request(deregistered.known, true, ctx) {
            Ok((guti, security)) => {
                self.expect_release_within(POWER_OFF, ctx);
                let security = Some(security);
                Known { guti, security }
            }
            Err(known) => {
                self.forget_remainder(ctx);
                known
            }
        };
        State::Deregistered(Deregistered {
            known,
            ..deregistered
        })
    }

    /// T3521 expired (§5.5.2.2.6 c).
    pub(crate) fn ask_to_leave_again(&mut self, mut leaving: Leaving, ctx: &mut Ctx<'_>) -> State {
        leaving.answer_due = None;
        leaving.expired += 1;
        if leaving.expired == LAST_EXPIRY {
            return self.stop_leaving(leaving, ctx);
        }
        let Leaving { guti, session, .. } = &mut leaving;
        let request = self.request_to_leave(*guti, session.key_set(), false, ctx);
        self.send_or_start_with(request, session, ctx);
        if leaving.session.is_used_up() {
            return self.stop_leaving(leaving, ctx);
        }
        leaving.answer_due = Some(ctx.set_timer(ANSWER_TIMEOUT, Timer::Deregistration));
        State::Leaving(leaving)
    }

    /// Ends the connection because the network does not let the phone go. It counts itself as
    /// gone.
    pub(crate) fn stop_leaving(&mut self, leaving: Leaving, ctx: &mut Ctx<'_>) -> State {
        self.drop_connection(ctx);
        gone(leaving.end(ctx), Departure::Wanted, ctx)
    }

    /// Handles what the core sends before it lets the phone go. The procedures that the core
    /// has under way go on (§5.5.2.2.6 e).
    pub(crate) fn continue_leaving(
        &mut self,
        mut leaving: Leaving,
        octets: &[u8],
        ctx: &mut Ctx<'_>,
    ) -> State {
        match self.receive(&mut leaving.session, None, false, octets, ctx) {
            Outcome::Done => {}
            // T3521 stops while the phone waits for another challenge (§5.4.1.3.7).
            Outcome::Refused => leaving.stop_waiting(ctx),
            Outcome::Answered => {
                (leaving.answer_due)
                    .get_or_insert_with(|| ctx.set_timer(ANSWER_TIMEOUT, Timer::Deregistration));
            }
            Outcome::NotGenuine => return self.stop_leaving(leaving, ctx),
            Outcome::Other(Nas::DeregistrationAccept(_)) => {
                self.identity.forget_suci(ctx);
                self.expect_release(ctx);
                return gone(leaving.end(ctx), Departure::Wanted, ctx);
            }
            // Both want the same. The phone need not register again, even if it should (d).
            Outcome::Other(Nas::NetworkDeregistrationRequest(request))
                if concerns_this_access(request) =>
            {
                self.send(NetworkDeregistrationAccept, &mut leaving.session, ctx);
                let known = leaving.end(ctx);
                if request.register_again {
                    self.waits.registers_again();
                    self.expect_release(ctx);
                    self.stop_waiting_for_core(ctx);
                    return gone(known, Departure::Wanted, ctx);
                }
                return self.removed(known, (request.cause, request.wait), ctx);
            }
            Outcome::Other(Nas::AuthenticationReject(_)) => {
                // The phone wants to leave, so it does not matter when it could register again.
                let failure = Failure::AuthenticationRejected;
                if leaving.session.is_protected() {
                    self.refusals.believe(failure);
                } else {
                    self.refusals.doubt(failure, ctx);
                }
                self.identity.forget_suci(ctx);
                leaving.end(ctx);
                self.expect_release(ctx);
                return gone(Known::default(), Departure::AuthenticationRejected, ctx);
            }
            Outcome::Other(message @ (Nas::IdentityRequest(_) | Nas::GmmStatus(_))) => {
                self.handle_any_time(&message, leaving.guti, &mut leaving.session, ctx);
            }
            // It was under way when the phone asked, such as the answer about a session.
            Outcome::Other(_) => {
                let from = self.gnb;
                ctx.emit(|| Event::Unexpected { from });
            }
        }
        if leaving.session.is_used_up() {
            return self.stop_leaving(leaving, ctx);
        }
        State::Leaving(leaving)
    }

    /// Leaves because the network says so (§5.5.2.3.2).
    pub(crate) fn told_to_leave(
        &mut self,
        mut registered: Registered,
        request: NetworkDeregistrationRequest,
        ctx: &mut Ctx<'_>,
    ) -> State {
        self.send(NetworkDeregistrationAccept, &mut registered.session, ctx);
        let known = registered.end(&mut self.retries, ctx);
        if request.register_again {
            // The cause does not count then.
            self.waits.registers_again();
            ctx.emit(|| Event::Deregistered(Departure::ToRegisterAgain));
            return self.register_on_release(known, ctx);
        }
        self.removed(known, (request.cause, request.wait), ctx)
    }

    /// Does what the cause asks for, if the phone should not register again at once.
    ///
    /// A real phone also looks for another network. This one only looks for another tracking area,
    /// see [`Phone::check_area`].
    fn removed(
        &mut self,
        known: Known,
        (cause, wait): (Option<GmmCause>, Option<NonZeroU16>),
        ctx: &mut Ctx<'_>,
    ) -> State {
        self.reset_attempts(ctx);
        let departure = Departure::Removed(cause);
        if let Some(wait) = cause.and_then(|cause| wait_for_core(cause, wait)) {
            ctx.emit(|| Event::Deregistered(departure));
            self.start_waiting_for_core(wait, true, ctx);
            self.expect_release(ctx);
            return State::Deregistered(Deregistered {
                known,
                register_on: Some(Occasion::MayConnect),
                ..Deregistered::default()
            });
        }
        if let Some(cause) = cause {
            self.refused_here(cause, false, ctx.now());
        }
        self.expect_release(ctx);
        match cause {
            // The phone could only ask for the slices again that it may not use.
            Some(GmmCause::NoNetworkSlicesAvailable) => self.stay_away(known, departure, ctx),
            Some(cause) if forbids_area(cause) => {
                ctx.emit(|| Event::Deregistered(departure));
                State::Deregistered(Deregistered {
                    register_elsewhere: true,
                    ..Deregistered::default()
                })
            }
            Some(
                GmmCause::IllegalUe
                | GmmCause::IllegalMe
                | GmmCause::ServicesNotAllowed
                | GmmCause::PlmnNotAllowed
                | GmmCause::N1ModeNotAllowed,
            ) => self.stay_away(Known::default(), departure, ctx),
            // The others count as faults of the network (§5.5.2.3.4 b).
            _ => {
                ctx.emit(|| Event::Deregistered(departure));
                ctx.emit(|| Event::WillRetry { after: LONG_PAUSE });
                State::Deregistered(Deregistered {
                    retry: Some(ctx.set_timer(LONG_PAUSE, Timer::LongPause)),
                    ..Deregistered::default()
                })
            }
        }
    }

    /// Stays away until it is told to register. An attack by habit ends with that, because the phone would
    /// register after it.
    fn stay_away(&mut self, known: Known, departure: Departure, ctx: &mut Ctx<'_>) -> State {
        if self.misbehaves_in().is_some() {
            self.behave(ctx);
        }
        gone(known, departure, ctx)
    }

    /// Registers again once the connection has ended.
    pub(crate) fn register_on_release(&mut self, known: Known, ctx: &mut Ctx<'_>) -> State {
        self.expect_release(ctx);
        State::Deregistered(Deregistered {
            known,
            register_on: Some(Occasion::Release),
            ..Deregistered::default()
        })
    }

    /// Waits for the answer. A phone that is switched off gets none, and only waits for the end
    /// of its connection. If its request is lost, the gNB notices when the phone is gone.
    fn wait_for_accept(
        &mut self,
        guti: Option<Guti>,
        mut session: Session,
        switch_off: bool,
        ctx: &mut Ctx<'_>,
    ) -> State {
        if switch_off {
            let known = Known {
                guti,
                security: session.end(ctx),
            };
            ctx.emit(|| Event::Deregistered(Departure::SwitchedOff));
            self.expect_release_within(POWER_OFF, ctx);
            return State::Deregistered(Deregistered {
                known,
                ..Deregistered::default()
            });
        }
        if session.is_used_up() {
            let security = session.end(ctx);
            return gone(Known { guti, security }, Departure::Wanted, ctx);
        }
        session.expect_deregistration_accept();
        State::Leaving(Leaving {
            guti,
            session,
            answer_due: Some(ctx.set_timer(ANSWER_TIMEOUT, Timer::Deregistration)),
            expired: 0,
        })
    }
}

/// Whether the network means the access that the phone uses. It has no other one.
pub(crate) const fn concerns_this_access(request: NetworkDeregistrationRequest) -> bool {
    matches!(request.access, AccessType::ThreeGpp | AccessType::Both)
}

const fn departure(switch_off: bool) -> Departure {
    if switch_off {
        Departure::SwitchedOff
    } else {
        Departure::Wanted
    }
}

/// The phone is not registered any more, and does not register by itself.
pub(crate) fn gone(known: Known, departure: Departure, ctx: &mut Ctx<'_>) -> State {
    ctx.emit(|| Event::Deregistered(departure));
    State::Deregistered(Deregistered {
        known,
        ..Deregistered::default()
    })
}
